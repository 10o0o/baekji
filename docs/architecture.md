# baekji Architecture

*Simple is best.* `baekji` is structured as a five-crate Rust workspace with strict downward dependencies, a sub-1k-token system prompt, four headless core tools, and direct native wire clients.

## Workspace Layout

```mermaid
flowchart TD
    CLI["crates/baekji<br/>CLI entrypoint + ratatui TUI"]
    CORE["crates/baekji-core<br/>Agent loop, approvals, compaction, hooks, checkpoints"]
    TOOLS["crates/baekji-tools<br/>read, grep, bash, apply_patch, OS sandbox, slicer"]
    PROV["crates/baekji-providers<br/>Native wires, PKCE auth, router, 429 fallback"]
    PROTO["crates/baekji-protocol<br/>Messages, schemas, usage ledger, .jsonl tree"]

    CLI --> CORE
    CLI --> PROV
    CLI --> PROTO
    CORE --> TOOLS
    CORE --> PROV
    CORE --> PROTO
    TOOLS --> PROTO
    PROV --> PROTO
```

| Crate | Key Modules | Responsibility |
| :--- | :--- | :--- |
| `baekji-protocol` | `messages`, `config`, `providers`, `events`, `session`, `usage` | Provider-neutral turn protocol, YAML config & custom provider schemas, token/cost ledger, branching `.jsonl` session store |
| `baekji-providers` | `registry`, `openai_responses`, `responses_wire`, `openai_completions`, `anthropic_messages`, `auth`, `router`, `evaluator` | Single-source `ProviderRegistry` (built-ins + YAML overrides/customs), direct wire clients (WebSocket/SSE), sanctioned PKCE OAuth (`0600`), multi-provider routing, HTTP 429 exponential backoff and fallback |
| `baekji-tools` | `read`, `grep`, `bash`, `apply_patch`, `sandbox`, `guard`, `slicer`, `fatal_lint`, `repo_map` | Four core tools, child-process OS sandboxing, secret-path guards, pass-quiet output slicing, and syntax validation |
| `baekji-core` | `agent`, `tool_exec`, `approval`, `async_bash`, `compaction`, `checkpoint`, `hooks`, `prompt`, `question`, `skills` | ReAct agent kernel, 15s zero-poll async bash detach, approval gate, `/undo` checkpoints, zero-token shell hooks, dynamic context compaction |
| `baekji` | `main`, `tui/{mod,viewport,render,input,commands,completion,catalog,permissions_ui,question_ui,sessions}` | Thin CLI entrypoint and `ratatui` AlternateScreen TUI |

## Core Design Choices

### 1. Four-Tool Headless Core
Headless (`baekji -p`) mode intentionally exposes only four tools so the system prompt and tool schemas stay under ~1k tokens:

- **`read`** — Bounded line-window reads (`offset`/`limit`), duplicate-read guard, large-file symbol outline, optional Hashline anchors, and multimodal image reading (`PNG`/`JPEG`/`GIF`/`WEBP`) injected across all three native wires with automatic fallback on text-only models.
- **`grep`** — In-process `ripgrep` (`grep-regex` + `grep-searcher` + `ignore`) respecting `.gitignore` and excluding secret files without spawning a subprocess.
- **`bash`** — Stateless shell execution with instant `stdin` EOF, background `&` daemon preservation, 15s zero-poll async detach (`async_bash.rs`, bypassed when `wait: true`), pass-quiet `exit=0` test compression, and 1/3 head + 2/3 tail error slicing (`slicer.rs`).
- **`apply_patch`** — Codex-format `*** Begin Patch` / `*** End Patch` multi-file atomic patching with 4-pass fuzzy context matching, OpenAI Lark constrained grammar support, and pre-write fatal syntax checks (`fatal_lint.rs`).

Interactive TUI mode adds TUI-only structured `ask_user` prompts (`question.rs` / `question_ui.rs`) without bloating headless runs.

