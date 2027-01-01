use crate::tui::catalog::ModelCatalog;
use crate::tui::input::InputBuffer;
use crate::tui::sessions::{SessionSummary, discover_recent_sessions, sessions_root_dir};
use baekji_core::AgentKernel;
use baekji_protocol::{ApprovalMode, ThinkingLevel};
use baekji_providers::AuthStore;
use ignore::WalkBuilder;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionItem {
    pub label: String,
    pub description: String,
    pub replacement: String,
    pub auto_submit_on_enter: bool,
    pub is_active: bool,
}

#[derive(Debug, Clone)]
pub struct CompletionPopup {
    pub title: String,
    pub items: Vec<CompletionItem>,
    pub selected: usize,
    pub replace_start: usize,
    pub replace_end: usize,
}

impl CompletionPopup {
    pub fn select_next(&mut self) {
        if !self.items.is_empty() {
            self.selected = (self.selected + 1) % self.items.len();
        }
    }

    pub fn select_prev(&mut self) {
        if !self.items.is_empty() {
            self.selected = if self.selected == 0 {
                self.items.len() - 1
            } else {
                self.selected - 1
            };
        }
    }

    pub fn selected_item(&self) -> Option<&CompletionItem> {
        self.items.get(self.selected)
    }
}

const SLASH_COMMANDS: &[(&str, &str)] = &[
    ("/connect", "Sign in (OAuth) or save masked API key"),
    ("/disconnect", "Remove saved credentials for a provider"),
    ("/model", "Switch provider & model (or `/model refresh`)"),
    ("/thinking", "Set thinking level supported by active model"),
    (
        "/mode",
        "Set approval mode (full-auto / auto-edit / suggest)",
    ),
    ("/undo", "Revert workspace files edited in the last turn"),
    (
        "/rewind",
        "Rewind last turn (conversation + files, or Esc×2)",
    ),
    ("/theme", "Switch color theme (dark / light / ansi)"),
    ("/trace", "Toggle thinking trace output (Ctrl+T)"),
    ("/new", "Start a fresh session (keeps previous for /resume)"),
    ("/resume", "Resume a recent workspace session"),
    ("/diff", "Show colored git diff for workspace"),
    ("/tree", "Show session branch tree"),
    ("/fork", "Fork active branch from a prior message"),
    ("/compact", "Compact earlier messages to free context"),
    (
        "/context",
        "Inspect loaded instructions (user/project/local), skills & context budget",
    ),
    ("/review", "Read-only diff review with active model"),
    ("/hooks", "Show active pre_tool & post_edit shell hooks"),
    (
        "/permissions",
        "Open interactive permissions & approval mode panel",
    ),
    ("/skills", "List discovered SKILL.md entries"),
    ("/copy", "Copy last response to clipboard"),
    (
        "/paste-image",
        "Attach screenshot from clipboard (Alt+V / Ctrl+V)",
    ),
    ("/mouse", "Toggle mouse scroll & drag-copy capture"),
    ("/clear", "Clear conversation viewport (Ctrl+L)"),
    ("/help", "Show all commands and shortcuts"),
    ("/quit", "Exit baekji cleanly"),
];

fn describe_thinking_level(level: ThinkingLevel) -> &'static str {
    match level {
        ThinkingLevel::Off => "Disable reasoning tokens",
        ThinkingLevel::Minimal => "Minimal reasoning budget",
        ThinkingLevel::Low => "Fast low-latency reasoning",
        ThinkingLevel::Medium => "Balanced reasoning depth",
        ThinkingLevel::High => "Deep reasoning budget",
        ThinkingLevel::Xhigh => "Extra-high reasoning budget",
        ThinkingLevel::Max => "Maximum reasoning budget",
    }
}

/// Cached workspace relative file index (`.gitignore`-respecting via `ignore`).
#[derive(Debug, Default)]
pub struct FileIndex {
    files: Vec<String>,
}

