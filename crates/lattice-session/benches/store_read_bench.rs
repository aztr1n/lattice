// Copyright 2026 Ast Rin
// SPDX-License-Identifier: Apache-2.0

//! 会话读路径（`SessionRead::list`、`SessionRead::usage`、`SessionRead::log`）的可复现基准测试，
//! 在包含数百个节点的多会话夹具上测量读取耗时。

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
const SMALL_TURNS_PER_SESSION: usize = 5; // 5 * 11 = 55 个节点
const LARGE_SESSIONS: usize = 20;
const LARGE_TURNS_PER_SESSION: usize = 15; // 20 * 31 = 620 个节点
const LIST_PAGE_LIMIT: usize = 10;
const ITERATIONS: usize = 20;

fn sid(n: usize) -> SessionId {
    SessionId::parse(&format!("{:032x}", n + 1)).expect("解析基准 SessionId 失败")
}

fn tid(n: u64) -> TurnId {
    TurnId::parse(&format!("00000000-0000-4000-8000-{n:012x}")).expect("解析基准 TurnId 失败")
}

fn iid(n: u64) -> InvocationId {
    InvocationId::parse(&format!("00000000-0000-4000-8000-{n:012x}"))
        .expect("解析基准 InvocationId 失败")
}

fn origin() -> AttemptOrigin {
    AttemptOrigin {
        protocol: AttemptProtocol::ChatCompletions,
        provider_id: ProviderId::parse("openai").expect("解析基准 ProviderId 失败"),
    }
}

fn build_fixture(
    layout: &StateLayout,
    session_count: usize,
    turns_per_session: usize,
) -> (SessionId, usize) {
    let store = SessionStore::create(layout).expect("创建基准夹具会话库失败");
    let now = Utc::now();
    let project_path =
        ProjectPath::from_bytes("/tmp/bench-workspace").expect("构造基准 ProjectPath 失败");
    let channel = Channel::parse("ipc").expect("解析基准 Channel 失败");
    let config = FrozenTurnConfig {
        agent_name: AgentName::parse("bench-agent").expect("解析基准 AgentName 失败"),
        model: ModelId::parse("bench-model").expect("解析基准 ModelId 失败"),
        provider: ProviderId::parse("openai").expect("解析基准 ProviderId 失败"),
        effort: None,
        system_prompt: None,
        catalog: ToolCatalogSnapshot::new(vec![ToolCatalogEntry {
            name: "observe__workspace".into(),
            tool_identity: "lancet-node:observe@v1".into(),
            description: "observe workspace".into(),
            input_schema: json!({"type": "object"}),
        }])
        .expect("构造 ToolCatalogSnapshot 失败"),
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
    let settings_version = settings.version().expect("计算 SessionSettings 版本失败");

    let mut turn_seq = 1u64;
    let mut inv_seq = 1u64;
    let mut total_nodes = 0usize;

    for s_idx in 0..session_count {
        let session_id = sid(s_idx);
        let lock = store.try_lock_session(session_id).expect("获取会话锁失败");
        store
            .create_session(&lock, project_path.clone(), settings.clone(), now)
            .expect("创建会话失败");
        total_nodes += 1; // 根节点

        for t_idx in 0..turns_per_session {
            // 在首个会话中段引入一次分叉，以覆盖分支场景的 usage/log 读取。
            if s_idx == 0 && turns_per_session >= 6 && t_idx == turns_per_session / 2 {
                store
                    .rewind(&lock, NodeId(6), &project_path, now)
                    .expect("回退会话失败");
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
                            TurnInput::text(text).expect("构造 TurnInput 失败"),
                        )],
                        settings_version,
                        config: config.clone(),
                        accepted_at: now,
                        timezone: InputTimeZone::utc_fallback(),
                        expected_position: None,
                    },
                )
                .expect("受理轮次失败");
            total_nodes += 2; // Input + Step 0

            let attempt_key = ModelAttemptKey {
                turn_id,
                model_step_ordinal: 0,
                attempt_ordinal: 0,
            };
            store
                .start_request(&lock, attempt_key, origin(), now)
                .expect("开始模型请求失败");

            // 保留首个会话的最后一轮处于执行中，以覆盖 Executing 状态的 log 投影。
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
                            replay_state: Some(
                                OpaqueProviderState::new("opaque")
                                    .expect("构造 OpaqueProviderState 失败"),
                            ),
                        }],
                    ),
                };
                store
                    .register_calls(&lock, call_reply, &[iid(inv_seq)], now)
                    .expect("登记工具调用失败");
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
                    .expect("关闭 Step 失败");
            }
        }
        drop(lock);
    }
    drop(store);
    (sid(0), total_nodes)
}

