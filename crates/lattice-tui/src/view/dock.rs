// Copyright 2026 Ast Rin
// SPDX-License-Identifier: Apache-2.0

use super::*;
use crate::blocks::BlockId;
use lattice_local::{
    Availability, Effort, ModelCandidate, ModelCandidateQuery, ModelCandidates, ModelRef,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ModelQuery {
    pub(crate) id: u64,
    pub(crate) query: ModelCandidateQuery,
}

#[derive(Clone)]
pub(crate) enum PanelChoice {
    Model(Box<ModelCandidate>),
    Effort(Effort),
}

impl PanelChoice {
    fn label(&self) -> String {
        match self {
            Self::Model(model) => format!("{}/{}", model.provider, model.model),
            Self::Effort(effort) => effort.to_string(),
        }
    }
}

pub(crate) enum Panel {
    Help { lines: Vec<String>, scroll: usize },
    Model(Picker),
    Effort(Picker),
}

/// 只保存这次打开的候选和导航；已选意图由 app 持有。
pub(crate) struct Picker {
    query: Option<ModelQuery>,
    filter: String,
    items: Vec<PanelChoice>,
    cursor: usize,
    current: Option<String>,
    loading: bool,
    empty: String,
}

const NO_EFFORT: &str =
    "该模型不能选择推理强度，可以在 providers.toml 中补充它的推理参数写法或档位";
const NO_MODEL: &str = "先用 /model 选择模型";
/// 输入为空时输入区显示的占位提示。
const INPUT_PLACEHOLDER: &str = "Enter 发送 · /help 查看命令";

impl Panel {
    pub(crate) fn help(lines: Vec<String>) -> Self {
        Self::Help { lines, scroll: 0 }
    }

    pub(crate) fn models(id: u64, current: Option<String>) -> Self {
        Self::Model(Picker::new(
            Some(ModelQuery {
                id,
                query: ModelCandidateQuery::List {
                    provider: None,
                    ready_only: true,
                },
            }),
            current,
            true,
        ))
    }

    pub(crate) fn efforts(id: u64, target: Option<ModelRef>, current: Option<Effort>) -> Self {
        let query = target.map(|target| ModelQuery {
            id,
            query: ModelCandidateQuery::Target(target),
        });
        let loading = query.is_some();
        let mut picker = Picker::new(query, current.map(|effort| effort.to_string()), loading);
        picker.empty = NO_MODEL.into();
        Self::Effort(picker)
    }

    fn title(&self) -> &'static str {
        match self {
            Self::Help { .. } => "HELP",
            Self::Model(_) => "MODEL",
            Self::Effort(_) => "EFFORT",
        }
    }

    fn picker(&self) -> Option<&Picker> {
        match self {
            Self::Model(picker) | Self::Effort(picker) => Some(picker),
            Self::Help { .. } => None,
        }
    }
}

impl Picker {
    fn new(query: Option<ModelQuery>, current: Option<String>, loading: bool) -> Self {
        Self {
            query,
            filter: String::new(),
            items: Vec::new(),
            cursor: 0,
            current,
            loading,
            empty: "没有可选模型".into(),
        }
    }

    fn empty_text(&self) -> &str {
        if self.loading {
            "加载中"
        } else if !self.items.is_empty() {
            "没有匹配项"
        } else {
            &self.empty
        }
    }

    fn matches(&self) -> Vec<usize> {
        let filter = self.filter.to_lowercase();
        self.items
            .iter()
            .enumerate()
            .filter_map(|(index, item)| {
                item.label()
                    .to_lowercase()
                    .contains(&filter)
                    .then_some(index)
            })
            .collect()
    }

    fn replace(&mut self, items: Vec<PanelChoice>, current: Option<String>, empty: String) {
        self.items = items;
        self.current = current;
        self.loading = false;
        self.empty = empty;
        let matches = self.matches();
        self.cursor = if self.filter.is_empty() {
            matches
                .iter()
                .position(|&index| Some(self.items[index].label()) == self.current)
                .unwrap_or(0)
        } else {
            0
        };
    }