impl FileIndex {
    pub fn scan(cwd: &Path) -> Self {
        let mut files = Vec::new();
        let walker = WalkBuilder::new(cwd)
            .hidden(false)
            .git_ignore(true)
            .git_global(true)
            .git_exclude(true)
            .max_depth(Some(6))
            .filter_entry(|e| {
                let name = e.file_name().to_string_lossy();
                name != ".git" && name != "target" && name != "node_modules" && name != ".venv"
            })
            .build();

        for entry in walker.flatten() {
            if entry.file_type().is_some_and(|ft| ft.is_file())
                && let Ok(rel) = entry.path().strip_prefix(cwd)
            {
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                if !rel_str.is_empty() {
                    files.push(rel_str);
                    if files.len() >= 800 {
                        break;
                    }
                }
            }
        }
        files.sort();
        Self { files }
    }

    #[cfg(test)]
    pub fn from_vec(files: Vec<String>) -> Self {
        Self { files }
    }
}

pub fn compute_completion(
    input: &InputBuffer,
    kernel: &AgentKernel,
    auth: &AuthStore,
    catalog: &ModelCatalog,
    file_index: &FileIndex,
) -> Option<CompletionPopup> {
    let text = input.text();
    let before: String = text.chars().take(input.cursor()).collect();
    if before.starts_with("/resume ") {
        let sessions = discover_recent_sessions(&sessions_root_dir(), kernel.cwd(), 10);
        return compute_resume_completion(&before, input.cursor(), &sessions);
    }
    if before.starts_with("/fork ") {
        return compute_fork_completion(&before, input.cursor(), kernel);
    }
    if before.starts_with("/permissions ") {
        return compute_permissions_completion(&before, input.cursor());
    }
    let active = kernel.active_model();
    let supported_levels = catalog.supported_thinking_levels(&active.provider, &active.model_id);
    let skills: Vec<(String, String)> = kernel
        .skills()
        .list()
        .into_iter()
        .map(|s| (s.name.clone(), s.description.clone()))
        .collect();
    compute_completion_with_state(
        input,
        catalog,
        auth,
        &active.provider,
        &active.model_id,
        active.thinking,
        &supported_levels,
        kernel.approval_mode(),
        &skills,
        file_index,
    )
}

fn compute_permissions_completion(before_cursor: &str, cursor: usize) -> Option<CompletionPopup> {
    let query = before_cursor
        .strip_prefix("/permissions ")
        .unwrap_or("")
        .trim_start()
        .to_ascii_lowercase();
    if query.contains(' ') {
        return None;
    }
    let replace_start = "/permissions ".chars().count();
    let subcmds = [
        (
            "allow ",
            "Always allow matching command prefix (e.g. `git commit *`)",
            false,
        ),
        (
            "ask ",
            "Always prompt before matching command prefix",
            false,
        ),
        ("deny ", "Block matching command prefix completely", false),
        ("remove ", "Remove a saved rule pattern", false),
        ("reset", "Clear all custom rules in permissions.yaml", true),
        (
            "--local ",
            "Apply allow/ask/deny/remove/reset to repo `.baekji/permissions.yaml`",
            false,
        ),
    ];
    let items: Vec<CompletionItem> = subcmds
        .into_iter()
        .filter(|(cmd, _, _)| query.is_empty() || cmd.starts_with(&query))
        .map(|(cmd, desc, auto_submit)| CompletionItem {
            label: cmd.trim().to_string(),
            description: desc.to_string(),
            replacement: cmd.to_string(),
            auto_submit_on_enter: auto_submit,
            is_active: false,
        })
        .collect();
    if items.is_empty() {
        return None;
    }
    Some(CompletionPopup {
        title: "Permission Rules".into(),
        items,
        selected: 0,
        replace_start,
        replace_end: cursor,
    })
}

fn compute_resume_completion(
    before_cursor: &str,
    cursor: usize,
    sessions: &[SessionSummary],
) -> Option<CompletionPopup> {
    let query = before_cursor
        .strip_prefix("/resume ")
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let replace_start = "/resume ".chars().count();
    let items: Vec<CompletionItem> = sessions
        .iter()
        .filter(|s| {
            query.is_empty()
                || s.short_id.to_ascii_lowercase().contains(&query)
                || s.model.to_ascii_lowercase().contains(&query)
                || s.preview.to_ascii_lowercase().contains(&query)
        })
        .take(10)
        .map(|s| {
            let model_part = if s.model.is_empty() {
                String::new()
            } else {
                format!("{} · ", s.model)
            };
            CompletionItem {
                label: format!("{} ({}m)", s.short_id, s.message_count),
                description: format!("{}{} · {}", model_part, s.created_label, s.preview),
                replacement: s.short_id.clone(),
                auto_submit_on_enter: true,
                is_active: false,
            }
        })
        .collect();
    if items.is_empty() {
        return None;
    }
    Some(CompletionPopup {
        title: "Recent Sessions".into(),
        items,
        selected: 0,
        replace_start,
        replace_end: cursor,
    })
}

