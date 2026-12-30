use crate::fatal_lint::check_fatal_syntax;
use crate::guard::assert_writable_target;
use crate::read::compute_line_hash;
use anyhow::{Context, Result, bail};
use std::fs;
use std::path::{Path, PathBuf};

/// Official OpenAI Responses API Lark grammar for freeform `apply_patch` constrained decoding.
pub const APPLY_PATCH_OPENAI_LARK_GRAMMAR: &str = r#"start: begin_patch hunk+ end_patch

begin_patch: "*** Begin Patch" LF
end_patch: "*** End Patch" LF?

hunk: add_hunk | delete_hunk | update_hunk

add_hunk: "*** Add File: " filename LF add_line+
delete_hunk: "*** Delete File: " filename LF
update_hunk: "*** Update File: " filename LF change_move? change?

filename: /(.+)/
add_line: "+" /(.*)/ LF -> line

change_move: "*** Move to: " filename LF
change: (change_context | change_line)+ eof_line?

change_context: ("@@" | "@@ " /(.+)/) LF
change_line: ("+" | "-" | " ") /(.*)/ LF
eof_line: "*** End of File" LF

%import common.LF"#;

#[derive(Debug, Clone)]
pub struct PatchResult {
    pub text: String,
    pub touched_paths: Vec<PathBuf>,
    pub raw_touched: Vec<String>,
}

#[derive(Debug, Clone)]
struct HunkLine {
    tag: char,
    text: String,
}

#[derive(Debug, Clone)]
struct UpdateHunk {
    header: String,
    lines: Vec<HunkLine>,
    eof: bool,
}

#[derive(Debug, Clone)]
enum PatchOp {
    Add {
        path: String,
        content_lines: Vec<String>,
    },
    Delete {
        path: String,
    },
    Update {
        path: String,
        move_to: Option<String>,
        hunks: Vec<UpdateHunk>,
    },
}

fn parse_apply_patch(raw_patch: &str) -> Result<Vec<PatchOp>> {
    if raw_patch.trim().is_empty() {
        bail!("Patch text must be a non-empty string starting with '*** Begin Patch'.");
    }
    let normalized = raw_patch.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let mut idx = 0usize;
    while idx < lines.len() && lines[idx].trim().is_empty() {
        idx += 1;
    }
    if lines.get(idx).map(|s| s.trim()) != Some("*** Begin Patch") {
        bail!("Invalid patch: must begin with '*** Begin Patch'.");
    }
    idx += 1;

    let mut ops = Vec::new();
    while idx < lines.len() {
        let line = lines[idx];
        let trimmed = line.trim();
        if trimmed == "*** End Patch" {
            break;
        }
        if trimmed.is_empty() {
            idx += 1;
            continue;
        }

        if let Some(rest) = line.strip_prefix("*** Add File: ") {
            let target_path = rest.trim().to_string();
            idx += 1;
            let mut content_lines = Vec::new();
            while idx < lines.len() && !lines[idx].starts_with("*** ") {
                let l = lines[idx];
                if let Some(added) = l.strip_prefix('+') {
                    content_lines.push(added.to_string());
                } else {
                    bail!(
                        "Invalid '*** Add File: {target_path}' line (must start with '+'): {}",
                        l.chars().take(60).collect::<String>()
                    );
                }
                idx += 1;
            }
            ops.push(PatchOp::Add {
                path: target_path,
                content_lines,
            });
            continue;
        }

        if let Some(rest) = line.strip_prefix("*** Delete File: ") {
            ops.push(PatchOp::Delete {
                path: rest.trim().to_string(),
            });
            idx += 1;
            continue;
        }

        if let Some(rest) = line.strip_prefix("*** Update File: ") {
            let target_path = rest.trim().to_string();
            idx += 1;
            let mut move_to = None;
            if idx < lines.len()
                && let Some(m) = lines[idx].strip_prefix("*** Move to: ")
            {
                move_to = Some(m.trim().to_string());
                idx += 1;
            }
            let mut hunks = Vec::new();
            while idx < lines.len() && !lines[idx].starts_with("*** ") {
                let cur = lines[idx];
                let is_implicit =
                    cur.starts_with('+') || cur.starts_with('-') || cur.starts_with(' ');
                if cur.starts_with("@@") || is_implicit {
                    let mut header = String::new();
                    if cur.starts_with("@@") {
                        header = strip_hunk_header(cur);
                        idx += 1;
                    }
                    let mut hunk_lines = Vec::new();
                    let mut eof = false;
                    while idx < lines.len()
                        && !lines[idx].starts_with("@@")
                        && !lines[idx].starts_with("*** ")
                    {
                        let hl = lines[idx];
                        if let Some(body) = hl.strip_prefix('+') {
                            hunk_lines.push(HunkLine {
                                tag: '+',
                                text: body.to_string(),
                            });
                        } else if let Some(body) = hl.strip_prefix('-') {
                            hunk_lines.push(HunkLine {
                                tag: '-',
                                text: body.to_string(),
                            });
                        } else if let Some(body) = hl.strip_prefix(' ') {
                            hunk_lines.push(HunkLine {
                                tag: ' ',
                                text: body.to_string(),
                            });
                        } else if hl.is_empty() {
                            hunk_lines.push(HunkLine {
                                tag: ' ',
                                text: String::new(),
                            });
                        } else {
                            bail!(
                                "Invalid hunk line in '{target_path}': expected ' ', '+', or '-', got '{}'",
                                hl.chars().take(40).collect::<String>()
                            );
                        }
                        idx += 1;
                    }
                    if idx < lines.len() && lines[idx].trim() == "*** End of File" {
                        eof = true;
                        idx += 1;
                    }
                    if !hunk_lines.is_empty() {
                        hunks.push(UpdateHunk {
                            header,
                            lines: hunk_lines,
                            eof,
                        });
                    }
                } else if cur.trim().is_empty() {
                    idx += 1;
                } else {
                    bail!(
                        "Expected '@@' hunk header inside '*** Update File: {target_path}', got '{}'",
                        cur.chars().take(60).collect::<String>()
                    );
                }
            }
            ops.push(PatchOp::Update {
                path: target_path,
                move_to,
                hunks,
            });
            continue;
        }

        bail!(
            "Unexpected patch directive: '{}'",
            line.chars().take(80).collect::<String>()
        );
    }

    if ops.is_empty() {
        bail!("Patch contained no file operations.");
    }
    Ok(ops)
}

