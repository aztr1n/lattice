// Copyright 2026 Ast Rin
// SPDX-License-Identifier: Apache-2.0

use super::*;

#[test]
fn observer_projections_skip_unrelated_content() {
    for (node, pointer) in [
        (NodeId(2), "/reply"),
        (NodeId(2), "/slots"),
        (NodeId(2), "/attempts/0/usage"),
        (NodeId(2), "/attempts/0/progress/diagnostic"),
        (NodeId(2), "/turn_start/config_digest"),
        (NodeId(2), "/turn_start/limits"),
        (NodeId(1), "/input"),
    ] {
        let (_d, _l, db) = store();
        let lock = db.try_lock_session(sid(1)).unwrap();
        accept_prepared(&db, &lock, accept(sid(1), tid(1))).unwrap();
        db.start_request(&lock, key(tid(1), 0, 0), origin(), now())
            .unwrap();
        db.stop_attempt(
            &lock,
            stopped(
                key(tid(1), 0, 0),
                StopCause::ProviderError { retryable: true },
            ),
            now(),
        )
        .unwrap();
        db.start_request(&lock, key(tid(1), 0, 1), origin(), now())
            .unwrap();
        edit_projection_node(&db, node, |wire| {
            *wire.pointer_mut(pointer).unwrap() = json!(false);
        });
        let read = db.begin_read().unwrap();
        assert!(
            !read
                .attempt_is_sent(sid(1), NodeId(2), key(tid(1), 0, 0))
                .unwrap()
        );
        assert!(
            read.attempt_is_sent(sid(1), NodeId(2), key(tid(1), 0, 1))
                .unwrap()
        );
        for other in [key(tid(2), 0, 1), key(tid(1), 1, 1), key(tid(1), 0, 2)] {
            assert!(!read.attempt_is_sent(sid(1), NodeId(2), other).unwrap());
        }
        assert_eq!(read.turn_agent(sid(1), tid(1)).unwrap(), "alpha");
        assert!(matches!(
            read.path_node(sid(1), node),
            Err(StoreError::Corruption { .. })
        ));
    }
}

fn edit_projection_node(db: &SessionStore, node: NodeId, edit: impl FnOnce(&mut Value)) {
    db.edit_test_node(
        NodeRef {
            session_id: sid(1),
            node,
        },
        edit,
    )
    .unwrap();
}

#[test]
fn usage_and_log_projections_skip_conversation_and_execution_material() {
    for position in [NodeId(2), NodeId(0)] {
        let (_d, _l, db) = store();
        let lock = db.try_lock_session(sid(1)).unwrap();
        accept_prepared(&db, &lock, accept(sid(1), tid(1))).unwrap();
        db.start_request(&lock, key(tid(1), 0, 0), origin(), now())
            .unwrap();
        db.close_step(
            &lock,
            CloseStep::Finish(Box::new(reply(key(tid(1), 0, 0), 0))),
            now(),
        )
        .unwrap();
        db.apply_context_op(
            &lock,
            ApplyContextOp::new(
                sid(1),
                project(1),
                ContextOp::new(channel("tui"), vec![ContextEdit::omit_node(NodeId(1))]).unwrap(),
                now(),
            ),
        )
        .unwrap();
        db.rewind(&lock, position, &project(1), now()).unwrap();
        let expected_usage = db.begin_read().unwrap().usage(sid(1)).unwrap();
        let expected_log = db.begin_read().unwrap().log(sid(1)).unwrap();
        assert_eq!(
            expected_usage.path_total.attempts,
            u64::from(position != NodeId(0))
        );
        assert_eq!(expected_usage.session_total.attempts, 1);
        for (node, pointers) in [
            (NodeId(1), &["/input"][..]),
            (NodeId(3), &["/op"][..]),
            (
                NodeId(2),
                &[
                    "/reply/role",
                    "/reply/provider_origin",
                    "/reply/parts/0/replay_state",
                    "/slots",
                    "/turn_start/config_digest",
                    "/turn_start/limits",
                    "/attempts/0/origin",
                ][..],
            ),
        ] {
            edit_projection_node(&db, node, |wire| {
                for pointer in pointers {
                    *wire.pointer_mut(pointer).unwrap() = json!(false);
                }
            });
        }
        assert_eq!(db.begin_read().unwrap().log(sid(1)).unwrap(), expected_log);
        edit_projection_node(&db, NodeId(2), |wire| {
            wire["reply"] = json!(false);
            wire["progress"] = json!(false);
            wire["attempts"][0]["progress"] = json!(false);
        });
        assert_eq!(
            db.begin_read().unwrap().usage(sid(1)).unwrap(),
            expected_usage
        );
    }
}