fn compute_fork_completion(
    before_cursor: &str,
    cursor: usize,
    kernel: &AgentKernel,
) -> Option<CompletionPopup> {
    let query = before_cursor
        .strip_prefix("/fork ")
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let replace_start = "/fork ".chars().count();
    let items: Vec<CompletionItem> = kernel
        .session()
        .entries()
        .iter()
        .rev()
        .filter_map(|e| {
            let short_id = &e.id[..e.id.len().min(8)];
            let (role_tag, preview) = match &e.kind {
                baekji_protocol::SessionEntryKind::Message { message } => {
                    let role = match message.role {
                        baekji_protocol::Role::System => "system",
                        baekji_protocol::Role::User => "user",
                        baekji_protocol::Role::Assistant => "assistant",
                        baekji_protocol::Role::ToolResult => "tool",
                        baekji_protocol::Role::Custom => "notice",
                    };
                    let txt = message
                        .plain_text()
                        .lines()
                        .find(|l| !l.trim().is_empty())
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    (role, txt)
                }
                _ => return None,
            };
            if !query.is_empty()
                && !short_id.to_ascii_lowercase().contains(&query)
                && !preview.to_ascii_lowercase().contains(&query)
            {
                return None;
            }
            Some(CompletionItem {
                label: short_id.to_string(),
                description: format!("{role_tag} · {}", truncate_desc(&preview, 46)),
                replacement: short_id.to_string(),
                auto_submit_on_enter: true,
                is_active: false,
            })
        })
        .take(12)
        .collect();
    if items.is_empty() {
        return None;
    }
    Some(CompletionPopup {
        title: "Fork from Message".into(),
        items,
        selected: 0,
        replace_start,
        replace_end: cursor,
    })
}