    fn edit(&mut self, action: crate::input::KeyAction) {
        use crate::input::KeyAction;
        match action {
            KeyAction::Up | KeyAction::HistoryPrev => self.cursor = self.cursor.saturating_sub(1),
            KeyAction::Down | KeyAction::HistoryNext => {
                self.cursor = self
                    .cursor
                    .saturating_add(1)
                    .min(self.matches().len().saturating_sub(1))
            }
            action => {
                match action {
                    KeyAction::Insert(c) if !c.is_control() => self.filter.push(c),
                    KeyAction::Paste(text) => {
                        self.filter.extend(text.chars().filter(|c| !c.is_control()))
                    }
                    KeyAction::Backspace => {
                        self.filter.pop();
                    }
                    KeyAction::DeleteToLineStart => {
                        self.filter.clear();
                    }
                    KeyAction::DeleteWordBack => {
                        let trimmed = self.filter.trim_end();
                        let cut = trimmed
                            .rfind(|c: char| c.is_whitespace())
                            .map_or(0, |idx| idx + 1);
                        self.filter.truncate(cut);
                    }
                    KeyAction::ModifiedSpace => self.filter.push(' '),
                    _ => return,
                }
                self.cursor = 0;
            }
        }
    }

    fn chosen(&self) -> Option<PanelChoice> {
        self.matches()
            .get(self.cursor)
            .map(|&index| self.items[index].clone())
    }
}

/// Dock 的持久状态：输入区之上的模块栈。输入区常驻栈底，其上至多一个面板，
/// 再上至多一条暂驻消息。消息记下对话记录里那个状态 block 的身份与一份内容：
/// 所属条目被丢弃时消息继续暂驻，释放后不再出现。
#[derive(Default)]
pub(crate) struct DockState {
    panel: Option<Panel>,
    message: Option<(BlockId, Status)>,
    /// 自上次取走以来栈是否变过，供 viewport 区分 Dock 变化与内容变化。
    changed: bool,
}

impl DockState {
    /// 新状态消息推入时由 Dock 按等级决定是否接住：Warn 与 Error 暂驻，Info 不管。
    /// 消息之间不叠：已暂驻的那条落回对话记录，新消息成为栈顶。
    pub(crate) fn offer(&mut self, id: BlockId, status: &Status) {
        match status.level {
            NoticeLevel::Warn | NoticeLevel::Error => {
                self.message = Some((id, status.clone()));
                self.changed = true;
            }
            NoticeLevel::Info => {}
        }
    }

    pub(crate) fn message_id(&self) -> Option<BlockId> {
        self.message.as_ref().map(|(id, _)| *id)
    }

    /// 对话记录据此跳过暂驻的那一条。结局按 TurnId 识别：
    /// 条目重建后块身份变了，仍是同一条消息；其余按块身份。
    pub(crate) fn parks(&self, id: BlockId, status: &Status) -> bool {
        match &self.message {
            Some((
                _,
                Status {
                    closing: Some((turn, _)),
                    ..
                },
            )) => status.closing.as_ref().is_some_and(|(id, _)| id == turn),
            Some((parked, _)) => *parked == id,
            None => false,
        }
    }

    pub(crate) fn message(&self) -> Option<&Status> {
        self.message.as_ref().map(|(_, status)| status)
    }

    pub(crate) fn release(&mut self) {
        self.changed |= self.message.take().is_some();
    }

    pub(crate) fn open_panel(&mut self, panel: Panel) {
        self.panel = Some(panel);
        self.changed = true;
    }

    pub(crate) fn close_panel(&mut self) {
        self.changed |= self.panel.take().is_some();
    }

    pub(crate) fn query(&self) -> Option<ModelQuery> {
        match self.panel.as_ref()? {
            Panel::Model(picker) | Panel::Effort(picker) => picker.query.clone(),
            Panel::Help { .. } => None,
        }
    }

    pub(crate) fn effort_target(&self) -> Option<Option<&ModelRef>> {
        match self.panel.as_ref()? {
            Panel::Effort(picker) => Some(match &picker.query {
                Some(ModelQuery {
                    query: ModelCandidateQuery::Target(target),
                    ..
                }) => Some(target),
                _ => None,
            }),
            _ => None,
        }
    }

