// Copyright 2026 Ast Rin
// SPDX-License-Identifier: Apache-2.0

use std::ffi::OsString;
use std::io::Write;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use lattice_local::{ImageRef, UserInputPart};

pub(crate) const PASTE_FOLD_LINES: usize = 5;
pub(crate) const PASTE_FOLD_CHARS: usize = 400;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ImageSource {
    File(PathBuf),
    Temp(PathBuf),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingImage {
    pub(crate) meta: ImageRef,
    pub(crate) source: ImageSource,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum InputItem {
    Text(String),
    Image(PendingImage),
    /// 多行或超长粘贴折叠成的单个内联原子，提交或读取全文时无损展开为原始文字。
    Pasted(String),
}

pub(crate) fn format_pasted_marker(ordinal: std::num::NonZeroUsize, text: &str) -> String {
    let lines = text.split('\n').count();
    if lines >= 2 {
        format!("[PASTED {} \u{00b7} {lines} 行]", ordinal.get())
    } else {
        format!(
            "[PASTED {} \u{00b7} {} 字符]",
            ordinal.get(),
            char_len(text)
        )
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct InputBuffer {
    pub(crate) lines: Vec<Vec<InputItem>>,
    /// `(行下标, 行内逻辑光标位置)`：文字每字符计 1，图片原子与折叠粘贴原子各计 1。
    pub(crate) cursor: (usize, usize),
}

impl Default for InputBuffer {
    fn default() -> Self {
        Self::new()
    }
}

pub(crate) fn push_part<I>(parts: &mut Vec<UserInputPart<I>>, part: UserInputPart<I>) {
    match part {
        UserInputPart::Text { text } if text.is_empty() => {}
        UserInputPart::Text { text } => {
            if let Some(UserInputPart::Text { text: previous }) = parts.last_mut() {
                previous.push_str(&text);
            } else {
                parts.push(UserInputPart::Text { text });
            }
        }
        image @ UserInputPart::Image { .. } => parts.push(image),
    }
}

pub(crate) fn push_item(items: &mut Vec<InputItem>, item: InputItem) {
    match item {
        InputItem::Text(text) if text.is_empty() => {}
        InputItem::Text(text) => {
            if let Some(InputItem::Text(previous)) = items.last_mut() {
                previous.push_str(&text);
            } else {
                items.push(InputItem::Text(text));
            }
        }
        atom @ (InputItem::Image(_) | InputItem::Pasted(_)) => items.push(atom),
    }
}

fn line_len(line: &[InputItem]) -> usize {
    line.iter()
        .map(|item| match item {
            InputItem::Text(text) => char_len(text),
            InputItem::Image(_) | InputItem::Pasted(_) => 1,
        })
        .sum()
}

fn split_line(line: &[InputItem], col: usize) -> (Vec<InputItem>, Vec<InputItem>) {
    let mut left = Vec::new();
    let mut right = Vec::new();
    let mut remaining = col;
    for item in line {
        if remaining == 0 {
            push_item(&mut right, item.clone());
            continue;
        }
        match item {
            InputItem::Text(text) => {
                let len = char_len(text);
                if remaining >= len {
                    remaining -= len;
                    push_item(&mut left, InputItem::Text(text.clone()));
                } else {
                    let (l, r) = split_at_char(text, remaining);
                    remaining = 0;
                    push_item(&mut left, InputItem::Text(l.to_owned()));
                    push_item(&mut right, InputItem::Text(r.to_owned()));
                }
            }
            atom @ (InputItem::Image(_) | InputItem::Pasted(_)) => {
                remaining -= 1;
                left.push(atom.clone());
            }
        }
    }
    (left, right)
}

impl InputBuffer {
    pub(crate) fn new() -> Self {
        Self {
            lines: vec![Vec::new()],
            cursor: (0, 0),
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.lines.len() == 1 && self.lines[0].is_empty()
    }

    pub(crate) fn is_blank(&self) -> bool {
        self.image_count() == 0 && self.text().trim().is_empty()
    }

    pub(crate) fn image_count(&self) -> usize {
        self.lines
            .iter()
            .flatten()
            .filter(|item| matches!(item, InputItem::Image(_)))
            .count()
    }

    #[cfg(test)]
    pub(crate) fn pasted_count(&self) -> usize {
        self.lines
            .iter()
            .flatten()
            .filter(|item| matches!(item, InputItem::Pasted(_)))
            .count()
    }

    pub(crate) fn image_refs(&self) -> Vec<ImageRef> {
        self.lines
            .iter()
            .flatten()
            .filter_map(|item| match item {
                InputItem::Image(image) => Some(image.meta),
                InputItem::Text(_) | InputItem::Pasted(_) => None,
            })
            .collect()
    }

    pub(crate) fn text(&self) -> String {
        self.lines
            .iter()
            .map(|line| {
                let mut out = String::new();
                for item in line {
                    match item {
                        InputItem::Text(text) | InputItem::Pasted(text) => out.push_str(text),
                        InputItem::Image(_) => {}
                    }
                }
                out
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub(crate) fn parts(&self) -> Vec<UserInputPart<PendingImage>> {
        let mut out = Vec::new();
        for (index, line) in self.lines.iter().enumerate() {
            if index > 0 {
                push_part(
                    &mut out,
                    UserInputPart::Text {
                        text: "\n".to_owned(),
                    },
                );
            }
            for item in line {
                match item {
                    InputItem::Text(text) | InputItem::Pasted(text) => {
                        push_part(&mut out, UserInputPart::Text { text: text.clone() })
                    }
                    InputItem::Image(image) => push_part(
                        &mut out,
                        UserInputPart::Image {
                            image: image.clone(),
                        },
                    ),
                }
            }
        }
        out
    }

    pub(crate) fn set_text(&mut self, text: &str) {
        self.lines = if text.is_empty() {
            vec![Vec::new()]
        } else {
            text.split('\n')
                .map(|line| {
                    if line.is_empty() {
                        Vec::new()
                    } else {
                        vec![InputItem::Text(line.to_owned())]
                    }
                })
                .collect()
        };
        self.move_to_end();
    }

    pub(crate) fn move_to_end(&mut self) {
        let last = self.lines.len() - 1;
        self.cursor = (last, line_len(&self.lines[last]));
    }

    pub(crate) fn clear(&mut self) {
        self.lines = vec![Vec::new()];
        self.cursor = (0, 0);
    }

    pub(crate) fn insert_char(&mut self, c: char) {
        let (row, col) = self.cursor;
        let (mut left, right) = split_line(&self.lines[row], col);
        push_item(&mut left, InputItem::Text(c.to_string()));
        for item in right {
            push_item(&mut left, item);
        }
        self.lines[row] = left;
        self.cursor.1 += 1;
    }

    pub(crate) fn insert_image(&mut self, image: PendingImage) {
        let (row, col) = self.cursor;
        let (mut left, right) = split_line(&self.lines[row], col);
        left.push(InputItem::Image(image));
        for item in right {
            push_item(&mut left, item);
        }
        self.lines[row] = left;
        self.cursor.1 += 1;
    }

    pub(crate) fn insert_pasted(&mut self, text: String) {
        let (row, col) = self.cursor;
        let (mut left, right) = split_line(&self.lines[row], col);
        left.push(InputItem::Pasted(text));
        for item in right {
            push_item(&mut left, item);
        }
        self.lines[row] = left;
        self.cursor.1 += 1;
    }

    /// 原样逐行展开插入粘贴文字（不折叠、不提交）。
    pub(crate) fn insert_paste(&mut self, text: &str) {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let mut parts = text.split('\n');
        if let Some(first) = parts.next() {
            for c in first.chars() {
                self.insert_char(c);
            }
        }
        for part in parts {
            self.newline();
            for c in part.chars() {
                self.insert_char(c);
            }
        }
    }

    /// 按行数（≥ 5 行）或字符数（≥ 400 字符）阈值决定折叠为内联粘贴原子或逐行插入。
    pub(crate) fn paste_text(&mut self, raw: &str) {
        let text = raw.replace("\r\n", "\n").replace('\r', "\n");
        if text.is_empty() {
            return;
        }
        if text.split('\n').count() >= PASTE_FOLD_LINES || char_len(&text) >= PASTE_FOLD_CHARS {
            self.insert_pasted(text);
        } else {
            self.insert_paste(&text);
        }
    }

    /// 将紧邻光标左侧（优先）或右侧的折叠粘贴原子原地展开为普通多行文字。
    pub(crate) fn expand_pasted_at_cursor(&mut self) -> bool {
        let (row, col) = self.cursor;
        if col > 0 {
            let (mut left, right) = split_line(&self.lines[row], col);
            if matches!(left.last(), Some(InputItem::Pasted(_))) {
                let Some(InputItem::Pasted(text)) = left.pop() else {
                    unreachable!();
                };
                self.lines[row] = left;
                self.cursor = (row, col - 1);
                self.insert_paste(&text);
                let end_cursor = self.cursor;
                for item in right {
                    push_item(&mut self.lines[end_cursor.0], item);
                }
                self.cursor = end_cursor;
                return true;
            }
        }
        if col < line_len(&self.lines[row]) {
            let (left, right) = split_line(&self.lines[row], col);
            let mut iter = right.into_iter();
            if let Some(InputItem::Pasted(text)) = iter.next() {
                self.lines[row] = left;
                self.cursor = (row, col);
                self.insert_paste(&text);
                let end_cursor = self.cursor;
                for item in iter {
                    push_item(&mut self.lines[end_cursor.0], item);
                }
                self.cursor = end_cursor;
                return true;
            }
        }
        false
    }

    /// 主输入区的粘贴入口：可识别为本机受支持图片文件且单张及加入后的单轮张数、
    /// 总量均合规时插入图片原子，图片超限时返回错误，其余按文字粘贴（超阈值自动折叠）。
    pub(crate) fn paste(&mut self, raw: &str) -> lattice_local::Result<()> {
        if let Some(path) = pasted_path(raw) {
            let existing = self.image_refs();
            if let Some(meta) = lattice_local::probe_image_file(&path, &existing)? {
                self.insert_image(PendingImage {
                    meta,
                    source: ImageSource::File(path),
                });
                return Ok(());
            }
        }
        self.paste_text(raw);
        Ok(())
    }

    pub(crate) fn newline(&mut self) {
        let (row, col) = self.cursor;
        let (left, right) = split_line(&self.lines[row], col);
        self.lines[row] = left;
        self.lines.insert(row + 1, right);
        self.cursor = (row + 1, 0);
    }

    pub(crate) fn backspace(&mut self) {
        let (row, col) = self.cursor;
        if col > 0 {
            let (mut left, right) = split_line(&self.lines[row], col);
            if let Some(InputItem::Text(mut text)) = left.pop() {
                text.pop();
                push_item(&mut left, InputItem::Text(text));
            }
            for item in right {
                push_item(&mut left, item);
            }
            self.lines[row] = left;
            self.cursor.1 -= 1;
        } else if row > 0 {
            let current = self.lines.remove(row);
            self.cursor.0 -= 1;
            self.cursor.1 = line_len(&self.lines[self.cursor.0]);
            for item in current {
                push_item(&mut self.lines[self.cursor.0], item);
            }
        }
    }

    pub(crate) fn delete(&mut self) {
        let (row, col) = self.cursor;
        if col < line_len(&self.lines[row]) {
            let (mut left, right) = split_line(&self.lines[row], col);
            let mut iter = right.into_iter();
            if let Some(InputItem::Text(text)) = iter.next() {
                let (_, rest) = split_at_char(&text, 1);
                push_item(&mut left, InputItem::Text(rest.into()));
            }
            for item in iter {
                push_item(&mut left, item);
            }
            self.lines[row] = left;
        } else if row + 1 < self.lines.len() {
            let next = self.lines.remove(row + 1);
            for item in next {
                push_item(&mut self.lines[row], item);
            }
        }
    }

    pub(crate) fn move_left(&mut self) {
        if self.cursor.1 > 0 {
            self.cursor.1 -= 1;
        } else if self.cursor.0 > 0 {
            self.cursor.0 -= 1;
            self.cursor.1 = line_len(&self.lines[self.cursor.0]);
        }
    }

    pub(crate) fn move_right(&mut self) {
        let len = line_len(&self.lines[self.cursor.0]);
        if self.cursor.1 < len {
            self.cursor.1 += 1;
        } else if self.cursor.0 + 1 < self.lines.len() {
            self.cursor = (self.cursor.0 + 1, 0);
        }
    }

    pub(crate) fn home(&mut self) {
        self.cursor.1 = 0;
    }

    pub(crate) fn end(&mut self) {
        self.cursor.1 = line_len(&self.lines[self.cursor.0]);
    }

    fn delete_col_range(&mut self, row: usize, start: usize, end: usize) -> bool {
        if start >= end {
            return false;
        }
        let (mut left, rest) = split_line(&self.lines[row], start);
        let (_, right) = split_line(&rest, end - start);
        for item in right {
            push_item(&mut left, item);
        }
        self.lines[row] = left;
        self.cursor = (row, start);
        true
    }

    pub(crate) fn move_word_left(&mut self) {
        let (row, col) = self.cursor;
        if col > 0 {
            self.cursor.1 = word_left_col(&line_atoms(&self.lines[row]), col);
        } else if row > 0 {
            self.cursor = (row - 1, line_len(&self.lines[row - 1]));
        }
    }

    pub(crate) fn move_word_right(&mut self) {
        let (row, col) = self.cursor;
        let atoms = line_atoms(&self.lines[row]);
        if col < atoms.len() {
            self.cursor.1 = word_right_col(&atoms, col);
        } else if row + 1 < self.lines.len() {
            self.cursor = (row + 1, 0);
        }
    }

    pub(crate) fn delete_word_back(&mut self) -> bool {
        let (row, col) = self.cursor;
        if col > 0 {
            let start = word_left_col(&line_atoms(&self.lines[row]), col);
            self.delete_col_range(row, start, col)
        } else if row > 0 {
            self.backspace();
            true
        } else {
            false
        }
    }

    pub(crate) fn delete_word_forward(&mut self) -> bool {
        let (row, col) = self.cursor;
        let atoms = line_atoms(&self.lines[row]);
        if col < atoms.len() {
            let end = word_right_col(&atoms, col);
            self.delete_col_range(row, col, end)
        } else if row + 1 < self.lines.len() {
            self.delete();
            true
        } else {
            false
        }
    }

    pub(crate) fn delete_to_line_start(&mut self) -> bool {
        let (row, col) = self.cursor;
        self.delete_col_range(row, 0, col)
    }

    pub(crate) fn delete_to_line_end(&mut self) -> bool {
        let (row, col) = self.cursor;
        let len = line_len(&self.lines[row]);
        if col < len {
            self.delete_col_range(row, col, len)
        } else if row + 1 < self.lines.len() {
            let next = self.lines.remove(row + 1);
            for item in next {
                push_item(&mut self.lines[row], item);
            }
            true
        } else {
            false
        }
    }

    /// 光标位于当前逻辑行行尾且前一单位为字符 `\` 时，删去该 `\` 并换行。
    pub(crate) fn backslash_newline(&mut self) -> bool {
        let (row, col) = self.cursor;
        let line = &self.lines[row];
        if col == line_len(line)
            && matches!(line.last(), Some(InputItem::Text(text)) if text.ends_with('\\'))
        {
            self.backspace();
            self.newline();
            true
        } else {
            false
        }
    }

    /// Logical line count. The draw path deliberately does **not** use this:
    /// it reserves *wrapped* rows via `Dock::height`, so a long
    /// single line still gets the height it actually occupies.
    #[cfg(test)]
    pub(crate) fn rows(&self) -> usize {
        self.lines.len().max(1)
    }
}

impl InputBuffer {
    /// 纯文本编辑，不解释提交、焦点、历史或草稿归属；输入区与评论编辑器共用。
    /// 返回本次动作是否修改了缓冲内容。
    pub(crate) fn edit(&mut self, action: &KeyAction, width: u16) -> bool {
        match action {
            KeyAction::Insert(c) => {
                self.insert_char(*c);
                true
            }
            KeyAction::ModifiedSpace => {
                self.insert_char(' ');
                true
            }
            KeyAction::Paste(text) => {
                self.paste_text(text);
                !text.is_empty()
            }
            KeyAction::ExpandPaste => self.expand_pasted_at_cursor(),
            KeyAction::Newline => {
                self.newline();
                true
            }
            KeyAction::Backspace => {
                let at_start = self.cursor == (0, 0);
                self.backspace();
                !at_start
            }
            KeyAction::Delete | KeyAction::DeleteForward => {
                let at_end = self.cursor.0 + 1 == self.lines.len()
                    && self.cursor.1 == line_len(&self.lines[self.cursor.0]);
                self.delete();
                !at_end
            }
            KeyAction::DeleteWordBack => self.delete_word_back(),
            KeyAction::DeleteWordForward => self.delete_word_forward(),
            KeyAction::DeleteToLineStart => self.delete_to_line_start(),
            KeyAction::DeleteToLineEnd => self.delete_to_line_end(),
            KeyAction::Left => {
                self.move_left();
                false
            }
            KeyAction::Right => {
                self.move_right();
                false
            }
            KeyAction::WordLeft => {
                self.move_word_left();
                false
            }
            KeyAction::WordRight => {
                self.move_word_right();
                false
            }
            KeyAction::Home => {
                self.home();
                false
            }
            KeyAction::End => {
                self.end();
                false
            }
            KeyAction::Up | KeyAction::Down => {
                crate::view::move_input_vertical(self, width, matches!(action, KeyAction::Down));
                false
            }
            _ => false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AtomKind {
    Space,
    Ident,
    Cjk,
    Punct,
    Atom,
}

fn is_cjk(ch: char) -> bool {
    matches!(
        ch,
        '\u{3040}'..='\u{30FF}'
            | '\u{31F0}'..='\u{31FF}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{AC00}'..='\u{D7AF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{20000}'..='\u{2FA1F}'
    )
}

fn classify_char(ch: char) -> AtomKind {
    if ch.is_whitespace() {
        AtomKind::Space
    } else if is_cjk(ch) {
        AtomKind::Cjk
    } else if ch.is_alphanumeric() || ch == '_' {
        AtomKind::Ident
    } else {
        AtomKind::Punct
    }
}

fn line_atoms(line: &[InputItem]) -> Vec<AtomKind> {
    let mut atoms = Vec::new();
    for item in line {
        match item {
            InputItem::Text(text) => atoms.extend(text.chars().map(classify_char)),
            InputItem::Image(_) | InputItem::Pasted(_) => atoms.push(AtomKind::Atom),
        }
    }
    atoms
}

fn word_left_col(atoms: &[AtomKind], mut col: usize) -> usize {
    col = col.min(atoms.len());
    while col > 0 && atoms[col - 1] == AtomKind::Space {
        col -= 1;
    }
    if col == 0 {
        return 0;
    }
    let target = atoms[col - 1];
    col -= 1;
    if target == AtomKind::Atom {
        return col;
    }
    while col > 0 && atoms[col - 1] == target {
        col -= 1;
    }
    col
}

fn word_right_col(atoms: &[AtomKind], mut col: usize) -> usize {
    let len = atoms.len();
    col = col.min(len);
    while col < len && atoms[col] == AtomKind::Space {
        col += 1;
    }
    if col >= len {
        return len;
    }
    let target = atoms[col];
    col += 1;
    if target == AtomKind::Atom {
        return col;
    }
    while col < len && atoms[col] == target {
        col += 1;
    }
    col
}

/// 单行且不以制表符开头的记录按原文写一行，兼容旧版 `repl_history.txt`；
/// 含换行、回车或以制表符开头的记录加前导 `\t` 并转义 `\`、`\n`、`\r`，保证多行无损往返。
fn encode_history_entry(entry: &str) -> String {
    if !entry.starts_with('\t') && !entry.contains(['\n', '\r']) {
        return entry.to_owned();
    }
    let mut out = String::with_capacity(entry.len() + 4);
    out.push('\t');
    for ch in entry.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            other => out.push(other),
        }
    }
    out
}

fn decode_history_entry(line: &str) -> String {
    let Some(escaped) = line.strip_prefix('\t') else {
        return line.to_owned();
    };
    let mut out = String::with_capacity(escaped.len());
    let mut chars = escaped.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

pub(crate) struct History {
    entries: Vec<String>,
    /// `None` 表示当前不在翻看历史。
    cursor: Option<usize>,
    /// 开始翻看历史前暂存的输入缓冲（含文字、待发图片与光标），翻到底时完整还原。
    draft: Option<InputBuffer>,
    path: PathBuf,
}

impl History {
    /// 读取 `session_dir/repl_history.txt`：无前导 `\t` 的旧版单行记录按原文读取，
    /// 带前导 `\t` 的转义记录解码还原多行内容。
    pub(crate) fn load(session_dir: &Path) -> Self {
        let path = session_dir.join("repl_history.txt");
        let entries = std::fs::read_to_string(&path)
            .map(|s| {
                s.lines()
                    .filter(|l| !l.is_empty())
                    .map(decode_history_entry)
                    .collect()
            })
            .unwrap_or_default();
        Self {
            entries,
            cursor: None,
            draft: None,
            path,
        }
    }

    pub(crate) fn push(&mut self, entry: &str) {
        if entry.is_empty() {
            self.reset();
            return;
        }
        self.entries.push(entry.to_string());
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
        {
            let encoded = encode_history_entry(entry);
            let _ = writeln!(file, "{encoded}");
        }
        self.reset();
    }

    #[cfg(test)]
    pub(crate) fn prev(&mut self) -> Option<&str> {
        if self.entries.is_empty() {
            return None;
        }
        let idx = match self.cursor {
            None => self.entries.len() - 1,
            Some(0) => 0,
            Some(i) => i - 1,
        };
        self.cursor = Some(idx);
        self.entries.get(idx).map(String::as_str)
    }

    pub(crate) fn reset(&mut self) {
        self.cursor = None;
        self.draft = None;
    }

    /// 向上翻看更早一条输入历史；首次进入历史翻看时暂存当前未发草稿。
    pub(crate) fn step_prev(&mut self, input: &mut InputBuffer) {
        if self.entries.is_empty() {
            return;
        }
        let idx = match self.cursor {
            None => {
                self.draft = Some(input.clone());
                self.entries.len() - 1
            }
            Some(0) => return,
            Some(i) => i - 1,
        };
        self.cursor = Some(idx);
        input.set_text(&self.entries[idx]);
    }

    /// 向下翻看更新一条输入历史；越过最新一条时还原暂存的未发草稿。
    pub(crate) fn step_next(&mut self, input: &mut InputBuffer) {
        let Some(idx) = self.cursor else {
            return;
        };
        if idx + 1 < self.entries.len() {
            self.cursor = Some(idx + 1);
            input.set_text(&self.entries[idx + 1]);
        } else {
            self.cursor = None;
            *input = self.draft.take().unwrap_or_default();
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum KeyAction {
    Insert(char),
    ModifiedSpace,
    Paste(String),
    ClipboardPaste,
    Complete,
    ExpandPaste,
    ExternalEdit,
    Newline,
    Submit,
    Backspace,
    Delete,
    DeleteForward,
    DeleteWordBack,
    DeleteWordForward,
    DeleteToLineStart,
    DeleteToLineEnd,
    Left,
    Right,
    WordLeft,
    WordRight,
    Home,
    End,
    Up,
    Down,
    BrowseUp,
    BrowseDown,
    HistoryPrev,
    HistoryNext,
    ScrollPageUp,
    ScrollPageDown,
    ScrollHalfPageUp,
    ScrollHalfPageDown,
    ScrollToTop,
    ScrollToBottom,
    CopyLatestReply,
    ToggleReasoning,
    ToggleTools,
    Clear,
    /// First Ctrl+C.
    CancelOrClear,
    /// 输入为空时的 Ctrl+D：有未发送的评论草稿时要求再按一次确认。
    Quit,
    /// `CTRL_C_WINDOW` 内的第二次 Ctrl+C：连按本身就是确认，直接退出。
    ForceQuit,
    Ignored,
}

pub(crate) const CTRL_C_WINDOW: Duration = Duration::from_secs(2);

/// 按键到动作的纯映射。带 Shift 修饰的 Enter 一律换行；终端只在启用 kitty keyboard protocol
/// 等能区分修饰键的模式下才会报出这个修饰，其余终端的 Shift+Enter 与 Enter 相同。
pub(crate) fn resolve_key(key: KeyEvent, buffer_empty: bool) -> KeyAction {
    if key.kind != KeyEventKind::Press {
        return KeyAction::Ignored;
    }
    let mods = key.modifiers;
    match key.code {
        KeyCode::Enter if mods.intersects(KeyModifiers::ALT | KeyModifiers::SHIFT) => {
            KeyAction::Newline
        }
        KeyCode::Enter => KeyAction::Submit,
        KeyCode::Char('\u{1}') if !mods.contains(KeyModifiers::SHIFT) => KeyAction::Home,
        KeyCode::Char('\u{2}') if !mods.contains(KeyModifiers::SHIFT) => KeyAction::Left,
        KeyCode::Char('\u{3}') if !mods.contains(KeyModifiers::SHIFT) => KeyAction::CancelOrClear,
        KeyCode::Char('\u{4}') if !mods.contains(KeyModifiers::SHIFT) => ctrl_d(buffer_empty),
        KeyCode::Char('\u{5}') if !mods.contains(KeyModifiers::SHIFT) => KeyAction::End,
        KeyCode::Char('\u{6}') if !mods.contains(KeyModifiers::SHIFT) => KeyAction::Right,
        KeyCode::Char('\u{7}') if !mods.contains(KeyModifiers::SHIFT) => KeyAction::ExternalEdit,
        KeyCode::Char('\u{8}') if !mods.contains(KeyModifiers::SHIFT) => KeyAction::Backspace,
        KeyCode::Char('\n') => KeyAction::Newline,
        KeyCode::Char('\u{b}') if !mods.contains(KeyModifiers::SHIFT) => KeyAction::DeleteToLineEnd,
        KeyCode::Char('\u{e}') if !mods.contains(KeyModifiers::SHIFT) => KeyAction::HistoryNext,
        KeyCode::Char('\u{f}') if !mods.contains(KeyModifiers::SHIFT) => KeyAction::ToggleReasoning,
        KeyCode::Char('\u{10}') if !mods.contains(KeyModifiers::SHIFT) => KeyAction::HistoryPrev,
        KeyCode::Char('\u{14}') if !mods.contains(KeyModifiers::SHIFT) => KeyAction::ToggleTools,
        KeyCode::Char('\u{15}') if !mods.contains(KeyModifiers::SHIFT) => {
            KeyAction::DeleteToLineStart
        }
        KeyCode::Char('\u{16}') if !mods.contains(KeyModifiers::SHIFT) => KeyAction::ClipboardPaste,
        KeyCode::Char('\u{17}') if !mods.contains(KeyModifiers::SHIFT) => KeyAction::DeleteWordBack,
        KeyCode::Char('\u{19}') if !mods.contains(KeyModifiers::SHIFT) => {
            KeyAction::CopyLatestReply
        }
        KeyCode::Char(c) if mods == KeyModifiers::CONTROL => match c {
            'a' | 'A' => KeyAction::Home,
            'b' | 'B' => KeyAction::Left,
            'c' | 'C' => KeyAction::CancelOrClear,
            'd' | 'D' => ctrl_d(buffer_empty),
            'e' | 'E' => KeyAction::End,
            'f' | 'F' => KeyAction::Right,
            'g' | 'G' => KeyAction::ExternalEdit,
            'h' | 'H' => KeyAction::Backspace,
            'j' | 'J' => KeyAction::Newline,
            'k' | 'K' => KeyAction::DeleteToLineEnd,
            'n' | 'N' => KeyAction::HistoryNext,
            'o' | 'O' => KeyAction::ToggleReasoning,
            'p' | 'P' => KeyAction::HistoryPrev,
            't' | 'T' => KeyAction::ToggleTools,
            'u' | 'U' => KeyAction::DeleteToLineStart,
            'v' | 'V' => KeyAction::ClipboardPaste,
            'w' | 'W' => KeyAction::DeleteWordBack,
            'y' | 'Y' => KeyAction::CopyLatestReply,
            _ => KeyAction::Ignored,
        },
        KeyCode::Char(c) if mods == KeyModifiers::ALT => match c {
            'b' | 'B' => KeyAction::WordLeft,
            'f' | 'F' => KeyAction::WordRight,
            'd' | 'D' => KeyAction::DeleteWordForward,
            'e' | 'E' => KeyAction::ExpandPaste,
            'y' | 'Y' => KeyAction::CopyLatestReply,
            _ => KeyAction::Ignored,
        },
        KeyCode::Char(_)
            if mods.intersects(
                KeyModifiers::CONTROL
                    | KeyModifiers::ALT
                    | KeyModifiers::SUPER
                    | KeyModifiers::HYPER
                    | KeyModifiers::META,
            ) =>
        {
            KeyAction::Ignored
        }
        KeyCode::Char(' ') if !mods.is_empty() => KeyAction::ModifiedSpace,
        KeyCode::Char(c) if !c.is_control() => KeyAction::Insert(c),
        KeyCode::Backspace if mods.intersects(KeyModifiers::ALT | KeyModifiers::CONTROL) => {
            KeyAction::DeleteWordBack
        }
        KeyCode::Backspace => KeyAction::Backspace,
        KeyCode::Delete if mods.intersects(KeyModifiers::ALT | KeyModifiers::CONTROL) => {
            KeyAction::DeleteWordForward
        }
        KeyCode::Delete => KeyAction::Delete,
        KeyCode::Left if mods.intersects(KeyModifiers::ALT | KeyModifiers::CONTROL) => {
            KeyAction::WordLeft
        }
        KeyCode::Left => KeyAction::Left,
        KeyCode::Right if mods.intersects(KeyModifiers::ALT | KeyModifiers::CONTROL) => {
            KeyAction::WordRight
        }
        KeyCode::Right => KeyAction::Right,
        KeyCode::Home if mods.contains(KeyModifiers::CONTROL) => KeyAction::ScrollToTop,
        KeyCode::Home => KeyAction::Home,
        KeyCode::End if mods.contains(KeyModifiers::CONTROL) => KeyAction::ScrollToBottom,
        KeyCode::End => KeyAction::End,
        KeyCode::Up if mods.contains(KeyModifiers::CONTROL) => KeyAction::HistoryPrev,
        KeyCode::Down if mods.contains(KeyModifiers::CONTROL) => KeyAction::HistoryNext,
        KeyCode::Up if mods.intersects(KeyModifiers::SHIFT | KeyModifiers::ALT) => {
            KeyAction::BrowseUp
        }
        KeyCode::Down if mods.intersects(KeyModifiers::SHIFT | KeyModifiers::ALT) => {
            KeyAction::BrowseDown
        }
        KeyCode::Up => KeyAction::Up,
        KeyCode::Down => KeyAction::Down,
        KeyCode::PageUp if mods.intersects(KeyModifiers::SHIFT | KeyModifiers::ALT) => {
            KeyAction::ScrollHalfPageUp
        }
        KeyCode::PageDown if mods.intersects(KeyModifiers::SHIFT | KeyModifiers::ALT) => {
            KeyAction::ScrollHalfPageDown
        }
        KeyCode::PageUp => KeyAction::ScrollPageUp,
        KeyCode::PageDown => KeyAction::ScrollPageDown,
        KeyCode::Tab if !mods.intersects(KeyModifiers::ALT | KeyModifiers::CONTROL) => {
            KeyAction::Complete
        }
        KeyCode::Esc => KeyAction::Clear,
        _ => KeyAction::Ignored,
    }
}

fn ctrl_d(buffer_empty: bool) -> KeyAction {
    if buffer_empty {
        KeyAction::Quit
    } else {
        KeyAction::DeleteForward
    }
}

fn char_len(s: &str) -> usize {
    s.chars().count()
}

fn split_at_char(s: &str, idx: usize) -> (&str, &str) {
    match s.char_indices().nth(idx) {
        Some((byte, _)) => s.split_at(byte),
        None => (s, ""),
    }
}

fn pasted_path(raw: &str) -> Option<PathBuf> {
    let candidate = raw.trim();
    if candidate.is_empty() || candidate.contains(['\n', '\r']) {
        return None;
    }
    if let Some(rest) = candidate.strip_prefix("file://") {
        let path = rest.strip_prefix("localhost").unwrap_or(rest);
        if !path.starts_with('/') {
            return None;
        }
        return decode_percent_path(path.as_bytes());
    }
    if let Some(inner) = candidate
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
    {
        if inner.is_empty() {
            return None;
        }
        return Some(PathBuf::from(inner));
    }
    let mut unescaped = String::with_capacity(candidate.len());
    let mut chars = candidate.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some(escaped) => unescaped.push(escaped),
                None => unescaped.push('\\'),
            }
        } else {
            unescaped.push(ch);
        }
    }
    Some(PathBuf::from(unescaped))
}

fn decode_percent_path(bytes: &[u8]) -> Option<PathBuf> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hi = hex_nibble(*bytes.get(index + 1)?)?;
            let lo = hex_nibble(*bytes.get(index + 2)?)?;
            let decoded = (hi << 4) | lo;
            if decoded == 0 {
                return None;
            }
            out.push(decoded);
            index += 3;
        } else {
            if bytes[index] == 0 {
                return None;
            }
            out.push(bytes[index]);
            index += 1;
        }
    }
    Some(PathBuf::from(OsString::from_vec(out)))
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn key(code: KeyCode, mods: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, mods)
    }

    #[test]
    fn paste_with_newlines_never_submits() {
        // Drive the real paste path: a bracketed-paste payload must reach the
        // buffer as `KeyAction::Paste`, never as `Submit`, however many line
        // separators it carries and whichever convention they use.
        for payload in ["a\nb\nc", "a\r\nb\r\nc", "a\rb\rc"] {
            let mut buf = InputBuffer::new();
            buf.insert_paste(payload);
            assert_eq!(buf.rows(), 3, "paste {payload:?} must stay three lines");
            assert_eq!(buf.text(), "a\nb\nc", "paste {payload:?} normalises to LF");
        }

        // The newline characters inside a paste are payload, not keystrokes:
        // no key event derived from them may resolve to Submit.
        for code in [KeyCode::Char('\n'), KeyCode::Char('\r')] {
            assert!(
                !matches!(
                    resolve_key(key(code, KeyModifiers::NONE), false),
                    KeyAction::Submit
                ),
                "{code:?} inside a paste must not submit"
            );
        }
    }

    #[test]
    fn enter_modifiers_resolve_submit_or_newline() {
        for (name, modifiers, expected) in [
            ("plain_enter_submits", KeyModifiers::NONE, KeyAction::Submit),
            ("alt_enter_newlines", KeyModifiers::ALT, KeyAction::Newline),
            // 终端报出 Shift 修饰即换行，不论是否启用了 kitty keyboard protocol。
            (
                "shift_enter_newlines",
                KeyModifiers::SHIFT,
                KeyAction::Newline,
            ),
        ] {
            let actual = resolve_key(key(KeyCode::Enter, modifiers), true);
            assert!(
                matches!(
                    (actual, expected),
                    (KeyAction::Submit, KeyAction::Submit)
                        | (KeyAction::Newline, KeyAction::Newline)
                ),
                "{name}"
            );
        }
    }

    #[test]
    fn ctrl_v_resolves_clipboard_paste() {
        for event in [
            key(KeyCode::Char('v'), KeyModifiers::CONTROL),
            key(KeyCode::Char('\u{16}'), KeyModifiers::NONE),
        ] {
            assert!(
                matches!(resolve_key(event, false), KeyAction::ClipboardPaste),
                "Ctrl+V 应解析为读取剪贴板"
            );
        }
    }

    fn sample_pending_image(
        seed: u8,
        media_type: lattice_local::ImageMediaType,
        byte_length: u64,
        name: &str,
    ) -> PendingImage {
        PendingImage {
            meta: ImageRef {
                sha256: [seed; 32],
                media_type,
                byte_length,
            },
            source: ImageSource::File(PathBuf::from(name)),
        }
    }

    #[test]
    fn image_atoms_move_and_delete_whole_and_typed_marker_edits_char_by_char() {
        let mut buf = InputBuffer::new();
        for ch in "甲乙".chars() {
            buf.insert_char(ch);
        }
        let img1 = sample_pending_image(0x11, lattice_local::ImageMediaType::Png, 1024, "a.png");
        let img2 = sample_pending_image(0x22, lattice_local::ImageMediaType::Jpeg, 2048, "b.jpg");
        buf.insert_image(img1.clone());
        buf.insert_image(img2.clone());
        buf.newline();
        buf.insert_char('丙');

        assert!(!buf.is_empty(), "包含图片与文字时缓冲不为空");
        assert_eq!(buf.image_count(), 2, "应记录两张待发图片");
        assert_eq!(buf.text(), "甲乙\n丙", "text() 只拼接文字与换行");
        assert_eq!(
            crate::view::input_visual(&buf, 200).0,
            vec![
                "甲乙[IMAGE 1 · png · 1 KiB][IMAGE 2 · jpg · 2 KiB]".to_owned(),
                "丙".to_owned(),
            ],
            "两张图片应按顺序渲染为 1 和 2"
        );

        // 光标移回第一行末尾，验证 ← / → 一步跨过整张图片原子。
        buf.cursor = (0, 4);
        buf.move_left();
        assert_eq!(buf.cursor, (0, 3), "向左一步应整块跨过第二张图片");
        buf.move_left();
        assert_eq!(buf.cursor, (0, 2), "再向左一步应整块跨过第一张图片");
        buf.move_right();
        assert_eq!(buf.cursor, (0, 3), "向右一步应整块跨过第一张图片");

        // 光标在第一张图片右侧时按 Backspace 整块删除，剩余图片序号自动变为 1。
        buf.backspace();
        assert_eq!(buf.cursor, (0, 2), "Backspace 删除图片后光标应回到图片左侧");
        assert_eq!(buf.image_count(), 1, "删除后应剩一张图片");
        assert_eq!(
            crate::view::input_visual(&buf, 200).0,
            vec!["甲乙[IMAGE 1 · jpg · 2 KiB]".to_owned(), "丙".to_owned()],
            "Backspace 删除首图后，剩余图片的序号应更新为 1"
        );

        // 重新插回首图，再将光标停在首图左侧按 Delete 整块删除，序号同样更新为 1。
        buf.insert_image(img1);
        assert_eq!(
            crate::view::input_visual(&buf, 200).0,
            vec![
                "甲乙[IMAGE 1 · png · 1 KiB][IMAGE 2 · jpg · 2 KiB]".to_owned(),
                "丙".to_owned(),
            ],
            "重新插入后两张图片序号应恢复为 1 和 2"
        );
        buf.move_left();
        assert_eq!(buf.cursor, (0, 2));
        buf.delete();
        assert_eq!(buf.cursor, (0, 2), "Delete 删除图片后光标位置保持不变");
        assert_eq!(buf.image_count(), 1);
        assert_eq!(
            crate::view::input_visual(&buf, 200).0,
            vec!["甲乙[IMAGE 1 · jpg · 2 KiB]".to_owned(), "丙".to_owned()],
            "Delete 删除首图后，剩余图片的序号应更新为 1"
        );

        // 第二行行首按 Backspace 接回上一行，保持文字与图片的交错顺序。
        buf.cursor = (1, 0);
        buf.backspace();
        assert_eq!(buf.rows(), 1, "跨行删除应合并回单行");
        assert!(
            buf.parts()
                == vec![
                    UserInputPart::Text {
                        text: "甲乙".to_owned(),
                    },
                    UserInputPart::Image { image: img2 },
                    UserInputPart::Text {
                        text: "丙".to_owned(),
                    },
                ],
            "跨行合并后应保留图文顺序"
        );

        // 手打的 `[IMAGE …]` 文字仍按普通文字逐字符移动和删除。
        let mut typed = InputBuffer::new();
        let literal = "[IMAGE 1 · png · 1 KiB]";
        for ch in literal.chars() {
            typed.insert_char(ch);
        }
        assert_eq!(typed.image_count(), 0, "手打标记文字不应识别为图片原子");
        typed.move_left();
        assert_eq!(
            typed.cursor,
            (0, char_len(literal) - 1),
            "手打标记向左只移动一个字符"
        );
        typed.delete();
        typed.backspace();
        assert_eq!(
            typed.text(),
            "[IMAGE 1 · png · 1 Ki",
            "手打标记应逐字符删除"
        );
    }

    #[test]
    fn paste_recognizes_image_paths_falls_back_to_text_and_reports_oversized_images() {
        let dir = tempfile::tempdir().expect("创建粘贴测试临时目录");
        let escaped_png = dir.path().join("has space.png");
        std::fs::write(&escaped_png, b"\x89PNG\r\n\x1a\npayload").expect("写入 PNG");
        let quoted_webp = dir.path().join("quoted file.webp");
        std::fs::write(&quoted_webp, b"RIFF\x24\x00\x00\x00WEBPVP8 ").expect("写入 WebP");
        let uri_gif = dir.path().join("uri file.gif");
        std::fs::write(&uri_gif, b"GIF89a\x01\x00\x01\x00").expect("写入 GIF");
        let misnamed_jpg = dir.path().join("disguised.txt");
        std::fs::write(&misnamed_jpg, b"\xff\xd8\xff\xe0jpeg-body").expect("写入伪装扩展名 JPEG");

        assert_eq!(
            pasted_path("file://localhost/tmp/with%20space.png"),
            Some(PathBuf::from("/tmp/with space.png")),
            "file://localhost/ URI 应解码为本地路径"
        );
        assert_eq!(
            pasted_path("file://otherhost/tmp/with%20space.png"),
            None,
            "其他主机名的 file:// URI 不应识别为本地路径"
        );

        let mut buf = InputBuffer::new();
        buf.paste(&escaped_png.to_str().unwrap().replace(' ', "\\ "))
            .expect("反斜杠转义空格路径应成功粘贴图片");
        buf.paste(&format!("  '{}'  ", quoted_webp.display()))
            .expect("单引号包裹路径应成功粘贴图片");
        buf.paste(&format!(
            "file://{}",
            uri_gif.to_str().unwrap().replace(' ', "%20")
        ))
        .expect("file:/// 加 %20 路径应成功粘贴图片");
        buf.paste(&format!(
            "file://localhost{}",
            escaped_png.to_str().unwrap().replace(' ', "%20")
        ))
        .expect("file://localhost/ 加 %20 路径应成功粘贴图片");
        buf.paste(misnamed_jpg.to_str().unwrap())
            .expect("扩展名与内容不符的图片应按魔数识别");

        assert_eq!(buf.image_count(), 5, "五种路径形式均应插入图片原子");
        assert!(buf.text().is_empty(), "识别为图片时不应插入路径文字");
        let media_types: Vec<_> = buf
            .parts()
            .into_iter()
            .filter_map(|part| match part {
                UserInputPart::Image { image } => Some(image.meta.media_type),
                UserInputPart::Text { .. } => None,
            })
            .collect();
        assert_eq!(
            media_types,
            vec![
                lattice_local::ImageMediaType::Png,
                lattice_local::ImageMediaType::Webp,
                lattice_local::ImageMediaType::Gif,
                lattice_local::ImageMediaType::Png,
                lattice_local::ImageMediaType::Jpeg,
            ],
            "识别出的图片媒体类型顺序应与文件头魔数一致"
        );

        // 不存在的路径、目录、普通文本文件、超过 3.75 MiB 的普通文件、其他 authority 的 file:// URI、多行文字都按文字插入。
        let missing = dir.path().join("missing.png");
        let folder = dir.path().join("sub_folder");
        std::fs::create_dir(&folder).expect("创建子目录");
        let plain_text = dir.path().join("plain.png");
        std::fs::write(&plain_text, b"not an image at all").expect("写入普通文本文件");
        let oversized_plain = dir.path().join("oversized.bin");
        std::fs::write(
            &oversized_plain,
            vec![b'x'; lattice_local::MAX_IMAGE_BYTES + 128],
        )
        .expect("写入超限普通文件");
        let otherhost_uri = format!(
            "file://otherhost{}",
            uri_gif.to_str().unwrap().replace(' ', "%20")
        );
        let multiline = format!("{}\n第二行说明", escaped_png.display());

        for raw in [
            missing.to_str().unwrap().to_owned(),
            folder.to_str().unwrap().to_owned(),
            plain_text.to_str().unwrap().to_owned(),
            oversized_plain.to_str().unwrap().to_owned(),
            otherhost_uri,
            multiline,
        ] {
            let mut text_buf = InputBuffer::new();
            text_buf
                .paste(&raw)
                .expect("非图片与不可读路径应回退按普通文字粘贴");
            assert_eq!(text_buf.image_count(), 0, "回退为普通文字时不应插入图片");
            assert_eq!(text_buf.text(), raw, "回退为普通文字时应保留原始粘贴内容");
        }

        // 超过 3.75 MiB 的真图片：推 Error 状态消息且不向输入区插入任何内容。
        let oversized_png = dir.path().join("too_large.png");
        let mut big_png = vec![0xAB; lattice_local::MAX_IMAGE_BYTES + 1];
        big_png[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        std::fs::write(&oversized_png, &big_png).expect("写入超限 PNG");

        let session_id =
            lattice_local::SessionId::parse("11111111111141118111111111111111").unwrap();
        let mut app = crate::app::App::new(
            crate::session::SessionContext {
                session_id,
                initial_head: lattice_local::SessionHead {
                    session_id,
                    position: lattice_local::NodeId(0),
                    agent: "coder".into(),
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
            &dir.path().join("history"),
            dir.path().to_path_buf(),
        );
        app.apply_action(KeyAction::Paste(oversized_png.to_str().unwrap().to_owned()));
        assert!(app.input.is_empty(), "超限真图片粘贴失败后输入区应保持为空");
        assert_eq!(app.input.image_count(), 0, "超限真图片不应插入输入缓冲");
        let parked = app
            .dock
            .message()
            .expect("超限真图片应在 Dock 暂驻一条错误状态");
        assert_eq!(parked.level, lattice_local::NoticeLevel::Error);
        assert!(
            parked.text.contains("3,932,160"),
            "错误状态应写明单图字节上限：{}",
            parked.text
        );

        // 释放错误后连续粘贴小图片：前 8 张正常插入，第 9 张因加入后超张数推 Error 且不插入。
        app.apply_action(KeyAction::Clear);
        assert!(app.dock.message().is_none(), "Esc 应释放上一条错误状态");
        for idx in 1..=8u8 {
            let small = dir.path().join(format!("small_{idx}.png"));
            let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
            bytes.push(idx);
            std::fs::write(&small, bytes).expect("写入小图片");
            app.apply_action(KeyAction::Paste(small.to_str().unwrap().to_owned()));
        }
        assert_eq!(app.input.image_count(), 8, "前 8 张小图片应全部插入");
        assert!(app.dock.message().is_none(), "未超限时不应产生错误状态");

        let ninth = dir.path().join("small_9.png");
        std::fs::write(&ninth, b"\x89PNG\r\n\x1a\n\x09").expect("写入第 9 张小图片");
        app.apply_action(KeyAction::Paste(ninth.to_str().unwrap().to_owned()));
        assert_eq!(
            app.input.image_count(),
            8,
            "第 9 张小图片超张数时不应插入输入缓冲"
        );
        assert!(
            app.input.text().is_empty(),
            "第 9 张小图片超张数时不应回退按文字插入路径"
        );
        let ninth_err = app
            .dock
            .message()
            .expect("第 9 张小图片应在 Dock 暂驻一条错误状态");
        assert_eq!(ninth_err.level, lattice_local::NoticeLevel::Error);
        assert!(
            ninth_err.text.contains("单轮图片为 9 张，不能超过 8 张"),
            "错误状态应写明单轮图片张数超限：{}",
            ninth_err.text
        );
    }

    #[test]
    fn readline_and_word_keys_resolve_and_edit_across_cjk_ident_punct_images_and_lines() {
        assert_eq!(
            resolve_key(key(KeyCode::Char('a'), KeyModifiers::CONTROL), false),
            KeyAction::Home
        );
        assert_eq!(
            resolve_key(key(KeyCode::Char('e'), KeyModifiers::CONTROL), false),
            KeyAction::End
        );
        assert_eq!(
            resolve_key(key(KeyCode::Char('b'), KeyModifiers::CONTROL), false),
            KeyAction::Left
        );
        assert_eq!(
            resolve_key(key(KeyCode::Char('f'), KeyModifiers::CONTROL), false),
            KeyAction::Right
        );
        assert_eq!(
            resolve_key(key(KeyCode::Char('h'), KeyModifiers::CONTROL), false),
            KeyAction::Backspace
        );
        assert_eq!(
            resolve_key(key(KeyCode::Char('j'), KeyModifiers::CONTROL), false),
            KeyAction::Newline
        );
        assert_eq!(
            resolve_key(key(KeyCode::Char('\n'), KeyModifiers::NONE), false),
            KeyAction::Newline
        );
        assert_eq!(
            resolve_key(key(KeyCode::Char('u'), KeyModifiers::CONTROL), false),
            KeyAction::DeleteToLineStart
        );
        assert_eq!(
            resolve_key(key(KeyCode::Char('k'), KeyModifiers::CONTROL), false),
            KeyAction::DeleteToLineEnd
        );
        assert_eq!(
            resolve_key(key(KeyCode::Char('w'), KeyModifiers::CONTROL), false),
            KeyAction::DeleteWordBack
        );
        assert_eq!(
            resolve_key(key(KeyCode::Backspace, KeyModifiers::ALT), false),
            KeyAction::DeleteWordBack
        );
        assert_eq!(
            resolve_key(key(KeyCode::Backspace, KeyModifiers::CONTROL), false),
            KeyAction::DeleteWordBack
        );
        assert_eq!(
            resolve_key(key(KeyCode::Char('d'), KeyModifiers::ALT), false),
            KeyAction::DeleteWordForward
        );
        assert_eq!(
            resolve_key(key(KeyCode::Delete, KeyModifiers::CONTROL), false),
            KeyAction::DeleteWordForward
        );
        assert_eq!(
            resolve_key(key(KeyCode::Char('d'), KeyModifiers::CONTROL), true),
            KeyAction::Quit
        );
        assert_eq!(
            resolve_key(key(KeyCode::Char('d'), KeyModifiers::CONTROL), false),
            KeyAction::DeleteForward
        );
        assert_eq!(
            resolve_key(key(KeyCode::Char('b'), KeyModifiers::ALT), false),
            KeyAction::WordLeft
        );
        assert_eq!(
            resolve_key(key(KeyCode::Left, KeyModifiers::CONTROL), false),
            KeyAction::WordLeft
        );
        assert_eq!(
            resolve_key(key(KeyCode::Char('f'), KeyModifiers::ALT), false),
            KeyAction::WordRight
        );
        assert_eq!(
            resolve_key(key(KeyCode::Right, KeyModifiers::ALT), false),
            KeyAction::WordRight
        );
        assert_eq!(
            resolve_key(key(KeyCode::Char('p'), KeyModifiers::CONTROL), false),
            KeyAction::HistoryPrev
        );
        assert_eq!(
            resolve_key(key(KeyCode::Char('n'), KeyModifiers::CONTROL), false),
            KeyAction::HistoryNext
        );
        assert_eq!(
            resolve_key(key(KeyCode::Up, KeyModifiers::SHIFT), false),
            KeyAction::BrowseUp
        );
        assert_eq!(
            resolve_key(key(KeyCode::Up, KeyModifiers::ALT), false),
            KeyAction::BrowseUp
        );

        // CJK、标识符、标点与图片原子的词边界与整块删移
        let mut buf = InputBuffer::new();
        buf.set_text("修改foo_bar/baz.rs");
        let img = sample_pending_image(0x44, lattice_local::ImageMediaType::Png, 512, "x.png");
        buf.insert_image(img.clone());
        buf.insert_paste("  尾");

        buf.move_word_left();
        assert_eq!(buf.cursor, (0, 19), "向左跳词应跨过空白停在『尾』起点");
        buf.move_word_left();
        assert_eq!(buf.cursor, (0, 16), "再向左跳词应单步跨过图片原子");
        buf.move_word_left();
        assert_eq!(buf.cursor, (0, 14), "再向左跳词应停在 rs 起点");
        buf.move_word_left();
        assert_eq!(buf.cursor, (0, 13), "标点 . 独立成词");
        buf.move_word_left();
        assert_eq!(buf.cursor, (0, 10), "停在 baz 起点");
        buf.move_word_left();
        assert_eq!(buf.cursor, (0, 9), "标点 / 独立成词");
        buf.move_word_left();
        assert_eq!(buf.cursor, (0, 2), "foo_bar 独立于前导中文");
        buf.move_word_left();
        assert_eq!(buf.cursor, (0, 0), "停在中文词『修改』起点");

        buf.move_word_right();
        assert_eq!(buf.cursor, (0, 2), "向右跳词停在『修改』末尾");
        buf.delete_word_forward();
        assert_eq!(buf.text(), "修改/baz.rs  尾", "向前删词只删 foo_bar");
        buf.move_to_end();
        buf.delete_word_back();
        assert_eq!(buf.text(), "修改/baz.rs  ", "向后删词删去『尾』");
        buf.delete_word_back();
        assert_eq!(
            buf.image_count(),
            0,
            "向后删词跳过尾随空白并整块删去图片原子"
        );
        assert_eq!(buf.text(), "修改/baz.rs");

        // 行级删移与跨行方向键、行尾反斜杠换行
        buf.set_text("alpha beta\ngamma\\");
        assert!(buf.backslash_newline(), "行尾反斜杠应转换为换行");
        assert_eq!(buf.text(), "alpha beta\ngamma\n");
        buf.insert_paste("delta");
        buf.cursor = (1, 0);
        buf.move_left();
        assert_eq!(buf.cursor, (0, 10), "行首按 Left 应回到上一行末尾");
        buf.move_right();
        assert_eq!(buf.cursor, (1, 0), "行尾按 Right 应进到下一行开头");
        buf.cursor = (0, 6);
        buf.edit(&KeyAction::DeleteToLineStart, 80);
        assert_eq!(buf.text(), "beta\ngamma\ndelta", "Ctrl+U 删至当前行行首");
        buf.edit(&KeyAction::DeleteToLineEnd, 80);
        assert_eq!(buf.text(), "\ngamma\ndelta", "Ctrl+K 删至当前行行尾");
        buf.edit(&KeyAction::DeleteToLineEnd, 80);
        assert_eq!(buf.text(), "gamma\ndelta", "行尾再按 Ctrl+K 合并下一行");
        buf.edit(&KeyAction::DeleteForward, 80);
        assert_eq!(buf.text(), "amma\ndelta", "非空 Ctrl+D 向右删一字符");
    }

    #[test]
    fn history_round_trips_multiline_entries_and_preserves_unsent_draft_with_images() {
        let dir = tempfile::tempdir().expect("创建历史测试临时目录");
        {
            // 先写入旧格式单行历史（含字面量 `\n`），验证向后兼容不会误反转义。
            std::fs::write(
                dir.path().join("repl_history.txt"),
                "legacy printf(\"a\\nb\")\n",
            )
            .expect("写入旧格式历史");
            let mut h = History::load(dir.path());
            h.push("first line\nsecond line\n\\literal\\slash");
            h.push("\tleading tab single line");
            h.push("plain single line");
        }
        let mut h = History::load(dir.path());
        let mut buf = InputBuffer::new();
        buf.set_text("unsent draft");
        let img = sample_pending_image(0x55, lattice_local::ImageMediaType::Webp, 256, "d.webp");
        buf.insert_image(img);

        h.step_prev(&mut buf);
        assert_eq!(buf.text(), "plain single line");
        assert_eq!(buf.image_count(), 0);

        h.step_prev(&mut buf);
        assert_eq!(buf.text(), "\tleading tab single line");

        h.step_prev(&mut buf);
        assert_eq!(buf.text(), "first line\nsecond line\n\\literal\\slash");

        h.step_prev(&mut buf);
        assert_eq!(buf.text(), "legacy printf(\"a\\nb\")");

        // 已在最旧记录时继续按上，保持当前内容不变。
        buf.cursor = (0, 3);
        h.step_prev(&mut buf);
        assert_eq!(buf.cursor, (0, 3));

        // 向下翻回末尾时完整还原未发送的图文草稿。
        h.step_next(&mut buf);
        h.step_next(&mut buf);
        h.step_next(&mut buf);
        h.step_next(&mut buf);
        assert_eq!(buf.text(), "unsent draft");
        assert_eq!(buf.image_count(), 1, "翻回草稿时待发图片也必须完整还原");
    }

    #[test]
    fn large_pastes_fold_as_atoms_renumber_expand_in_place_and_materialize_full_text() {
        assert_eq!(
            resolve_key(key(KeyCode::Char('g'), KeyModifiers::CONTROL), false),
            KeyAction::ExternalEdit
        );
        assert_eq!(
            resolve_key(key(KeyCode::Char('e'), KeyModifiers::ALT), false),
            KeyAction::ExpandPaste
        );
        assert_eq!(
            resolve_key(key(KeyCode::Char('y'), KeyModifiers::CONTROL), false),
            KeyAction::CopyLatestReply
        );
        assert_eq!(
            resolve_key(key(KeyCode::Char('y'), KeyModifiers::ALT), false),
            KeyAction::CopyLatestReply
        );
        assert_eq!(
            resolve_key(key(KeyCode::Char('o'), KeyModifiers::CONTROL), false),
            KeyAction::ToggleReasoning
        );
        assert_eq!(
            resolve_key(key(KeyCode::Char('\u{f}'), KeyModifiers::NONE), false),
            KeyAction::ToggleReasoning
        );
        assert_eq!(
            resolve_key(key(KeyCode::Char('t'), KeyModifiers::CONTROL), false),
            KeyAction::ToggleTools
        );
        assert_eq!(
            resolve_key(key(KeyCode::Char('\u{14}'), KeyModifiers::NONE), false),
            KeyAction::ToggleTools
        );
        // kitty 键盘协议下带 SHIFT 的 Ctrl+Shift+* / Alt+Shift+* 不得误触发快捷键或当作字符插入。
        for (ch, mods) in [
            ('Y', KeyModifiers::CONTROL | KeyModifiers::SHIFT),
            ('y', KeyModifiers::CONTROL | KeyModifiers::SHIFT),
            ('O', KeyModifiers::CONTROL | KeyModifiers::SHIFT),
            ('o', KeyModifiers::CONTROL | KeyModifiers::SHIFT),
            ('T', KeyModifiers::CONTROL | KeyModifiers::SHIFT),
            ('t', KeyModifiers::CONTROL | KeyModifiers::SHIFT),
            ('C', KeyModifiers::CONTROL | KeyModifiers::SHIFT),
            ('U', KeyModifiers::CONTROL | KeyModifiers::SHIFT),
            ('Y', KeyModifiers::ALT | KeyModifiers::SHIFT),
        ] {
            assert_eq!(
                resolve_key(key(KeyCode::Char(ch), mods), false),
                KeyAction::Ignored,
                "{ch:?} + {mods:?} 应被忽略"
            );
        }

        let mut buf = InputBuffer::new();
        // 4 行短粘贴保持内联展开，不触发折叠。
        buf.paste("l1\nl2\nl3\nl4").expect("短多行粘贴");
        assert_eq!(buf.pasted_count(), 0);
        assert_eq!(buf.rows(), 4);

        buf.clear();
        buf.insert_paste("前导：");
        let five_lines = "行1\r\n行2\r\n行3\r\n行4\r\n行5";
        let expected_five = "行1\n行2\n行3\n行4\n行5";
        buf.paste(five_lines).expect("5 行粘贴应折叠");
        buf.insert_char(' ');
        let long_single = "x".repeat(PASTE_FOLD_CHARS);
        buf.paste(&long_single).expect("400 字符单行粘贴应折叠");
        buf.insert_paste(" 结尾");

        assert_eq!(buf.pasted_count(), 2, "两段超阈值粘贴应各自成为独立原子");
        assert_eq!(buf.rows(), 1, "折叠粘贴不应撑高逻辑行数");
        assert_eq!(
            crate::view::input_visual(&buf, 200).0,
            vec![format!(
                "前导：[PASTED 1 · 5 行] [PASTED 2 · {PASTE_FOLD_CHARS} 字符] 结尾"
            )],
            "两段折叠粘贴应分别显示行数与字符数标记"
        );
        assert!(
            buf.parts()
                == vec![UserInputPart::Text {
                    text: format!("前导：{expected_five} {long_single} 结尾")
                }],
            "parts() 应无损展开并合并相邻文字片段"
        );

        // 光标移到第二段折叠块右侧按 Backspace 整块删除，再到第一段右侧按 Alt+E 原地展开。
        buf.move_word_left(); // 跳过 ` 结尾` 停在 `结` 起点
        buf.move_left(); // 跳过空格，停在 `[PASTED 2]` 右侧
        buf.backspace();
        assert_eq!(buf.pasted_count(), 1, "Backspace 应整块删除第二段折叠粘贴");
        buf.move_left(); // 跳过中间空格，停在 `[PASTED 1]` 右侧
        assert!(buf.edit(&KeyAction::ExpandPaste, 200), "Alt+E 应展开折叠块");
        assert_eq!(buf.pasted_count(), 0);
        assert_eq!(buf.rows(), 5, "展开后应变为 5 个逻辑行");
        assert_eq!(buf.text(), format!("前导：{expected_five}  结尾"));
    }
}
