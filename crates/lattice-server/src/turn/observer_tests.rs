// Copyright 2026 Ast Rin
// SPDX-License-Identifier: Apache-2.0
use super::*;
use lattice_session::store::{AttemptOrigin, AttemptProtocol};
fn key(attempt_ordinal: u32) -> lattice_conversation::ModelAttemptKey {
    lattice_conversation::ModelAttemptKey {
        turn_id: lattice_local::new_turn_id(),
        model_step_ordinal: 0,
        attempt_ordinal,
    }
}
#[test]
fn adjacent_text_merges_and_each_attempt_replaces_the_previous_segments() {
    let observer = ObserverSink::default();
    let first = key(0);
    observer.emit(TurnEvent::ModelStarted {
        key: first,
        origin: AttemptOrigin {
            provider_id: lattice_conversation::ProviderId::parse("local").unwrap(),
            protocol: AttemptProtocol::ChatCompletions,
        },
        model: "test".into(),
    });
    observer.emit(TurnEvent::TokenDelta {
        key: first,
        content: "你".into(),
    });
    observer.emit(TurnEvent::TokenDelta {
        key: first,
        content: "好".into(),
    });
    observer.emit(TurnEvent::ReasoningDelta {
        key: first,
        content: "想".into(),
    });
    let state = observer.state.lock().unwrap();
    let segments = &state.attempt.as_ref().unwrap().segments;
    assert_eq!(
        segments,
        &[
            TextSegment::Text {
                text: "你好".into()
            },
            TextSegment::Reasoning { text: "想".into() }
        ]
    );
    assert_eq!(
        suffix(segments, 3),
        (
            vec![
                TextSegment::Text { text: "好".into() },
                TextSegment::Reasoning { text: "想".into() }
            ],
            9
        )
    );
    drop(state);
    let second = lattice_conversation::ModelAttemptKey {
        attempt_ordinal: 1,
        ..first
    };
    observer.emit(TurnEvent::ModelStarted {
        key: second,
        origin: AttemptOrigin {
            provider_id: lattice_conversation::ProviderId::parse("local").unwrap(),
            protocol: AttemptProtocol::ChatCompletions,
        },
        model: "test".into(),
    });
    observer.emit(TurnEvent::TokenDelta {
        key: first,
        content: "迟到".into(),
    });
    observer.emit(TurnEvent::TokenDelta {
        key: second,
        content: "新".into(),
    });
    assert_eq!(
        observer
            .state
            .lock()
            .unwrap()
            .attempt
            .as_ref()
            .unwrap()
            .segments,
        vec![TextSegment::Text { text: "新".into() }]
    );
    observer.release();
    assert!(observer.state.lock().unwrap().attempt.is_none());
}

