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

#[derive(Debug, Clone)]
pub struct CompactionPlan {
    pub summary: String,
    pub preserved_users: Vec<Message>,
    pub kept_messages: Vec<Message>,
    pub dropped_count: usize,
}

fn is_safe_turn_boundary(msg: &Message) -> bool {
    matches!(msg.role, Role::User | Role::Assistant)
}

/// Finds a split index in `1..messages.len()` such that `messages[split_idx..]` begins on a
/// `Role::User` or `Role::Assistant` boundary (never an orphaned `Role::ToolResult`) and
/// `messages[..split_idx]` contains at least one non-`User` message worth compacting.
fn find_safe_split_idx(messages: &[Message], raw_split: usize) -> Option<usize> {
    if messages.len() <= 1 {
        return None;
    }
    let clamped = raw_split.clamp(1, messages.len() - 1);
    let has_compactable_prefix = |idx: usize| messages[..idx].iter().any(|m| m.role != Role::User);

    if is_safe_turn_boundary(&messages[clamped]) && has_compactable_prefix(clamped) {
        return Some(clamped);
    }

    // Prefer walking backward to the owning Assistant/User boundary so we keep the whole
    // recent tool call + tool result exchange intact.
    for i in (1..clamped).rev() {
        if is_safe_turn_boundary(&messages[i]) && has_compactable_prefix(i) {
            return Some(i);
        }
    }

    // Otherwise walk forward past the tool-result run so we drop the whole old tool group
    // cleanly without leaving any orphaned `Role::ToolResult`.
    messages
        .iter()
        .enumerate()
        .skip(clamped + 1)
        .find_map(|(i, msg)| (is_safe_turn_boundary(msg) && has_compactable_prefix(i)).then_some(i))
}

