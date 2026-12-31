use anyhow::{Result, bail};
use baekji_protocol::ToolDef;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::oneshot;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserQuestionOption {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserQuestion {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    pub question: String,
    #[serde(default)]
    pub multi_select: bool,
    pub options: Vec<UserQuestionOption>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserQuestionAnswer {
    pub question: String,
    pub selected: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_text: Option<String>,
}

#[derive(Debug)]
pub struct UserQuestionRequest {
    pub questions: Vec<UserQuestion>,
    pub respond: oneshot::Sender<Option<Vec<UserQuestionAnswer>>>,
}

/// Interactive-TUI-only tool schema (never exposed in headless `-p` / benchmark runs).
/// Modeled on Claude Code `AskUserQuestion` / Codex `request_user_input` / OpenCode `question`.
pub fn ask_user_tool_definition() -> ToolDef {
    ToolDef {
        name: "ask_user".to_string(),
        description: "Ask the user 1 to 4 structured multiple-choice questions to clarify ambiguous requirements or design trade-offs. Put the recommended option first with '(Recommended)'. The TUI automatically appends an 'Other' free-text option.".to_string(),
        parameters: json!({
            "type": "object",
            "properties": {
                "questions": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": 4,
                    "items": {
                        "type": "object",
                        "properties": {
                            "header": {
                                "type": "string",
                                "description": "Optional short tag (<=16 chars), e.g. 'Architecture'"
                            },
                            "question": {
                                "type": "string",
                                "description": "Concise question for the user"
                            },
                            "multi_select": {
                                "type": "boolean",
                                "description": "Allow selecting multiple options (default false)"
                            },
                            "options": {
                                "type": "array",
                                "minItems": 2,
                                "maxItems": 6,
                                "items": {
                                    "type": "object",
                                    "properties": {
                                        "label": { "type": "string" },
                                        "description": { "type": "string" }
                                    },
                                    "required": ["label"],
                                    "additionalProperties": false
                                }
                            }
                        },
                        "required": ["question", "options"],
                        "additionalProperties": false
                    }
                }
            },
            "required": ["questions"],
            "additionalProperties": false
        }),
        openai_lark_grammar: None,
    }
}

/// Tolerant parser for `ask_user` arguments across diverse models (OpenAI, DeepSeek, Anthropic, local).
pub fn parse_ask_user_args(args: &Value) -> Result<Vec<UserQuestion>> {
    let raw_list = args
        .get("questions")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty());

    // Also tolerate single-question object form `{ question, options }` gracefully.
    let owned_single;
    let items: &[Value] = match raw_list {
        Some(arr) => arr.as_slice(),
        None if args.get("question").is_some() => {
            owned_single = vec![args.clone()];
            &owned_single
        }
        None => bail!("`ask_user` requires a non-empty `questions` array"),
    };

    let mut out = Vec::new();
    for item in items.iter().take(4) {
        let question = item
            .get("question")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow::anyhow!("each question must have a non-empty `question`"))?
            .to_string();
        let header = item
            .get("header")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let multi_select = item
            .get("multi_select")
            .or_else(|| item.get("multiSelect"))
            .or_else(|| item.get("multiple"))
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let mut options = Vec::new();
        if let Some(arr) = item.get("options").and_then(Value::as_array) {
            for opt in arr.iter().take(6) {
                if let Some(s) = opt.as_str() {
                    let t = s.trim();
                    if !t.is_empty() {
                        options.push(UserQuestionOption {
                            label: t.to_string(),
                            description: None,
                        });
                    }
                } else if let Some(lbl) = opt
                    .get("label")
                    .or_else(|| opt.get("title"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let desc = opt
                        .get("description")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string);
                    options.push(UserQuestionOption {
                        label: lbl.to_string(),
                        description: desc,
                    });
                }
            }
        }
        if options.is_empty() {
            bail!("question '{question}' must provide at least one option");
        }
        out.push(UserQuestion {
            header,
            question,
            multi_select,
            options,
        });
    }
    Ok(out)
}

pub fn format_answers_for_tool_result(answers: &[UserQuestionAnswer]) -> String {
    let mut lines = Vec::with_capacity(answers.len() + 1);
    lines.push("User answers:".to_string());
    for (i, a) in answers.iter().enumerate() {
        let mut parts = a.selected.clone();
        if let Some(custom) = &a.custom_text {
            let t = custom.trim();
            if !t.is_empty() {
                parts.push(format!("Other: {t}"));
            }
        }
        let joined = if parts.is_empty() {
            "(no selection)".to_string()
        } else {
            parts.join(", ")
        };
        lines.push(format!("Q{}. {} -> {}", i + 1, a.question, joined));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_structured_and_compact_ask_user_payloads() {
        let v = json!({
            "questions": [
                {
                    "header": "Viewport",
                    "question": "Which viewport mode?",
                    "multiSelect": false,
                    "options": [
                        { "label": "(Recommended) Inline", "description": "Native scrollback" },
                        { "label": "Fullscreen" }
                    ]
                }
            ]
        });
        let qs = parse_ask_user_args(&v).unwrap();
        assert_eq!(qs.len(), 1);
        assert_eq!(qs[0].header.as_deref(), Some("Viewport"));
        assert_eq!(qs[0].options.len(), 2);
        assert_eq!(
            qs[0].options[0].description.as_deref(),
            Some("Native scrollback")
        );

        let formatted = format_answers_for_tool_result(&[UserQuestionAnswer {
            question: qs[0].question.clone(),
            selected: vec!["(Recommended) Inline".into()],
            custom_text: None,
        }]);
        assert!(formatted.contains("Q1. Which viewport mode? -> (Recommended) Inline"));
    }
}