#[allow(clippy::too_many_arguments)]
pub fn compute_completion_with_state(
    input: &InputBuffer,
    catalog: &ModelCatalog,
    auth: &AuthStore,
    active_provider: &str,
    active_model_id: &str,
    active_thinking: Option<ThinkingLevel>,
    supported_thinking: &[ThinkingLevel],
    active_approval: ApprovalMode,
    skills: &[(String, String)],
    file_index: &FileIndex,
) -> Option<CompletionPopup> {
    let text = input.text();
    let cursor = input.cursor();
    let before_cursor: String = text.chars().take(cursor).collect();

    // 0a. `/connect <provider>` completion
    if let Some(rest) = before_cursor.strip_prefix("/connect ") {
        let q = rest.trim().to_ascii_lowercase();
        let replace_start = "/connect ".chars().count();
        let items: Vec<CompletionItem> = catalog
            .connectable_providers()
            .into_iter()
            .filter(|p| {
                q.is_empty() || p.id.contains(&q) || p.label.to_ascii_lowercase().contains(&q)
            })
            .map(|p| {
                let connected = catalog.is_provider_connected(auth, &p.id);
                let status = if connected {
                    "● connected"
                } else {
                    "○ not connected"
                };
                CompletionItem {
                    label: p.id.clone(),
                    description: format!("{status} · {} ({})", p.label, p.auth_hint),
                    replacement: p.id,
                    auto_submit_on_enter: true,
                    is_active: connected,
                }
            })
            .collect();
        if !items.is_empty() {
            return Some(CompletionPopup {
                title: "Connect Provider".into(),
                items,
                selected: 0,
                replace_start,
                replace_end: cursor,
            });
        }
        return None;
    }

    // 0b. `/disconnect <provider>` completion
    if let Some(rest) = before_cursor.strip_prefix("/disconnect ") {
        let q = rest.trim().to_ascii_lowercase();
        let replace_start = "/disconnect ".chars().count();
        let items: Vec<CompletionItem> = catalog
            .connectable_providers()
            .into_iter()
            .filter(|p| {
                catalog.is_provider_connected(auth, &p.id) && (q.is_empty() || p.id.contains(&q))
            })
            .map(|p| CompletionItem {
                label: p.id.clone(),
                description: format!("Remove saved credentials for {}", p.label),
                replacement: p.id,
                auto_submit_on_enter: true,
                is_active: false,
            })
            .collect();
        if !items.is_empty() {
            return Some(CompletionPopup {
                title: "Disconnect Provider".into(),
                items,
                selected: 0,
                replace_start,
                replace_end: cursor,
            });
        }
        return None;
    }

    // 0c. `/thinking <level>` or `/effort <level>` — ONLY model-supported levels, auto-focused on active level!
    if let Some((prefix, rest)) = before_cursor
        .strip_prefix("/thinking ")
        .map(|r| ("/thinking ", r))
        .or_else(|| {
            before_cursor
                .strip_prefix("/effort ")
                .map(|r| ("/effort ", r))
        })
    {
        let query = rest.trim().to_ascii_lowercase();
        let replace_start = prefix.chars().count();
        if supported_thinking.is_empty() {
            return Some(CompletionPopup {
                title: format!("Thinking · {active_model_id} (unsupported)"),
                items: vec![CompletionItem {
                    label: "off".into(),
                    description: "This model does not support adjustable thinking".into(),
                    replacement: "off".into(),
                    auto_submit_on_enter: true,
                    is_active: true,
                }],
                selected: 0,
                replace_start,
                replace_end: cursor,
            });
        }
        let items: Vec<CompletionItem> = supported_thinking
            .iter()
            .filter(|lvl| query.is_empty() || lvl.as_str().starts_with(&query))
            .map(|&lvl| {
                let is_cur = active_thinking == Some(lvl);
                let desc = if is_cur {
                    format!("{} (current)", describe_thinking_level(lvl))
                } else {
                    describe_thinking_level(lvl).to_string()
                };
                CompletionItem {
                    label: lvl.as_str().to_string(),
                    description: desc,
                    replacement: lvl.as_str().to_string(),
                    auto_submit_on_enter: true,
                    is_active: is_cur,
                }
            })
            .collect();
        if !items.is_empty() {
            let selected = items.iter().position(|i| i.is_active).unwrap_or(0);
            return Some(CompletionPopup {
                title: format!("Thinking · {active_model_id}"),
                items,
                selected,
                replace_start,
                replace_end: cursor,
            });
        }
        return None;
    }

    // 0d. `/mode <suggest|auto-edit|full-auto>` approval mode picker
    if let Some(rest) = before_cursor.strip_prefix("/mode ") {
        let query = rest.trim().to_ascii_lowercase();
        let replace_start = "/mode ".chars().count();
        let modes = [
            (
                ApprovalMode::FullAuto,
                "Approve all file edits & shell commands automatically",
            ),
            (
                ApprovalMode::AutoEdit,
                "Auto-approve edits, read-only & local tests; ask for other bash",
            ),
            (
                ApprovalMode::Suggest,
                "Auto-approve read-only bash; ask before edits & mutating bash",
            ),
        ];
        let items: Vec<CompletionItem> = modes
            .into_iter()
            .filter(|(m, _)| query.is_empty() || m.as_str().starts_with(&query))
            .map(|(m, desc)| {
                let is_cur = m == active_approval;
                CompletionItem {
                    label: m.as_str().to_string(),
                    description: if is_cur {
                        format!("{desc} (current)")
                    } else {
                        desc.to_string()
                    },
                    replacement: m.as_str().to_string(),
                    auto_submit_on_enter: true,
                    is_active: is_cur,
                }
            })
            .collect();
        if !items.is_empty() {
            let selected = items.iter().position(|i| i.is_active).unwrap_or(0);
            return Some(CompletionPopup {
                title: "Approval Mode".into(),
                items,
                selected,
                replace_start,
                replace_end: cursor,
            });
        }
        return None;
    }

    // 0e. `/theme <dark|light|ansi>` color theme picker
    if let Some(rest) = before_cursor.strip_prefix("/theme ") {
        let query = rest.trim().to_ascii_lowercase();
        let replace_start = "/theme ".chars().count();
        let cur = crate::tui::viewport::theme::mode();
        let themes = [
            (
                crate::tui::viewport::theme::ThemeMode::Dark,
                "TrueColor muted dark palette (default)",
            ),
            (
                crate::tui::viewport::theme::ThemeMode::Light,
                "High-contrast TrueColor palette for light/white terminals",
            ),
            (
                crate::tui::viewport::theme::ThemeMode::Ansi,
                "16-color ANSI palette inheriting your terminal theme",
            ),
        ];
        let items: Vec<CompletionItem> = themes
            .into_iter()
            .filter(|(m, _)| query.is_empty() || m.as_str().starts_with(&query))
            .map(|(m, desc)| {
                let is_cur = m == cur;
                CompletionItem {
                    label: m.as_str().to_string(),
                    description: if is_cur {
                        format!("{desc} (current)")
                    } else {
                        desc.to_string()
                    },
                    replacement: m.as_str().to_string(),
                    auto_submit_on_enter: true,
                    is_active: is_cur,
                }
            })
            .collect();
        if !items.is_empty() {
            let selected = items.iter().position(|i| i.is_active).unwrap_or(0);
            return Some(CompletionPopup {
                title: "Color Theme".into(),
                items,
                selected,
                replace_start,
                replace_end: cursor,
            });
        }
        return None;
    }

    // 1. `/model <provider>/<model>` — pure model selection
    if let Some(rest) = before_cursor.strip_prefix("/model ") {
        let query = rest.trim();
        let q_lower = query.to_ascii_lowercase();
        let replace_start = "/model ".chars().count();

        // Step 1: Empty query -> ordered Providers (connected first; disconnected jumps straight to /connect!)
        if q_lower.is_empty() {
            let mut items: Vec<CompletionItem> = catalog
                .ordered_providers(auth)
                .into_iter()
                .map(|(p, connected, count)| {
                    let is_cur = p.id == active_provider;
                    if connected {
                        CompletionItem {
                            label: format!("{}/", p.id),
                            description: format!("● {} ({count} models)", p.label),
                            replacement: format!("{}/", p.id),
                            auto_submit_on_enter: false,
                            is_active: is_cur,
                        }
                    } else {
                        // Selecting an unconnected provider smoothly jumps to `/connect <provider>`!
                        CompletionItem {
                            label: format!("{}/", p.id),
                            description: format!("○ connect {} ({count} models)", p.label),
                            replacement: format!("/connect {}", p.id),
                            auto_submit_on_enter: true,
                            is_active: false,
                        }
                    }
                })
                .collect();
            items.push(CompletionItem {
                label: "refresh".into(),
                description: "Update models & pricing from models.dev".into(),
                replacement: "refresh".into(),
                auto_submit_on_enter: true,
                is_active: false,
            });
            let selected = items.iter().position(|i| i.is_active).unwrap_or(0);
            // Notice: if replacement starts with `/connect `, replace from index 0!
            // Handle seamlessly by keeping replace_start = 0 when we put full command or let `/model` handler support it;
            // cleaner: keep replace_start = "/model ".len() and normalize `/model /connect X` in commands or use replace_start=0 for all items.
            let items_full: Vec<CompletionItem> = items
                .into_iter()
                .map(|mut it| {
                    if !it.replacement.starts_with('/') {
                        it.replacement = format!("/model {}", it.replacement);
                    }
                    it
                })
                .collect();
            return Some(CompletionPopup {
                title: "Providers (1/2)".into(),
                items: items_full,
                selected,
                replace_start: 0,
                replace_end: cursor,
            });
        }

        // Step 2: `<provider>/<subquery>` -> pure models inside that provider (auto-focus active model!)
        if let Some((prov_prefix, model_q)) = q_lower.split_once('/') {
            let matching_models: Vec<CompletionItem> = catalog
                .models
                .iter()
                .filter(|m| {
                    m.provider == prov_prefix
                        && (model_q.is_empty() || m.model_id.to_ascii_lowercase().contains(model_q))
                })
                .take(40)
                .map(|m| {
                    let is_cur = m.provider == active_provider && m.model_id == active_model_id;
                    CompletionItem {
                        label: m.model_id.clone(),
                        description: m.format_note(),
                        replacement: m.canonical_key(),
                        auto_submit_on_enter: true,
                        is_active: is_cur,
                    }
                })
                .collect();
            if !matching_models.is_empty() {
                let total = matching_models.len();
                let selected = matching_models
                    .iter()
                    .position(|i| i.is_active)
                    .unwrap_or(0);
                return Some(CompletionPopup {
                    title: format!("{prov_prefix} · {total} models (Backspace: back)"),
                    items: matching_models,
                    selected,
                    replace_start,
                    replace_end: cursor,
                });
            }
        }

        if "refresh".starts_with(&q_lower) {
            return Some(CompletionPopup {
                title: "Model Catalog".into(),
                items: vec![CompletionItem {
                    label: "refresh".into(),
                    description: "Fetch latest models from models.dev & connected APIs".into(),
                    replacement: "refresh".into(),
                    auto_submit_on_enter: true,
                    is_active: false,
                }],
                selected: 0,
                replace_start,
                replace_end: cursor,
            });
        }

        let matching_providers: Vec<CompletionItem> = catalog
            .ordered_providers(auth)
            .into_iter()
            .filter(|(p, _, _)| p.id.starts_with(&q_lower))
            .map(|(p, connected, count)| {
                if connected {
                    CompletionItem {
                        label: format!("{}/", p.id),
                        description: format!("● {} ({count} models)", p.label),
                        replacement: format!("/model {}/", p.id),
                        auto_submit_on_enter: false,
                        is_active: p.id == active_provider,
                    }
                } else {
                    CompletionItem {
                        label: format!("{}/", p.id),
                        description: format!("○ connect {} ({count} models)", p.label),
                        replacement: format!("/connect {}", p.id),
                        auto_submit_on_enter: true,
                        is_active: false,
                    }
                }
            })
            .collect();
        if !matching_providers.is_empty() {
            let selected = matching_providers
                .iter()
                .position(|i| i.is_active)
                .unwrap_or(0);
            return Some(CompletionPopup {
                title: "Providers (1/2)".into(),
                items: matching_providers,
                selected,
                replace_start: 0,
                replace_end: cursor,
            });
        }

        let direct_models: Vec<CompletionItem> = catalog
            .models
            .iter()
            .filter(|m| m.canonical_key().to_ascii_lowercase().contains(&q_lower))
            .take(25)
            .map(|m| {
                let is_cur = m.provider == active_provider && m.model_id == active_model_id;
                CompletionItem {
                    label: m.canonical_key(),
                    description: m.format_note(),
                    replacement: m.canonical_key(),
                    auto_submit_on_enter: true,
                    is_active: is_cur,
                }
            })
            .collect();
        if !direct_models.is_empty() {
            let selected = direct_models.iter().position(|i| i.is_active).unwrap_or(0);
            return Some(CompletionPopup {
                title: format!("Models · {} matches", direct_models.len()),
                items: direct_models,
                selected,
                replace_start,
                replace_end: cursor,
            });
        }
        return None;
    }

    let (tok_start, tok_end, tok) = input.token_before_cursor()?;

    // 2. `/skill:<query>` completion
    if let Some(skill_query) = tok.strip_prefix("/skill:") {
        let q = skill_query.to_ascii_lowercase();
        let items: Vec<CompletionItem> = skills
            .iter()
            .filter(|(name, _)| q.is_empty() || name.to_ascii_lowercase().contains(&q))
            .take(12)
            .map(|(name, desc)| CompletionItem {
                label: format!("/skill:{name}"),
                description: truncate_desc(desc, 48),
                replacement: format!("/skill:{name} "),
                auto_submit_on_enter: false,
                is_active: false,
            })
            .collect();
        if !items.is_empty() {
            return Some(CompletionPopup {
                title: "Skills".into(),
                items,
                selected: 0,
                replace_start: tok_start,
                replace_end: tok_end,
            });
        }
        return None;
    }

    // 3. Top-level `/` slash command completion
    if tok_start == 0 && tok.starts_with('/') {
        let q = tok.to_ascii_lowercase();
        let mut items: Vec<CompletionItem> = SLASH_COMMANDS
            .iter()
            .filter(|(cmd, _)| cmd.starts_with(&q))
            .map(|(cmd, desc)| {
                let needs_arg = matches!(
                    *cmd,
                    "/connect"
                        | "/disconnect"
                        | "/model"
                        | "/thinking"
                        | "/mode"
                        | "/theme"
                        | "/resume"
                        | "/fork"
                        | "/review"
                        | "/eval"
                );
                CompletionItem {
                    label: (*cmd).to_string(),
                    description: (*desc).to_string(),
                    replacement: if needs_arg {
                        format!("{cmd} ")
                    } else {
                        (*cmd).to_string()
                    },
                    auto_submit_on_enter: !needs_arg,
                    is_active: false,
                }
            })
            .collect();
        if "/skill:".starts_with(&q) && !skills.is_empty() {
            items.push(CompletionItem {
                label: "/skill:".into(),
                description: "Invoke a discovered SKILL.md".into(),
                replacement: "/skill:".into(),
                auto_submit_on_enter: false,
                is_active: false,
            });
        }
        if !items.is_empty() {
            return Some(CompletionPopup {
                title: "Commands".into(),
                items,
                selected: 0,
                replace_start: tok_start,
                replace_end: tok_end,
            });
        }
        return None;
    }

    // 4. `@<path>` workspace file mention completion
    if let Some(file_query) = tok.strip_prefix('@') {
        let q = file_query.to_ascii_lowercase();
        let mut scored: Vec<(usize, &String)> = file_index
            .files
            .iter()
            .filter_map(|path| {
                if q.is_empty() {
                    return Some((0, path));
                }
                let lower = path.to_ascii_lowercase();
                if lower.starts_with(&q) {
                    Some((0, path))
                } else if lower.contains(&q) {
                    Some((1, path))
                } else {
                    None
                }
            })
            .collect();
        scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.len().cmp(&b.1.len())));
        let items: Vec<CompletionItem> = scored
            .into_iter()
            .take(12)
            .map(|(_, path)| CompletionItem {
                label: format!("@{path}"),
                description: "file".into(),
                replacement: format!("@{path} "),
                auto_submit_on_enter: false,
                is_active: false,
            })
            .collect();
        if !items.is_empty() {
            return Some(CompletionPopup {
                title: "Files".into(),
                items,
                selected: 0,
                replace_start: tok_start,
                replace_end: tok_end,
            });
        }
    }

    None
}