#[test]
fn usage_projection_rejects_damaged_metering_fields() {
    for (node, pointer) in [
        (NodeId(2), "/turn_start/provider"),
        (NodeId(2), "/turn_start/model"),
        (NodeId(2), "/attempts"),
        (NodeId(2), "/attempts/0/usage"),
        (NodeId(2), "/attempts/0/usage_kind"),
        (NodeId(2), "/attempts/0/cost"),
    ] {
        let (_d, _l, db) = store();
        let lock = db.try_lock_session(sid(1)).unwrap();
        accept_prepared(&db, &lock, accept(sid(1), tid(1))).unwrap();
        db.start_request(&lock, key(tid(1), 0, 0), origin(), now())
            .unwrap();
        edit_projection_node(&db, node, |wire| {
            *wire.pointer_mut(pointer).unwrap() = json!(false);
        });
        assert!(
            matches!(
                db.begin_read().unwrap().usage(sid(1)),
                Err(StoreError::Corruption { .. })
            ),
            "node={node:?} pointer={pointer}"
        );
    }
}

#[test]
fn observer_projections_reject_damaged_fields() {
    for (pointer, check_agent) in [
        ("/kind", false),
        ("/turn_id", false),
        ("/step_ordinal", false),
        ("/attempts", false),
        ("/attempts/0/progress", false),
        ("/attempts/0/progress/progress", false),
        ("/kind", true),
        ("/turn_id", true),
        ("/step_ordinal", true),
        ("/turn_start", true),
        ("/turn_start/agent_name", true),
    ] {
        for replacement in [None, Some(json!(false))] {
            let (_d, _l, db) = store();
            let lock = db.try_lock_session(sid(1)).unwrap();
            accept_prepared(&db, &lock, accept(sid(1), tid(1))).unwrap();
            db.start_request(&lock, key(tid(1), 0, 0), origin(), now())
                .unwrap();
            edit_projection_node(&db, NodeId(2), |wire| {
                let (parent, field) = pointer.rsplit_once('/').unwrap();
                let object = wire.pointer_mut(parent).unwrap().as_object_mut().unwrap();
                if let Some(value) = replacement {
                    object.insert(field.into(), value);
                } else {
                    object.remove(field);
                }
            });
            let read = db.begin_read().unwrap();
            let result = if check_agent {
                read.turn_agent(sid(1), tid(1)).map(|_| ())
            } else {
                read.attempt_is_sent(sid(1), NodeId(2), key(tid(1), 0, 0))
                    .map(|_| ())
            };
            assert!(
                matches!(result, Err(StoreError::Corruption { table, key, .. })
                if table == "nodes" && key == format!("{}/2", sid(1))),
                "pointer={pointer} check_agent={check_agent}"
            );
        }
    }
    for (field, value, check_agent) in [
        ("kind", json!("input"), false),
        ("kind", json!("input"), true),
        ("turn_id", json!(tid(2)), true),
        ("step_ordinal", json!(1), true),
    ] {
        let (_d, _l, db) = store();
        let lock = db.try_lock_session(sid(1)).unwrap();
        accept_prepared(&db, &lock, accept(sid(1), tid(1))).unwrap();
        edit_projection_node(&db, NodeId(2), |wire| wire[field] = value);
        let read = db.begin_read().unwrap();
        let result = if check_agent {
            read.turn_agent(sid(1), tid(1)).map(|_| ())
        } else {
            read.attempt_is_sent(sid(1), NodeId(2), key(tid(1), 0, 0))
                .map(|_| ())
        };
        assert!(matches!(result, Err(StoreError::Corruption { .. })));
    }
}

