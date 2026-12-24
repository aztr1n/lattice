// Copyright 2026 Ast Rin
// SPDX-License-Identifier: Apache-2.0

use ratatui::Frame;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::app::{Activity, App, Block, Status, ToolState};
use crate::input::{CTRL_C_WINDOW, InputBuffer};
use crate::markdown::RenderCache;
use crate::wrapping;
use lattice_local::{NoticeLevel, PublicTurnOutcome};

pub(crate) mod browse;
pub(crate) use browse::Focus;
mod comments;
pub(crate) use comments::CommentNavigation;
mod dock;
mod session_info;
pub(crate) use dock::{Dock, DockIntent, DockState, ModelQuery, Panel, PanelChoice};
use session_info::SessionInfo;

/// 绘制路径上的 Dock 标题线文字，翻看提示与绘制时一致。
#[cfg(test)]
pub(crate) fn dock_title_text(app: &App, width: u16) -> String {
    let hint = matches!(app.focus, Focus::Transcript(_))
        .then(|| browse_hint(app, &render_transcript(app, app.term_width.max(1))))
        .flatten();
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, 20)).expect("测试终端");
    terminal
        .draw(|frame| {
            Dock::new(app).render(frame, frame.area(), hint);
        })
        .expect("绘制 Dock");
    // 20 行的 Dock 先留一行空行，第二行是标题线。
    row_text(terminal.backend().buffer(), 1)
}

/// 缓冲区第 `y` 行的文字，宽字符只取一次。
#[cfg(test)]
fn row_text(buffer: &ratatui::buffer::Buffer, y: u16) -> String {
    let mut out = String::new();
    let mut x = 0u16;
    while x < buffer.area.width {
        let symbol = buffer[(x, y)].symbol();
        out.push_str(symbol);
        x = x.saturating_add(u16::try_from(symbol.width().max(1)).unwrap_or(1));
    }
    out
}

const CTRL_C_HINT: &str = "再按 Ctrl+C 退出";
const SPINNER_FRAMES: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const LIVE_REASONING_PREVIEW_LINES: usize = 3;
const MAX_EXPANDED_REASONING_LINES: usize = 400;

fn spinner(app: &App) -> &'static str {
    SPINNER_FRAMES[app.spinner_frame % SPINNER_FRAMES.len()]
}

pub(crate) struct Viewport {
    /// First visible transcript row.
    scroll: usize,
    /// While true, `scroll` is pinned to the bottom on every content change.
    follow: bool,
    /// 最近一次已知的对话记录行数与视口高度；翻看提示据此算下方行数，
    /// 不再为一个提示重渲染整段对话记录。
    rows: usize,
    height: usize,
}

impl Viewport {
    pub(crate) fn new() -> Self {
        Self {
            scroll: 0,
            follow: true,
            rows: 0,
            height: 0,
        }
    }

    /// Content changed to `content_rows`; viewport height is `height`.
    pub(crate) fn on_content_changed(&mut self, content_rows: usize, height: usize) {
        if (self.rows, self.height) == (content_rows, height) {
            return;
        }
        let shrank = content_rows < self.rows || height != self.height;
        (self.rows, self.height) = (content_rows, height);
        let max = content_rows.saturating_sub(height);
        if self.follow {
            self.scroll = max;
        } else if shrank {
            self.scroll = self.scroll.min(max);
        }
    }

    /// 浏览时 Dock 占位/释放不等于用户滚动：视图不动，允许底部暂留空行。
    pub(crate) fn on_dock_changed(&mut self, content_rows: usize, height: usize) {
        (self.rows, self.height) = (content_rows, height);
    }

    pub(crate) fn page_up(&mut self, height: usize) {
        self.height = height;
        self.follow = false;
        self.scroll = self.scroll.saturating_sub(height.saturating_sub(1));
    }

    #[rustfmt::skip]
    pub(crate) fn page_down(&mut self, content_rows: usize, height: usize) {
        (self.rows, self.height) = (content_rows, height);
        if self.follow { return; }
        let max = content_rows.saturating_sub(height);
        self.scroll = self.scroll.saturating_add(height.saturating_sub(1)).min(max);
        if self.scroll >= max { self.follow = true; }
    }

    pub(crate) fn half_page_up(&mut self, height: usize) {
        self.height = height;
        self.follow = false;
        let step = (height / 2).max(1);
        self.scroll = self.scroll.saturating_sub(step);
    }

    pub(crate) fn half_page_down(&mut self, content_rows: usize, height: usize) {
        (self.rows, self.height) = (content_rows, height);
        if self.follow {
            return;
        }
        let max = content_rows.saturating_sub(height);
        let step = (height / 2).max(1);
        self.scroll = self.scroll.saturating_add(step).min(max);
        if self.scroll >= max {
            self.follow = true;
        }
    }

    #[allow(clippy::wrong_self_convention)]
    pub(crate) fn to_top(&mut self, content_rows: usize, height: usize) {
        (self.rows, self.height) = (content_rows, height);
        self.follow = false;
        self.scroll = 0;
    }

    #[allow(clippy::wrong_self_convention)]
    pub(crate) fn to_bottom(&mut self, content_rows: usize, height: usize) {
        (self.rows, self.height) = (content_rows, height);
        self.follow = true;
        self.scroll = content_rows.saturating_sub(height);
    }

    pub(crate) fn scroll(&self) -> usize {
        self.scroll
    }

    pub(crate) fn following(&self) -> bool {
        self.follow
    }

    /// 视图下方尚未显示的对话记录行数。
    pub(crate) fn hidden_below(&self) -> usize {
        self.rows
            .saturating_sub(self.scroll.saturating_add(self.height))
    }
}

/// 合同中的六种界面前景角色；语法高亮另有配色。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    User,
    Assistant,
    ToolOk,
    ToolErr,
    Warn,
    DimMeta,
}

/// 前景角色按启动时选定的配色取值；正文（Assistant）用终端默认前景色。
fn role_color(role: Role) -> Color {
    let palette = crate::theme::palette();
    match role {
        Role::User => palette.user,
        Role::Assistant => Color::Reset,
        Role::ToolOk => palette.tool_ok,
        Role::ToolErr => palette.tool_err,
        Role::Warn => palette.warn,
        Role::DimMeta => palette.dim,
    }
}

pub(crate) fn role_style(role: Role) -> Style {
    Style::default().fg(role_color(role))
}

/// 填色标签：评论卡片的 COMMENT 与输入区标题。
fn tag_style() -> Style {
    let palette = crate::theme::palette();
    Style::default()
        .fg(palette.tag_fg)
        .bg(palette.tag_bg)
        .bold()
}

/// 标题线标签：两端各留一格内边距，铺所属角色的底色。用户输入用标签底色，
/// 警告与错误用各自的角色色，其余用信息底色。
fn title_label(text: &str, role: Role) -> Span<'static> {
    let palette = crate::theme::palette();
    let style = match role {
        Role::User => tag_style(),
        Role::Warn => Style::default()
            .fg(palette.alert_fg)
            .bg(palette.warn)
            .bold(),
        Role::ToolErr => Style::default()
            .fg(palette.alert_fg)
            .bg(palette.tool_err)
            .bold(),
        _ => info_style().bold(),
    };
    Span::styled(format!(" {text} "), style)
}

/// Dock 标题线上常驻的本轮用量与会话信息。
fn info_style() -> Style {
    let palette = crate::theme::palette();
    Style::default().fg(palette.info_fg).bg(palette.info_bg)
}

/// Status symbols.
#[rustfmt::skip]
pub(crate) fn symbol(state: SymbolKind) -> &'static str {
    match state {
        SymbolKind::Ok => "✓",
        SymbolKind::Failed | SymbolKind::Cancelled => "✗",
    }
}

#[derive(Clone, Copy)]
pub(crate) enum SymbolKind {
    Ok,
    Failed,
    Cancelled,
}

pub(crate) fn draw<B: ratatui::backend::Backend>(
    terminal: &mut ratatui::Terminal<B>,
    app: &mut App,
) -> Result<(), B::Error> {
    // Frame::set_cursor_position 会先显示光标再移动。让 ratatui 在写完差量后保持隐藏，
    // 等光标到达焦点才显示，避免终端把最后写入的位置当作动画起点。
    let mut cursor = None;
    terminal.draw(|frame| cursor = render(frame, app))?;
    if let Some(position) = cursor {
        terminal.set_cursor_position(position)?;
        terminal.show_cursor()?;
    }
    Ok(())
}

fn render(frame: &mut Frame, app: &mut App) -> Option<Position> {
    let area = frame.area();
    app.term_width = area.width;
    app.term_height = area.height;
    let transcript = app.prepare_transcript();
    let content_w = area.width;
    let dock = Dock::new(app);
    let dock_h = dock.height(content_w, transcript.lines.len());
    let transcript_h = area.height.saturating_sub(dock_h);
    // 对话记录与 Dock 共享整屏高度：内容不足时 Dock 紧跟最后一行，其下留空；
    // 填满后停在终端底部。viewport 仍按可用高度 `transcript_h` 计算。
    let remaining = transcript.lines.len().saturating_sub(app.viewport.scroll());
    let shown = transcript_h.min(u16::try_from(remaining).unwrap_or(u16::MAX));

    let dock_y = area.y.saturating_add(shown);
    let transcript_cursor = draw_transcript(
        frame,
        app,
        Rect::new(area.x, area.y, area.width, shown),
        content_w,
        &transcript,
    );
    let dock_cursor = dock.render(
        frame,
        Rect::new(area.x, dock_y, area.width, dock_h),
        browse_hint(app, &transcript),
    );
    dock_cursor.or(transcript_cursor)
}

