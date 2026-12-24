// Copyright 2026 Ast Rin
// SPDX-License-Identifier: Apache-2.0

//! Dock 的 statusline：分割线上一行写运行状态，分割线写栈顶模块的标签与提示、本轮用量、
//! 全局提示与会话信息。标签与模块提示由模块给出，其余内容由 statusline 从 app 读取。

use super::*;

const USAGE: usize = 0;
const AGENT: usize = 1;
const MODEL: usize = 2;
const EFFORT: usize = 3;
const CONTEXT: usize = 4;
const SESSION: usize = 5;

/// 等宽字段的省略先后：上下文、本轮用量、档位、模型、session、agent。
const TIE_ORDER: [usize; 6] = [CONTEXT, USAGE, EFFORT, MODEL, SESSION, AGENT];

const CTRL_C_HINT: &str = "再按 Ctrl+C 退出";

/// 栈顶模块交给 statusline 的标签与模块提示。
pub(super) struct ModuleTitle {
    pub(super) label: Span<'static>,
    pub(super) hints: Vec<Span<'static>>,
}

pub(super) struct Statusline<'a> {
    app: &'a App,
    /// 焦点在对话记录时光标处的操作提示。
    browse: Option<&'a str>,
}

impl<'a> Statusline<'a> {
    /// 运行状态行与分割线各占一行。
    pub(super) const ROWS: u16 = 2;

    pub(super) fn new(app: &'a App, browse: Option<&'a str>) -> Self {
        Self { app, browse }
    }

    /// 运行状态与分割线各画在 Dock 分给它们的一行；区域为空时不画。
    pub(super) fn render(
        &self,
        frame: &mut Frame,
        status: Rect,
        divider: Rect,
        title: ModuleTitle,
    ) {
        if !status.is_empty()
            && let Some(line) = self.status(usize::from(status.width))
        {
            frame.render_widget(Paragraph::new(line), status);
        }
        if !divider.is_empty() {
            let line = self.divider(title, usize::from(divider.width));
            frame.render_widget(Paragraph::new(line), divider);
        }
    }

    /// 分割线上一行的运行状态，空闲时为空。放不下时先省略指示符与秒数，再截断状态文字。
    fn status(&self, width: usize) -> Option<Line<'static>> {
        let activity = self.app.activity();
        let label = match activity {
            Activity::Ready => return None,
            Activity::Waiting => "等待中",
            Activity::Thinking => "思考中",
            Activity::Generating => "生成中",
            Activity::Calling => "调用中",
            Activity::Retrying => "重试中",
            Activity::Cancelling => "取消中",
            Activity::Offline => "已离线",
        };
        let role = match activity {
            Activity::Cancelling => Role::ToolErr,
            Activity::Offline => Role::DimMeta,
            _ => Role::User,
        };
        let text = match (activity, self.app.elapsed_secs) {
            (Activity::Offline, _) => label.to_owned(),
            (_, None) => format!("{} {label}", spinner(self.app)),
            (_, Some(secs)) => format!("{} {label} {secs}s", spinner(self.app)),
        };
        let text = if display_width(&text) <= width {
            text
        } else {
            truncate_display(label, width)
        };
        Some(Line::from(Span::styled(text, role_style(role).bold())))
    }

    /// 分割线。放不下时先按显示宽度从宽到窄整项省略会话信息，其余取舍见 [`TitleLine::line`]。
    fn divider(&self, title: ModuleTitle, width: usize) -> Line<'static> {
        let mut hints = title.hints;
        hints.extend(self.hints());
        let mut fields = self.fields();
        let parts = |fields: &[Option<Span<'static>>; 6]| TitleLine {
            label: title.label.clone(),
            lead: fields[USAGE]
                .as_ref()
                .map(|usage| Span::styled(format!(" {} ", usage.content), info_style())),
            hints: hints.clone(),
            tail: info_segment(&fields[USAGE + 1..]),
        };
        while parts(&fields).width() > width && drop_widest(&mut fields) {}
        parts(&fields).line(width)
    }

    /// 本轮用量、agent、模型、推理档位、上下文与 session。
    fn fields(&self) -> [Option<Span<'static>>; 6] {
        let app = self.app;
        let head = app.current_head();
        [
            app.turn_usage.as_ref().and_then(format_turn).map(Span::raw),
            (!head.agent.is_empty()).then(|| Span::raw(head.agent.clone()).bold()),
            head.model
                .as_ref()
                .map(|model| Span::raw(model.to_string()).bold()),
            head.effort.map(|effort| Span::raw(effort.to_string())),
            app.context_tokens
                .map(|tokens| Span::raw(format_context(tokens))),
            Some(Span::raw(session_field(app.session_id))),
        ]
    }

    /// 排在模块提示之后的翻看提示与退出提示。
    fn hints(&self) -> Vec<Span<'static>> {
        let app = self.app;
        let mut hints = Vec::new();
        // 翻看提示、复制回执与浏览光标处的操作提示合为一个字段。
        let mut browse = Vec::new();
        let below = app.viewport.hidden_below();
        if !app.viewport.following() && below > 0 {
            browse.push(format!("↓ {below} 行"));
        }
        let copied = app
            .copy_notice
            .and_then(|(label, then)| (then.elapsed() <= CTRL_C_WINDOW).then_some(label));
        if let Some(text) = copied.or(self.browse) {
            browse.push(text.to_owned());
        }
        if !browse.is_empty() {
            hints.push(Span::raw(browse.join(" · ")));
        }
        if app
            .last_ctrl_c
            .is_some_and(|then| then.elapsed() <= CTRL_C_WINDOW)
        {
            hints.push(Span::raw(CTRL_C_HINT).bold());
        }
        hints
    }
}