### 2. Direct Native Wires & Sanctioned Auth
`baekji-providers` speaks directly to each upstream wire without Node.js/Python bridges or proxy daemons:

- **OpenAI Responses** (`openai-codex`, `openai`): WebSocket-first with automatic SSE fallback and Lark grammar constrained decoding for `apply_patch`.
- **OpenAI Chat Completions** (`opencode-go`, `openrouter`, `local`): Preserves `reasoning_content` across tool turns and maps DeepSeek `reasoning_effort` levels cleanly.
- **Anthropic Messages** (`anthropic`, `vercel`): Prompt-cache breakpoints on system and tool blocks.
- **Data-driven `ProviderRegistry` (`registry.rs`):** Merges the 7 built-in providers with user-declared `providers:` in `harness.yaml` (custom OpenAI/Anthropic-compatible endpoints, coding-plan subscriptions, or built-in overrides except reserved `openai-codex`). Router, auth checks, `/connect`, `/model` (`models.dev` + static `models:` + `/models` probing), and `baekji doctor` all read from this single registry.
- **Auth boundary:** Only standard API keys and official OpenAI PKCE OAuth (`~/.config/baekji/auth.json`, `0600`) are used. `baekji` never reads credentials from third-party tools (`~/.codex/`, `~/.claude/`, `~/.pi/`). YAML validation blocks raw keys in `api_key_env` and secret headers in `extra_headers`.

### 3. Defense-in-Depth Execution Safety
- **Approval modes:** `suggest`, `auto-edit` (default for interactive editing), and `full-auto`, backed by declarative `allow` / `ask` / `deny` prefix rules in `permissions.yaml` (editable live via `/permissions`).
- **OS child sandboxing (`sandbox.rs`):** Linux (`bwrap` / Landlock) and macOS (`sandbox-exec`) workspace-scoped execution with automatic escalation prompts when a command needs broader access.
- **Workspace guards (`guard.rs`):** Blocks writes outside workspace roots and protects secret files.
- **Reversibility (`checkpoint.rs`):** Every edit snapshots touched files so `/undo` and `/rewind` (`Esc Esc`) can roll back both files and conversation state.

### 4. Dynamic Context Compaction
Instead of hardcoded context limits, `baekji` merges real model context windows from the local/remote catalog (`models.dev`) and enforces an effective compaction ceiling (up to 240k tokens) in `compaction.rs`. When compaction triggers—or when invoked manually—the kernel preserves recent verbatim turns and summarizes older tool traces cleanly to prevent mid-task amnesia.

### 5. Terminal UI & Branching Sessions
- **AlternateScreen TUI (`viewport.rs`, `render.rs`):** Clean terminal restore on exit, smooth mouse-wheel transcript scrolling with history scroll-lock, soft-wrap-aware drag/double-click/triple-click auto-copy, live column-aligned Markdown table streaming, and runtime `/theme dark|light|ansi` switching.
- **Branching `.jsonl` sessions (`session.rs`):** Append-only parent-linked session logs supporting `/resume`, `/fork`, and `/tree` without a database daemon.
- **Zero-token shell hooks (`hooks.rs`):** Optional `pre_tool` and `post_edit` shell hooks in `~/.config/baekji/hooks.yaml` or `.baekji/hooks.yaml` that add zero prompt tokens when unused.
- **3-layer instructions (`prompt.rs`):** Frozen at session start with independent anti-starvation byte caps — User Global (`~/.config/baekji/AGENTS.md` → `~/.agents/AGENTS.md`, 4 KiB), Project Shared (Git root → `cwd` `AGENTS.md`/`CLAUDE.md` chain with water-filling fair budgets, 8 KiB), and Project Local (`AGENTS.local.md`, 4 KiB), zero bytes when absent, inspectable via `baekji doctor` and `/context`.

## Intentionally Omitted
- No plugin/extension VM or marketplace runtime
- No multi-agent swarm orchestration inside the default harness loop
- No Node.js, Python, or background daemon requirement
- No silent reading of third-party CLI credential stores