/// 焦点在对话记录且不在编辑时，光标所在位置能做什么；写在 Dock 标题线的翻看提示里。
fn browse_hint(app: &App, transcript: &Transcript) -> Option<&'static str> {
    let Focus::Transcript(cursor) = app.focus else {
        return None;
    };
    if app.drafts.is_editing() {
        None
    } else if transcript.comment_navigation(cursor).is_some() {
        if transcript
            .code_blocks
            .get(cursor.row)
            .and_then(Option::as_ref)
            .is_some()
        {
            Some("Enter 评论 · y 复制代码")
        } else {
            Some("Enter 评论 · y 复制")
        }
    } else if app.drafts.has_draft(cursor.block.id) {
        Some("Enter 编辑 · Delete 删除")
    } else if let Some(expanded) = app.reasoning_block_state(cursor.block.id) {
        Some(if expanded {
            "Enter 折叠思考"
        } else {
            "Enter 展开思考"
        })
    } else if let Some(expanded) = app.tool_block_state(cursor.block.id) {
        Some(if expanded {
            "Enter 折叠工具"
        } else {
            "Enter 展开工具"
        })
    } else {
        Some("此处不可评论")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CopyKind {
    CodeBlock,
    Reply,
}

impl CopyKind {
    pub(crate) fn success_label(self, outcome: &crate::clipboard::CopyOutcome) -> &'static str {
        match outcome {
            crate::clipboard::CopyOutcome::Osc52(_) => "已通过 OSC 52 发送复制",
            crate::clipboard::CopyOutcome::SystemClipboard => match self {
                Self::CodeBlock => "已复制代码块",
                Self::Reply => "已复制回复",
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CopySelection {
    pub(crate) kind: CopyKind,
    pub(crate) text: String,
}

/// One source of truth for transcript rendering and viewport row counts.
pub(crate) struct Transcript {
    pub(crate) lines: Vec<Line<'static>>,
    pub(crate) owners: Vec<BlockPosition>,
    pub(crate) code_blocks: Vec<Option<std::rc::Rc<str>>>,
    pub(crate) jump_rows: Vec<usize>,
    pub(crate) editor_cursor: Option<(usize, usize)>,
    /// 编辑器折行宽度；与 `editor_cursor` 同时设置。
    editor_width: Option<u16>,
    anchors: Vec<(usize, crate::comment::Anchor, usize)>,
    ending_items: std::collections::HashMap<crate::comment::Location, usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BlockPosition {
    pub(crate) id: crate::blocks::BlockId,
    pub(crate) row: usize,
}

#[cfg(test)]
pub(crate) fn transcript_lines(app: &App, content_w: u16) -> Vec<Line<'static>> {
    render_transcript(app, content_w).lines
}

fn input_title(channel: Option<&lattice_local::Channel>) -> String {
    match channel {
        Some(ch) if ch.as_str() != "tui" => format!("PROMPT · {ch}"),
        _ => "PROMPT".to_owned(),
    }
}

fn short_sha256(bytes: &[u8; 32]) -> String {
    format!(
        "{:02x}{:02x}{:02x}{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3]
    )
}

fn format_context_edit(edit: &lattice_local::ContextEdit) -> String {
    match edit {
        lattice_local::ContextEdit::OmitNode { node } => format!("• 移出节点 @{}", node.0),
        lattice_local::ContextEdit::ReplaceInput { node, message } => {
            let mut text_bytes = 0usize;
            let mut image_count = 0usize;
            for part in &message.as_message().parts {
                match &part.semantic {
                    lattice_local::MessageSemantic::Text { text } => {
                        text_bytes = text_bytes.saturating_add(text.len());
                    }
                    lattice_local::MessageSemantic::Image { .. } => {
                        image_count = image_count.saturating_add(1);
                    }
                    lattice_local::MessageSemantic::Reasoning { .. }
                    | lattice_local::MessageSemantic::ToolCall { .. } => {}
                }
            }
            match (text_bytes > 0, image_count > 0) {
                (true, true) => {
                    format!(
                        "• 替换输入 @{}（文本 {} B，图片 {} 张）",
                        node.0, text_bytes, image_count
                    )
                }
                (true, false) => format!("• 替换输入 @{}（文本 {} B）", node.0, text_bytes),
                (false, true) => format!("• 替换输入 @{}（图片 {} 张）", node.0, image_count),
                (false, false) => format!("• 替换输入 @{}", node.0),
            }
        }
        lattice_local::ContextEdit::ReplaceStep { node, text } => {
            format!("• 替换步骤 @{}（文本 {} B）", node.0, text.as_str().len())
        }
        lattice_local::ContextEdit::OmitInvocation { invocation } => {
            format!("• 移出工具调用 {invocation}")
        }
        lattice_local::ContextEdit::ReplaceToolResult { invocation, text } => {
            format!(
                "• 替换工具结果 {invocation}（文本 {} B）",
                text.as_str().len()
            )
        }
        lattice_local::ContextEdit::StripReasoning { node } => {
            format!("• 剥离推理内容 @{}", node.0)
        }
        lattice_local::ContextEdit::ReplaceImage {
            node,
            image,
            text: None,
        } => {
            format!(
                "• 移出图片 @{}（{} · {}）",
                node.0,
                image.media_type.extension(),
                short_sha256(&image.sha256)
            )
        }
        lattice_local::ContextEdit::ReplaceImage {
            node,
            image,
            text: Some(text),
        } => {
            format!(
                "• 替换图片为文本 @{}（{} · {} → {} B）",
                node.0,
                image.media_type.extension(),
                short_sha256(&image.sha256),
                text.as_str().len()
            )
        }
    }
}

pub(crate) fn render_transcript(app: &App, content_w: u16) -> Transcript {
    let mut lines = Vec::new();
    let mut owners = Vec::new();
    let mut code_blocks = Vec::new();
    let mut jump_rows = Vec::new();
    let mut anchors = Vec::new();
    let mut ending_items = std::collections::HashMap::new();
    let mut cache = app.markdown_cache.borrow_mut();
    let mut assistant_header = false;
    let mut prev_detail_multiline = false;
    let spin = spinner(app);
    let mut agent: Option<&str> = None;
    let mut turn: Option<lattice_local::TurnId> = None;
    let mut turn_node: Option<lattice_local::NodeId> = None;
    let mut input_header: Option<(lattice_local::NodeId, &lattice_local::Channel)> = None;
    // 已经过的各轮首步节点与 agent，供被别的 USER/CONTEXT 块隔开的步骤重画标题线。
    let mut turns = std::collections::HashMap::new();
    if let Some((id, banner)) = &app.banner {
        lines.extend(guide_lines(banner, content_w, Role::DimMeta));
        owners.extend((0..lines.len()).map(|row| BlockPosition { id: *id, row }));
        code_blocks.resize(lines.len(), None);
    }
    for entry in &app.blocks.entries {
        let block = &entry.block;
        let start = lines.len();
        match block {
            Block::Input { node, channel } => {
                input_header = Some((*node, channel));
                turn = None;
                turn_node = None;
                agent = None;
            }
            Block::ContextOp { node, op } => {
                turn = None;
                turn_node = None;
                agent = None;
                assistant_header = false;
                prev_detail_multiline = false;
                let title = format!("CONTEXT · {}", op.channel());
                let title_row =
                    transcript_title(&mut lines, &title, Role::DimMeta, Some(*node), content_w);
                jump_rows.push(title_row);
                for edit in op.edits() {
                    let summary = format_context_edit(edit);
                    lines.extend(body(&summary, content_w, role_style(Role::DimMeta)));
                }
            }
            // 助手段标题线在这一轮第一个 Step 条目之前；其后的步骤沿用它。若中间隔开了别的 USER/CONTEXT 块，
            // 另起标题线，不显得挂在那个块之下。
            Block::Step {
                node,
                key,
                agent: step_agent,
            } => {
                if let Some(name) = step_agent.as_deref() {
                    turns.insert(key.turn_id, (*node, name));
                }
                if turn != Some(key.turn_id) {
                    turn = None;
                    turn_node = None;
                    if let Some(&(start_node, name)) = turns.get(&key.turn_id) {
                        turn = Some(key.turn_id);
                        turn_node = Some(start_node);
                        agent = Some(name);
                        assistant_header = false;
                        ensure_assistant_header(
                            &mut lines,
                            &mut jump_rows,
                            &mut assistant_header,
                            agent,
                            turn_node,
                            content_w,
                        );
                    }
                } else {
                    if let Some(&(start_node, name)) = turns.get(&key.turn_id) {
                        turn_node = Some(start_node);
                        agent = Some(name);
                    }
                    if key.ordinal == 0 {
                        ensure_assistant_header(
                            &mut lines,
                            &mut jump_rows,
                            &mut assistant_header,
                            agent,
                            turn_node,
                            content_w,
                        );
                    }
                }
            }
            Block::User(text) => {
                let (node, channel) = input_header
                    .take()
                    .map_or((None, None), |(n, ch)| (Some(n), Some(ch)));
                let title = input_title(channel);
                let title_row = transcript_title(&mut lines, &title, Role::User, node, content_w);
                jump_rows.push(title_row);
                code_blocks.resize(lines.len(), None);
                let rendered = cache.render(text, content_w);
                for (index, row) in rendered.iter().enumerate() {
                    if row.block_start {
                        jump_rows.push(lines.len().saturating_add(index));
                    }
                    code_blocks.push(row.code_block.clone());
                }
                lines.extend(rendered.iter().map(|row| row.line.clone()));
                assistant_header = false;
                prev_detail_multiline = false;
            }
            Block::SentComments(comments) => {
                let (node, channel) = input_header
                    .take()
                    .map_or((None, None), |(n, ch)| (Some(n), Some(ch)));
                let title = input_title(channel);
                let title_row = transcript_title(&mut lines, &title, Role::User, node, content_w);
                jump_rows.push(title_row);
                comments::render_sent_cards(&mut lines, comments, content_w);
                assistant_header = false;
                prev_detail_multiline = false;
            }
            Block::Reasoning { text, .. } if text.trim().is_empty() => {}
            Block::Reasoning { text, live } => {
                ensure_assistant_header(
                    &mut lines,
                    &mut jump_rows,
                    &mut assistant_header,
                    agent,
                    turn_node,
                    content_w,
                );
                if prev_detail_multiline {
                    separate(&mut lines);
                }
                jump_rows.push(lines.len());
                let expanded = app.is_reasoning_expanded(entry.id);
                lines.extend(reasoning_lines(text, *live, expanded, spin, content_w));
                prev_detail_multiline = *live || expanded;
            }
            Block::HistoryAssistant(text) => {
                if !text.text.is_empty() {
                    ensure_assistant_header(
                        &mut lines,
                        &mut jump_rows,
                        &mut assistant_header,
                        agent,
                        turn_node,
                        content_w,
                    );
                    if prev_detail_multiline {
                        separate(&mut lines);
                        prev_detail_multiline = false;
                    }
                    code_blocks.resize(lines.len(), None);
                    let rendered = cache.render(&text.text, content_w);
                    let closed = app.turn_closed(text.fragment.turn);
                    for (index, row) in rendered.iter().enumerate() {
                        let at = lines.len().saturating_add(index);
                        if row.block_start {
                            jump_rows.push(at);
                        }
                        code_blocks.push(row.code_block.clone());
                        if closed {
                            if let Some(element) = &row.element
                                && let Some(anchor) = text.anchor(element.range.clone())
                            {
                                anchors.push((at, anchor, element.indent));
                            }
                            for range in &row.ending_items {
                                ending_items.insert(
                                    crate::comment::Location {
                                        fragment: text.fragment.clone(),
                                        range: range.clone(),
                                    },
                                    at,
                                );
                            }
                        }
                    }
                    lines.extend(rendered.iter().map(|row| row.line.clone()));
                }
            }
            Block::Assistant(text) if text.is_empty() => {}
            Block::Assistant(text) => {
                ensure_assistant_header(
                    &mut lines,
                    &mut jump_rows,
                    &mut assistant_header,
                    agent,
                    turn_node,
                    content_w,
                );
                if prev_detail_multiline {
                    separate(&mut lines);
                    prev_detail_multiline = false;
                }
                code_blocks.resize(lines.len(), None);
                let rendered = cache.render(text, content_w);
                for (index, row) in rendered.iter().enumerate() {
                    if row.block_start {
                        jump_rows.push(lines.len().saturating_add(index));
                    }
                    code_blocks.push(row.code_block.clone());
                }
                lines.extend(rendered.iter().map(|row| row.line.clone()));
            }
            Block::Tool {
                name,
                arguments,
                arguments_value,
                state,
                output,
                subcalls,
                ..
            } => {
                ensure_assistant_header(
                    &mut lines,
                    &mut jump_rows,
                    &mut assistant_header,
                    agent,
                    turn_node,
                    content_w,
                );
                if prev_detail_multiline {
                    separate(&mut lines);
                }
                jump_rows.push(lines.len());
                let expanded = app.is_tool_expanded(entry.id);
                lines.extend(tool_block_lines(
                    &mut cache,
                    name,
                    arguments,
                    arguments_value.as_ref(),
                    state,
                    output.as_ref(),
                    subcalls,
                    spin,
                    expanded,
                    content_w,
                ));
                prev_detail_multiline = expanded;
            }
            Block::Status(status) => {
                // Dock 暂驻的那一条不在对话记录重复显示；释放或被顶掉后在原本的
                // 时间位置出现。行数统计与 viewport 同用过滤结果。
                if app.dock.parks(entry.id, status) {
                    continue;
                }
                // 只有本轮的结局属于助手段；其余状态消息不带标题线。
                let in_segment = status
                    .closing
                    .as_ref()
                    .is_some_and(|(id, _)| turn == Some(*id));
                if in_segment {
                    ensure_assistant_header(
                        &mut lines,
                        &mut jump_rows,
                        &mut assistant_header,
                        agent,
                        turn_node,
                        content_w,
                    );
                }
                prev_detail_multiline = false;
                let mut style = role_style(status_role(status, in_segment));
                if in_segment {
                    style = style.bold();
                }
                lines.extend(body(&status_text(status), content_w, style));
            }
        }
        owners.extend((start..lines.len()).map(|row| BlockPosition {
            id: entry.id,
            row: row.saturating_sub(start),
        }));
        code_blocks.resize(lines.len(), None);
    }
    let wait_start = lines.len();
    if let Some(wait_text) = app.submission_wait_text() {
        separate(&mut lines);
        let text = format!("{spin} {wait_text}");
        lines.extend(body(&text, content_w, role_style(Role::DimMeta).bold()));
        owners.extend((wait_start..lines.len()).map(|row| BlockPosition {
            id: crate::blocks::BlockId::SubmissionWait,
            row: row.saturating_sub(wait_start),
        }));
        code_blocks.resize(lines.len(), None);
    }
    cache.finish_render();
    jump_rows.sort_unstable();
    jump_rows.dedup();
    let mut transcript = Transcript {
        lines,
        owners,
        code_blocks,
        jump_rows,
        editor_width: None,
        editor_cursor: None,
        anchors,
        ending_items,
    };
    comments::attach(app, &mut transcript, wait_start, content_w);
    transcript
}

fn separate(lines: &mut Vec<Line<'static>>) {
    let last_has_text = lines.last().is_some_and(|line| {
        line.spans
            .iter()
            .any(|span| !span.content.trim().is_empty())
    });
    if last_has_text {
        lines.push(Line::default());
    }
}

fn transcript_title(
    lines: &mut Vec<Line<'static>>,
    title: &str,
    role: Role,
    node: Option<lattice_local::NodeId>,
    content_w: u16,
) -> usize {
    separate(lines);
    let title_row = lines.len();
    let right = node.map(|id| Span::raw(format!("@{}", id.0)));
    lines.push(title_line(
        title_label(title, role),
        right.as_slice(),
        SessionInfo::default(),
        usize::from(content_w),
    ));
    title_row
}

/// 助手段标题线在所属轮次首个 Step 节点之前输出，右端标注 `@<node>`。
fn ensure_assistant_header(
    lines: &mut Vec<Line<'static>>,
    jump_rows: &mut Vec<usize>,
    shown: &mut bool,
    agent: Option<&str>,
    node: Option<lattice_local::NodeId>,
    content_w: u16,
) {
    if !*shown && let (Some(agent), Some(node)) = (agent, node) {
        let title_row = transcript_title(lines, agent, Role::Assistant, Some(node), content_w);
        jump_rows.push(title_row);
        *shown = true;
    }
}

impl Transcript {
    /// 仅在可评论的已关闭助手正文行上允许复制：`whole_block == false` 时优先复制无框线代码块，
    /// 否则复制所属回复块的未软折行原文。
    pub(crate) fn copy_at(
        &self,
        cursor: browse::BrowseCursor,
        app: &App,
        whole_block: bool,
    ) -> Option<CopySelection> {
        self.comment_navigation(cursor)?;
        if !whole_block
            && let Some(Some(code)) = self.code_blocks.get(cursor.row)
            && !code.is_empty()
        {
            return Some(CopySelection {
                kind: CopyKind::CodeBlock,
                text: code.to_string(),
            });
        }
        let entry = app
            .blocks
            .entries
            .iter()
            .find(|entry| entry.id == cursor.block.id)?;
        let Block::HistoryAssistant(reply) = &entry.block else {
            return None;
        };
        let clean = reply.text.trim_end_matches(['\r', '\n']);
        (!clean.is_empty()).then(|| CopySelection {
            kind: CopyKind::Reply,
            text: clean.to_owned(),
        })
    }
}

fn body(text: &str, content_w: u16, style: Style) -> Vec<Line<'static>> {
    wrapping::wrap(
        vec![Span::styled(
            wrapping::expand_tabs(text).into_owned(),
            style,
        )],
        usize::from(content_w),
    )
}

/// 横幅与帮助共用两列排版。键位内部也有空格，说明列前至少留了两个空格。
fn guide_lines(rows: &[String], width: u16, role: Role) -> Vec<Line<'static>> {
    let style = role_style(role);
    let mut lines = Vec::new();
    for row in rows {
        let text = row.trim_start();
        let Some((key, _)) = text.split_once("  ") else {
            lines.extend(body(row, width, style.bold()));
            continue;
        };
        let end = row.len() - text.len() + key.len();
        lines.extend(wrapping::wrap(
            vec![
                Span::styled(row[..end].to_owned(), style.bold()),
                Span::styled(row[end..].to_owned(), style),
            ],
            usize::from(width),
        ));
    }
    lines
}

/// 失败行以展开指示 `▾` 开头，占前两列；续行与错误详情对齐到指示之后。
fn tool_heading(spans: Vec<Span<'static>>, content_w: u16) -> Vec<Line<'static>> {
    let fold = Span::styled("▾ ", role_style(Role::DimMeta));
    hanging(
        wrapping::wrap(spans, usize::from(content_w.saturating_sub(2))),
        Some(fold),
    )
}

fn hanging(lines: Vec<Line<'static>>, first: Option<Span<'static>>) -> Vec<Line<'static>> {
    let mut first = first;
    lines
        .into_iter()
        .map(|mut line| {
            line.spans
                .insert(0, first.take().unwrap_or_else(|| Span::raw("  ")));
            line
        })
        .collect()
}

/// 渲染模型推理块：
/// - `expanded == true`：展开显示完整内容（最多 400 视觉行，超出带省略提示）；
/// - `live && !expanded`：流式预览最近 3 个非空视觉行；
/// - `!live && !expanded`：单行摘要 `▸ 思考（n 行）· <首行预览>`。
fn reasoning_lines(
    text: &str,
    live: bool,
    expanded: bool,
    spin: &str,
    content_w: u16,
) -> Vec<Line<'static>> {
    let dim = role_style(Role::DimMeta);
    let width = usize::from(content_w);
    if width == 0 {
        return Vec::new();
    }
    let trimmed = text.trim_matches(['\r', '\n']);
    if trimmed.trim().is_empty() {
        return Vec::new();
    }
    let logical_lines = trimmed.lines().count().max(1);
    let count_suffix = if logical_lines > 1 {
        format!(" · {logical_lines} 行")
    } else {
        String::new()
    };
    if !live && !expanded {
        let prefix = format!("▸ 思考{count_suffix}");
        let first = trimmed
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("");
        let preview = wrapping::expand_tabs(first);
        let prefix_w = display_width(&prefix);
        let sep = " · ";
        let room = width.saturating_sub(prefix_w + display_width(sep));
        let summary = if preview.is_empty() || room < 2 {
            truncate_display(&prefix, width)
        } else if display_width(&preview) <= room {
            format!("{prefix}{sep}{preview}")
        } else {
            format!("{prefix}{sep}{}…", truncate_display(&preview, room - 1))
        };
        return vec![Line::from(Span::styled(summary, dim))];
    }
    let header = match (expanded, live) {
        (true, true) => format!("▾ {spin} 思考中{count_suffix}"),
        (true, false) => format!("▾ 思考{count_suffix}"),
        (false, true) => format!("▸ {spin} 思考中{count_suffix}"),
        (false, false) => unreachable!(),
    };
    let mut out = vec![Line::from(Span::styled(
        truncate_display(&header, width),
        if live { dim.bold() } else { dim },
    ))];
    let body_w = width.saturating_sub(4);
    if body_w == 0 {
        return out;
    }
    let quote_line = |line: Line<'static>| -> Line<'static> {
        let has_text = line.spans.iter().any(|span| !span.content.is_empty());
        let prefix = if has_text { "  ▎ " } else { "  ▎" };
        let mut spans = Vec::with_capacity(line.spans.len() + 1);
        spans.push(Span::styled(prefix, dim));
        spans.extend(line.spans);
        Line::from(spans)
    };
    if expanded {
        let mut shown = 0usize;
        let mut truncated = false;
        for logical in trimmed.lines() {
            if shown >= MAX_EXPANDED_REASONING_LINES {
                truncated = true;
                break;
            }
            let wrapped = if logical.is_empty() {
                vec![Line::default()]
            } else {
                wrapping::wrap(
                    vec![Span::styled(
                        wrapping::expand_tabs(logical).into_owned(),
                        dim,
                    )],
                    body_w,
                )
            };
            for row in wrapped {
                if shown >= MAX_EXPANDED_REASONING_LINES {
                    truncated = true;
                    break;
                }
                out.push(quote_line(row));
                shown += 1;
            }
            if truncated {
                break;
            }
        }
        if truncated {
            let notice = format!("…（仅显示前 {MAX_EXPANDED_REASONING_LINES} 行）");
            out.push(Line::from(Span::styled(
                format!("  ▎ {}", truncate_display(&notice, body_w)),
                dim,
            )));
        }
    } else {
        let mut tail = Vec::with_capacity(LIVE_REASONING_PREVIEW_LINES);
        for logical in trimmed.lines().rev() {
            if logical.trim().is_empty() {
                continue;
            }
            let wrapped = wrapping::wrap(
                vec![Span::styled(
                    wrapping::expand_tabs(logical).into_owned(),
                    dim,
                )],
                body_w,
            );
            for row in wrapped.into_iter().rev() {
                tail.push(quote_line(row));
                if tail.len() >= LIVE_REASONING_PREVIEW_LINES {
                    break;
                }
            }
            if tail.len() >= LIVE_REASONING_PREVIEW_LINES {
                break;
            }
        }
        tail.reverse();
        out.extend(tail);
    }
    out
}

fn act_script<'a>(name: &str, arguments: Option<&'a serde_json::Value>) -> Option<&'a str> {
    if name != "act" {
        return None;
    }
    let obj = arguments?.as_object()?;
    if obj.len() != 1 {
        return None;
    }
    obj.get("script")?.as_str()
}