/// 会话信息以 ` · ` 连接成一个填色片段，两端各留一格内边距；没有字段时为空。
fn info_segment(fields: &[Option<Span<'static>>]) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    for field in fields.iter().flatten() {
        let gap = if spans.is_empty() { " " } else { " · " };
        spans.push(Span::styled(gap, info_style()));
        spans.push(field.clone().patch_style(info_style()));
    }
    if !spans.is_empty() {
        spans.push(Span::styled(" ", info_style()));
    }
    spans
}

/// 省略显示宽度最大的字段；已无字段时返回 false。
fn drop_widest(fields: &mut [Option<Span<'static>>; 6]) -> bool {
    let widest = TIE_ORDER
        .iter()
        .rev()
        .filter_map(|&index| fields[index].as_ref().map(|span| (index, span.width())))
        .max_by_key(|&(_, width)| width);
    widest.map(|(index, _)| fields[index] = None).is_some()
}

/// SessionId 只显示前 8 个字符，从启动起就显示。
fn session_field(id: lattice_local::SessionId) -> String {
    id.to_string().chars().take(8).collect()
}

fn format_context(tokens: u64) -> String {
    format!("上下文 {}", format_tokens(tokens))
}

fn format_tokens(tokens: u64) -> String {
    if tokens < 1000 {
        tokens.to_string()
    } else {
        format!("{:.1}k", tokens as f64 / 1000.0)
    }
}

fn format_turn(usage: &lattice_local::UsageSummary) -> Option<String> {
    let mut parts = Vec::new();
    if usage.attempts > 0 {
        for (prefix, metric) in [("↑", &usage.input), ("↓", &usage.output)] {
            if !metric.overflowed
                && let Some(tokens) = metric.known
            {
                parts.push(format!("{prefix}{}", format_tokens(tokens)));
            }
        }
        if usage.input.complete
            && usage.cache_read.complete
            && let (Some(input), Some(cached)) = (usage.input.known, usage.cache_read.known)
            && input > 0
        {
            parts.push(format!(
                "缓存 {:.0}%",
                (cached as f64 / input as f64 * 100.0).round()
            ));
        }
    }
    let cost = &usage.cost;
    if !cost.overflowed {
        parts.push(match cost.known {
            Some(amount) => {
                let prefix = if amount.exact { "" } else { "≈" };
                if amount.usd > 0.0 && amount.usd < 0.01 {
                    format!("{prefix}<$0.01")
                } else {
                    format!("{prefix}${:.2}", amount.usd)
                }
            }
            None => "$?".into(),
        });
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lattice_local::{CostEstimate, UsageCompleteness, UsageCompleteness::*};
    use serde_json::{Value, json};

    fn summary(
        attempts: impl IntoIterator<Item = (Value, UsageCompleteness, Option<(f64, bool)>)>,
    ) -> lattice_local::UsageSummary {
        lattice_local::UsageSummary::from_attempts(attempts.into_iter().map(
            |(usage, kind, cost)| {
                (
                    serde_json::from_value(usage).unwrap(),
                    kind,
                    cost.map(|(usd, exact)| CostEstimate { usd, exact }),
                )
            },
        ))
    }

    #[test]
    fn turn_fields_show_known_counts_with_independent_completeness() {
        let partial = summary([
            (
                json!({"input":1000,"output":100,"cache_read":200}),
                Complete,
                Some((0.024, true)),
            ),
            (json!({"output":20,"cache_read":0}), Partial, None),
        ]);
        assert_eq!(format_turn(&partial).as_deref(), Some("↑1.0k ↓120 ≈$0.02"));
        let missing_reasoning = summary([(
            json!({"input":12300,"output":1200,"cache_read":9840}),
            Complete,
            Some((0.04, true)),
        )]);
        assert_eq!(
            format_turn(&missing_reasoning).as_deref(),
            Some("↑12.3k ↓1.2k 缓存 80% $0.04")
        );
    }

    fn test_head(
        agent: &str,
        model: Option<&str>,
        effort: Option<lattice_local::Effort>,
    ) -> lattice_local::LocalUpdate {
        lattice_local::LocalUpdate::Head(lattice_local::SessionHead {
            session_id: lattice_local::SessionId::parse("11111111111141118111111111111111")
                .unwrap(),
            position: lattice_local::NodeId(0),
            agent: agent.into(),
            model: model.map(|m| lattice_local::ModelId::parse(m).unwrap()),
            provider: Some(lattice_local::ProviderId::parse("ppp").unwrap()),
            effort,
            node_names: vec![],
            settings_version: serde_json::from_value(json!("11".repeat(32))).unwrap(),
            turn_id: None,
            owner: false,
            diagnostic: None,
            path_replaced: false,
            has_older: None,
        })
    }

    fn divider(app: &App, hints: &[Span<'static>], width: usize) -> Line<'static> {
        let title = ModuleTitle {
            label: title_label("PROMPT", Role::User),
            hints: hints.to_vec(),
        };
        Statusline::new(app, None).divider(title, width)
    }

    fn line(app: &App, hints: &[Span<'static>], width: usize) -> String {
        divider(app, hints, width).to_string()
    }

    #[test]
    fn effort_is_hidden_when_absent_and_omitted_before_equal_width_model() {
        let mut app = super::super::tests::test_app();
        app.apply_view(test_head(
            "a",
            Some("mmm"),
            Some(lattice_local::Effort::Low),
        ));
        let wide = line(&app, &[], 200);
        assert!(wide.contains(" a · mmm · low · 11111111 ──"), "{wide}");
        assert!(!wide.contains("ppp"), "statusline 不显示提供商：{wide}");
        // 先省略最宽的 session，再在等宽的档位与模型中先省略档位。
        let narrow = line(&app, &[], 27);
        assert!(narrow.ends_with(" a · mmm ──"), "{narrow}");
        app.apply_view(test_head("a", Some("mmm"), None));
        assert!(!line(&app, &[], 200).contains("low"));
    }

    #[test]
    fn unreported_cache_read_hides_ratio_even_when_attempts_are_complete() {
        let usage = summary([
            (json!({"input":100,"cache_read":50}), Complete, None),
            (json!({"input":100}), Complete, None),
        ]);
        assert_eq!(usage.kind, Complete);
        assert_eq!(usage.cache_read.known, Some(50));
        assert!(usage.input.complete);
        assert!(!usage.cache_read.complete);
        assert_eq!(format_turn(&usage).as_deref(), Some("↑200 $?"));
    }

    #[test]
    fn unreported_cache_write_keeps_ratio_when_only_that_metric_is_partial() {
        let usage = summary([(json!({"input":100,"cache_read":50}), Partial, None)]);
        assert_eq!(usage.kind, Partial);
        assert_eq!(usage.cache_write.known, None);
        assert!(usage.input.complete);
        assert!(usage.cache_read.complete);
        assert!(!usage.cache_write.complete);
        assert_eq!(format_turn(&usage).as_deref(), Some("↑100 缓存 50% $?"));
    }

    #[test]
    fn empty_unknown_zero_and_cents_remain_distinct() {
        for (attempts, expected) in [
            (vec![], Some("$0.00")),
            (vec![(Value::Null, Partial, None)], Some("$?")),
            (
                vec![(
                    json!({"input":0,"output":0,"cache_read":0}),
                    Complete,
                    Some((0.0, true)),
                )],
                Some("↑0 ↓0 $0.00"),
            ),
            (
                vec![(json!({"cache_write":1}), Complete, Some((0.000001, true)))],
                Some("<$0.01"),
            ),
            (
                vec![(json!({"cache_write":1}), Complete, Some((0.000001, false)))],
                Some("≈<$0.01"),
            ),
            (
                vec![
                    (json!({"cache_write":0}), Complete, Some((0.0, true))),
                    (Value::Null, Partial, None),
                ],
                Some("≈$0.00"),
            ),
            (
                vec![
                    (json!({"cache_write":1}), Complete, Some((0.004, true))),
                    (json!({"cache_write":1}), Complete, Some((0.004, true))),
                ],
                Some("<$0.01"),
            ),
            (
                vec![
                    (json!({"cache_write":1}), Complete, Some((0.004, true))),
                    (json!({"cache_write":1}), Complete, Some((0.004, false))),
                ],
                Some("≈<$0.01"),
            ),
            (
                vec![
                    (json!({"cache_write":1}), Complete, Some((0.006, true))),
                    (json!({"cache_write":1}), Complete, Some((0.006, true))),
                ],
                Some("$0.01"),
            ),
            (
                vec![(json!({"cache_write":1}), Complete, Some((0.01, false)))],
                Some("≈$0.01"),
            ),
        ] {
            assert_eq!(
                format_turn(&summary(attempts.clone())).as_deref(),
                expected,
                "{attempts:?}"
            );
        }
        assert_eq!(format_tokens(999), "999");
        assert_eq!(format_tokens(1000), "1.0k");
        assert_eq!(format_tokens(1250), "1.2k");
    }

    #[test]
    fn cache_ratio_uses_complete_weighted_counts_without_clamping() {
        for (attempts, kind, expected) in [
            (
                vec![
                    json!({"input":100,"cache_read":100}),
                    json!({"input":900,"cache_read":0}),
                ],
                Complete,
                "↑1.0k 缓存 10% $?",
            ),
            (
                vec![json!({"input":3,"cache_read":2})],
                Complete,
                "↑3 缓存 67% $?",
            ),
            (
                vec![json!({"input":8,"cache_read":1})],
                Complete,
                "↑8 缓存 13% $?",
            ),
            (
                vec![json!({"input":1,"cache_read":2})],
                Complete,
                "↑1 缓存 200% $?",
            ),
            (vec![json!({"input":0,"cache_read":1})], Complete, "↑0 $?"),
            (
                vec![json!({"input":10,"cache_read":0})],
                Partial,
                "↑10 缓存 0% $?",
            ),
            (vec![json!({"input":10})], Complete, "↑10 $?"),
            (vec![json!({"cache_read":0})], Complete, "$?"),
            (
                vec![json!({"input":10,"cache_read":0}), json!({"input":10})],
                Partial,
                "↑20 $?",
            ),
            (
                vec![json!({"input":10,"cache_read":0}), json!({"cache_read":0})],
                Partial,
                "↑10 $?",
            ),
        ] {
            assert_eq!(
                format_turn(&summary(
                    attempts.into_iter().map(|usage| (usage, kind, None))
                ))
                .unwrap_or_default(),
                expected
            );
        }
    }

    #[test]
    fn overflow_hides_the_affected_fields() {
        let overflow = summary([
            (
                json!({"input":u64::MAX,"output":1,"cache_read":1}),
                Complete,
                Some((f64::MAX, true)),
            ),
            (
                json!({"input":1,"output":1,"cache_read":1}),
                Complete,
                Some((f64::MAX, true)),
            ),
        ]);
        assert_eq!(format_turn(&overflow).as_deref(), Some("↓2"));
        let cache_overflow = summary([
            (
                json!({"input":1,"cache_read":u64::MAX}),
                Complete,
                Some((0.02, true)),
            ),
            (
                json!({"input":1,"cache_read":1}),
                Complete,
                Some((0.02, true)),
            ),
        ]);
        assert_eq!(format_turn(&cache_overflow).as_deref(), Some("↑2 $0.04"));
    }

    #[test]
    fn narrow_title_omits_whole_info_fields_before_hints() {
        let mut app = super::super::tests::test_app();
        app.apply_view(test_head(
            "中文 agent",
            Some("模型很长很长很长 e\u{301}"),
            None,
        ));
        app.context_tokens = Some(1);
        app.turn_usage = Some(summary([(
            json!({"input":12300,"output":1200,"cache_read":9840}),
            Complete,
            Some((0.04, true)),
        )]));
        let usage = "↑12.3k ↓1.2k 缓存 80% $0.04";
        let hint = "提示";
        let hints = [Span::raw(hint)];
        let wide = line(&app, &hints, 200);
        assert_eq!(display_width(&wide), 200);
        assert!(
            wide.starts_with(&format!("── PROMPT  {usage} ──")),
            "{wide}"
        );
        assert!(
            wide.ends_with(&format!(
                "─ {hint} ── 中文 agent · 模型很长很长很长 e\u{301} · 上下文 1 · 11111111 ──"
            )),
            "{wide}"
        );
        // 按宽度从宽到窄整项省略：本轮用量、模型、agent，等宽的上下文先于 session。
        let order = [usage, "模型很长", "中文 agent", "上下文 1", "11111111"];
        let mut missing = 0;
        for width in (0..=200).rev() {
            let text = line(&app, &hints, width);
            assert_eq!(display_width(&text), width, "{width}: {text}");
            if text.contains("↑12.3k") {
                assert!(text.contains(usage), "{text}");
            }
            let shown = order.map(|field| text.contains(field));
            let now = shown.iter().take_while(|shown| !**shown).count();
            assert!(shown[now..].iter().all(|shown| *shown), "{width}: {text}");
            assert!(
                now >= missing,
                "变窄后已省略的字段不应重新出现：{width}: {text}"
            );
            missing = now;
            // 会话信息全部省略之前，提示一直保留。
            if now < order.len() {
                assert!(text.contains(hint), "{width}: {text}");
            }
        }
        assert_eq!(missing, order.len());
    }

    #[test]
    fn filled_segments_touch_the_rule_and_hints_stay_plain() {
        let mut app = super::super::tests::test_app();
        app.apply_view(test_head("a", Some("mmm"), None));
        app.turn_usage = Some(summary([]));
        let line = divider(&app, &[Span::raw("提示")], 60);
        assert_eq!(
            line.to_string(),
            format!(
                "── PROMPT  $0.00 {} 提示 ── a · mmm · 11111111 ──",
                "─".repeat(13)
            )
        );
        let filled = |span: &Span| span.style.bg.is_some();
        let spans = &line.spans;
        assert_eq!(spans[0].content, "──");
        assert!(
            filled(&spans[1]) && filled(&spans[2]),
            "标签与本轮用量紧贴横线"
        );
        assert_eq!(spans[2].content, " $0.00 ");
        let hint = spans
            .iter()
            .position(|span| span.content == "提示")
            .unwrap();
        assert!(!filled(&spans[hint]));
        let info: String = spans[hint + 2..spans.len() - 1]
            .iter()
            .inspect(|span| assert!(filled(span), "{span:?}"))
            .map(|span| span.content.as_ref())
            .collect();
        assert_eq!(info, " a · mmm · 11111111 ");
        assert_eq!(spans.last().unwrap().content, "──");
    }

    #[test]
    fn status_line_fits_narrow_widths_and_offline_stops_the_clock() {
        let mut app = super::super::tests::test_app();
        assert!(
            Statusline::new(&app, None).status(80).is_none(),
            "空闲时不显示运行状态"
        );
        app.phase = crate::app::TurnPhase::Cancelling;
        app.elapsed_secs = Some(12);
        let cancelling = Statusline::new(&app, None).status(60).unwrap();
        assert_eq!(cancelling.to_string(), "⠋ 取消中 12s");
        assert_eq!(
            cancelling.spans[0].style.fg,
            Some(crate::theme::palette().tool_err)
        );
        assert_eq!(
            Statusline::new(&app, None).status(10).unwrap().to_string(),
            "取消中"
        );
        for width in 0..=20 {
            assert!(Statusline::new(&app, None).status(width).unwrap().width() <= width);
        }
        app.connected = false;
        assert_eq!(
            Statusline::new(&app, None).status(60).unwrap().to_string(),
            "已离线"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn ctrl_c_hint_expires_and_follows_module_hints() {
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            let mut app = super::super::tests::test_app();
            app.last_ctrl_c = Some(tokio::time::Instant::now());
            app.input.set_text("/");
            app.completion.sync(&app.input);
            let shown = super::super::dock_title_text(&app, 200);
            assert!(
                shown.contains(" Tab 补全 · Esc 收起 · 再按 Ctrl+C 退出 ── unused · 11111111 ──"),
                "{shown}"
            );
            tokio::time::advance(CTRL_C_WINDOW).await;
            assert!(super::super::dock_title_text(&app, 200).contains("再按 Ctrl+C 退出"));
            tokio::time::advance(std::time::Duration::from_millis(1)).await;
            let expired = super::super::dock_title_text(&app, 200);
            assert!(!expired.contains("再按 Ctrl+C 退出"), "{expired}");
        })
        .await
        .expect("退出提示的计时测试超过总上限");
    }
}