#[test]
fn finish_reason_outcomes_agree_across_all_read_projections() {
    use PublicTurnOutcome::{Completed, Failed};
    use lattice_conversation::{FinishReason, FinishReasonKind::*};
    // 期望值按批准的优先级表手写；正文包含换行和引号，覆盖 JSON 非借用字符串。
    let cases = [
        (
            Some(ContentFilter),
            "content_filter",
            "正文",
            false,
            0,
            Failed,
            Some("模型回复已被内容过滤拦截"),
        ),
        (
            Some(ContentFilter),
            "content_filter",
            "",
            true,
            1,
            Failed,
            Some("模型回复已被内容过滤拦截"),
        ),
        (
            Some(Refusal),
            "refusal",
            "正文",
            false,
            0,
            Failed,
            Some("模型已拒绝回答"),
        ),
        (
            Some(Refusal),
            "refusal",
            "",
            false,
            1,
            Failed,
            Some("模型已拒绝回答"),
        ),
        (
            Some(Length),
            "length",
            "",
            true,
            1,
            Failed,
            Some("模型达到输出上限，未生成正文"),
        ),
        (
            Some(Length),
            "length",
            "正文",
            true,
            0,
            Completed,
            Some("模型达到输出上限，回复已截断"),
        ),
        (
            Some(ContextWindowExceeded),
            "context_window_exceeded",
            "",
            true,
            0,
            Failed,
            Some("模型上下文窗口已满，未生成正文"),
        ),
        (
            Some(ContextWindowExceeded),
            "context_window_exceeded",
            "正文",
            false,
            0,
            Completed,
            Some("模型上下文窗口已满，回复已截断"),
        ),
        (
            Some(Incomplete),
            "incomplete",
            "",
            true,
            0,
            Failed,
            Some("模型回复未完整结束，未生成正文"),
        ),
        (
            Some(Incomplete),
            "incomplete",
            "正文",
            false,
            0,
            Completed,
            Some("模型回复未完整结束"),
        ),
        (
            Some(Other),
            "unknown",
            "",
            true,
            0,
            Failed,
            Some("模型以未识别的原因停止（unknown），未生成正文"),
        ),
        (
            Some(Other),
            "",
            "",
            false,
            0,
            Failed,
            Some("模型以未识别的原因停止，未生成正文"),
        ),
        (
            Some(Other),
            "unknown",
            "正文",
            false,
            0,
            Completed,
            Some("模型以未识别的原因停止（unknown）"),
        ),
        (
            Some(Other),
            "",
            "正文",
            false,
            0,
            Completed,
            Some("模型以未识别的原因停止"),
        ),
        (
            Some(ToolCalls),
            "tool_calls",
            "",
            true,
            0,
            Failed,
            Some("模型声明工具调用但未返回调用内容，未生成正文"),
        ),
        (
            Some(ToolCalls),
            "tool_calls",
            "正文",
            false,
            0,
            Completed,
            Some("模型声明工具调用但未返回调用内容"),
        ),
        (
            Some(Stop),
            "stop",
            "",
            true,
            1,
            Failed,
            Some("模型仅输出推理内容，未生成正文"),
        ),
        (
            Some(Stop),
            "stop",
            "",
            false,
            0,
            Failed,
            Some("模型未返回任何内容"),
        ),
        (Some(Stop), "stop", "", false, 1, Completed, None),
        (
            Some(Stop),
            "stop",
            "第一行\n\"第二行\"",
            true,
            0,
            Completed,
            None,
        ),
        (Some(Stop), "stop", "\n", false, 0, Completed, None),
        (
            None,
            "",
            "",
            true,
            1,
            Failed,
            Some("模型仅输出推理内容，未生成正文"),
        ),
        (None, "", "", false, 0, Failed, Some("模型未返回任何内容")),
        (None, "", "", false, 1, Completed, None),
        (None, "", "正文", false, 0, Completed, None),
    ];
    for (kind, raw, text, reasoning, ordinal, outcome, notice) in cases {
        let (_d, _l, db) = store();
        let lock = db.try_lock_session(sid(1)).unwrap();
        accept_prepared(&db, &lock, accept(sid(1), tid(1))).unwrap();
        if ordinal == 1 {
            db.start_request(&lock, key(tid(1), 0, 0), origin(), now())
                .unwrap();
            let calls = db
                .register_calls(&lock, reply(key(tid(1), 0, 0), 1), &[iid(1)], now())
                .unwrap();
            finish(&db, &lock, &calls.bindings[0], ok_reply());
            db.close_step(
                &lock,
                CloseStep::Continue {
                    key: step(tid(1), 0),
                },
                now(),
            )
            .unwrap();
        }
        let attempt_key = key(tid(1), ordinal, 0);
        db.start_request(&lock, attempt_key, origin(), now())
            .unwrap();
        let mut response = reply(attempt_key, 0);
        response.finish_reason = kind
            .map(|kind| FinishReason::new(kind, raw))
            .unwrap_or_else(FinishReason::stop);
        // 空 Text 与空 Reasoning 均携带回放状态，分别模拟 thoughtSignature 与 redacted_thinking。
        response.message.parts = vec![MessagePart {
            semantic: MessageSemantic::Text { text: text.into() },
            replay_state: Some(OpaqueProviderState::new("opaque").unwrap()),
        }];
        if reasoning {
            response.message.parts.push(MessagePart {
                semantic: MessageSemantic::Reasoning {
                    text: String::new(),
                },
                replay_state: Some(OpaqueProviderState::new("redacted").unwrap()),
            });
        }
        let closed = db
            .close_step(&lock, CloseStep::Finish(Box::new(response)), now())
            .unwrap();
        let expected = TurnSummary {
            notice: notice.map(|text| Notice {
                level: if outcome == Failed {
                    NoticeLevel::Error
                } else {
                    NoticeLevel::Warn
                },
                text: text.into(),
            }),
            outcome,
            progress: StepProgress::Closed {
                end: StepEnd::Finish,
            },
        };
        assert_eq!(closed.summary, expected, "原因：{kind:?}，正文：{text:?}");
        if kind.is_none() {
            edit_projection_node(&db, closed.step.node, |wire| {
                wire["attempts"][0]["progress"]["end"]["finish_reason"] = Value::Null;
            });
        }
        let read = db.begin_read().unwrap();
        let turn = read.turn_detail(sid(1), tid(1)).unwrap();
        assert_eq!(turn.summary, expected);
        assert_eq!(turn.steps.last().unwrap().end, StepEnd::Finish);
        let AttemptEndDetail::Completed { finish_reason, .. } =
            &turn.steps.last().unwrap().attempts[0].end
        else {
            panic!("完整回复必须保存 completed 尝试");
        };
        assert_eq!(
            *finish_reason,
            kind.map(|kind| FinishReason::new(kind, raw))
        );
        let log = read.log(sid(1)).unwrap();
        assert_eq!(
            log.nodes
                .iter()
                .find_map(|row| row.turn_start.as_ref())
                .unwrap()
                .summary,
            expected
        );
        let view = read.view(sid(1), 1).unwrap();
        let node = NodeRef {
            session_id: sid(1),
            node: closed.step.node,
        };
        for entry in [
            view.entries.last().unwrap().clone(),
            read.entry(node).unwrap(),
        ] {
            assert_eq!(entry_summary(&entry), &expected);
        }
        drop(read);
        // 下一轮的 Input 是分页起点，历史读取必须覆盖上一轮的末端步骤。
        accept_prepared(&db, &lock, accept(sid(1), tid(2))).unwrap();
        let read = db.begin_read().unwrap();
        let (history, more) = read
            .history(sid(1), NodeId(closed.step.node.0 + 1), 1)
            .unwrap();
        assert!(!more);
        assert_eq!(entry_summary(history.last().unwrap()), &expected);
    }
}