fn act_summary(script: &str) -> (usize, String) {
    let trimmed = script.trim_matches(['\r', '\n']);
    if trimmed.trim().is_empty() {
        return (0, String::new());
    }
    let line_count = trimmed.lines().count();
    let first = trimmed
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))
        .or_else(|| trimmed.lines().map(str::trim).find(|line| !line.is_empty()))
        .unwrap_or("");
    (line_count, wrapping::expand_tabs(first).into_owned())
}

fn act_output<'a>(
    name: &str,
    output: Option<&'a crate::app::ToolOutput>,
) -> Option<(&'a str, &'a serde_json::Value)> {
    if name != "act" {
        return None;
    }
    let crate::app::ToolOutput::Json(value) = output? else {
        return None;
    };
    let obj = value.as_object()?;
    if obj.len() != 2 {
        return None;
    }
    let printed = obj.get("printed")?.as_str()?;
    let ret = obj.get("value")?;
    Some((printed, ret))
}

fn is_empty_json_args(value: &serde_json::Value) -> bool {
    value.is_null() || value.as_object().is_some_and(serde_json::Map::is_empty)
}

fn tool_box(
    cache: &mut RenderCache,
    label: &'static str,
    syntax_tokens: &'static [&'static str],
    text: &str,
    width: usize,
) -> Vec<Line<'static>> {
    cache
        .tool_code_box(label, syntax_tokens, text, width)
        .iter()
        .map(|row| row.line.clone())
        .collect()
}