#[test]
fn try_capture_text_handles_durable_flags_and_committed_attempt_end_without_reads() {
    use chrono::Utc;
    use lattice_conversation::{
        FinishReason, InvocationId, MessagePart, MessageRole, MessageSemantic, ModelAttemptKey,
        ModelId, NativeMessage, Protocol, ProviderId, ReplayOrigin, SessionId, TurnId,
        UnboundToolCall, UsageCompleteness,
    };
    use lattice_ipc::TurnRef;
    use lattice_session::{
        AgentName, InputTimeZone, ProjectPath, StateLayout, TurnTimeout,
        store::{
            AcceptTurn, AttemptOrigin, AttemptProtocol, AttemptStopped, CloseStep, CompleteReply,
            FrozenTurnConfig, SessionSettings, StopCause, ToolCatalogEntry, ToolCatalogSnapshot,
            TurnExecutionLimits, TurnInput,
        },
    };

    fn make_store() -> (tempfile::TempDir, SessionStore) {
        let dir = tempfile::tempdir().unwrap();
        let layout = StateLayout::in_state_root(dir.path());
        let store = SessionStore::create(&layout).unwrap();
        (dir, store)
    }

    fn seed_sent_attempt(
        store: &SessionStore,
        sid: SessionId,
        tid: TurnId,
        with_tool: bool,
    ) -> (
        lattice_session::store::SessionExecutionLock,
        ModelAttemptKey,
        AttemptOrigin,
    ) {
        let lock = store.try_lock_session(sid).unwrap();
        let project = ProjectPath::from_bytes(b"/tmp/lattice-observer-test".as_slice()).unwrap();
        let catalog = if with_tool {
            ToolCatalogSnapshot::new(vec![ToolCatalogEntry {
                name: "run".into(),
                tool_identity: "test:run@1".into(),
                description: "run tool".into(),
                input_schema: serde_json::json!({"type": "object"}),
            }])
            .unwrap()
        } else {
            ToolCatalogSnapshot::new(Vec::new()).unwrap()
        };
        let config = FrozenTurnConfig {
            agent_name: AgentName::parse("alpha").unwrap(),
            model: ModelId::parse("test").unwrap(),
            provider: ProviderId::parse("local").unwrap(),
            effort: None,
            system_prompt: None,
            catalog,
            limits: TurnExecutionLimits {
                timeout_secs: TurnTimeout::default(),
                max_model_steps: 32,
                max_model_attempts: 3,
            },
        };
        let settings = SessionSettings::for_test(&config);
        let now = Utc::now();
        store
            .create_session(&lock, project.clone(), settings.clone(), now)
            .unwrap();
        let origin = AttemptOrigin {
            protocol: AttemptProtocol::ChatCompletions,
            provider_id: ProviderId::parse("local").unwrap(),
        };
        let channel = lattice_context::Channel::parse("tui").unwrap();
        let accept = AcceptTurn {
            session_id: sid,
            project_path: project,
            turn_id: tid,
            trigger_channel: channel.clone(),
            inputs: vec![(channel, TurnInput::text("hi".into()).unwrap())],
            config,
            settings_version: settings.version().unwrap(),
            expected_position: None,
            timezone: InputTimeZone::utc_fallback(),
            accepted_at: now,
        };
        store.accept_turn(&lock, accept).unwrap();
        let key = ModelAttemptKey {
            turn_id: tid,
            model_step_ordinal: 0,
            attempt_ordinal: 0,
        };
        store
            .start_request(&lock, key, origin.clone(), now)
            .unwrap();
        (lock, key, origin)
    }

    // 1. 任一持久化标志置位或 pending 非空时返回 None 且不消费游标标志。
    let (_dir, store) = make_store();
    let sid = lattice_local::new_session_id();
    let tid = lattice_local::new_turn_id();
    let (lock, key, origin) = seed_sent_attempt(&store, sid, tid, false);
    let observer = ObserverSink::default();
    observer.emit(TurnEvent::TurnStarted {
        turn: TurnRef {
            session_id: sid,
            turn_id: tid,
        },
        input_nodes: vec![NodeId(1)],
        start_node: NodeId(2),
    });
    observer.emit(TurnEvent::ModelStarted {
        key,
        origin: origin.clone(),
        model: "test".into(),
    });
    observer.emit(TurnEvent::TokenDelta {
        key,
        content: "hello".into(),
    });

    let cursor = observer.register();
    assert!(
        observer.try_capture_text(&store, sid, &cursor).is_none(),
        "initial=true 时必须回退到持久化 capture"
    );
    assert!(
        cursor.lock().unwrap().initial,
        "回退时不得消费 initial 标志"
    );

    {
        let mut c = cursor.lock().unwrap();
        c.initial = false;
        c.reload = true;
    }
    assert!(observer.try_capture_text(&store, sid, &cursor).is_none());
    assert!(cursor.lock().unwrap().reload, "回退时不得消费 reload 标志");

    {
        let mut c = cursor.lock().unwrap();
        c.reload = false;
        c.path_replaced = true;
    }
    assert!(observer.try_capture_text(&store, sid, &cursor).is_none());
    assert!(
        cursor.lock().unwrap().path_replaced,
        "回退时不得消费 path_replaced 标志"
    );

    {
        let mut c = cursor.lock().unwrap();
        c.path_replaced = false;
        c.head_changed = true;
    }
    assert!(observer.try_capture_text(&store, sid, &cursor).is_none());
    assert!(
        cursor.lock().unwrap().head_changed,
        "回退时不得消费 head_changed 标志"
    );

    {
        let mut c = cursor.lock().unwrap();
        c.head_changed = false;
        c.pending.insert(NodeId(2));
    }
    assert!(observer.try_capture_text(&store, sid, &cursor).is_none());
    assert!(
        cursor.lock().unwrap().pending.contains(&NodeId(2)),
        "回退时不得消费 pending 节点"
    );

    // 2. 清空全部持久化标志后走无事务快路径，零 redb 读事务。
    cursor.lock().unwrap().pending.clear();
    let reads_before = store.begin_read_count();
    let updates = observer
        .try_capture_text(&store, sid, &cursor)
        .expect("纯文本唤醒应命中快路径");
    assert_eq!(
        store.begin_read_count(),
        reads_before,
        "快路径不得打开任何 redb 读事务"
    );
    let [ViewUpdate::Text(text)] = updates.as_slice() else {
        panic!("预期仅包含一条 ViewUpdate::Text，实际为：{updates:?}");
    };
    assert_eq!(text.node, NodeId(2));
    assert_eq!(text.attempt, 0);
    assert_eq!(text.offset, 0);
    assert_eq!(
        text.segments,
        vec![TextSegment::Text {
            text: "hello".into()
        }]
    );
    observer.sent(&cursor, text);
    assert!(
        observer
            .try_capture_text(&store, sid, &cursor)
            .expect("无新增量时仍应命中快路径")
            .is_empty()
    );

    // 3. 在 emit 清除 state.attempt 之前，stop_attempt / register_calls / close_step 提交后均不再输出 Text。
    observer.emit(TurnEvent::TokenDelta {
        key,
        content: " world".into(),
    });
    store
        .stop_attempt(
            &lock,
            AttemptStopped {
                key,
                origin: origin.clone(),
                usage: None,
                usage_kind: UsageCompleteness::Partial,
                cost: None,
                partial_text: None,
                cause: StopCause::Cancelled,
                retry_delay_ms: None,
                diagnostic: Default::default(),
            },
            Utc::now(),
        )
        .unwrap();
    assert!(
        observer
            .try_capture_text(&store, sid, &cursor)
            .unwrap()
            .is_empty(),
        "stop_attempt 提交后不得再为已结束尝试输出 Text"
    );
    assert_eq!(store.begin_read_count(), reads_before);

    // register_calls 提交后（emit 未清除 attempt）同样输出空列表。
    let (_dir2, store2) = make_store();
    let sid2 = lattice_local::new_session_id();
    let tid2 = lattice_local::new_turn_id();
    let (lock2, key2, origin2) = seed_sent_attempt(&store2, sid2, tid2, true);
    let observer2 = ObserverSink::default();
    observer2.emit(TurnEvent::TurnStarted {
        turn: TurnRef {
            session_id: sid2,
            turn_id: tid2,
        },
        input_nodes: vec![NodeId(1)],
        start_node: NodeId(2),
    });
    observer2.emit(TurnEvent::ModelStarted {
        key: key2,
        origin: origin2.clone(),
        model: "test".into(),
    });
    observer2.emit(TurnEvent::TokenDelta {
        key: key2,
        content: "calling".into(),
    });
    let cursor2 = observer2.register();
    cursor2.lock().unwrap().initial = false;
    let call_id = InvocationId::parse("00000000-0000-4000-8000-000000000001").unwrap();
    store2
        .register_calls(
            &lock2,
            CompleteReply {
                key: key2,
                origin: origin2,
                message: NativeMessage::new(
                    MessageRole::Assistant,
                    Some(ReplayOrigin {
                        protocol: Protocol::ChatCompletions,
                        provider_id: ProviderId::parse("local").unwrap(),
                    }),
                    vec![MessagePart::semantic_only(MessageSemantic::ToolCall {
                        call: UnboundToolCall {
                            provider_call_id: Some("call-1".into()),
                            name: "run".into(),
                            arguments: serde_json::json!({}),
                        },
                    })],
                ),
                finish_reason: FinishReason::tool_calls(),
                usage: None,
                usage_kind: UsageCompleteness::Partial,
                cost: None,
            },
            &[call_id],
            Utc::now(),
        )
        .unwrap();
    assert!(
        observer2
            .try_capture_text(&store2, sid2, &cursor2)
            .unwrap()
            .is_empty(),
        "register_calls 提交后不得再为已结束尝试输出 Text"
    );

    // close_step(Finish) 提交后（emit 未清除 attempt）同样输出空列表。
    let (_dir3, store3) = make_store();
    let sid3 = lattice_local::new_session_id();
    let tid3 = lattice_local::new_turn_id();
    let (lock3, key3, origin3) = seed_sent_attempt(&store3, sid3, tid3, false);
    let observer3 = ObserverSink::default();
    observer3.emit(TurnEvent::TurnStarted {
        turn: TurnRef {
            session_id: sid3,
            turn_id: tid3,
        },
        input_nodes: vec![NodeId(1)],
        start_node: NodeId(2),
    });
    observer3.emit(TurnEvent::ModelStarted {
        key: key3,
        origin: origin3.clone(),
        model: "test".into(),
    });
    observer3.emit(TurnEvent::TokenDelta {
        key: key3,
        content: "done".into(),
    });
    let cursor3 = observer3.register();
    cursor3.lock().unwrap().initial = false;
    store3
        .close_step(
            &lock3,
            CloseStep::Finish(Box::new(CompleteReply {
                key: key3,
                origin: origin3,
                message: NativeMessage::new(
                    MessageRole::Assistant,
                    Some(ReplayOrigin {
                        protocol: Protocol::ChatCompletions,
                        provider_id: ProviderId::parse("local").unwrap(),
                    }),
                    vec![MessagePart::semantic_only(MessageSemantic::Text {
                        text: "done".into(),
                    })],
                ),
                finish_reason: FinishReason::stop(),
                usage: None,
                usage_kind: UsageCompleteness::Partial,
                cost: None,
            })),
            Utc::now(),
        )
        .unwrap();
    assert!(
        observer3
            .try_capture_text(&store3, sid3, &cursor3)
            .unwrap()
            .is_empty(),
        "close_step 提交后不得再为已结束尝试输出 Text"
    );
}
