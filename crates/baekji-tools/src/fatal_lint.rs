use std::path::Path;
use std::process::Command;

fn cap_error_lines(raw: &str, max_lines: usize) -> String {
    let lines: Vec<&str> = raw
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.is_empty() {
        return String::new();
    }
    let head = lines
        .iter()
        .take(max_lines)
        .copied()
        .collect::<Vec<_>>()
        .join("\n");
    if lines.len() > max_lines {
        format!(
            "{head}\n... (+{} more fatal syntax lines)",
            lines.len() - max_lines
        )
    } else {
        head
    }
}

/// 0-byte-when-clean fatal syntax checker ported directly from `pi-lean v1.5`.
/// Never emits noisy style warnings; checks only hard syntax / undefined-name errors.
pub fn check_fatal_syntax(full_path: &Path) -> Option<String> {
    let ext = full_path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "py" => {
            if let Ok(out) = Command::new("ruff")
                .args([
                    "check",
                    "--no-cache",
                    "--output-format",
                    "concise",
                    "--select",
                    "E9,F821,F822,F823",
                ])
                .arg(full_path)
                .output()
            {
                if out.status.success() {
                    return None;
                }
                let combined = format!(
                    "{}\n{}",
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                );
                let msg = cap_error_lines(&combined, 4);
                return if msg.is_empty() {
                    None
                } else {
                    Some(format!("[fatal-syntax] {msg}"))
                };
            }
            if let Ok(out) = Command::new("python3")
                .args(["-m", "py_compile"])
                .arg(full_path)
                .output()
            {
                if out.status.success() {
                    return None;
                }
                let combined = format!(
                    "{}\n{}",
                    String::from_utf8_lossy(&out.stderr),
                    String::from_utf8_lossy(&out.stdout)
                );
                let msg = cap_error_lines(&combined, 4);
                return if msg.is_empty() {
                    None
                } else {
                    Some(format!("[fatal-syntax] {msg}"))
                };
            }
            None
        }
        "sh" | "bash" => {
            let out = Command::new("bash")
                .arg("-n")
                .arg(full_path)
                .output()
                .ok()?;
            if out.status.success() {
                return None;
            }
            let msg = cap_error_lines(&String::from_utf8_lossy(&out.stderr), 4);
            if msg.is_empty() {
                None
            } else {
                Some(format!("[fatal-syntax] {msg}"))
            }
        }
        "js" | "mjs" | "cjs" => {
            let out = Command::new("node")
                .arg("--check")
                .arg(full_path)
                .output()
                .ok()?;
            if out.status.success() {
                return None;
            }
            let msg = cap_error_lines(&String::from_utf8_lossy(&out.stderr), 4);
            if msg.is_empty() {
                None
            } else {
                Some(format!("[fatal-syntax] {msg}"))
            }
        }
        _ => None,
    }
}