fn json_value_box(
    cache: &mut RenderCache,
    label: &'static str,
    value: &serde_json::Value,
    width: usize,
) -> Vec<Line<'static>> {
    if let Some(text) = value.as_str()
        && text.contains('\n')
    {
        return tool_box(cache, label, &[], text, width);
    }
    let pretty = serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string());
    tool_box(cache, label, &["json"], &pretty, width)
}

#[allow(clippy::too_many_arguments)]
fn tool_block_lines(
    cache: &mut RenderCache,
    name: &str,
    arguments: &str,
    arguments_value: Option<&serde_json::Value>,
    state: &ToolState,
    output: Option<&crate::app::ToolOutput>,
    subcalls: &[crate::app::Subcall],
    spin: &'static str,
    expanded: bool,
    content_w: u16,
) -> Vec<Line<'static>> {
    let dim = role_style(Role::DimMeta);
    let script = act_script(name, arguments_value);
    let (title, inline_preview, preview_sep) = if let Some(script) = script {
        let (line_count, first_line) = act_summary(script);
        let title = if line_count > 1 {
            format!("{name} · {line_count} 行")
        } else {
            name.to_owned()
        };
        let preview = if expanded { String::new() } else { first_line };
        let sep = if line_count > 1 { " · " } else { " " };
        (title, preview, sep)
    } else {
        (
            name.to_owned(),
            if expanded {
                String::new()
            } else {
                arguments.to_owned()
            },
            " ",
        )
    };
    let mut lines = tool_heading_lines(
        &title,
        &inline_preview,
        preview_sep,
        state,
        spin,
        expanded,
        content_w,
    );
    if !expanded {
        for call in subcalls {
            lines.extend(subcall_lines(cache, call, spin, false, content_w));
        }
        return lines;
    }

    let detail_w = usize::from(content_w.saturating_sub(2));
    let mut has_detail = matches!(state, ToolState::Failed { error: Some(_), .. });

    // 1. 脚本或完整参数
    if detail_w > 0 {
        if let Some(script) = script {
            if !script.trim().is_empty() {
                lines.extend(hanging(
                    tool_box(cache, "starlark", &["starlark", "python"], script, detail_w),
                    None,
                ));
                has_detail = true;
            }
        } else if let Some(val) = arguments_value
            && !is_empty_json_args(val)
        {
            lines.extend(hanging(json_value_box(cache, "参数", val, detail_w), None));
            has_detail = true;
        } else if !arguments.is_empty() && arguments != "{}" {
            lines.extend(hanging(
                tool_box(cache, "参数", &["json"], arguments, detail_w),
                None,
            ));
            has_detail = true;
        }
    }

    // 2. 子调用及其完整参数与外部效果
    for call in subcalls {
        lines.extend(subcall_lines(cache, call, spin, true, content_w));
        has_detail = true;
    }

    // 3. 工具返回结果
    if let Some((printed, ret)) = act_output(name, output) {
        if !printed.is_empty() && detail_w > 0 {
            lines.extend(hanging(
                tool_box(cache, "输出", &[], printed, detail_w),
                None,
            ));
            has_detail = true;
        }
        if !ret.is_null() && detail_w > 0 {
            lines.extend(hanging(
                json_value_box(cache, "返回值", ret, detail_w),
                None,
            ));
            has_detail = true;
        }
        if printed.is_empty() && ret.is_null() {
            lines.extend(hanging(
                body("无返回输出", content_w.saturating_sub(2), dim),
                None,
            ));
            has_detail = true;
        }
    } else if let Some(crate::app::ToolOutput::Json(val)) = output {
        if detail_w > 0 {
            lines.extend(hanging(json_value_box(cache, "结果", val, detail_w), None));
            has_detail = true;
        }
    } else if let Some(crate::app::ToolOutput::OutputTooLarge { byte_length }) = output {
        lines.extend(hanging(
            body(
                &format!("结果内容超过保存上限（{byte_length} B），原文未保存"),
                content_w.saturating_sub(2),
                dim,
            ),
            None,
        ));
        has_detail = true;
    }

    if !has_detail {
        lines.extend(hanging(
            body("无更多详情", content_w.saturating_sub(2), dim),
            None,
        ));
    }
    lines
}

