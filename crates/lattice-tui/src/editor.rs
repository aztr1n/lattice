// Copyright 2026 Ast Rin
// SPDX-License-Identifier: Apache-2.0

//! `Ctrl+G` 调用外部编辑器（`$VISUAL` / `$EDITOR` / `vi`）编辑输入区或评论草稿。

use std::ffi::{OsStr, OsString};
use std::fs::Permissions;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Stdio;

use crate::input::{InputBuffer, InputItem, PendingImage, push_item};
use lattice_local::PrivateDirectory;
use tokio::process::Command;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EditorTarget {
    Input,
    Comment,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum EditorError {
    InvalidCommand,
    MissingProgram {
        program: String,
        /// 指定这个程序的环境变量；默认的 `vi` 与 `nano` 都找不到时为空。
        variable: Option<&'static str>,
    },
    Aborted(String),
    Io(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum EditorCommand {
    Explicit {
        variable: &'static str,
        program: String,
        args: Vec<String>,
    },
    DefaultFallback,
}

pub(crate) struct PreparedEdit {
    pub(crate) target: EditorTarget,
    content: String,
    images: Vec<(String, PendingImage)>,
}

impl PreparedEdit {
    pub(crate) fn prepare(target: EditorTarget, buffer: &InputBuffer) -> Self {
        let mut content = String::new();
        let mut images = Vec::new();
        let mut image_ordinal = 0usize;

        for (row, line) in buffer.lines.iter().enumerate() {
            if row > 0 {
                content.push('\n');
            }
            for item in line {
                match item {
                    InputItem::Text(text) | InputItem::Pasted(text) => content.push_str(text),
                    InputItem::Image(image) => {
                        image_ordinal = image_ordinal.saturating_add(1);
                        let ordinal = std::num::NonZeroUsize::new(image_ordinal)
                            .expect("图片序号从 1 开始递增，必定非零");
                        let marker = lattice_local::format_image_marker(ordinal, &image.meta);
                        content.push_str(&marker);
                        images.push((marker, image.clone()));
                    }
                }
            }
        }
        if !buffer.is_empty() {
            content.push('\n');
        }
        Self {
            target,
            content,
            images,
        }
    }

    pub(crate) fn content(&self) -> &str {
        &self.content
    }

    pub(crate) fn into_buffer(self, edited_raw: &str) -> InputBuffer {
        let normalized = edited_raw.replace("\r\n", "\n").replace('\r', "\n");
        let body = normalized.strip_suffix('\n').unwrap_or(&normalized);
        if body.is_empty() {
            return InputBuffer::new();
        }
        let mut available: Vec<Option<(String, PendingImage)>> =
            self.images.into_iter().map(Some).collect();
        let mut lines = Vec::new();

        for line in body.split('\n') {
            if line.is_empty() {
                lines.push(Vec::new());
                continue;
            }
            if available.iter().all(Option::is_none) {
                lines.push(vec![InputItem::Text(line.to_owned())]);
                continue;
            }
            let mut row_items = Vec::new();
            let mut text_start = 0usize;
            let mut cursor = 0usize;
            while cursor < line.len() {
                let rest = &line[cursor..];
                let matched = available.iter().enumerate().find_map(|(idx, slot)| {
                    let (marker, _) = slot.as_ref()?;
                    rest.starts_with(marker).then_some((idx, marker.len()))
                });
                if let Some((idx, marker_len)) = matched {
                    if text_start < cursor {
                        push_item(
                            &mut row_items,
                            InputItem::Text(line[text_start..cursor].to_owned()),
                        );
                    }
                    let (_, image) = available[idx].take().expect("已匹配待用图片槽位");
                    row_items.push(InputItem::Image(image));
                    cursor += marker_len;
                    text_start = cursor;
                } else {
                    let ch = rest.chars().next().expect("剩余切片非空");
                    cursor += ch.len_utf8();
                }
            }
            if text_start < line.len() {
                push_item(
                    &mut row_items,
                    InputItem::Text(line[text_start..].to_owned()),
                );
            }
            lines.push(row_items);
        }

        let mut out = InputBuffer {
            lines,
            cursor: (0, 0),
        };
        out.move_to_end();
        out
    }
}

pub(crate) fn resolve_env_command() -> Result<EditorCommand, EditorError> {
    let visual = std::env::var_os("VISUAL");
    let editor = std::env::var_os("EDITOR");
    resolve_command(visual.as_deref(), editor.as_deref())
}

pub(crate) fn resolve_command(
    visual: Option<&OsStr>,
    editor: Option<&OsStr>,
) -> Result<EditorCommand, EditorError> {
    for (variable, candidate) in [("VISUAL", visual), ("EDITOR", editor)] {
        let Some(candidate) = candidate else {
            continue;
        };
        let raw = candidate.to_str().ok_or(EditorError::InvalidCommand)?;
        if raw.trim().is_empty() {
            continue;
        }
        let mut words = split_shell_words(raw)?;
        if words.is_empty() {
            return Err(EditorError::InvalidCommand);
        }
        let program = words.remove(0);
        return Ok(EditorCommand::Explicit {
            variable,
            program,
            args: words,
        });
    }
    Ok(EditorCommand::DefaultFallback)
}

fn split_shell_words(raw: &str) -> Result<Vec<String>, EditorError> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut in_word = false;
    let mut chars = raw.chars();

    while let Some(ch) = chars.next() {
        match ch {
            c if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut current));
                    in_word = false;
                }
            }
            '\'' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(inner) => current.push(inner),
                        None => return Err(EditorError::InvalidCommand),
                    }
                }
            }
            '"' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some(escaped @ ('"' | '\\' | '$' | '`')) => current.push(escaped),
                            Some(other) => {
                                current.push('\\');
                                current.push(other);
                            }
                            None => return Err(EditorError::InvalidCommand),
                        },
                        Some(inner) => current.push(inner),
                        None => return Err(EditorError::InvalidCommand),
                    }
                }
            }
            '\\' => {
                in_word = true;
                let escaped = chars.next().ok_or(EditorError::InvalidCommand)?;
                current.push(escaped);
            }
            other => {
                in_word = true;
                current.push(other);
            }
        }
    }
    if in_word {
        words.push(current);
    }
    Ok(words)
}