    pub(crate) fn retarget_effort(
        &mut self,
        id: u64,
        target: Option<ModelRef>,
        current: Option<Effort>,
    ) {
        if let Some(Panel::Effort(picker)) = &mut self.panel {
            picker.query = target.map(|target| ModelQuery {
                id,
                query: ModelCandidateQuery::Target(target),
            });
            picker.current = current.map(|effort| effort.to_string());
            picker.items.clear();
            picker.cursor = 0;
            picker.loading = picker.query.is_some();
            picker.empty = NO_MODEL.into();
            self.changed = true;
        }
    }

    pub(crate) fn populate(&mut self, result: ModelCandidates, current: Option<String>) {
        match &mut self.panel {
            Some(Panel::Model(picker)) => picker.replace(
                result
                    .models
                    .into_iter()
                    .map(|model| PanelChoice::Model(Box::new(model)))
                    .collect(),
                current,
                "没有可选模型".into(),
            ),
            Some(Panel::Effort(picker)) => {
                // 配置无效的模型显示具体原因且不提供可选档位；未配置的 provider 保留本地可推导档位。
                if let Some(reason) =
                    result
                        .models
                        .iter()
                        .find_map(|model| match &model.availability {
                            Availability::Invalid { reason } => Some(reason.clone()),
                            _ => None,
                        })
                {
                    picker.replace(Vec::new(), current, reason);
                } else {
                    picker.replace(
                        result
                            .models
                            .into_iter()
                            .flat_map(|model| model.supported_efforts)
                            .map(PanelChoice::Effort)
                            .collect(),
                        current,
                        NO_EFFORT.into(),
                    );
                }
            }
            _ => return,
        }
        self.changed = true;
    }

    pub(crate) fn edit_panel(
        &mut self,
        action: crate::input::KeyAction,
        content_w: u16,
        visible_rows: usize,
    ) {
        match &mut self.panel {
            Some(Panel::Model(picker) | Panel::Effort(picker)) => {
                picker.edit(action);
                self.changed = true;
            }
            Some(Panel::Help { lines, scroll }) => {
                let total = guide_lines(lines, content_w, Role::Assistant).len();
                let max_scroll = total.saturating_sub(visible_rows);
                let step_half = (visible_rows / 2).max(1);
                let next = match action {
                    crate::input::KeyAction::Up
                    | crate::input::KeyAction::HistoryPrev
                    | crate::input::KeyAction::Insert('k') => {
                        (*scroll).min(max_scroll).saturating_sub(1)
                    }
                    crate::input::KeyAction::Down
                    | crate::input::KeyAction::HistoryNext
                    | crate::input::KeyAction::Insert('j') => {
                        (*scroll).min(max_scroll).saturating_add(1).min(max_scroll)
                    }
                    crate::input::KeyAction::DeleteToLineStart => {
                        (*scroll).min(max_scroll).saturating_sub(step_half)
                    }
                    crate::input::KeyAction::DeleteForward => (*scroll)
                        .min(max_scroll)
                        .saturating_add(step_half)
                        .min(max_scroll),
                    crate::input::KeyAction::Insert('g') | crate::input::KeyAction::Home => 0,
                    crate::input::KeyAction::Insert('G') | crate::input::KeyAction::End => {
                        max_scroll
                    }
                    _ => return,
                };
                if next != *scroll {
                    *scroll = next;
                    self.changed = true;
                }
            }
            None => {}
        }
    }

    pub(crate) fn update_current(&mut self, model: Option<String>, effort: Option<Effort>) {
        match &mut self.panel {
            Some(Panel::Model(picker)) => picker.current = model,
            Some(Panel::Effort(picker)) => picker.current = effort.map(|effort| effort.to_string()),
            _ => {}
        }
    }

    /// 栈顶是输入区：输入可见且可编辑。
    pub(crate) fn shows_input(&self) -> bool {
        self.panel.is_none() && self.message.is_none()
    }

    pub(crate) fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }
}

/// 一帧内的 Dock：只呈现并解释栈顶模块。
pub(crate) struct Dock<'a> {
    top: Module<'a>,
    app: &'a App,
}

enum Module<'a> {
    Input(InputModule<'a>),
    Panel(PanelModule<'a>),
    Message(MessageModule<'a>),
}

struct InputModule<'a> {
    input: &'a InputBuffer,
    slash_mode: bool,
    suggestions: Option<crate::completion::SuggestionView>,
    focused: bool,
    comments: usize,
    blocked: Option<crate::app::SubmitBlock>,
    quit_pending: bool,
}

struct PanelModule<'a> {
    panel: &'a Panel,
}