fn subcall_lines(
    cache: &mut RenderCache,
    call: &crate::app::Subcall,
    spin: &'static str,
    expanded: bool,
    content_w: u16,
) -> Vec<Line<'static>> {
    use lattice_local::IncompleteReason;
    let width = content_w.saturating_sub(2);
    let show_args_box = expanded && !call.arguments.is_empty() && call.arguments != "{}";
    let inline_args = if show_args_box { "" } else { &call.arguments };
    let mut lines = tool_heading_lines(
        &call.name,
        inline_args,
        " ",
        &call.state,
        spin,
        false,
        width,
    );
    let mut truncated_notice = None;
    if show_args_box {
        let box_w = usize::from(width.saturating_sub(2));
        if box_w > 0 {
            let truncated_preview = call.arguments_bytes > call.arguments.len() as u64;
            let box_lines = if !truncated_preview
                && let Ok(val) = serde_json::from_str::<serde_json::Value>(&call.arguments)
            {
                json_value_box(cache, "参数", &val, box_w)
            } else {
                tool_box(cache, "参数", &["json"], &call.arguments, box_w)
            };
            lines.extend(hanging(box_lines, None));
            if truncated_preview {
                truncated_notice = Some(format!(
                    "…（参数预览已截断：显示 {} / {} B）",
                    call.arguments.len(),
                    call.arguments_bytes
                ));
            }
        }
    }
    let mut detail = |text: &str| {
        lines.extend(hanging(
            body(text, width.saturating_sub(2), role_style(Role::DimMeta)),
            None,
        ));
    };
    if let Some(notice) = truncated_notice.as_deref() {
        detail(notice);
    }
    for (action, target) in &call.changes {
        detail(&format!("{action} {target}"));
    }
    if let Some(reason) = call.incomplete {
        detail(match reason {
            IncompleteReason::Indeterminate => "外部效果未确认",
            IncompleteReason::Truncated => "外部效果已截断，未列出其余项",
            IncompleteReason::Unavailable => "外部效果不可用",
        });
    }
    hanging(lines, None)
}

/// 工具行：`<工具名> <参数或摘要> · <状态>`。参数或摘要按留给它的宽度截断并以 `…` 结尾，
/// 工具名与状态完整保留；放不下一个字符时省略参数。展开态与失败行以 `▾ ` 开头。
fn tool_heading_lines(
    title: &str,
    preview: &str,
    preview_sep: &str,
    state: &ToolState,
    spin: &'static str,
    expanded: bool,
    content_w: u16,
) -> Vec<Line<'static>> {
    let dim = role_style(Role::DimMeta);
    let err = role_style(Role::ToolErr);
    let (marker, suffix) = match state {
        ToolState::Cancelled => (None, " · 已取消".to_owned()),
        ToolState::Deadline => (None, " · 已超时".to_owned()),
        ToolState::Running => (Some((spin, Role::DimMeta)), " · 运行中".to_owned()),
        ToolState::Unknown => (None, " · 观察结果未知".to_owned()),
        ToolState::Unavailable { outcome } => (None, format!(" · {outcome}；结果材料不可用")),
        ToolState::Ok { output_len } => (
            Some((symbol(SymbolKind::Ok), Role::ToolOk)),
            format!(" · {output_len} B"),
        ),
        ToolState::Failed { .. } => (
            Some((symbol(SymbolKind::Failed), Role::ToolErr)),
            String::new(),
        ),
    };
    let disclosed = expanded || matches!(state, ToolState::Failed { .. });
    // 展开态与失败行带展开指示 `▾ `，占两列。
    let lead = match (disclosed, marker) {
        (true, Some((symbol, _))) => 2 + display_width(symbol) + 1,
        (true, None) => 2,
        (false, Some((symbol, _))) => display_width(symbol) + 1,
        (false, None) => 0,
    };
    let room = usize::from(content_w).saturating_sub(
        lead + display_width(title) + display_width(&suffix) + display_width(preview_sep),
    );
    let shown_preview = if preview.is_empty() || room < 2 {
        String::new()
    } else if display_width(preview) <= room {
        format!("{preview_sep}{preview}")
    } else {
        format!("{preview_sep}{}…", truncate_display(preview, room - 1))
    };
    let mut heading = Vec::new();
    if let Some((symbol, role)) = marker {
        heading.push(Span::styled(symbol, role_style(role).bold()));
        heading.push(Span::styled(" ", dim));
    }
    heading.push(Span::styled(title.to_owned(), dim.bold()));
    heading.push(Span::styled(shown_preview, dim));
    heading.push(Span::styled(suffix, dim));
    let mut lines = if disclosed {
        tool_heading(heading, content_w)
    } else {
        wrapping::wrap(heading, usize::from(content_w))
    };
    if let ToolState::Failed {
        error: Some(error), ..
    } = state
    {
        lines.extend(hanging(body(error, content_w.saturating_sub(2), err), None));
    }
    lines
}

/// 状态消息的显示文字，对话记录与 Dock 共用；结局消息在行首加结局符号。
fn status_text(status: &Status) -> String {
    match &status.closing {
        Some((_, outcome)) => format!(
            "{} {}",
            symbol(match outcome {
                PublicTurnOutcome::Completed => SymbolKind::Ok,
                PublicTurnOutcome::Failed => SymbolKind::Failed,
                PublicTurnOutcome::Cancelled => SymbolKind::Cancelled,
            }),
            status.text
        ),
        None => status.text.clone(),
    }
}

/// 对话记录中状态行的前景：无提示的完成（Info）用 ToolOk，Error 用 ToolErr，
/// 其余（含释放后的 Warn 完成结局）用 DimMeta；序号未知的结局不属于助手段，保持暗色。
fn status_role(status: &Status, in_segment: bool) -> Role {
    match (&status.closing, &status.level) {
        (Some(_), _) if !in_segment => Role::DimMeta,
        (Some((_, PublicTurnOutcome::Completed)), NoticeLevel::Info) => Role::ToolOk,
        (_, NoticeLevel::Error) => Role::ToolErr,
        (_, NoticeLevel::Info | NoticeLevel::Warn) => Role::DimMeta,
    }
}

/// 同一投影同时提供折行文字、光标与视觉行移动的源字符位置。
struct InputVisual {
    lines: Vec<String>,
    positions: Vec<((usize, usize), (usize, usize))>,
    cursor: (usize, usize),
}

impl InputVisual {
    fn new(input: &InputBuffer, content_w: u16) -> Self {
        let width = usize::from(content_w.max(1));
        let mut visual = Self {
            lines: Vec::new(),
            positions: Vec::new(),
            cursor: (0, 0),
        };
        let mut image_ordinal = 0usize;
        let mut pasted_ordinal = 0usize;
        for (source_row, line) in input.lines.iter().enumerate() {
            visual.lines.push(String::new());
            let mut col = 0usize;
            let mut source_col = 0usize;
            for item in line {
                match item {
                    crate::input::InputItem::Text(text) => {
                        for ch in text.chars() {
                            let cells = UnicodeWidthChar::width(ch).unwrap_or(0);
                            if col > 0 && col.saturating_add(cells) > width {
                                visual.lines.push(String::new());
                                col = 0;
                            }
                            visual.record((source_row, source_col), col, input.cursor);
                            visual.lines.last_mut().expect("当前视觉行").push(ch);
                            col = col.saturating_add(cells);
                            source_col = source_col.saturating_add(1);
                        }
                    }
                    crate::input::InputItem::Image(image) => {
                        image_ordinal = image_ordinal.saturating_add(1);
                        let ordinal = std::num::NonZeroUsize::new(image_ordinal)
                            .expect("图片序号从 1 开始递增，必定非零");
                        let marker = lattice_local::format_image_marker(ordinal, &image.meta);
                        visual.push_atomic_marker(
                            &marker,
                            (source_row, source_col),
                            &mut col,
                            width,
                            input.cursor,
                        );
                        source_col = source_col.saturating_add(1);
                    }
                    crate::input::InputItem::Pasted(text) => {
                        pasted_ordinal = pasted_ordinal.saturating_add(1);
                        let ordinal = std::num::NonZeroUsize::new(pasted_ordinal)
                            .expect("折叠粘贴序号从 1 开始递增，必定非零");
                        let marker = crate::input::format_pasted_marker(ordinal, text);
                        visual.push_atomic_marker(
                            &marker,
                            (source_row, source_col),
                            &mut col,
                            width,
                            input.cursor,
                        );
                        source_col = source_col.saturating_add(1);
                    }
                }
            }
            // 行尾占满时为插入光标保留下一行，与绘制和移动使用同一映射。
            if col >= width {
                visual.lines.push(String::new());
                col = 0;
            }
            visual.record((source_row, source_col), col, input.cursor);
        }
        visual
    }

    fn push_atomic_marker(
        &mut self,
        marker: &str,
        source: (usize, usize),
        col: &mut usize,
        width: usize,
        cursor: (usize, usize),
    ) {
        let marker_cells = display_width(marker);
        if *col > 0 && col.saturating_add(marker_cells) > width {
            self.lines.push(String::new());
            *col = 0;
        }
        self.record(source, *col, cursor);
        for ch in marker.chars() {
            let cells = UnicodeWidthChar::width(ch).unwrap_or(0);
            if *col > 0 && col.saturating_add(cells) > width {
                self.lines.push(String::new());
                *col = 0;
            }
            self.lines.last_mut().expect("当前视觉行").push(ch);
            *col = col.saturating_add(cells);
        }
    }