fn strip_hunk_header(line: &str) -> String {
    let trimmed = line.trim_start_matches("@@").trim();
    if let Some((_, rest)) = trimmed.split_once("@@") {
        rest.trim().to_string()
    } else {
        trimmed.to_string()
    }
}

fn normalize_unicode_punctuation(s: &str) -> String {
    s.trim()
        .chars()
        .map(|c| match c {
            '\u{2010}' | '\u{2011}' | '\u{2012}' | '\u{2013}' | '\u{2014}' | '\u{2015}'
            | '\u{2212}' => '-',
            '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}' => '\'',
            '\u{201C}' | '\u{201D}' | '\u{201E}' | '\u{201F}' => '"',
            '\u{00A0}' | '\u{2002}' | '\u{2003}' | '\u{2004}' | '\u{2005}' | '\u{2006}'
            | '\u{2007}' | '\u{2008}' | '\u{2009}' | '\u{200A}' | '\u{202F}' | '\u{205F}'
            | '\u{3000}' => ' ',
            other => other,
        })
        .collect()
}

fn line_matches(pass: usize, a: &str, b: &str) -> bool {
    match pass {
        0 => a == b,
        1 => a.trim_end() == b.trim_end(),
        2 => a.trim() == b.trim(),
        _ => normalize_unicode_punctuation(a) == normalize_unicode_punctuation(b),
    }
}

fn find_sequence(
    haystack: &[String],
    needle: &[String],
    start_at: usize,
    pass: usize,
) -> Option<usize> {
    if needle.is_empty() {
        return Some(start_at.min(haystack.len()));
    }
    if needle.len() > haystack.len() {
        return None;
    }
    let max_start = haystack.len() - needle.len();
    (start_at.min(haystack.len())..=max_start).find(|&i| {
        needle
            .iter()
            .enumerate()
            .all(|(j, n)| line_matches(pass, &haystack[i + j], n))
    })
}

fn build_hashline_rescue(lines: &[String], expected: &[String]) -> Option<String> {
    let first_non_empty = expected.iter().map(|s| s.trim()).find(|s| s.len() >= 4)?;
    let best = lines
        .iter()
        .position(|l| l.trim() == first_non_empty || l.trim().contains(first_non_empty))?;
    let start = best.saturating_sub(2);
    let end = (best + expected.len() + 3).min(lines.len());
    let snippet = (start..end)
        .map(|i| format!("{}:{}|{}", i + 1, compute_line_hash(&lines[i]), lines[i]))
        .collect::<Vec<_>>()
        .join("\n");
    Some(snippet)
}