fn truncate_desc(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use baekji_protocol::CatalogConfig;

    #[test]
    fn focuses_current_thinking_and_active_model_automatically() {
        let tmp = tempfile::tempdir().unwrap();
        let auth = AuthStore::new(tmp.path().join("auth.json"));
        let cat = ModelCatalog::load_local(
            &CatalogConfig::default(),
            &baekji_providers::ProviderRegistry::default(),
            false,
        );
        let skills = vec![(
            "diagnosing-bugs".to_string(),
            "4-step debugging".to_string(),
        )];
        let files = FileIndex::from_vec(vec!["Cargo.toml".into()]);

        // `/thinking ` with active=high focuses `high` (index 3), NOT `off` (index 0)!
        let mut buf = InputBuffer::default();
        buf.insert_str("/thinking ");
        let ds_levels = cat.supported_thinking_levels("opencode-go", "deepseek-v4.1-flash");
        let pop = compute_completion_with_state(
            &buf,
            &cat,
            &auth,
            "opencode-go",
            "deepseek-v4.1-flash",
            Some(ThinkingLevel::High),
            &ds_levels,
            ApprovalMode::FullAuto,
            &skills,
            &files,
        )
        .unwrap();
        assert_eq!(pop.selected_item().unwrap().label, "high");
        assert!(pop.selected_item().unwrap().is_active);

        // `/model openai-codex/` focuses active model `gpt-6.2-sol`
        buf.clear();
        buf.insert_str("/model openai-codex/");
        let codex_levels = cat.supported_thinking_levels("openai-codex", "gpt-6.2-sol");
        let pop = compute_completion_with_state(
            &buf,
            &cat,
            &auth,
            "openai-codex",
            "gpt-6.2-sol",
            Some(ThinkingLevel::Medium),
            &codex_levels,
            ApprovalMode::FullAuto,
            &skills,
            &files,
        )
        .unwrap();
        assert_eq!(pop.selected_item().unwrap().label, "gpt-6.2-sol");
        assert!(pop.selected_item().unwrap().is_active);

        // Disconnected provider in `/model ` maps directly to `/connect <prov>`
        buf.clear();
        buf.insert_str("/model ");
        let pop = compute_completion_with_state(
            &buf,
            &cat,
            &auth,
            "openai-codex",
            "gpt-6.2-sol",
            Some(ThinkingLevel::Medium),
            &codex_levels,
            ApprovalMode::FullAuto,
            &skills,
            &files,
        )
        .unwrap();
        let or_item = pop.items.iter().find(|i| i.label == "openrouter/").unwrap();
        assert_eq!(or_item.replacement, "/connect openrouter");
        assert!(or_item.auto_submit_on_enter);

        // `/mode ` focuses active approval mode (`auto-edit`)
        buf.clear();
        buf.insert_str("/mode ");
        let pop = compute_completion_with_state(
            &buf,
            &cat,
            &auth,
            "openai-codex",
            "gpt-6.2-sol",
            Some(ThinkingLevel::Medium),
            &codex_levels,
            ApprovalMode::AutoEdit,
            &skills,
            &files,
        )
        .unwrap();
        assert_eq!(pop.selected_item().unwrap().label, "auto-edit");
        assert!(pop.selected_item().unwrap().is_active);
    }

    #[test]
    fn custom_provider_appears_in_connect_and_disconnect_completions() {
        use baekji_protocol::{
            AuthHeader, AuthScheme, HarnessConfig, ProviderSpec, ReasoningStyle, WireProtocol,
        };
        use std::collections::BTreeMap;

        let mut h = HarnessConfig::default();
        h.providers.insert(
            "zai-coding".into(),
            ProviderSpec {
                wire: WireProtocol::OpenaiCompletions,
                base_url: "https://api.z.ai/api/coding/paas/v4".into(),
                label: Some("Z.ai GLM Coding Plan".into()),
                auth: AuthScheme::ApiKey,
                auth_header: AuthHeader::Auto,
                api_key_env: Some("ZAI_API_KEY".into()),
                extra_headers: BTreeMap::new(),
                models_dev_id: Some("zai".into()),
                models: Vec::new(),
                reasoning_style: ReasoningStyle::Standard,
            },
        );
        let reg = baekji_providers::ProviderRegistry::from_config(&h);
        let cat = ModelCatalog::load_local(&h.catalog, &reg, false);
        let tmp = tempfile::tempdir().unwrap();
        let auth = AuthStore::new(tmp.path().join("auth.json"));
        let files = FileIndex::from_vec(vec![]);

        let mut buf = InputBuffer::default();
        buf.insert_str("/connect zai");
        let pop = compute_completion_with_state(
            &buf,
            &cat,
            &auth,
            "openai-codex",
            "gpt-6.2-sol",
            None,
            &[],
            ApprovalMode::FullAuto,
            &[],
            &files,
        )
        .unwrap();
        assert_eq!(pop.items.len(), 1);
        assert_eq!(pop.items[0].label, "zai-coding");
        assert!(!pop.items[0].is_active);

        auth.set_api_key("zai-coding", "test-key").unwrap();
        buf.clear();
        buf.insert_str("/disconnect zai");
        let pop = compute_completion_with_state(
            &buf,
            &cat,
            &auth,
            "openai-codex",
            "gpt-6.2-sol",
            None,
            &[],
            ApprovalMode::FullAuto,
            &[],
            &files,
        )
        .unwrap();
        assert_eq!(pop.items.len(), 1);
        assert_eq!(pop.items[0].label, "zai-coding");

        buf.clear();
        buf.insert_str("/ne");
        let pop = compute_completion_with_state(
            &buf,
            &cat,
            &auth,
            "openai-codex",
            "gpt-6.2-sol",
            None,
            &[],
            ApprovalMode::FullAuto,
            &[],
            &files,
        )
        .unwrap();
        assert_eq!(pop.items.len(), 1);
        assert_eq!(pop.items[0].label, "/new");

        buf.clear();
        buf.insert_str("/cont");
        let pop = compute_completion_with_state(
            &buf,
            &cat,
            &auth,
            "openai-codex",
            "gpt-6.2-sol",
            None,
            &[],
            ApprovalMode::FullAuto,
            &[],
            &files,
        )
        .unwrap();
        assert_eq!(pop.items.len(), 1);
        assert_eq!(pop.items[0].label, "/context");
    }
}