    fn record(&mut self, source: (usize, usize), col: usize, cursor: (usize, usize)) {
        let position = (self.lines.len().saturating_sub(1), col);
        self.positions.push((source, position));
        if source == cursor {
            self.cursor = position;
        }
    }
}

/// 输入区第一行行首的提示符；其余视觉行行首留同样宽度的空白，正文左对齐。
pub(crate) const INPUT_PROMPT: &str = "❯ ";
pub(crate) const INPUT_INDENT: u16 = 2;

/// 输入区正文的折行宽度。
pub(crate) fn input_text_width(content_w: u16) -> u16 {
    content_w.saturating_sub(INPUT_INDENT)
}

pub(crate) fn input_visual(input: &InputBuffer, content_w: u16) -> (Vec<String>, usize, usize) {
    let visual = InputVisual::new(input, content_w);
    (visual.lines, visual.cursor.0, visual.cursor.1)
}

pub(crate) fn input_cursor(input: &InputBuffer, content_w: u16) -> (usize, usize) {
    InputVisual::new(input, content_w).cursor
}

pub(crate) fn move_input_vertical(input: &mut InputBuffer, content_w: u16, down: bool) {
    let visual = InputVisual::new(input, content_w);
    let (row, col) = visual.cursor;
    let target = if down {
        row.checked_add(1)
    } else {
        row.checked_sub(1)
    };
    let Some(target) = target.filter(|target| *target < visual.lines.len()) else {
        return;
    };
    if let Some((source, _)) = visual
        .positions
        .iter()
        .rev()
        .find(|(_, (r, c))| *r == target && *c <= col)
    {
        input.cursor = *source;
    }
}

fn draw_transcript(
    frame: &mut Frame,
    app: &App,
    area: Rect,
    content_w: u16,
    transcript: &Transcript,
) -> Option<Position> {
    let lines = &transcript.lines;
    let start = app.viewport.scroll().min(lines.len());
    let end = start
        .saturating_add(usize::from(area.height))
        .min(lines.len());
    frame.render_widget(Paragraph::new(lines[start..end].to_vec()), area);
    let cursor = transcript.editor_cursor.or_else(|| match &app.focus {
        Focus::Transcript(cursor) => Some((cursor.row, cursor.column(lines, content_w))),
        Focus::Dock => None,
    });
    if let Some((row, col)) = cursor
        && (start..end).contains(&row)
        && content_w > 0
    {
        let x = u16::try_from(col).unwrap_or(u16::MAX);
        let y = row.saturating_sub(start) as u16;
        if x < area.width {
            return Some(Position::new(
                area.x.saturating_add(x),
                area.y.saturating_add(y),
            ));
        }
    }
    None
}

fn joined_width<'a>(parts: impl Iterator<Item = &'a str>) -> usize {
    let mut width = 0usize;
    for (index, part) in parts.enumerate() {
        if index > 0 {
            width = width.saturating_add(3);
        }
        width = width.saturating_add(display_width(part));
    }
    width
}

fn ctrl_c_visible(app: &App) -> bool {
    app.last_ctrl_c
        .is_some_and(|then| then.elapsed() <= CTRL_C_WINDOW)
}

fn copy_notice_text(app: &App) -> Option<&'static str> {
    app.copy_notice
        .and_then(|(label, then)| (then.elapsed() <= CTRL_C_WINDOW).then_some(label))
}

fn display_width(text: &str) -> usize {
    UnicodeWidthStr::width(text)
}

/// Dock 标题线上一行的运行状态，空闲时为空。放不下时先省略指示符与秒数，再截断状态文字。
fn status_line(app: &App, width: usize) -> Option<Line<'static>> {
    let activity = app.activity();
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
    let text = match (activity, app.elapsed_secs) {
        (Activity::Offline, _) => label.to_owned(),
        (_, None) => format!("{} {label}", spinner(app)),
        (_, Some(secs)) => format!("{} {label} {secs}s", spinner(app)),
    };
    let text = if display_width(&text) <= width {
        text
    } else {
        truncate_display(label, width)
    };
    Some(Line::from(Span::styled(text, role_style(role).bold())))
}

/// 标题线从行首画到 `width`。先给文字分配宽度，剩余的画横线。
/// 标签与会话信息是填色片段，紧贴横线；提示两侧各留一格。
/// 放不下时先按显示宽度省略会话信息，再从最左一项起省略提示，最后截断标签。
fn title_line(
    mut label: Span<'static>,
    right: &[Span<'static>],
    mut info: SessionInfo,
    width: usize,
) -> Line<'static> {
    let dim = role_style(Role::DimMeta);
    if width < 5 {
        return Line::from(Span::styled("─".repeat(width), dim));
    }
    let mut right = right;
    // 提示以 ` · ` 连接，前留一格，后接 ` ──`。
    let hints_width = |right: &[Span<'static>]| {
        let width = joined_width(right.iter().map(|span| span.content.as_ref()));
        if width == 0 {
            0
        } else {
            width.saturating_add(4)
        }
    };
    // 「──」与至少一格横线。
    let fixed = 3usize;
    while fixed
        .saturating_add(label.width())
        .saturating_add(info.usage_width())
        .saturating_add(hints_width(right))
        .saturating_add(info.right_width())
        > width
    {
        if info.drop_widest() {
            continue;
        }
        match right.split_first() {
            Some((_, rest)) => right = rest,
            None => break,
        }
    }
    label.content = truncate_display(&label.content, width.saturating_sub(fixed)).into();
    let rule_w = width.saturating_sub(
        (fixed - 1)
            .saturating_add(label.width())
            .saturating_add(info.usage_width())
            .saturating_add(hints_width(right))
            .saturating_add(info.right_width()),
    );
    let mut spans = vec![Span::raw("──"), label];
    spans.extend(info.usage());
    spans.push(Span::raw("─".repeat(rule_w)));
    for (index, hint) in right.iter().enumerate() {
        spans.push(Span::raw(if index == 0 { " " } else { " · " }));
        spans.push(hint.clone());
    }
    if !right.is_empty() {
        spans.push(Span::raw(" ──"));
    }
    let info = info.right();
    if !info.is_empty() {
        spans.extend(info);
        spans.push(Span::raw("──"));
    }
    Line::from(spans).style(dim)
}