fn apply_hunks(original: &[String], hunks: &[UpdateHunk], raw_path: &str) -> Result<Vec<String>> {
    let mut working = original.to_vec();
    let mut cursor = 0usize;

    for (h_idx, hunk) in hunks.iter().enumerate() {
        let expected: Vec<String> = hunk
            .lines
            .iter()
            .filter(|l| l.tag == ' ' || l.tag == '-')
            .map(|l| l.text.clone())
            .collect();
        let replacement: Vec<String> = hunk
            .lines
            .iter()
            .filter(|l| l.tag == ' ' || l.tag == '+')
            .map(|l| l.text.clone())
            .collect();

        let mut search_start = cursor;
        if !hunk.header.is_empty()
            && let Some(pos) = working[cursor..]
                .iter()
                .position(|l| l.contains(&hunk.header))
        {
            search_start = cursor + pos;
        }

        let mut matched = None;
        for pass in 0..4 {
            if hunk.eof && !expected.is_empty() && working.len() >= expected.len() {
                let tail = working.len() - expected.len();
                if find_sequence(&working, &expected, tail, pass) == Some(tail) {
                    matched = Some(tail);
                    break;
                }
            }
            if let Some(pos) = find_sequence(&working, &expected, search_start, pass) {
                matched = Some(pos);
                break;
            }
            if search_start > 0
                && let Some(pos) = find_sequence(&working, &expected, 0, pass)
            {
                matched = Some(pos);
                break;
            }
        }

        let Some(pos) = matched else {
            let hint = build_hashline_rescue(&working, &expected)
                .map(|r| format!("\nClosest region with Hashline anchors:\n{r}"))
                .unwrap_or_else(|| " Read the target lines first to verify exact context.".into());
            bail!(
                "Patch hunk #{} failed to match in '{raw_path}'.{hint}",
                h_idx + 1
            );
        };

        working.splice(pos..pos + expected.len(), replacement.iter().cloned());
        cursor = pos + replacement.len();
    }

    Ok(working)
}

enum StagedOp {
    Write {
        op_code: &'static str,
        raw_path: String,
        full_path: PathBuf,
        move_to_raw: Option<String>,
        move_to_full: Option<PathBuf>,
        content: String,
        line_count: usize,
    },
    Delete {
        raw_path: String,
        full_path: PathBuf,
    },
}

fn resolve_target(raw: &str, cwd: &Path) -> Result<PathBuf> {
    if raw.trim().is_empty() {
        bail!("Patch file path must be non-empty.");
    }
    let p = Path::new(raw);
    Ok(if p.is_absolute() {
        p.to_path_buf()
    } else {
        cwd.join(p)
    })
}