struct MessageModule<'a> {
    status: &'a Status,
}

/// 栈顶模块的标题线。会话信息、翻看提示与退出提示不属于某个模块，由外壳补在模块内容之后。
struct DockTitle {
    area: Rect,
    info: SessionInfo,
    hints: Vec<Span<'static>>,
}

impl DockTitle {
    fn new(app: &App, area: Rect, browse: Option<&str>) -> Self {
        let mut hints = Vec::new();
        if let Some(field) = browse_field(app, browse) {
            hints.push(Span::raw(field));
        }
        if ctrl_c_visible(app) {
            hints.push(Span::raw(CTRL_C_HINT).bold());
        }
        Self {
            area,
            info: SessionInfo::new(app),
            hints,
        }
    }

    fn render(self, frame: &mut Frame, label: Span<'static>, mut right: Vec<Span<'static>>) {
        right.extend(self.hints);
        let line = title_line(label, &right, self.info, usize::from(self.area.width));
        frame.render_widget(Paragraph::new(line), self.area);
    }
}

/// 翻看提示、复制回执与浏览光标处的操作提示合为一个字段。
fn browse_field(app: &App, browse: Option<&str>) -> Option<String> {
    let mut parts = Vec::new();
    let below = app.viewport.hidden_below();
    if !app.viewport.following() && below > 0 {
        parts.push(format!("↓ {below} 行"));
    }
    if let Some(copied) = copy_notice_text(app) {
        parts.push(copied.to_owned());
    } else if let Some(browse) = browse {
        parts.push(browse.to_owned());
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

pub(crate) enum DockIntent {
    Edit(crate::input::KeyAction),
    Submit,
    ReleaseStatus,
    /// 释放暂驻消息，再把这次按键交给露出的模块。
    ReleaseThen(crate::input::KeyAction),
    ClosePanel,
    EditPanel(crate::input::KeyAction),
    Choose(PanelChoice),
    None,
}

impl<'a> Dock<'a> {
    pub(crate) fn new(app: &'a App) -> Self {
        let top = match (app.dock.message(), &app.dock.panel) {
            (Some(status), _) => Module::Message(MessageModule { status }),
            (None, Some(panel)) => Module::Panel(PanelModule { panel }),
            (None, None) => {
                let focused = matches!(app.focus, Focus::Dock);
                Module::Input(InputModule {
                    input: &app.input,
                    slash_mode: app.completion.is_slash_mode(&app.input),
                    suggestions: focused.then(|| app.completion.view(&app.input)).flatten(),
                    focused,
                    comments: app.drafts.draft_count(),
                    blocked: app.submit_blocked,
                    quit_pending: app.quit_pending(),
                })
            }
        };
        Self { top, app }
    }

    pub(crate) fn route(&self, action: crate::input::KeyAction) -> DockIntent {
        match &self.top {
            Module::Input(module) => module.interpret(action),
            Module::Panel(module) => module.interpret(action),
            Module::Message(module) => module.interpret(action),
        }
    }

    /// Dock 与对话记录共享整屏高度：上限取对话记录留下的空间与一半中的较大者，
    /// 对话记录短时 Dock 可占满其下全部空间，长时对话记录至少留一半。
    pub(crate) fn height(&self, content_w: u16, transcript_rows: usize) -> u16 {
        let rows = match &self.top {
            Module::Input(module) => module.rows(content_w),
            Module::Panel(module) => module.rows(content_w),
            Module::Message(module) => module.rows(content_w),
        };
        let total = self.app.term_height;
        let left = total.saturating_sub(u16::try_from(transcript_rows).unwrap_or(u16::MAX));
        rows.saturating_add(2).min(left.max(total / 2))
    }

    /// `browse` 是焦点在对话记录时光标处的操作提示。
    pub(crate) fn render(
        &self,
        frame: &mut Frame,
        area: Rect,
        browse: Option<&str>,
    ) -> Option<Position> {
        if area.is_empty() {
            return None;
        }
        // 补全尽量同时留出输入行和当前项。空间不足时先去标题线上一行，再去标题线。
        let min_rows = match &self.top {
            Module::Input(module) if module.suggestions.is_some() => 2,
            _ => 1,
        };
        let spare = area.height.saturating_sub(min_rows);
        let spacer = u16::from(spare >= 2);
        let title_h = u16::from(spare >= 1);
        // 标题线上一行运行时写运行状态，空闲时留空。
        if spacer > 0
            && let Some(status) = status_line(self.app, usize::from(area.width))
        {
            frame.render_widget(
                Paragraph::new(status),
                Rect::new(area.x, area.y, area.width, spacer),
            );
        }
        let title = DockTitle::new(
            self.app,
            Rect::new(area.x, area.y.saturating_add(spacer), area.width, title_h),
            browse,
        );
        let content = Rect::new(
            area.x,
            area.y.saturating_add(spacer + title_h),
            area.width,
            area.height.saturating_sub(spacer + title_h),
        );
        match &self.top {
            Module::Input(module) => module.render(frame, title, content),
            Module::Panel(module) => module.render(frame, title, content),
            Module::Message(module) => {
                module.render(frame, title, content);
                None
            }
        }
    }
}

/// 补全列表和选择面板都按实际分配到的行数滚动，返回窗口和选中项在窗口内的行号。
fn choice_window<T>(items: &[T], cursor: usize, height: usize) -> (&[T], usize) {
    let selected = cursor.min(height.saturating_sub(1));
    let start = cursor.saturating_sub(selected);
    let end = start.saturating_add(height).min(items.len());
    (&items[start..end], selected)
}

impl InputModule<'_> {
    fn interpret(&self, action: crate::input::KeyAction) -> DockIntent {
        use crate::input::KeyAction;
        match action {
            KeyAction::Submit => DockIntent::Submit,
            KeyAction::ModifiedSpace => DockIntent::Edit(KeyAction::Insert(' ')),
            KeyAction::Ignored => DockIntent::None,
            action => DockIntent::Edit(action),
        }
    }

    fn rows(&self, content_w: u16) -> u16 {
        let input_rows = input_visual(self.input, input_text_width(content_w))
            .0
            .len()
            .max(1);
        let suggestion_rows = self.suggestions.as_ref().map_or(0, |s| s.height());
        u16::try_from(input_rows.saturating_add(suggestion_rows)).unwrap_or(u16::MAX)
    }

    fn render(&self, frame: &mut Frame, title: DockTitle, area: Rect) -> Option<Position> {
        let (visual, cursor_row, cursor_col) =
            input_visual(self.input, input_text_width(area.width));
        let total_h = usize::from(area.height);
        let sugg_wanted = self.suggestions.as_ref().map_or(0, |s| s.height());
        let sugg_h = sugg_wanted.min(total_h.saturating_sub(1));
        let height = total_h.saturating_sub(sugg_h);
        let scroll = cursor_row.saturating_sub(height.saturating_sub(1));
        let below = visual.len().saturating_sub(scroll + height);
        let mut right = Vec::new();
        if scroll > 0 {
            right.push(Span::raw(format!("↑ {scroll} 行")));
        }
        if below > 0 {
            right.push(Span::raw(format!("↓ {below} 行")));
        }
        if self.suggestions.is_some() {
            right.push("Tab 补全 · Esc 收起".into());
        }
        match self.blocked {
            Some(crate::app::SubmitBlock::Running) => {
                right.push(Span::raw("本轮结束后才能提交 · Ctrl+C 取消").bold());
            }
            Some(crate::app::SubmitBlock::Configuring) => {
                right.push(Span::raw("正在修改设置，稍后再提交").bold());
            }
            None => {}
        }
        if self.quit_pending {
            right.push(
                Span::raw(format!("还有 {} 条评论未发送，再次执行退出", self.comments)).bold(),
            );
        } else if self.comments > 0 {
            right.push(Span::raw(format!("{} 条评论待发送", self.comments)));
        }
        let label = if self.slash_mode { "SLASH" } else { "PROMPT" };
        title.render(frame, title_label(label, Role::User), right);
        // 第一行行首是提示符，其余视觉行留同宽空白；输入为空时提示符后显示一行占位提示。
        let indent = |row: usize| {
            if row == 0 {
                Span::styled(INPUT_PROMPT, role_style(Role::User))
            } else {
                Span::raw(" ".repeat(usize::from(INPUT_INDENT)))
            }
        };
        let shown = if self.input.is_empty() {
            vec![Line::from(vec![
                indent(0),
                Span::styled(INPUT_PLACEHOLDER, role_style(Role::DimMeta)),
            ])]
        } else {
            visual
                .iter()
                .enumerate()
                .skip(scroll)
                .take(height)
                .map(|(row, text)| {
                    Line::from(vec![
                        indent(row),
                        Span::styled(text.clone(), role_style(Role::Assistant)),
                    ])
                })
                .collect::<Vec<_>>()
        };
        frame.render_widget(Paragraph::new(shown), area);
        if sugg_h > 0
            && let Some(sugg) = &self.suggestions
        {
            let col_w = crate::completion::SLASH_COMMANDS
                .iter()
                .map(|spec| display_width(spec.command))
                .max()
                .unwrap_or(0);
            let (items, selected) = choice_window(&sugg.items, sugg.selected, sugg_h);
            let palette = crate::theme::palette();
            for (index, row) in items.iter().enumerate() {
                let style = if index == selected {
                    Style::default()
                        .fg(palette.completion_fg)
                        .bg(palette.completion_bg)
                } else {
                    role_style(Role::DimMeta)
                };
                let pad = col_w.saturating_sub(display_width(row.command));
                // 候选与输入正文同列。
                let text = format!(
                    "{}{}{}  {}",
                    " ".repeat(usize::from(INPUT_INDENT)),
                    row.command,
                    " ".repeat(pad),
                    row.description
                );
                // 用整行区域铺底色，说明末尾及右侧空白也跟随选中项。
                let y = area.y.saturating_add((height + index) as u16);
                frame.render_widget(
                    Paragraph::new(text).style(style),
                    Rect::new(area.x, y, area.width, 1),
                );
            }
        }
        let y = cursor_row.saturating_sub(scroll) as u16;
        let x = (cursor_col as u16).saturating_add(INPUT_INDENT);
        (self.focused && y < area.height && x < area.width)
            .then(|| Position::new(area.x.saturating_add(x), area.y.saturating_add(y)))
    }
}

impl PanelModule<'_> {
    fn interpret(&self, action: crate::input::KeyAction) -> DockIntent {
        match action {
            crate::input::KeyAction::Clear => DockIntent::ClosePanel,
            crate::input::KeyAction::Submit => self
                .panel
                .picker()
                .and_then(Picker::chosen)
                .map_or(DockIntent::None, DockIntent::Choose),
            action if self.panel.picker().is_some() => DockIntent::EditPanel(action),
            action @ (crate::input::KeyAction::Up
            | crate::input::KeyAction::Down
            | crate::input::KeyAction::HistoryPrev
            | crate::input::KeyAction::HistoryNext
            | crate::input::KeyAction::DeleteToLineStart
            | crate::input::KeyAction::DeleteForward
            | crate::input::KeyAction::Home
            | crate::input::KeyAction::End
            | crate::input::KeyAction::Insert('j' | 'k' | 'g' | 'G')) => {
                DockIntent::EditPanel(action)
            }
            _ => DockIntent::None,
        }
    }

    fn rows(&self, content_w: u16) -> u16 {
        let rows = match self.panel {
            Panel::Help { lines, .. } => guide_lines(lines, content_w, Role::Assistant).len(),
            Panel::Model(picker) | Panel::Effort(picker) => {
                let matches = picker.matches();
                let content_rows = if matches.is_empty() {
                    body(picker.empty_text(), content_w, Style::default())
                        .len()
                        .max(1)
                } else {
                    matches.len()
                };
                content_rows.saturating_add(1)
            }
        };
        u16::try_from(rows.max(1)).unwrap_or(u16::MAX)
    }

    fn render(&self, frame: &mut Frame, title: DockTitle, area: Rect) -> Option<Position> {
        if let Panel::Help { lines, scroll } = self.panel {
            let wrapped = guide_lines(lines, area.width, Role::Assistant);
            let visible_h = usize::from(area.height);
            let max_scroll = wrapped.len().saturating_sub(visible_h);
            let clamped = (*scroll).min(max_scroll);
            let below = wrapped
                .len()
                .saturating_sub(clamped.saturating_add(visible_h));
            let mut right = Vec::new();
            if clamped > 0 {
                right.push(Span::raw(format!("↑ {clamped} 行")));
            }
            if below > 0 {
                right.push(Span::raw(format!("↓ {below} 行")));
            }
            right.push("Esc 关闭".into());
            title.render(frame, title_label("HELP", Role::Assistant), right);
            frame.render_widget(
                Paragraph::new(
                    wrapped
                        .into_iter()
                        .skip(clamped)
                        .take(visible_h)
                        .collect::<Vec<_>>(),
                ),
                area,
            );
            return None;
        }
        title.render(
            frame,
            title_label(self.panel.title(), Role::Assistant),
            vec!["Enter 选定 · Esc 取消".into()],
        );
        let picker = self.panel.picker().expect("选择面板");
        let matches = picker.matches();
        let height = usize::from(area.height.saturating_sub(1));
        let (visible, selected) = choice_window(&matches, picker.cursor, height);
        let mut shown = vec![clip_spans(
            vec![
                Span::styled("过滤：", role_style(Role::Assistant)),
                Span::styled(picker.filter.clone(), role_style(Role::Assistant).bold()),
            ],
            area.width,
        )];
        if matches.is_empty() {
            shown.extend(
                body(picker.empty_text(), area.width, role_style(Role::Assistant))
                    .into_iter()
                    .take(height),
            );
        } else {
            for (row, &index) in visible.iter().enumerate() {
                let item = &picker.items[index];
                let label = item.label();
                let current = picker.current.as_ref() == Some(&label);
                let mut style = role_style(Role::Assistant);
                if row == selected {
                    style = style.bold().underlined();
                }
                let mut spans = vec![Span::styled(label, style)];
                if current {
                    spans.push(Span::styled(" · 当前", role_style(Role::DimMeta)));
                }
                shown.push(clip_spans(spans, area.width));
            }
        }
        frame.render_widget(Paragraph::new(shown), area);
        let row = if visible.is_empty() { 0 } else { selected + 1 };
        (area.width > 0 && row < usize::from(area.height))
            .then(|| Position::new(area.x, area.y.saturating_add(row as u16)))
    }
}

