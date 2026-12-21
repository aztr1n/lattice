// Copyright 2026 Ast Rin
// SPDX-License-Identifier: Apache-2.0

//! Reproducible benchmark for store opening (`SessionStore::open` vs `SessionStore::open_fast`)
//! and session read paths (`SessionRead::list`, `SessionRead::usage`, `SessionRead::log`)
//! on a multi-session fixture containing hundreds of nodes.

use std::time::{Duration, Instant};

use chrono::Utc;
use lattice_conversation::{
    FinishReason, InvocationId, MessagePart, MessageRole, MessageSemantic, ModelAttemptKey,
    ModelId, NativeMessage, OpaqueProviderState, Protocol, ProviderId, SessionId, TokenUsage,
    TurnId, UnboundToolCall, UsageCompleteness,
};
use lattice_session::{
    AgentName, Channel, InputTimeZone, ProjectPath, RetryPolicy, StateLayout, TurnTimeout,
    store::{
        AcceptTurn, AttemptOrigin, AttemptProtocol, CloseStep, CompleteReply, EffectiveProfile,
        FrozenTurnConfig, NodeId, SessionSettings, SessionStore, ToolCatalogEntry,
        ToolCatalogSnapshot, TurnExecutionLimits, TurnInput,
    },
};
use serde_json::json;

const SMALL_SESSIONS: usize = 5;
const SMALL_TURNS_PER_SESSION: usize = 5; // 5 * 11 = 55 nodes
const LARGE_SESSIONS: usize = 20;
const LARGE_TURNS_PER_SESSION: usize = 15; // 20 * 31 = 620 nodes
const LIST_PAGE_LIMIT: usize = 10;
const ITERATIONS: usize = 20;

fn sid(n: usize) -> SessionId {
    SessionId::parse(&format!("{:032x}", n + 1)).expect("valid session id")
}

fn tid(n: u64) -> TurnId {
    TurnId::parse(&format!("00000000-0000-4000-8000-{n:012x}")).expect("valid turn id")
}

fn iid(n: u64) -> InvocationId {
    InvocationId::parse(&format!("00000000-0000-4000-8000-{n:012x}")).expect("valid invocation id")
}

fn origin() -> AttemptOrigin {
    AttemptOrigin {
        protocol: AttemptProtocol::ChatCompletions,
        provider_id: ProviderId::parse("openai").expect("valid provider"),
    }
}

fn build_fixture(
    layout: &StateLayout,
    session_count: usize,
    turns_per_session: usize,
) -> (SessionId, usize) {
    let store = SessionStore::create(layout).expect("create fixture store");
    let now = Utc::now();
    let project_path = ProjectPath::from_bytes("/tmp/bench-workspace").expect("valid project path");
    let channel = Channel::parse("ipc").expect("valid channel");
    let config = FrozenTurnConfig {
        agent_name: AgentName::parse("bench-agent").expect("valid agent"),
        model: ModelId::parse("bench-model").expect("valid model"),
        provider: ProviderId::parse("openai").expect("valid provider"),
        effort: None,
        system_prompt: None,
        catalog: ToolCatalogSnapshot::new(vec![ToolCatalogEntry {
            name: "observe__workspace".into(),
            tool_identity: "lancet-node:observe@v1".into(),
            description: "observe workspace".into(),
            input_schema: json!({"type": "object"}),
        }])
        .expect("valid catalog"),
        limits: TurnExecutionLimits {
            timeout_secs: TurnTimeout::default(),
            max_model_steps: 32,
            max_model_attempts: 3,
        },
    };
    let settings = SessionSettings {
        node_names: vec![],
        profile: EffectiveProfile {
            agent_name: config.agent_name.clone(),
            description: None,
            default_model: None,
            default_effort: None,
            timeout_secs: TurnTimeout::default(),
            retry: RetryPolicy::default(),
        },
        system_prompt: None,
        model: None,
        effort: None,
    };
    let settings_version = settings.version().expect("settings version");

    let mut turn_seq = 1u64;
    let mut inv_seq = 1u64;
    let mut total_nodes = 0usize;

    for s_idx in 0..session_count {
        let session_id = sid(s_idx);
        let lock = store.try_lock_session(session_id).expect("lock session");
        store
            .create_session(&lock, project_path.clone(), settings.clone(), now)
            .expect("create session");
        total_nodes += 1; // root

        for t_idx in 0..turns_per_session {
            // Introduce a branch midway through the first session to cover branched usage/log.
            if s_idx == 0 && turns_per_session >= 6 && t_idx == turns_per_session / 2 {
                store
                    .rewind(&lock, NodeId(6), &project_path, now)
                    .expect("rewind session");
            }
            let turn_id = tid(turn_seq);
            turn_seq += 1;
            let text = format!("session {s_idx} turn {t_idx}: {}", "payload ".repeat(24));
            store
                .accept_turn(
                    &lock,
                    AcceptTurn {
                        session_id,
                        turn_id,
                        project_path: project_path.clone(),
                        trigger_channel: channel.clone(),
                        inputs: vec![(
                            channel.clone(),
                            TurnInput::text(text).expect("valid input"),
                        )],
                        settings_version,
                        config: config.clone(),
                        accepted_at: now,
                        timezone: InputTimeZone::utc_fallback(),
                        expected_position: None,
                    },
                )
                .expect("accept turn");
            total_nodes += 2; // input + step 0

            let attempt_key = ModelAttemptKey {
                turn_id,
                model_step_ordinal: 0,
                attempt_ordinal: 0,
            };
            store
                .start_request(&lock, attempt_key, origin(), now)
                .expect("start request");

            // Leave the last turn of the first session executing to benchmark Executing log projection.
            if s_idx == 0 && t_idx + 1 == turns_per_session {
                let call_reply = CompleteReply {
                    key: attempt_key,
                    origin: origin(),
                    finish_reason: FinishReason::tool_calls(),
                    usage: Some(TokenUsage {
                        input: Some(120),
                        output: Some(45),
                        ..Default::default()
                    }),
                    usage_kind: UsageCompleteness::Partial,
                    cost: None,
                    message: NativeMessage::new(
                        MessageRole::Assistant,
                        Some(AttemptOrigin {
                            protocol: Protocol::ChatCompletions,
                            ..origin()
                        }),
                        vec![MessagePart {
                            semantic: MessageSemantic::ToolCall {
                                call: UnboundToolCall {
                                    provider_call_id: Some("call-0".into()),
                                    name: "observe__workspace".into(),
                                    arguments: json!({"path": "/tmp/bench-workspace"}),
                                },
                            },
                            replay_state: Some(OpaqueProviderState::new("opaque").expect("opaque")),
                        }],
                    ),
                };
                store
                    .register_calls(&lock, call_reply, &[iid(inv_seq)], now)
                    .expect("register calls");
                inv_seq += 1;
            } else {
                let reply = CompleteReply {
                    key: attempt_key,
                    origin: origin(),
                    finish_reason: FinishReason::stop(),
                    usage: Some(TokenUsage {
                        input: Some(100 + t_idx as u64),
                        output: Some(50 + t_idx as u64),
                        ..Default::default()
                    }),
                    usage_kind: UsageCompleteness::Partial,
                    cost: None,
                    message: NativeMessage::new(
                        MessageRole::Assistant,
                        Some(AttemptOrigin {
                            protocol: Protocol::ChatCompletions,
                            ..origin()
                        }),
                        vec![
                            MessagePart::semantic_only(MessageSemantic::Reasoning {
                                text: "thinking ".repeat(16),
                            }),
                            MessagePart::semantic_only(MessageSemantic::Text {
                                text: format!("reply {s_idx}-{t_idx}: {}", "answer ".repeat(24)),
                            }),
                        ],
                    ),
                };
                store
                    .close_step(&lock, CloseStep::Finish(Box::new(reply)), now)
                    .expect("close step");
            }
        }
        drop(lock);
    }
    drop(store);
    (sid(0), total_nodes)
}