/// Deterministic zero-LLM-cost history compactor preserving:
/// 1. Every dropped `Role::User` prompt verbatim (never truncated),
/// 2. A concise digest of dropped assistant/tool steps (and any prior compaction digest),
/// 3. Up to `keep_recent` recent messages aligned cleanly to a `User`/`Assistant` boundary
///    so no orphaned `Role::ToolResult` can ever be produced.
pub fn plan_compaction(messages: &[Message], keep_recent: usize) -> CompactionPlan {
    if messages.len() <= keep_recent + 1 {
        return CompactionPlan {
            summary: String::new(),
            preserved_users: Vec::new(),
            kept_messages: messages.to_vec(),
            dropped_count: 0,
        };
    }

    let raw_split = messages.len().saturating_sub(keep_recent.max(1));
    let Some(split_idx) = find_safe_split_idx(messages, raw_split) else {
        return CompactionPlan {
            summary: String::new(),
            preserved_users: Vec::new(),
            kept_messages: messages.to_vec(),
            dropped_count: 0,
        };
    };

    let dropped = &messages[..split_idx];
    let kept_messages = messages[split_idx..].to_vec();

    let mut preserved_users = Vec::new();
    let mut prior_digests = Vec::new();
    let mut edited_files = Vec::new();
    let mut commands = Vec::new();
    let mut dropped_non_user = 0usize;

    for m in dropped {
        match m.role {
            Role::User => {
                // Preserve full user task prompt(s) verbatim — never truncate to 180 chars.
                preserved_users.push(m.clone());
            }
            Role::Assistant => {
                dropped_non_user += 1;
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
                dropped_non_user += 1;
                if let Some(tr) = &m.tool_result
                    && tr.tool_name == "apply_patch"
                    && !tr.is_error
                {
                    let head: String = tr.content.lines().take(4).collect::<Vec<_>>().join(" | ");
                    edited_files.push(head);
                }
            }
            Role::Custom => {
                dropped_non_user += 1;
                if m.custom_type.as_deref() == Some("compaction_summary") {
                    for line in m.plain_text().lines() {
                        let trimmed = line.trim();
                        if trimmed.starts_with("- Prior ") {
                            prior_digests.push(trimmed.to_string());
                        }
                    }
                }
            }
            Role::System => {
                dropped_non_user += 1;
            }
        }
    }

    if dropped_non_user == 0 {
        return CompactionPlan {
            summary: String::new(),
            preserved_users: Vec::new(),
            kept_messages: messages.to_vec(),
            dropped_count: 0,
        };
    }

    let mut summary_lines = Vec::new();
    summary_lines.push(format!(
        "Compacted {dropped_non_user} earlier assistant/tool messages (original user prompt(s) preserved verbatim above; {} recent messages retained below):",
        kept_messages.len()
    ));
    for line in prior_digests.into_iter().rev().take(4).rev() {
        summary_lines.push(line);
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

    CompactionPlan {
        summary: summary_lines.join("\n"),
        preserved_users,
        kept_messages,
        dropped_count: dropped_non_user,
    }
}

/// Legacy tuple wrapper over [`plan_compaction`], returning `(summary, kept_messages, dropped_count)`
/// where `kept_messages` includes preserved `Role::User` prompts followed by the retained tail.
pub fn compact_history(messages: &[Message], keep_recent: usize) -> (String, Vec<Message>, usize) {
    let plan = plan_compaction(messages, keep_recent);
    if plan.dropped_count == 0 {
        return (String::new(), plan.kept_messages, 0);
    }
    let mut combined = plan.preserved_users;
    combined.extend(plan.kept_messages);
    (plan.summary, combined, plan.dropped_count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use baekji_protocol::{ContentBlock, ToolResultData};
    use serde_json::json;

    fn mk_assistant_tool(call_id: &str, cmd: &str) -> Message {
        Message {
            role: Role::Assistant,
            content: vec![ContentBlock::ToolCall {
                id: call_id.into(),
                name: "bash".into(),
                arguments: json!({ "command": cmd }),
                raw_input: None,
                is_custom_grammar: false,
            }],
            tool_result: None,
            custom_type: None,
            usage: None,
            stop_reason: None,
            response_id: None,
            timestamp_ms: 0,
        }
    }

    fn mk_tool_result(call_id: &str, out: &str) -> Message {
        Message::tool_result(ToolResultData {
            tool_call_id: call_id.into(),
            tool_name: "bash".into(),
            content: out.into(),
            is_error: false,
            is_custom_grammar: false,
            details: None,
        })
    }

    #[test]
    fn preserves_full_user_prompt_verbatim_and_aligns_tool_boundaries() {
        let long_prompt = format!("TASK_START: {} :TASK_END", "requirement ".repeat(60));
        assert!(long_prompt.len() > 500);

        let mut msgs = vec![Message::user(long_prompt.clone())];
        for i in 0..8 {
            let cid = format!("call_{i}");
            msgs.push(mk_assistant_tool(&cid, &format!("echo step-{i}")));
            msgs.push(mk_tool_result(&cid, &format!("out-{i}")));
        }

        // keep_recent = 3 lands directly on a ToolResult (index 14 of 17), so compaction MUST
        // align to the owning Assistant boundary (never starting kept_messages with ToolResult).
        let plan = plan_compaction(&msgs, 3);
        assert!(plan.dropped_count > 0);
        assert_eq!(plan.preserved_users.len(), 1);
        assert_eq!(plan.preserved_users[0].plain_text(), long_prompt);
        assert!(
            matches!(
                plan.kept_messages.first().map(|m| m.role),
                Some(Role::User | Role::Assistant)
            ),
            "kept_messages must never start with an orphaned ToolResult"
        );

        // Verify every ToolResult in kept_messages has its matching Assistant ToolCall in kept_messages.
        let mut seen_calls = std::collections::HashSet::new();
        for m in &plan.kept_messages {
            for tc in m.tool_calls() {
                seen_calls.insert(tc.id);
            }
            if m.role == Role::ToolResult {
                let tr = m.tool_result.as_ref().unwrap();
                assert!(
                    seen_calls.contains(&tr.tool_call_id),
                    "orphaned ToolResult {} in kept_messages",
                    tr.tool_call_id
                );
            }
        }
    }

    #[test]
    fn preserves_multi_turn_user_prompts_and_handles_forward_alignment() {
        // 1 user + 1 assistant with 4 parallel tool results + 1 follow-up user + 1 assistant + 1 tool result
        let mut msgs = vec![
            Message::user("first long user prompt ".repeat(20)),
            Message {
                role: Role::Assistant,
                content: (0..4)
                    .map(|i| ContentBlock::ToolCall {
                        id: format!("p{i}"),
                        name: "bash".into(),
                        arguments: json!({ "command": format!("cmd {i}") }),
                        raw_input: None,
                        is_custom_grammar: false,
                    })
                    .collect(),
                tool_result: None,
                custom_type: None,
                usage: None,
                stop_reason: None,
                response_id: None,
                timestamp_ms: 0,
            },
        ];
        for i in 0..4 {
            msgs.push(mk_tool_result(&format!("p{i}"), "ok"));
        }
        msgs.push(Message::user("second user prompt"));
        msgs.push(mk_assistant_tool("c_last", "ls"));
        msgs.push(mk_tool_result("c_last", "file.rs"));

        // keep_recent = 5 lands inside p2/p3 tool results; backward lands on Assistant at idx 1
        // whose prefix is only User (0 compactable non-user msgs), so forward alignment lands on
        // "second user prompt" cleanly with 0 orphan ToolResults.
        let plan = plan_compaction(&msgs, 5);
        assert_eq!(plan.dropped_count, 5); // 1 assistant + 4 tool results
        assert_eq!(plan.preserved_users.len(), 1);
        assert!(
            plan.preserved_users[0]
                .plain_text()
                .starts_with("first long")
        );
        assert_eq!(plan.kept_messages.len(), 3);
        assert_eq!(plan.kept_messages[0].role, Role::User);
        assert_eq!(plan.kept_messages[0].plain_text(), "second user prompt");
    }
}