fn entry_summary(entry: &ConversationEntry) -> &TurnSummary {
    let ConversationEntry::Step {
        summary: Some(summary),
        ..
    } = entry
    else {
        panic!("末端条目必须提供轮次摘要");
    };
    summary
}

#[test]
fn log_skips_entire_reply_for_non_finish_steps() {
    for close_as_continue in [false, true] {
        let (_d, _l, db) = store();
        let (lock, calls) = running(&db, sid(1), tid(1), 1, 1);
        if close_as_continue {
            finish(&db, &lock, &calls.bindings[0], ok_reply());
            db.close_step(
                &lock,
                CloseStep::Continue {
                    key: step(tid(1), 0),
                },
                now(),
            )
            .unwrap();
        } else {
            db.close_step(
                &lock,
                CloseStep::StopExecuting {
                    key: step(tid(1), 0),
                    stop: DispatchStop::Cancelled,
                },
                now(),
            )
            .unwrap();
        }
        let expected = db.begin_read().unwrap().log(sid(1)).unwrap();
        edit_projection_node(&db, NodeId(2), |wire| wire["reply"] = json!(false));
        assert_eq!(db.begin_read().unwrap().log(sid(1)).unwrap(), expected);
    }
}

#[test]
fn store_attempt_is_sent_tracks_commits_clears_reopen_and_rejects_rollbacks() {
    // 1. start_request、stop_attempt(retry)、register_calls、close_step(Finish)、rewind 及重开恢复。
    let (_d, layout, db) = store();
    let lock = db.try_lock_session(sid(1)).unwrap();
    accept_prepared(&db, &lock, accept(sid(1), tid(1))).unwrap();
    let k0 = key(tid(1), 0, 0);
    let reads_before = db.begin_read_count();
    assert!(!db.attempt_is_sent(sid(1), NodeId(2), k0));

    db.start_request(&lock, k0, origin(), now()).unwrap();
    assert!(db.attempt_is_sent(sid(1), NodeId(2), k0));
    assert!(!db.attempt_is_sent(sid(2), NodeId(2), k0));
    assert!(!db.attempt_is_sent(sid(1), NodeId(1), k0));
    assert!(!db.attempt_is_sent(sid(1), NodeId(2), key(tid(1), 0, 1)));
    assert_eq!(
        db.begin_read_count(),
        reads_before,
        "SessionStore::attempt_is_sent 不得打开 redb 读事务"
    );

    // 校验失败的 stop_attempt 不得清除活跃 Sent 状态。
    let mut bad_stop = stopped(k0, StopCause::Cancelled);
    bad_stop.origin = AttemptOrigin {
        protocol: AttemptProtocol::Responses,
        provider_id: ProviderId::parse("other").unwrap(),
    };
    assert!(db.stop_attempt(&lock, bad_stop, now()).is_err());
    assert!(db.attempt_is_sent(sid(1), NodeId(2), k0));

    // 可重试停止后清除旧尝试，发起重试后记录新尝试。
    db.stop_attempt(
        &lock,
        stopped(k0, StopCause::ProviderError { retryable: true }),
        now(),
    )
    .unwrap();
    assert!(!db.attempt_is_sent(sid(1), NodeId(2), k0));

    let k1 = key(tid(1), 0, 1);
    db.start_request(&lock, k1, origin(), now()).unwrap();
    assert!(db.attempt_is_sent(sid(1), NodeId(2), k1));

    // register_calls 提交后清除活跃 Sent 状态。
    let calls = db
        .register_calls(&lock, reply(k1, 1), &[iid(1)], now())
        .unwrap();
    assert!(!db.attempt_is_sent(sid(1), NodeId(2), k1));

    // 完成调用并继续下一步，再验证 close_step(Finish) 提交后清除 Sent。
    finish(&db, &lock, &calls.bindings[0], ok_reply());
    let closed = db
        .close_step(
            &lock,
            CloseStep::Continue {
                key: step(tid(1), 0),
            },
            now(),
        )
        .unwrap();
    let step1_node = closed.next_node.unwrap().node;
    let k_step1 = key(tid(1), 1, 0);
    db.start_request(&lock, k_step1, origin(), now()).unwrap();
    assert!(db.attempt_is_sent(sid(1), step1_node, k_step1));
    db.close_step(&lock, CloseStep::Finish(Box::new(reply(k_step1, 0))), now())
        .unwrap();
    assert!(!db.attempt_is_sent(sid(1), step1_node, k_step1));

    // 新一轮在 Sent 状态下关闭重开，open 必须从持久化记录恢复活跃 Sent 状态；rewind 替换路径后清除。
    accept_prepared(&db, &lock, accept(sid(1), tid(2))).unwrap();
    let t2_node = NodeId(step1_node.0 + 2);
    let k_t2 = key(tid(2), 0, 0);
    db.start_request(&lock, k_t2, origin(), now()).unwrap();
    assert!(db.attempt_is_sent(sid(1), t2_node, k_t2));
    drop((lock, db));

    let reopened = SessionStore::open(&layout).unwrap();
    assert!(
        reopened.attempt_is_sent(sid(1), t2_node, k_t2),
        "重开会话库后必须恢复当前节点上未结束的 Sent 尝试"
    );
    let lock = reopened.try_lock_session(sid(1)).unwrap();
    reopened
        .rewind(&lock, NodeId(0), &project(1), now())
        .unwrap();
    assert!(
        !reopened.attempt_is_sent(sid(1), t2_node, k_t2),
        "rewind 替换路径提交后必须清除活跃 Sent 尝试"
    );

    // 2. 提交失败 / 回滚不得破坏内存 Sent 映射。
    for fault in [FaultPoint::Poisoned, FaultPoint::UnknownBefore] {
        let (_d, _l, db) = store();
        let lock = db.try_lock_session(sid(1)).unwrap();
        accept_prepared(&db, &lock, accept(sid(1), tid(1))).unwrap();
        let k0 = key(tid(1), 0, 0);
        assert!(
            with_fault(fault, || db.start_request(&lock, k0, origin(), now())).is_err(),
            "注入提交故障应使 start_request 失败"
        );
        assert!(
            !db.attempt_is_sent(sid(1), NodeId(2), k0),
            "start_request 提交失败不得将尝试记为 Sent"
        );

        let (_d, _l, db) = store();
        let lock = db.try_lock_session(sid(1)).unwrap();
        accept_prepared(&db, &lock, accept(sid(1), tid(1))).unwrap();
        db.start_request(&lock, k0, origin(), now()).unwrap();
        assert!(
            with_fault(fault, || {
                db.stop_attempt(&lock, stopped(k0, StopCause::Cancelled), now())
            })
            .is_err(),
            "注入提交故障应使 stop_attempt 失败"
        );
        assert!(
            db.attempt_is_sent(sid(1), NodeId(2), k0),
            "stop_attempt 提交前失败不得误清除内存 Sent 状态"
        );
    }
}
