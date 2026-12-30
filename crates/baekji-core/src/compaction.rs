use baekji_protocol::{Message, Role};

/// Rough 4-chars-per-token estimator used for proactive compaction budgeting.
pub fn estimate_messages_tokens(messages: &[Message]) -> usize {
    let mut chars = 0usize;
    for m in messages {
        chars += m.plain_text().len();
        for tc in m.tool_calls() {
            chars += tc.name.len() + tc.arguments.to_string().len();
        }
        if let Some(tr) = &m.tool_result {
            chars += tr.content.len();
        }
    }
    chars / 4 + messages.len() * 12
}

/// Deterministic zero-LLM-cost history compactor preserving the initial user goal,
/// a concise digest of dropped tool/assistant steps, and the most recent `keep_recent` messages.
pub fn compact_history(messages: &[Message], keep_recent: usize) -> (String, Vec<Message>, usize) {
    if messages.len() <= keep_recent + 1 {
        return (String::new(), messages.to_vec(), 0);
    }
    let split_idx = messages.len().saturating_sub(keep_recent);
    let dropped = &messages[..split_idx];
    let kept = messages[split_idx..].to_vec();

    let mut summary_lines = Vec::new();
    summary_lines.push(format!("Compacted {} earlier messages:", dropped.len()));

    let mut edited_files = Vec::new();
    let mut commands = Vec::new();
    for m in dropped {
        match m.role {
            Role::User => {
                let first: String = m.plain_text().chars().take(180).collect();
                summary_lines.push(format!("- User request: {}", first.replace('\n', " ")));
            }
            Role::Assistant => {
                for tc in m.tool_calls() {
                    if tc.name == "apply_patch" {
                        edited_files.push("apply_patch".to_string());
                    } else if tc.name == "bash"
                        && let Some(cmd) = tc.arguments.get("command").and_then(|v| v.as_str())
                    {
                        commands.push(cmd.chars().take(90).collect::<String>());
                    }
                }
            }
            Role::ToolResult => {
                if let Some(tr) = &m.tool_result
                    && tr.tool_name == "apply_patch"
                    && !tr.is_error
                {
                    let head: String = tr.content.lines().take(4).collect::<Vec<_>>().join(" | ");
                    edited_files.push(head);
                }
            }
            _ => {}
        }
    }
    if !edited_files.is_empty() {
        summary_lines.push(format!(
            "- Prior edits: {}",
            edited_files
                .into_iter()
                .take(8)
                .collect::<Vec<_>>()
                .join("; ")
        ));
    }
    if !commands.is_empty() {
        summary_lines.push(format!(
            "- Prior shell commands: {}",
            commands
                .into_iter()
                .rev()
                .take(6)
                .collect::<Vec<_>>()
                .join(" ; ")
        ));
    }

    let summary = summary_lines.join("\n");
    (summary, kept, dropped.len())
}
