// Copyright 2026 Ast Rin
// SPDX-License-Identifier: Apache-2.0

//! 输入区实时 `/` 本地命令补全。

use crate::input::{InputBuffer, InputItem, push_item};

pub(crate) const MAX_VISIBLE_SUGGESTIONS: usize = 6;

pub(crate) struct SlashSpec {
    pub(crate) command: &'static str,
    pub(crate) aliases: &'static [&'static str],
    pub(crate) description: &'static str,
}

pub(crate) const SLASH_COMMANDS: &[SlashSpec] = &[
    SlashSpec {
        command: "/model",
        aliases: &[],
        description: "修改当前会话的模型",
    },
    SlashSpec {
        command: "/effort",
        aliases: &[],
        description: "修改当前会话的推理档位",
    },
    SlashSpec {
        command: "/help",
        aliases: &["/?"],
        description: "显示命令与按键说明",
    },
    SlashSpec {
        command: "/reconnect",
        aliases: &[],
        description: "只重连观察，不恢复或重新提交",
    },
    SlashSpec {
        command: "/quit",
        aliases: &["/exit", "/q"],
        description: "退出界面",
    },
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Trigger {
    pub(crate) start_col: usize,
    pub(crate) end_col: usize,
    pub(crate) query: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AcceptMode {
    Tab,
    Submit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AcceptOutcome {
    /// 执行内置 slash 命令（例如 `/model`、`/help`、`/quit`）。
    RunBuiltin(&'static str),
    /// 已在输入缓冲中原地替换补全文本，不提交。
    Completed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SuggestionRow {
    pub(crate) command: &'static str,
    pub(crate) description: &'static str,
    pub(crate) selected: bool,
}

pub(crate) struct SuggestionView {
    pub(crate) rows: Vec<SuggestionRow>,
}

#[derive(Default)]
pub(crate) struct CompletionState {
    cursor: usize,
    last_trigger: Option<(usize, String)>,
    dismissed: Option<(usize, String)>,
}

impl CompletionState {
    /// 根据当前输入缓冲同步 `/` 命令触发状态。
    pub(crate) fn sync(&mut self, input: &InputBuffer) {
        let Some(trigger) = active_trigger(input) else {
            self.last_trigger = None;
            self.dismissed = None;
            self.cursor = 0;
            return;
        };
        let key = (trigger.start_col, trigger.query);
        if self.dismissed.as_ref().is_some_and(|d| d != &key) {
            self.dismissed = None;
        }
        if self.last_trigger.as_ref() != Some(&key) {
            self.cursor = 0;
            self.last_trigger = Some(key);
        }
    }

    fn candidates(&self, input: &InputBuffer) -> Option<(Trigger, Vec<&'static SlashSpec>)> {
        let trigger = active_trigger(input)?;
        let key = (trigger.start_col, trigger.query.clone());
        if self.dismissed.as_ref() == Some(&key) {
            return None;
        }
        Some((trigger.clone(), match_slash(&trigger.query)))
    }

    /// 当前是否有展开的 `/` 命令补全列表。
    pub(crate) fn view(&self, input: &InputBuffer) -> Option<SuggestionView> {
        let (_, items) = self.candidates(input)?;
        if items.is_empty() {
            return None;
        }
        let total = items.len();
        let selected = self.cursor.min(total - 1);
        let window = MAX_VISIBLE_SUGGESTIONS.min(total);
        let start = selected.saturating_sub(window.saturating_sub(1));
        let rows = items
            .into_iter()
            .enumerate()
            .skip(start)
            .take(window)
            .map(|(idx, spec)| SuggestionRow {
                command: spec.command,
                description: spec.description,
                selected: idx == selected,
            })
            .collect();
        Some(SuggestionView { rows })
    }

    #[cfg(test)]
    pub(crate) fn is_open(&self, input: &InputBuffer) -> bool {
        self.view(input).is_some()
    }

    pub(crate) fn dismiss(&mut self, input: &InputBuffer) -> bool {
        if self.view(input).is_none() {
            return false;
        }
        if let Some(trigger) = active_trigger(input) {
            self.dismissed = Some((trigger.start_col, trigger.query));
            return true;
        }
        false
    }

    /// 翻看输入历史载入整条记录时抑制自动弹出补全，避免阻断连续按 ↑/↓ 翻阅历史；
    /// 用户随后编辑该行时自动恢复补全。
    pub(crate) fn suppress_for(&mut self, input: &InputBuffer) {
        if let Some(trigger) = active_trigger(input) {
            let key = (trigger.start_col, trigger.query);
            self.last_trigger = Some(key.clone());
            self.dismissed = Some(key);
            self.cursor = 0;
        } else {
            self.last_trigger = None;
            self.dismissed = None;
            self.cursor = 0;
        }
    }

    pub(crate) fn move_up(&mut self, input: &InputBuffer) -> bool {
        let Some((_, items)) = self.candidates(input) else {
            return false;
        };
        if items.is_empty() {
            return false;
        }
        let clamped = self.cursor.min(items.len() - 1);
        self.cursor = clamped.saturating_sub(1);
        true
    }

    pub(crate) fn move_down(&mut self, input: &InputBuffer) -> bool {
        let Some((_, items)) = self.candidates(input) else {
            return false;
        };
        if items.is_empty() {
            return false;
        }
        let last = items.len() - 1;
        self.cursor = self.cursor.min(last).saturating_add(1).min(last);
        true
    }

    pub(crate) fn accept(
        &mut self,
        input: &mut InputBuffer,
        mode: AcceptMode,
    ) -> Option<AcceptOutcome> {
        let (trigger, items) = self.candidates(input)?;
        let chosen = items.get(self.cursor.min(items.len().saturating_sub(1)))?;
        match mode {
            AcceptMode::Submit => {
                self.dismissed = None;
                self.cursor = 0;
                Some(AcceptOutcome::RunBuiltin(chosen.command))
            }
            AcceptMode::Tab => {
                replace_span(input, trigger.start_col, trigger.end_col, chosen.command);
                self.dismissed = Some((trigger.start_col, chosen.command[1..].to_owned()));
                self.cursor = 0;
                Some(AcceptOutcome::Completed)
            }
        }
    }

    pub(crate) fn is_slash_mode(&self, input: &InputBuffer) -> bool {
        if let Some((_, items)) = self.candidates(input)
            && !items.is_empty()
        {
            return true;
        }
        if input.lines.len() != 1
            || !input.lines[0]
                .iter()
                .all(|item| matches!(item, InputItem::Text(_)))
        {
            return false;
        }
        let raw = input.text();
        let Some(rest) = raw.trim().strip_prefix('/') else {
            return false;
        };
        !rest.contains(char::is_whitespace) && !rest.contains('/') && !match_slash(rest).is_empty()
    }
}

/// 单行纯文本输入以 `/` 起头且仍在首词中时触发 slash 命令补全；出现第二个 `/` 视为文件路径。
pub(crate) fn active_trigger(input: &InputBuffer) -> Option<Trigger> {
    if input.lines.len() != 1 {
        return None;
    }
    let line = input.lines.first()?;
    if !line.iter().all(|item| matches!(item, InputItem::Text(_))) {
        return None;
    }
    let chars: Vec<char> = line
        .iter()
        .filter_map(|item| match item {
            InputItem::Text(text) => Some(text.chars()),
            InputItem::Image(_) | InputItem::Pasted(_) => None,
        })
        .flatten()
        .collect();
    let (_, cursor_col) = input.cursor;
    let cursor_col = cursor_col.min(chars.len());
    let first_idx = chars.iter().position(|c| !c.is_whitespace())?;
    if chars[first_idx] != '/' || cursor_col <= first_idx {
        return None;
    }
    if chars[first_idx..cursor_col]
        .iter()
        .any(|c| c.is_whitespace())
    {
        return None;
    }
    let mut end_col = cursor_col;
    while let Some(&c) = chars.get(end_col) {
        if c.is_whitespace() {
            break;
        }
        end_col += 1;
    }
    if chars[end_col..].iter().any(|c| !c.is_whitespace()) {
        return None;
    }
    let query: String = chars[first_idx + 1..cursor_col].iter().collect();
    if query.contains('/') {
        return None;
    }
    Some(Trigger {
        start_col: first_idx,
        end_col,
        query,
    })
}

fn replace_span(input: &mut InputBuffer, start_col: usize, end_col: usize, replacement: &str) {
    let mut prefix = Vec::new();
    let mut suffix = Vec::new();
    let mut pos = 0usize;
    for item in &input.lines[0] {
        if let InputItem::Text(text) = item {
            for ch in text.chars() {
                if pos < start_col {
                    push_item(&mut prefix, InputItem::Text(ch.to_string()));
                } else if pos >= end_col {
                    push_item(&mut suffix, InputItem::Text(ch.to_string()));
                }
                pos += 1;
            }
        }
    }
    let inserted_chars = replacement.chars().count();
    push_item(&mut prefix, InputItem::Text(replacement.to_owned()));
    for item in suffix {
        push_item(&mut prefix, item);
    }
    input.lines[0] = prefix;
    input.cursor = (0, start_col + inserted_chars);
}

fn match_slash(query: &str) -> Vec<&'static SlashSpec> {
    let q = query.to_ascii_lowercase();
    let mut scored: Vec<(i32, usize, &'static SlashSpec)> = SLASH_COMMANDS
        .iter()
        .enumerate()
        .filter_map(|(idx, spec)| {
            let name = &spec.command[1..];
            let score = if q.is_empty() {
                100
            } else if name == q || spec.aliases.iter().any(|a| a[1..] == q) {
                1000
            } else if name.starts_with(&q) || spec.aliases.iter().any(|a| a[1..].starts_with(&q)) {
                800
            } else if name.contains(&q) {
                400
            } else {
                return None;
            };
            Some((score, idx, spec))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, _, spec)| spec).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slash_trigger_ignores_paths_and_supports_tab_enter_and_esc() {
        let mut state = CompletionState::default();
        let mut buf = InputBuffer::new();

        buf.set_text("/mo");
        state.sync(&buf);
        assert_eq!(
            active_trigger(&buf),
            Some(Trigger {
                start_col: 0,
                end_col: 3,
                query: "mo".into(),
            })
        );
        assert!(state.is_open(&buf));
        assert!(state.is_slash_mode(&buf));

        // 绝对路径出现第二个 `/` 时不再当作命令触发。
        buf.set_text("/home/user/file.rs");
        state.sync(&buf);
        assert_eq!(active_trigger(&buf), None);
        assert!(!state.is_slash_mode(&buf));

        // Esc 仅收起补全菜单，不清空输入；继续编辑后重新展开。
        buf.set_text("/e");
        state.sync(&buf);
        assert!(state.is_open(&buf));
        assert!(state.dismiss(&buf));
        assert!(!state.is_open(&buf), "Esc 后当前触发词保持收起");
        assert_eq!(buf.text(), "/e", "Esc 收起补全不得清空输入");
        assert!(state.is_slash_mode(&buf), "仍匹配本地命令时标题保持 SLASH");
        buf.insert_char('f');
        state.sync(&buf);
        assert!(state.is_open(&buf), "继续编辑后补全重新展开");

        // Tab 将前缀补全为完整命令并自动收起候选；Enter 直接返回 RunBuiltin。
        assert_eq!(
            state.accept(&mut buf, AcceptMode::Tab),
            Some(AcceptOutcome::Completed)
        );
        assert_eq!(buf.text(), "/effort");
        assert!(!state.is_open(&buf));
        assert!(state.is_slash_mode(&buf));

        buf.set_text("/?");
        state.sync(&buf);
        assert_eq!(
            state.accept(&mut buf, AcceptMode::Submit),
            Some(AcceptOutcome::RunBuiltin("/help"))
        );
    }
}