fn bench<F: FnMut()>(mut f: F) -> Duration {
    // 预热
    f();
    let started = Instant::now();
    for _ in 0..ITERATIONS {
        f();
    }
    started.elapsed() / ITERATIONS as u32
}

fn run_suite(label: &str, session_count: usize, turns_per_session: usize, list_limit: usize) {
    let dir = tempfile::tempdir().expect("创建临时目录失败");
    let layout = StateLayout::in_state_root(dir.path());
    let (target_session, total_nodes) = build_fixture(&layout, session_count, turns_per_session);
    let nodes_per_session = 1 + turns_per_session * 2;
    let listed = session_count.min(list_limit);

    let store = SessionStore::open(&layout).expect("打开基准会话库失败");
    let list_avg = bench(|| {
        let read = store.begin_read().expect("开启只读事务失败");
        let page = read
            .list(None, list_limit)
            .expect("执行 SessionRead::list 失败");
        assert_eq!(page.items.len(), listed);
        std::hint::black_box(page);
    });
    let usage_avg = bench(|| {
        let read = store.begin_read().expect("开启只读事务失败");
        let usage = read
            .usage(target_session)
            .expect("执行 SessionRead::usage 失败");
        assert_eq!(usage.session_total.attempts, turns_per_session as u64);
        std::hint::black_box(usage);
    });
    let log_avg = bench(|| {
        let read = store.begin_read().expect("开启只读事务失败");
        let log = read
            .log(target_session)
            .expect("执行 SessionRead::log 失败");
        assert_eq!(log.nodes.len(), nodes_per_session);
        std::hint::black_box(log);
    });

    let active_path_nodes = {
        let read = store.begin_read().expect("开启只读事务失败");
        let usage = read
            .usage(target_session)
            .expect("执行 SessionRead::usage 失败");
        usage.turns.len() * 2
    };

    println!(
        "[{label}] {session_count} 个会话，共 {total_nodes} 个节点（每会话 {nodes_per_session} 个节点），迭代 {ITERATIONS} 次"
    );
    println!(
        "  SessionRead::list(limit={list_limit:2}) : {:>8.2?}  （节点读取：{listed} 次末节点查找，基线为 {} 次全范围扫描）",
        list_avg,
        listed * nodes_per_session
    );
    println!(
        "  SessionRead::usage          : {:>8.2?}  （节点读取：{} 次单遍扫描，基线为 {} 次含活跃路径二次读取）",
        usage_avg,
        nodes_per_session - 1,
        (nodes_per_session - 1) + active_path_nodes
    );
    println!(
        "  SessionRead::log            : {:>8.2?}  （节点读取：{nodes_per_session} 次扫描 + 0 次 projected_node，基线为 {nodes_per_session} 次扫描 + {turns_per_session} 次 projected_node）",
        log_avg
    );
}

fn main() {
    run_suite(
        "小规模",
        SMALL_SESSIONS,
        SMALL_TURNS_PER_SESSION,
        SMALL_SESSIONS,
    );
    run_suite(
        "较大规模",
        LARGE_SESSIONS,
        LARGE_TURNS_PER_SESSION,
        LIST_PAGE_LIMIT,
    );
}