pub(crate) async fn run_command(
    base: &Path,
    content: String,
    command: EditorCommand,
    inherit_stdio: bool,
) -> Result<String, EditorError> {
    let dir = tempfile::Builder::new()
        .prefix("lattice-edit-")
        .permissions(Permissions::from_mode(0o700))
        .tempdir_in(base)
        .map_err(|err| EditorError::Io(err.to_string()))?;
    let private = PrivateDirectory::open(dir.path())
        .map_err(|err| EditorError::Io(err.to_string()))?
        .ok_or_else(|| EditorError::Io("外部编辑器临时目录在创建后消失".into()))?;
    let file_name = OsStr::new("prompt.md");
    private
        .replace(file_name, content.as_bytes())
        .map_err(|err| EditorError::Io(err.to_string()))?;
    let file_path = dir.path().join(file_name);

    let status = match &command {
        EditorCommand::Explicit {
            variable,
            program,
            args,
        } => spawn_editor(Some(variable), program, args, &file_path, inherit_stdio).await?,
        EditorCommand::DefaultFallback => {
            match spawn_editor(None, "vi", &[], &file_path, inherit_stdio).await {
                Err(missing @ EditorError::MissingProgram { .. }) => {
                    spawn_editor(None, "nano", &[], &file_path, inherit_stdio)
                        .await
                        .map_err(|err| match err {
                            EditorError::MissingProgram { .. } => missing,
                            other => other,
                        })?
                }
                other => other?,
            }
        }
    };

    if !status.success() {
        let reason = match status.code() {
            Some(code) => format!("退出码 {code}"),
            None => "被信号终止".into(),
        };
        return Err(EditorError::Aborted(reason));
    }

    let edited_bytes = std::fs::read(&file_path).map_err(|err| EditorError::Io(err.to_string()))?;
    String::from_utf8(edited_bytes)
        .map_err(|_| EditorError::Io("编辑后的文件不是有效的 UTF-8 文本".into()))
}