/// Atomically validates and applies a multi-file Codex `apply_patch` payload.
pub fn execute_apply_patch(
    raw_patch: &str,
    cwd: &Path,
    enable_fatal_syntax: bool,
    allow_env_templates: &[String],
) -> Result<PatchResult> {
    let ops = parse_apply_patch(raw_patch)?;
    let mut staged = Vec::with_capacity(ops.len());

    // Phase 1: Validate every file op in memory before mutating disk.
    for op in ops {
        match op {
            PatchOp::Add {
                path,
                content_lines,
            } => {
                let full_path = resolve_target(&path, cwd)?;
                assert_writable_target(&path, &full_path, allow_env_templates)?;
                let line_count = content_lines.len();
                let mut content = content_lines.join("\n");
                content.push('\n');
                staged.push(StagedOp::Write {
                    op_code: "A",
                    raw_path: path,
                    full_path,
                    move_to_raw: None,
                    move_to_full: None,
                    content,
                    line_count,
                });
            }
            PatchOp::Delete { path } => {
                let full_path = resolve_target(&path, cwd)?;
                assert_writable_target(&path, &full_path, allow_env_templates)?;
                if !full_path.exists() {
                    bail!("Cannot delete missing file: '{path}'");
                }
                staged.push(StagedOp::Delete {
                    raw_path: path,
                    full_path,
                });
            }
            PatchOp::Update {
                path,
                move_to,
                hunks,
            } => {
                let full_path = resolve_target(&path, cwd)?;
                assert_writable_target(&path, &full_path, allow_env_templates)?;
                if !full_path.exists() {
                    bail!("Cannot update missing file: '{path}'");
                }
                let move_to_full = if let Some(ref mt) = move_to {
                    let f = resolve_target(mt, cwd)?;
                    assert_writable_target(mt, &f, allow_env_templates)?;
                    Some(f)
                } else {
                    None
                };
                let raw_orig = fs::read_to_string(&full_path)
                    .with_context(|| format!("failed to read '{path}'"))?;
                let had_crlf = raw_orig.contains("\r\n");
                let normalized = raw_orig.replace("\r\n", "\n");
                let orig_lines: Vec<String> = normalized.split('\n').map(String::from).collect();
                let next_lines = apply_hunks(&orig_lines, &hunks, &path)?;
                let next_text = next_lines.join("\n");
                let content = if had_crlf {
                    next_text.replace('\n', "\r\n")
                } else {
                    next_text
                };
                staged.push(StagedOp::Write {
                    op_code: if move_to_full.is_some() { "R" } else { "M" },
                    raw_path: path,
                    full_path,
                    move_to_raw: move_to,
                    move_to_full,
                    content,
                    line_count: next_lines.len(),
                });
            }
        }
    }

    // Phase 2: Commit validated mutations and run 0-byte-when-clean fatal syntax checks.
    let mut summary_lines = vec!["Applied patch successfully:".to_string()];
    let mut touched_paths = Vec::new();
    let mut raw_touched = Vec::new();

    for item in staged {
        match item {
            StagedOp::Delete {
                raw_path,
                full_path,
            } => {
                fs::remove_file(&full_path)?;
                summary_lines.push(format!("D {raw_path}"));
                touched_paths.push(full_path);
                raw_touched.push(raw_path);
            }
            StagedOp::Write {
                op_code,
                raw_path,
                full_path,
                move_to_raw,
                move_to_full,
                content,
                line_count,
            } => {
                let write_path = move_to_full.as_ref().unwrap_or(&full_path);
                if let Some(parent) = write_path.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::write(write_path, &content)?;
                if let Some(ref mt) = move_to_full
                    && mt != &full_path
                    && full_path.exists()
                {
                    let _ = fs::remove_file(&full_path);
                }
                let display = match &move_to_raw {
                    Some(mt) => format!("{raw_path} -> {mt}"),
                    None => raw_path.clone(),
                };
                summary_lines.push(format!("{op_code} {display} ({line_count} lines)"));
                touched_paths.push(write_path.clone());
                raw_touched.push(move_to_raw.unwrap_or(raw_path));

                if enable_fatal_syntax && let Some(diag) = check_fatal_syntax(write_path) {
                    summary_lines.push(diag);
                }
            }
        }
    }

    Ok(PatchResult {
        text: summary_lines.join("\n"),
        touched_paths,
        raw_touched,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supports_implicit_hunks_and_4pass_unicode_fuzzy_matching() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("sample.py");
        fs::write(
            &file,
            "def greet():\n    return \u{201C}hello \u{2014} world\u{201D}  \n",
        )
        .unwrap();

        let patch = [
            "*** Begin Patch",
            "*** Update File: sample.py",
            " def greet():",
            "-  return \"hello - world\"",
            "+    return \"fixed\"",
            "*** End Patch",
        ]
        .join("\n");

        let res = execute_apply_patch(&patch, tmp.path(), true, &[".env.example".into()]).unwrap();
        assert!(res.text.contains("Applied patch successfully"));
        assert!(!res.text.contains("[fatal-syntax]"));
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "def greet():\n    return \"fixed\"\n"
        );
    }

    #[test]
    fn rejects_protected_paths_atomically() {
        let tmp = tempfile::tempdir().unwrap();
        let patch = [
            "*** Begin Patch",
            "*** Add File: ok.txt",
            "+hello",
            "*** Add File: .env",
            "+SECRET=1",
            "*** End Patch",
        ]
        .join("\n");
        let err = execute_apply_patch(&patch, tmp.path(), false, &[".env.example".into()]);
        assert!(err.is_err());
        assert!(
            !tmp.path().join("ok.txt").exists(),
            "atomic validation must prevent partial writes"
        );
    }
}
