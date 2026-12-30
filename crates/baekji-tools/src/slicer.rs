use baekji_protocol::OutputSlicerConfig;
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct SliceResult {
    pub text: String,
    pub truncated: bool,
    pub total_lines: usize,
    pub total_bytes: usize,
    pub log_path: Option<PathBuf>,
}

/// Collapses noisy `\r` progress bar updates while normalizing `\r\n` to `\n`.
pub fn normalize_terminal_noise(raw: &str) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let lf = raw.replace("\r\n", "\n");
    if !lf.contains('\r') {
        return lf;
    }
    lf.split('\n')
        .map(|line| {
            if !line.contains('\r') {
                return line;
            }
            line.rsplit('\r').find(|seg| !seg.is_empty()).unwrap_or("")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn trim_lines_to_byte_budget<'a>(
    lines: &[&'a str],
    max_bytes: usize,
    from_end: bool,
) -> Vec<&'a str> {
    let mut selected = Vec::new();
    let mut used = 0usize;
    let iter: Box<dyn Iterator<Item = &&'a str>> = if from_end {
        Box::new(lines.iter().rev())
    } else {
        Box::new(lines.iter())
    };
    for line in iter {
        let line_bytes = line.len() + 1;
        if used + line_bytes > max_bytes {
            if selected.is_empty() {
                // Keep a UTF-8 safe slice of the single oversized line.
                let slice = if from_end {
                    let start = line.len().saturating_sub(max_bytes);
                    let mut idx = start;
                    while idx < line.len() && !line.is_char_boundary(idx) {
                        idx += 1;
                    }
                    &line[idx..]
                } else {
                    let mut end = max_bytes.min(line.len());
                    while end > 0 && !line.is_char_boundary(end) {
                        end -= 1;
                    }
                    &line[..end]
                };
                selected.push(slice);
            }
            break;
        }
        selected.push(*line);
        used += line_bytes;
    }
    if from_end {
        selected.reverse();
    }
    selected
}

fn persist_full_log(log_dir: &Path, cleaned: &str) -> Option<PathBuf> {
    let _ = fs::create_dir_all(log_dir);
    let log_path = log_dir.join(format!("bash-{}.log", Uuid::new_v4().simple()));
    if fs::write(&log_path, cleaned).is_ok() {
        Some(log_path)
    } else {
        None
    }
}

/// Deterministic `Oppi`-style 1/3 Head + 2/3 Tail + Pass-Quiet output slicer ($0 LLM cost).
pub fn slice_command_output(
    raw: &str,
    cfg: &OutputSlicerConfig,
    pass_quiet: bool,
    log_dir: Option<&Path>,
) -> SliceResult {
    let cleaned = normalize_terminal_noise(raw);
    let total_bytes = cleaned.len();
    let lines: Vec<&str> = cleaned.split('\n').collect();
    let total_lines = lines.len();
    let default_dir = std::env::temp_dir().join("baekji-logs");
    let effective_dir = log_dir.unwrap_or(&default_dir);

    if pass_quiet && cfg.pass_quiet_tail_lines > 0 && total_lines > cfg.pass_quiet_tail_lines + 4 {
        let log_path = persist_full_log(effective_dir, &cleaned);
        let tail_start = total_lines.saturating_sub(cfg.pass_quiet_tail_lines);
        let tail = trim_lines_to_byte_budget(&lines[tail_start..], cfg.max_bytes.min(4096), true);
        let log_note = log_path
            .as_ref()
            .map(|p| format!("; full log at {}", p.display()))
            .unwrap_or_default();
        let banner = format!(
            "[... baekji pass-quiet: exit=0 test output compressed (kept last {} of {} lines{log_note}) ...]",
            tail.len(),
            total_lines
        );
        return SliceResult {
            text: format!("{banner}\n{}", tail.join("\n")),
            truncated: true,
            total_lines,
            total_bytes,
            log_path,
        };
    }

    if total_lines <= cfg.max_lines && total_bytes <= cfg.max_bytes {
        return SliceResult {
            text: cleaned,
            truncated: false,
            total_lines,
            total_bytes,
            log_path: None,
        };
    }

    let log_path = persist_full_log(effective_dir, &cleaned);
    let head_line_budget = ((cfg.max_lines as f64) * cfg.head_ratio).floor().max(1.0) as usize;
    let tail_line_budget = cfg.max_lines.saturating_sub(head_line_budget).max(1);
    let head_byte_budget = ((cfg.max_bytes as f64) * cfg.head_ratio).floor().max(256.0) as usize;
    let tail_byte_budget = cfg.max_bytes.saturating_sub(head_byte_budget).max(256);

    let (head_lines, tail_lines) = if total_lines > cfg.max_lines {
        (
            trim_lines_to_byte_budget(&lines[..head_line_budget], head_byte_budget, false),
            trim_lines_to_byte_budget(
                &lines[total_lines.saturating_sub(tail_line_budget)..],
                tail_byte_budget,
                true,
            ),
        )
    } else {
        let mid = ((total_lines as f64) * cfg.head_ratio).floor().max(1.0) as usize;
        (
            trim_lines_to_byte_budget(&lines[..mid], head_byte_budget, false),
            trim_lines_to_byte_budget(&lines[mid..], tail_byte_budget, true),
        )
    };

    let omitted = total_lines.saturating_sub(head_lines.len() + tail_lines.len());
    let log_hint = log_path
        .as_ref()
        .map(|p| format!(" Full log saved at: {}", p.display()))
        .unwrap_or_default();
    let banner = format!(
        "[... baekji truncated output: omitted {omitted} of {total_lines} lines ({total_bytes} bytes total; kept 1/3 head + 2/3 tail).{log_hint} ...]"
    );

    SliceResult {
        text: format!(
            "{}\n{banner}\n{}",
            head_lines.join("\n"),
            tail_lines.join("\n")
        ),
        truncated: true,
        total_lines,
        total_bytes,
        log_path,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collapses_cr_progress_and_slices_head_tail() {
        assert_eq!(
            normalize_terminal_noise("10%\r50%\r100%\ndone"),
            "100%\ndone"
        );

        let cfg = OutputSlicerConfig {
            max_lines: 30,
            max_bytes: 8192,
            head_ratio: 0.3334,
            pass_quiet_tail_lines: 5,
        };
        let big = (1..=100)
            .map(|i| format!("line-{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let sliced = slice_command_output(&big, &cfg, false, None);
        assert!(sliced.truncated);
        assert!(sliced.text.contains("line-1"));
        assert!(sliced.text.contains("line-100"));
        assert!(sliced.log_path.is_some());

        let quiet = slice_command_output(&big, &cfg, true, None);
        assert!(quiet.truncated);
        assert!(quiet.text.contains("pass-quiet"));
        assert!(quiet.text.contains("line-100"));
        assert!(!quiet.text.contains("line-1\n"));
    }
}
