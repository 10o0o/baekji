pub mod apply_patch;
pub mod bash;
pub mod fatal_lint;
pub mod grep;
pub mod guard;
pub mod read;
pub mod repo_map;
pub mod sandbox;
pub mod slicer;

use baekji_protocol::{ConstrainedGrammar, ToolDef};
use serde_json::json;

pub use apply_patch::{APPLY_PATCH_OPENAI_LARK_GRAMMAR, PatchResult, execute_apply_patch};
pub use bash::{BashOptions, BashResult, run_lean_bash, terminate_foreground_only};
pub use fatal_lint::check_fatal_syntax;
pub use grep::{GrepParams, execute_grep};
pub use guard::{
    apply_landlock_if_enabled, assert_readable_target, assert_writable_target,
    check_destructive_command, is_readonly_shadow_test_command, is_test_or_verify_command,
    is_verifiable_code_path,
};
pub use read::{
    MAX_IMAGE_BYTES, ReadCache, ReadOptions, ReadOutcome, compute_line_hash, execute_read,
    execute_read_outcome, sniff_image_mime,
};
pub use repo_map::RepoMapCache;
pub use sandbox::{
    BashSandboxMode, SandboxBackend, build_bash_command, detect_sandbox_backend,
    looks_like_sandbox_denial,
};
pub use slicer::{SliceResult, normalize_terminal_noise, slice_command_output};

/// Returns the unified 4-tool schema (`read`, `grep`, `bash`, `apply_patch`) shared across
/// all models, with OpenAI Lark Grammar attached to `apply_patch` for wire-level activation
/// on `GPT-6.x` / Codex models only.
pub fn unified_tool_definitions(
    bash_timeout_sec: u64,
    async_detach_floor_ms: Option<u64>,
) -> Vec<ToolDef> {
    let bash_desc = match async_detach_floor_ms {
        Some(ms) => format!(
            "Execute a bash command ({bash_timeout_sec}s timeout; background '&' daemons survive). \
             Commands running >{}s automatically continue in background and push their completion output into context when finished — continue independent work without polling. \
             Pass `wait: true` (and `timeout` if needed) for sequential builds, installs, or training that must finish before your next step; never use `sleep` polling loops. \
             Outputs use pass-quiet exit=0 test compression and 1/3 head + 2/3 tail error slicing.",
            ms / 1000
        ),
        None => format!(
            "Execute a bash command ({bash_timeout_sec}s foreground-only timeout; background '&' daemons survive; pass `timeout` to extend for long builds), \
             pass-quiet exit=0 test compression, and 1/3 head + 2/3 tail error slicing."
        ),
    };

    vec![
        ToolDef {
            name: "read".to_string(),
            description: "Read text file lines (bounded offset/limit, symbol outline, optional Hashline anchors) or inspect image files (PNG/JPEG/GIF/WEBP, <=5MB).".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Relative or absolute file path" },
                    "offset": { "type": "number", "description": "1-indexed start line (default 1)" },
                    "limit": { "type": "number", "description": "Max lines to read (default 300)" },
                    "hashline": { "type": "boolean", "description": "Emit <line>:<4-hex>| Hashline anchors" }
                },
                "required": ["path"],
                "additionalProperties": false
            }),
            openai_lark_grammar: None,
        },
        ToolDef {
            name: "grep".to_string(),
            description: "Fast in-process ripgrep regex search over workspace files respecting .gitignore and secret-file exclusions.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "description": "Regular expression pattern to search for" },
                    "path": { "type": "string", "description": "Optional directory or file path (defaults to workspace root)" },
                    "glob": { "type": "string", "description": "Optional file glob filter (e.g. '*.rs', '*.py')" },
                    "ignore_case": { "type": "boolean", "description": "Case-insensitive search" },
                    "limit": { "type": "number", "description": "Max matching lines to return (default 80)" }
                },
                "required": ["pattern"],
                "additionalProperties": false
            }),
            openai_lark_grammar: None,
        },
        ToolDef {
            name: "bash".to_string(),
            description: bash_desc,
            parameters: json!({
                "type": "object",
                "properties": {
                    "command": { "type": "string", "description": "Shell command to execute" },
                    "timeout": { "type": "number", "description": "Optional timeout in seconds" },
                    "wait": { "type": "boolean", "description": "Set true for sequential builds, installs, or training where you must wait for completion instead of detaching after 15s (never use sleep polling loops)" }
                },
                "required": ["command"],
                "additionalProperties": false
            }),
            openai_lark_grammar: None,
        },
        ToolDef {
            name: "apply_patch".to_string(),
            description: "Atomically create, update, move, or delete one or more files using Codex `*** Begin Patch` / `*** End Patch` format. Validates before writing and reports `[fatal-syntax]` errors if any.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "patch": {
                        "type": "string",
                        "description": "Full patch text starting with '*** Begin Patch' and ending with '*** End Patch'"
                    }
                },
                "required": ["patch"],
                "additionalProperties": false
            }),
            openai_lark_grammar: Some(ConstrainedGrammar {
                syntax: "lark".to_string(),
                definition: APPLY_PATCH_OPENAI_LARK_GRAMMAR.to_string(),
                input_property: "patch".to_string(),
            }),
        },
    ]
}