fn bench<F: FnMut()>(mut f: F) -> Duration {
    // Warmup
    f();
    let started = Instant::now();
    for _ in 0..ITERATIONS {
        f();
    }
    started.elapsed() / ITERATIONS as u32
}

fn run_suite(label: &str, session_count: usize, turns_per_session: usize, list_limit: usize) {
    let dir = tempfile::tempdir().expect("create tempdir");
    let layout = StateLayout::in_state_root(dir.path());
    let (target_session, total_nodes) = build_fixture(&layout, session_count, turns_per_session);
    let nodes_per_session = 1 + turns_per_session * 2;
    let listed = session_count.min(list_limit);

    let strict_open_avg = bench(|| {
        let store = SessionStore::open(&layout).expect("strict open");
        std::hint::black_box(&store);
    });
    let fast_open_avg = bench(|| {
        let store = SessionStore::open_fast(&layout).expect("fast open");
        std::hint::black_box(&store);
    });

    let store = SessionStore::open_fast(&layout).expect("open store for read benchmarks");
    let list_avg = bench(|| {
        let read = store.begin_read().expect("begin read");
        let page = read.list(None, list_limit).expect("list");
        assert_eq!(page.items.len(), listed);
        std::hint::black_box(page);
    });
    let usage_avg = bench(|| {
        let read = store.begin_read().expect("begin read");
        let usage = read.usage(target_session).expect("usage");
        assert_eq!(usage.session_total.attempts, turns_per_session as u64);
        std::hint::black_box(usage);
    });
    let log_avg = bench(|| {
        let read = store.begin_read().expect("begin read");
        let log = read.log(target_session).expect("log");
        assert_eq!(log.nodes.len(), nodes_per_session);
        std::hint::black_box(log);
    });

    let active_path_nodes = {
        let read = store.begin_read().expect("begin read");
        let usage = read.usage(target_session).expect("usage");
        usage.turns.len() * 2
    };

    println!(
        "[{label}] {session_count} sessions, {total_nodes} total nodes ({nodes_per_session} nodes/session), {ITERATIONS} iterations"
    );
    println!(
        "  SessionStore::open (strict) : {:>8.2?}  (reads: all {total_nodes} nodes + {session_count} sessions + all tables)",
        strict_open_avg
    );
    println!(
        "  SessionStore::open_fast     : {:>8.2?}  (reads: 2 META keys + 9 table handles, 0 row scans)",
        fast_open_avg
    );
    println!(
        "  SessionRead::list(limit={list_limit:2}) : {:>8.2?}  (node reads: {listed} tip lookups vs baseline {} full-range scans)",
        list_avg,
        listed * nodes_per_session
    );
    println!(
        "  SessionRead::usage          : {:>8.2?}  (node reads: {} single-pass vs baseline {} double-read active path)",
        usage_avg,
        nodes_per_session - 1,
        (nodes_per_session - 1) + active_path_nodes
    );
    println!(
        "  SessionRead::log            : {:>8.2?}  (node reads: {nodes_per_session} + 0 projected_node vs baseline {nodes_per_session} + {turns_per_session} projected_node)",
        log_avg
    );
}

fn main() {
    run_suite(
        "small",
        SMALL_SESSIONS,
        SMALL_TURNS_PER_SESSION,
        SMALL_SESSIONS,
    );
    run_suite(
        "large",
        LARGE_SESSIONS,
        LARGE_TURNS_PER_SESSION,
        LIST_PAGE_LIMIT,
    );
}