fn clip_spans(spans: Vec<Span<'static>>, width: u16) -> Line<'static> {
    let mut line = Line::default();
    let mut remaining = usize::from(width);
    for span in &spans {
        for glyph in span.styled_graphemes(Style::default()) {
            let width = glyph.symbol.width();
            if width > remaining {
                return line;
            }
            remaining -= width;
            line.spans
                .push(Span::styled(glyph.symbol.to_owned(), glyph.style));
        }
    }
    line
}

impl MessageModule<'_> {
    /// Esc 只关闭消息，与面板一致；可打印字符与粘贴关闭消息后照常输入，不被吞掉。
    fn interpret(&self, action: crate::input::KeyAction) -> DockIntent {
        use crate::input::KeyAction;
        match action {
            KeyAction::Clear => DockIntent::ReleaseStatus,
            action @ (KeyAction::Insert(_) | KeyAction::ModifiedSpace | KeyAction::Paste(_)) => {
                DockIntent::ReleaseThen(action)
            }
            _ => DockIntent::None,
        }
    }

    fn rows(&self, content_w: u16) -> u16 {
        let rows = body(&status_text(self.status), content_w, Style::default()).len();
        u16::try_from(rows.max(1)).unwrap_or(u16::MAX)
    }

    fn render(&self, frame: &mut Frame, title: DockTitle, area: Rect) {
        let (label, title_role, text_role) = match self.status.level {
            NoticeLevel::Warn => ("WARN", Role::Warn, Role::Assistant),
            NoticeLevel::Error => ("ERROR", Role::ToolErr, Role::ToolErr),
            // `DockState::offer` 不接 Info；这一支只为穷尽匹配，沿用对话记录中的暗色。
            NoticeLevel::Info => ("INFO", Role::DimMeta, Role::DimMeta),
        };
        title.render(
            frame,
            title_label(label, title_role),
            vec![Span::raw("Esc 关闭").bold()],
        );
        let shown = body(&status_text(self.status), area.width, role_style(text_role));
        frame.render_widget(Paragraph::new(shown), area);
    }
}