fn truncate_display(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let mut used = 0usize;
    text.chars()
        .take_while(|ch| {
            let next = used.saturating_add(UnicodeWidthChar::width(*ch).unwrap_or(0));
            if next > width {
                false
            } else {
                used = next;
                true
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{App, Block, Status};
    use crate::session::SessionContext;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    #[test]
    fn closing_status_role_respects_notice_level_and_segment() {
        let turn = lattice_local::new_turn_id();
        for (outcome, level, in_segment, expected) in [
            (
                PublicTurnOutcome::Completed,
                NoticeLevel::Info,
                true,
                Role::ToolOk,
            ),
            (
                PublicTurnOutcome::Completed,
                NoticeLevel::Info,
                false,
                Role::DimMeta,
            ),
            (
                PublicTurnOutcome::Completed,
                NoticeLevel::Warn,
                true,
                Role::DimMeta,
            ),
            (
                PublicTurnOutcome::Completed,
                NoticeLevel::Warn,
                false,
                Role::DimMeta,
            ),
            (
                PublicTurnOutcome::Failed,
                NoticeLevel::Error,
                true,
                Role::ToolErr,
            ),
            (
                PublicTurnOutcome::Failed,
                NoticeLevel::Error,
                false,
                Role::DimMeta,
            ),
        ] {
            let status = Status {
                level,
                text: String::new(),
                closing: Some((turn, outcome)),
            };
            assert_eq!(status_role(&status, in_segment), expected);
        }
    }

    pub(super) fn test_app() -> App {
        let session_id =
            lattice_local::SessionId::parse("11111111111141118111111111111111").unwrap();
        App::new(
            SessionContext {
                session_id,
                initial_head: lattice_local::SessionHead {
                    session_id,
                    position: lattice_local::NodeId(0),
                    agent: "unused".into(),
                    model: None,
                    provider: None,
                    effort: None,
                    node_names: vec![],
                    settings_version: serde_json::from_value(serde_json::json!("11".repeat(32)))
                        .unwrap(),
                    turn_id: None,
                    owner: false,
                    diagnostic: None,
                    path_replaced: false,
                    has_older: None,
                },
                initial_adjustment: None,
            },
            false,
            std::path::Path::new("/nonexistent-tui-test-history"),
            std::path::PathBuf::from("/nonexistent-tui-test-workspace"),
        )
    }

    #[test]
    fn wide_frame_uses_full_width_without_sidebar() -> anyhow::Result<()> {
        let mut app = test_app();
        app.show_banner();
        app.input.set_text("typed");
        let mut terminal = Terminal::new(TestBackend::new(176, 50))?;
        draw(&mut terminal, &mut app)?;
        let buffer = terminal.backend().buffer();
        // 右上角保持默认终端背景，不再铺侧栏底色。
        assert_eq!(buffer[(175, 0)].bg, Color::Reset, "宽屏不应渲染右侧栏");
        // 输入区标题线铺满全部 176 列（横幅 6 行、空行 1 行，标题线在第 7 行）。
        assert_eq!(buffer[(0, 7)].symbol(), "─", "输入区标题线应从第 0 列开始");
        assert_eq!(buffer[(175, 7)].symbol(), "─", "输入区标题线应铺满终端宽度");
        // 输入区标题是填色标签，session 写在标题线右端；Dock 之下留空。
        assert_eq!(
            buffer[(3, 7)].bg,
            crate::theme::DARK.tag_bg,
            "PROMPT 标签应铺底色"
        );
        let title: String = (0..176).map(|x| buffer[(x, 7)].symbol()).collect();
        assert!(title.trim_end().ends_with("11111111 ──"), "{title}");
        assert_eq!(buffer[(0, 49)].bg, Color::Reset, "最后一行不应铺底色");
        Ok(())
    }

    #[test]
    fn all_frame_shapes_draw_without_panic() -> anyhow::Result<()> {
        for (width, height) in [
            (0, 0),
            (0, 1),
            (1, 0),
            (1, 1),
            (7, 3),
            (56, 47),
            (80, 24),
            (115, 47),
            (176, 50),
        ] {
            let mut app = test_app();
            app.term_width = width;
            app.term_height = height;
            app.show_banner();
            app.blocks.push(Block::Status(Status {
                level: NoticeLevel::Info,
                text: "hello".into(),
                closing: None,
            }));
            app.input.set_text("typed");
            let mut terminal = Terminal::new(TestBackend::new(width, height))?;
            draw(&mut terminal, &mut app)?;
        }
        Ok(())
    }

    #[test]
    fn dock_module_frames_draw_without_panic() -> anyhow::Result<()> {
        for (width, height) in [(1, 1), (7, 3), (80, 24), (176, 50)] {
            for top in ["warn", "error", "panel"] {
                let mut app = test_app();
                app.input.set_text("draft");
                match top {
                    "panel" => app.dock.open_panel(Panel::help(vec![
                        "/help  显示本帮助".into(),
                        "Enter  提交".into(),
                    ])),
                    level => {
                        let status = Status {
                            level: if level == "warn" {
                                NoticeLevel::Warn
                            } else {
                                NoticeLevel::Error
                            },
                            text: "第 3 次请求失败，250 ms 后重试：retrying\npermission denied"
                                .into(),
                            closing: None,
                        };
                        let entry = app.blocks.identify(Block::Status(status.clone()));
                        app.dock.offer(entry.id, &status);
                        app.blocks.entries.push(entry);
                    }
                }
                let mut terminal = Terminal::new(TestBackend::new(width, height))?;
                draw(&mut terminal, &mut app)?;
            }
        }
        Ok(())
    }

    #[test]
    fn image_marker_wraps_as_atomic_unit_and_places_cursor_at_edges() -> anyhow::Result<()> {
        let pending = crate::input::PendingImage {
            meta: lattice_local::ImageRef {
                sha256: [0x33; 32],
                media_type: lattice_local::ImageMediaType::Png,
                byte_length: 2048,
            },
            source: crate::input::ImageSource::File(std::path::PathBuf::from("demo.png")),
        };
        let marker = lattice_local::format_image_marker(
            std::num::NonZeroUsize::new(1).expect("非零序号"),
            &pending.meta,
        );
        let w = display_width(&marker);
        let content_w = u16::try_from(w + 1).expect("标记宽度加一可放入 u16");

        // 终端再加上提示符的宽度，正文折行宽度仍是 W+1。
        let term_w = content_w + INPUT_INDENT;
        let mut app = test_app();
        app.term_width = term_w;
        app.term_height = 10;
        app.input.insert_char('中');
        app.input.insert_image(pending);

        let (lines, row_after, col_after) = input_visual(&app.input, content_w);
        assert_eq!(
            lines,
            vec!["中".to_owned(), marker],
            "图片前有双宽字符且行宽为 W+1 时，标记应整体换到下一行"
        );
        assert_eq!(
            (row_after, col_after),
            (1, w),
            "标记后的光标应停在第二行标记右端"
        );

        let mut terminal = Terminal::new(TestBackend::new(term_w, 10))?;
        draw(&mut terminal, &mut app)?;
        let rows = (0..10)
            .map(|y| row_text(terminal.backend().buffer(), y))
            .collect::<Vec<_>>();
        let first = rows
            .iter()
            .position(|row| row.starts_with("❯ 中"))
            .expect("第一行以提示符开头");
        assert!(
            rows[first + 1].starts_with("  [IMAGE 1"),
            "折到下一行的正文与第一行正文左对齐：{rows:?}"
        );
        let after_pos = terminal.get_cursor_position()?;
        assert_eq!(
            after_pos.x,
            u16::try_from(w).expect("光标列可放入 u16") + INPUT_INDENT,
            "终端光标在标记后应位于提示符之后第 W 列"
        );

        app.input.move_left();
        assert_eq!(
            input_cursor(&app.input, content_w),
            (1, 0),
            "标记前的光标应停在第二行标记起点"
        );
        draw(&mut terminal, &mut app)?;
        let before_pos = terminal.get_cursor_position()?;
        assert_eq!(
            before_pos.x, INPUT_INDENT,
            "终端光标在标记前应位于第二行正文起点，与第一行正文左对齐"
        );
        assert_eq!(before_pos.y, after_pos.y, "标记前后的光标应位于同一视觉行");
        Ok(())
    }

    #[test]
    fn transcript_image_markers_wrap_whole_while_plain_spaces_still_break() {
        let pending = crate::input::PendingImage {
            meta: lattice_local::ImageRef {
                sha256: [0x44; 32],
                media_type: lattice_local::ImageMediaType::Png,
                byte_length: 2048,
            },
            source: crate::input::ImageSource::File(std::path::PathBuf::from("wrap.png")),
        };
        let nbsp_marker =
            crate::session::format_user_parts([crate::session::UserPartRef::Image(&pending.meta)]);
        let rendered = crate::session::format_user_parts([
            crate::session::UserPartRef::Text("前缀"),
            crate::session::UserPartRef::Image(&pending.meta),
        ]);
        let tight_width =
            u16::try_from(display_width(&rendered).saturating_sub(1)).expect("宽度可放入 u16");

        let mut app = test_app();
        app.blocks.push(Block::User(rendered));
        let plain_marker = lattice_local::format_image_marker(
            std::num::NonZeroUsize::new(1).expect("非零序号"),
            &pending.meta,
        );
        app.blocks.push(Block::User(format!("前缀 {plain_marker}")));

        let lines: Vec<String> = transcript_lines(&app, tight_width)
            .into_iter()
            .map(|line| line.to_string())
            .collect();
        assert_eq!(
            &lines[1..3],
            &["前缀".to_owned(), nbsp_marker],
            "对话记录中含 U+00A0 的图片标记在恰好放不下时应整体换到下一行：{lines:#?}"
        );
        assert_eq!(
            &lines[5..7],
            &["前缀 [IMAGE 1 · png · 2".to_owned(), "KiB]".to_owned()],
            "普通空格的分词断行规则应保持不变：{lines:#?}"
        );
    }

    #[test]
    fn title_labels_are_filled_by_role_and_touch_the_rule() {
        let mut app = test_app();
        app.banner = None;
        app.blocks.push(Block::User("hi".into()));
        let lines = transcript_lines(&app, 40);
        let title = &lines[0];
        assert!(title.to_string().starts_with("── PROMPT ──"), "{title}");
        assert_eq!(title.spans[0].content, "──");
        assert_eq!(title.spans[1].content, " PROMPT ");
        let palette = crate::theme::palette();
        for (role, bg) in [
            (Role::User, palette.tag_bg),
            (Role::Assistant, palette.info_bg),
            (Role::DimMeta, palette.info_bg),
            (Role::Warn, palette.warn),
            (Role::ToolErr, palette.tool_err),
        ] {
            assert_eq!(title_label("X", role).style.bg, Some(bg), "{role:?}");
        }
        assert_eq!(title.spans[1].style.bg, Some(palette.tag_bg));
    }

    #[test]
    fn status_line_fits_narrow_widths_and_offline_stops_the_clock() {
        let mut app = test_app();
        assert!(status_line(&app, 80).is_none(), "空闲时不显示运行状态");
        app.phase = crate::app::TurnPhase::Cancelling;
        app.elapsed_secs = Some(12);
        let cancelling = status_line(&app, 60).unwrap();
        assert_eq!(cancelling.to_string(), "⠋ 取消中 12s");
        assert_eq!(
            cancelling.spans[0].style.fg,
            Some(crate::theme::palette().tool_err)
        );
        assert_eq!(status_line(&app, 10).unwrap().to_string(), "取消中");
        for width in 0..=20 {
            assert!(status_line(&app, width).unwrap().width() <= width);
        }
        app.connected = false;
        assert_eq!(status_line(&app, 60).unwrap().to_string(), "已离线");
    }

    #[test]
    fn short_dock_keeps_the_command_that_tab_will_insert_in_view() -> anyhow::Result<()> {
        use crate::input::KeyAction;
        let mut app = test_app();
        app.show_banner();
        app.apply_action(KeyAction::Insert('/'));
        for _ in 0..3 {
            app.apply_action(KeyAction::Down);
        }
        for height in [9, 7, 5] {
            let mut terminal = Terminal::new(TestBackend::new(48, height))?;
            draw(&mut terminal, &mut app)?;
            let input_y = terminal.get_cursor_position()?.y;
            let buffer = terminal.backend().buffer();
            let row = input_y + 1;
            let selected: String = (2..12).map(|x| buffer[(x, row)].symbol()).collect();
            assert_eq!(selected, "/reconnect", "只够一条候选时应显示当前选择");
            assert_ne!(buffer[(0, row)].bg, Color::Reset);
        }
        app.apply_action(KeyAction::Complete);
        assert_eq!(app.input.text(), "/reconnect");
        Ok(())
    }

    #[test]
    fn completion_candidates_align_with_input_text_and_omit_count_label() -> anyhow::Result<()> {
        let mut app = test_app();
        app.banner = None;
        app.input.set_text("/");
        app.completion.sync(&app.input);

        let mut terminal = Terminal::new(TestBackend::new(80, 12))?;
        draw(&mut terminal, &mut app)?;
        let buf = terminal.backend().buffer();

        // transcript 为空（shown = 0），Dock 从 y = 0 起绘：y = 0 状态行，y = 1 标题线，y = 2 输入行 `❯ /`，y = 3 首条候选 `/model`。
        let title_row = row_text(buf, 1);
        assert!(
            title_row.starts_with("── SLASH "),
            "输入 slash 命令时标题线左侧应由 PROMPT 切换为 SLASH：{title_row}"
        );
        assert!(
            title_row.contains("Tab 补全 · Esc 收起"),
            "标题线应保留快捷键提示：{title_row}"
        );
        assert!(
            !title_row.contains("候选"),
            "标题线不应显示候选计数：{title_row}"
        );

        assert_eq!(buf[(0, 2)].symbol(), "❯", "输入行以提示符开头");
        assert_eq!(buf[(2, 2)].symbol(), "/", "输入正文在提示符之后");
        assert_eq!(
            buf[(2, 3)].symbol(),
            "/",
            "首条候选 `/model` 的 `/` 必须与输入正文垂直对齐"
        );
        let first_cand: String = (2..8).map(|x| buf[(x, 3)].symbol()).collect();
        assert_eq!(first_cand, "/model");
        let highlight = buf[(0, 3)].bg;
        assert_ne!(highlight, Color::Reset, "选中候选应铺底色");
        assert!(!row_text(buf, 3).contains('›'));
        for x in [0, 8, 12, 79] {
            assert_eq!(buf[(x, 3)].bg, highlight, "底色应覆盖命令、说明及行尾");
            assert_eq!(buf[(x, 4)].bg, Color::Reset);
        }
        let desc_col_all = row_text(buf, 3)
            .find("修改当前会话的模型")
            .expect("含命令说明");

        let second_cand: String = (2..9).map(|x| buf[(x, 4)].symbol()).collect();
        assert_eq!(second_cand, "/effort");
        assert_eq!(
            buf[(0, 4)].fg,
            crate::theme::palette().dim,
            "未选中候选应使用 DimMeta 角色色"
        );

        app.apply_action(crate::input::KeyAction::Down);
        draw(&mut terminal, &mut app)?;
        let moved = terminal.backend().buffer();
        assert_eq!(moved[(0, 3)].bg, Color::Reset);
        assert_eq!(moved[(79, 4)].bg, highlight);

        // 继续输入 `/m` 筛选后，说明列保持固定列位不跳动。
        app.input.insert_char('m');
        app.completion.sync(&app.input);
        draw(&mut terminal, &mut app)?;
        let filtered_buf = terminal.backend().buffer();
        assert_eq!(filtered_buf[(2, 3)].symbol(), "/");
        assert_eq!(
            row_text(filtered_buf, 3).find("修改当前会话的模型"),
            Some(desc_col_all),
            "筛选后命令说明列应保持对齐不左右跳动"
        );

        // 输入不匹配任何本地 slash 命令的内容（如普通路径 `/etc/hosts`）时，标题切回 `PROMPT`。
        app.input.set_text("/etc/hosts");
        app.completion.sync(&app.input);
        draw(&mut terminal, &mut app)?;
        assert!(
            row_text(terminal.backend().buffer(), 1).starts_with("── PROMPT "),
            "文件路径等非 slash 命令输入应恢复 PROMPT 标题"
        );
        Ok(())
    }

    #[test]
    fn expanded_reasoning_is_bounded_and_separates_multiline_from_reply() {
        let mut app = test_app();
        app.banner = None;
        let huge = (1..=600)
            .map(|i| format!("思考第 {i} 行"))
            .collect::<Vec<_>>()
            .join("\n");
        app.blocks.push(Block::Reasoning {
            text: huge.clone(),
            live: false,
        });
        app.blocks.push(Block::Assistant("正文回答".into()));

        // 折叠态为单行摘要，紧接正文不额外插空行。
        let collapsed: Vec<String> = transcript_lines(&app, 80)
            .into_iter()
            .map(|line| line.to_string())
            .collect();
        assert_eq!(collapsed.len(), 2, "{collapsed:#?}");
        assert!(collapsed[0].starts_with("▸ 思考 · 600 行 · 思考第 1 行"));
        assert_eq!(collapsed[1], "正文回答");

        // 展开态受 400 视觉行上限保护，并与后续正文之间留 1 空行分隔。
        app.toggle_all_reasoning();
        let expanded: Vec<String> = transcript_lines(&app, 80)
            .into_iter()
            .map(|line| line.to_string())
            .collect();
        assert_eq!(
            expanded.len(),
            1 + MAX_EXPANDED_REASONING_LINES + 1 + 1 + 1,
            "1 标题 + 400 思考行 + 1 截断提示 + 1 空行 + 1 正文"
        );
        assert!(expanded[0].starts_with("▾ 思考 · 600 行"));
        assert!(
            expanded[1 + MAX_EXPANDED_REASONING_LINES].contains("仅显示前 400 行"),
            "{}",
            expanded[1 + MAX_EXPANDED_REASONING_LINES]
        );
        assert!(expanded[1 + MAX_EXPANDED_REASONING_LINES + 1].is_empty());
        assert_eq!(expanded.last().map(String::as_str), Some("正文回答"));

        // 极窄终端宽度（含 0..=6）渲染折叠/流式/展开思考块均不 panic。
        for width in [0u16, 1, 2, 3, 4, 5, 6, 12] {
            let _ = reasoning_lines(&huge, false, false, "⠋", width);
            let _ = reasoning_lines(&huge, true, false, "⠋", width);
            let _ = reasoning_lines(&huge, true, true, "⠋", width);
            let _ = reasoning_lines(&huge, false, true, "⠋", width);
        }
    }

    #[test]
    fn tool_detail_rendering_highlights_starlark_caps_lines_and_handles_tiny_widths() {
        let script = "# 注释行\n".to_owned()
            + &(1..=260)
                .map(|i| format!("x_{i} = \"值_{i}\""))
                .collect::<Vec<_>>()
                .join("\n");
        let args_val = serde_json::json!({ "script": script });
        let out = crate::app::ToolOutput::Json(serde_json::json!({
            "printed": (1..=240).map(|i| format!("out-{i}")).collect::<Vec<_>>().join("\n"),
            "value": { "ok": true, "count": 260 },
        }));
        let subcall = crate::app::Subcall {
            name: "dev.fs.read".into(),
            arguments: r#"{"path":"very_long"#.into(),
            arguments_bytes: 2048,
            state: ToolState::Ok { output_len: 99 },
            changes: vec![],
            incomplete: None,
        };

        let mut app = test_app();
        app.banner = None;
        app.blocks.push(Block::Tool {
            id: "inv-1".into(),
            name: "act".into(),
            arguments: args_val.to_string(),
            arguments_value: Some(args_val),
            state: ToolState::Ok { output_len: 4096 },
            output: Some(out),
            subcalls: vec![subcall],
        });
        app.blocks.push(Block::Assistant("后续正文".into()));

        // 折叠态用首条非注释 Starlark 语句替代转义 JSON，不额外插空行。
        let collapsed: Vec<String> = transcript_lines(&app, 100)
            .into_iter()
            .map(|line| line.to_string())
            .collect();
        assert_eq!(collapsed.len(), 3, "{collapsed:#?}");
        assert!(
            collapsed[0].contains(r#"✓ act · 261 行 · x_1 = "值_1" · 4096 B"#),
            "{}",
            collapsed[0]
        );
        assert!(
            !collapsed[0].contains(r#"{"script""#),
            "折叠态不得再显示原始转义 script JSON：{}",
            collapsed[0]
        );
        assert_eq!(collapsed[2], "后续正文");

        // 展开态带语法高亮、200 行上限保护、截断子调用参数提示，以及与后续正文之间的空行分隔。
        app.toggle_all_tools();
        let expanded_lines = transcript_lines(&app, 100);
        let expanded: Vec<String> = expanded_lines.iter().map(ToString::to_string).collect();
        assert!(
            expanded[0].starts_with("▾ ✓ act · 261 行 · 4096 B"),
            "{expanded:#?}"
        );
        assert!(expanded.iter().any(|l| l.contains("┌ starlark")));
        assert!(expanded.iter().any(|l| l.contains("仅显示前 200 行")));
        assert!(expanded.iter().any(|l| l.contains("┌ 输出")));
        assert!(expanded.iter().any(|l| l.contains("┌ 返回值")));
        assert!(
            expanded
                .iter()
                .any(|l| l.contains("参数预览已截断：显示 18 / 2048 B"))
        );
        let reply_idx = expanded.iter().position(|l| l == "后续正文").unwrap();
        assert!(
            expanded[reply_idx - 1].is_empty(),
            "展开工具块与后续正文之间应留一空行分隔"
        );
        // Starlark 脚本中的字符串字面量应命中 syntect 语法高亮（非纯默认前景）。
        let highlighted = expanded_lines.iter().any(|line| {
            line.spans.iter().any(|span| {
                span.content.contains("值_1") && matches!(span.style.fg, Some(Color::Rgb(_, _, _)))
            })
        });
        assert!(highlighted, "展开的 Starlark 脚本应带语法高亮配色");

        // 之后每帧复用已高亮的框：两次投影后仍是同一份，不随重绘重新高亮。
        let highlighted_box = || {
            let mut cache = app.markdown_cache.borrow_mut();
            cache.tool_code_box("starlark", &["starlark", "python"], &script, 98)
        };
        let first = highlighted_box();
        for _ in 0..2 {
            let _ = transcript_lines(&app, 100);
        }
        assert!(
            std::rc::Rc::ptr_eq(&first, &highlighted_box()),
            "重绘应复用缓存中的工具详情框"
        );

        // 极窄终端宽度（含 0..=8）均不 panic。
        for width in [0u16, 1, 2, 3, 4, 5, 6, 8, 16] {
            let _ = transcript_lines(&app, width);
        }
    }
}