async fn spawn_editor(
    variable: Option<&'static str>,
    program: &str,
    args: &[String],
    file_path: &Path,
    inherit_stdio: bool,
) -> Result<std::process::ExitStatus, EditorError> {
    let mut cmd = Command::new(program);
    cmd.args(args).arg(OsString::from(file_path.as_os_str()));
    if inherit_stdio {
        cmd.stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());
    } else {
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
    }
    match cmd.status().await {
        Ok(status) => Ok(status),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            Err(EditorError::MissingProgram {
                program: program.to_owned(),
                variable,
            })
        }
        Err(err) => Err(EditorError::Io(err.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::ImageSource;
    use lattice_local::{ImageMediaType, ImageRef};
    use std::path::PathBuf;

    fn write_editor_script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        let content = format!("#!/bin/sh\n{body}\n");
        let mut child = std::process::Command::new("tee")
            .arg("--")
            .arg(&path)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("启动测试编辑器脚本写入子进程");
        {
            let mut stdin = child.stdin.take().expect("stdin 应为管道");
            std::io::Write::write_all(&mut stdin, content.as_bytes()).expect("写入脚本内容");
        }
        let out = child.wait_with_output().expect("等待写入子进程");
        assert!(out.status.success());
        std::fs::set_permissions(&path, Permissions::from_mode(0o755)).expect("设置可执行位");
        path
    }

    fn sample_img(seed: u8, media_type: ImageMediaType, byte_length: u64) -> PendingImage {
        PendingImage {
            meta: ImageRef {
                sha256: [seed; 32],
                media_type,
                byte_length,
            },
            source: ImageSource::File(PathBuf::from(format!("img_{seed}.bin"))),
        }
    }

    #[test]
    fn command_resolution_prefers_visual_parses_quotes_and_rejects_unclosed_quotes() {
        assert_eq!(
            resolve_command(Some(OsStr::new("code --wait -n")), Some(OsStr::new("nvim"))),
            Ok(EditorCommand::Explicit {
                variable: "VISUAL",
                program: "code".into(),
                args: vec!["--wait".into(), "-n".into()],
            })
        );
        assert_eq!(
            resolve_command(
                Some(OsStr::new("   ")),
                Some(OsStr::new("'/opt/my editor/bin/ed' \"--title=a b\""))
            ),
            Ok(EditorCommand::Explicit {
                variable: "EDITOR",
                program: "/opt/my editor/bin/ed".into(),
                args: vec!["--title=a b".into()],
            })
        );
        assert_eq!(
            resolve_command(None, None),
            Ok(EditorCommand::DefaultFallback)
        );
        assert_eq!(
            resolve_command(Some(OsStr::new("'unclosed")), None),
            Err(EditorError::InvalidCommand)
        );
    }

    #[test]
    fn prepared_edit_preserves_reorders_and_deletes_images_and_keeps_unmodified_text_exact() {
        // 1. 未修改直接退出：单行、多行与空缓冲均不引入多余尾随空行。
        for original in ["", "single line", "two\nlines", "trailing blank\n"] {
            let mut buf = InputBuffer::new();
            buf.set_text(original);
            let prepared = PreparedEdit::prepare(EditorTarget::Input, &buf);
            let content = prepared.content().to_owned();
            let round_tripped = prepared.into_buffer(&content);
            assert_eq!(round_tripped.text(), original, "未修改往返应完全一致");
        }

        // 2. 折叠粘贴展开进编辑器，图片占位符调换顺序保留，删掉的占位符同步移除，无原图时手打占位符不伪造图片。
        let mut buf = InputBuffer::new();
        buf.insert_paste("开头 ");
        let img1 = sample_img(0x11, ImageMediaType::Png, 1024);
        let img2 = sample_img(0x22, ImageMediaType::Jpeg, 2048);
        buf.insert_image(img1.clone());
        buf.insert_char(' ');
        buf.insert_pasted("p1\np2\np3\np4\np5".into());
        buf.insert_char(' ');
        buf.insert_image(img2.clone());

        let prepared = PreparedEdit::prepare(EditorTarget::Input, &buf);
        assert_eq!(
            prepared.content(),
            "开头 [IMAGE 1 · png · 1 KiB] p1\np2\np3\np4\np5 [IMAGE 2 · jpg · 2 KiB]\n"
        );
        // 在编辑器中将图片 2 移到第一行、删去图片 1，并修改折叠粘贴的文字。
        let edited = "改后 [IMAGE 2 · jpg · 2 KiB]\np1_mod\np5\n";
        let rebuilt = prepared.into_buffer(edited);
        assert_eq!(rebuilt.image_count(), 1, "删去图片 1 后只剩图片 2");
        assert_eq!(rebuilt.image_refs(), vec![img2.meta]);
        assert_eq!(rebuilt.text(), "改后 \np1_mod\np5");

        let plain_prepared = PreparedEdit::prepare(EditorTarget::Comment, &InputBuffer::new());
        let plain_rebuilt = plain_prepared.into_buffer("[IMAGE 1 · png · 1 KiB]\n");
        assert_eq!(
            plain_rebuilt.image_count(),
            0,
            "原缓冲无图片时编辑器内的标记文字不得伪造图片原子"
        );
        assert_eq!(plain_rebuilt.text(), "[IMAGE 1 · png · 1 KiB]");
    }

    #[tokio::test]
    async fn run_command_uses_private_temp_file_cleans_up_and_reports_abort_and_missing() {
        let base = tempfile::tempdir().expect("创建测试根目录");
        let ok_script = write_editor_script(
            base.path(),
            "mock-ed",
            r#"mode=$(stat -c '%a' "$1")
dir_mode=$(stat -c '%a' "$(dirname "$1")")
printf 'modes=%s/%s\n' "$dir_mode" "$mode" >> "$1""#,
        );
        let edited = run_command(
            base.path(),
            "initial\n".into(),
            EditorCommand::Explicit {
                variable: "VISUAL",
                program: ok_script.to_str().unwrap().into(),
                args: vec![],
            },
            false,
        )
        .await
        .expect("外部编辑器脚本应成功返回");
        assert_eq!(edited, "initial\nmodes=700/600\n");

        // 临时目录应在返回前清理完毕（仅剩测试脚本本身）。
        let remaining_dirs = std::fs::read_dir(base.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().starts_with("lattice-edit-"))
            .count();
        assert_eq!(remaining_dirs, 0, "外部编辑器返回后私有临时目录应立即删除");

        // 非零退出码（例如 Vim `:cq`）返回 Aborted。
        let abort_script = write_editor_script(base.path(), "abort-ed", "exit 1");
        let aborted = run_command(
            base.path(),
            "keep\n".into(),
            EditorCommand::Explicit {
                variable: "VISUAL",
                program: abort_script.to_str().unwrap().into(),
                args: vec![],
            },
            false,
        )
        .await;
        assert_eq!(aborted, Err(EditorError::Aborted("退出码 1".into())));

        // 可执行文件不存在返回 MissingProgram，并带上指定它的环境变量。
        let no_such_editor = base.path().join("no-such-editor");
        let program = no_such_editor.to_str().unwrap().to_owned();
        let missing = run_command(
            base.path(),
            "keep\n".into(),
            EditorCommand::Explicit {
                variable: "VISUAL",
                program: program.clone(),
                args: vec![],
            },
            false,
        )
        .await;
        assert_eq!(
            missing,
            Err(EditorError::MissingProgram {
                program,
                variable: Some("VISUAL"),
            })
        );
    }
}
