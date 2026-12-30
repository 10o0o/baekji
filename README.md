# baekji (백지)

> **Start with a blank sheet (`baekji`). Four tools, zero bloat.**

[한국어 문서 (Korean)](README.ko.md)

**`baekji`** (*baek-ji*, Korean for "blank white sheet") is an ultra-lean, multi-provider coding agent CLI & TUI written in Rust. Designed around a minimal core with zero prompt tax and zero plugin sprawl, `baekji` lets your models spend their context and latency on your code.

## By the Numbers

Measured locally on Linux `x86_64` with the default release build (`cargo build --release --bin baekji`):

| Metric | `baekji` | Notes |
| :--- | :--- | :--- |
| **CLI startup** | **`~4.2 ms`** | 10-run median of `baekji --version` (`3.3–7.4 ms`) |
| **Peak memory (RSS)** | **`~7.2 MB`** | Measured via `/usr/bin/time -f "%MKB"` |
| **Binary size** | **`10.9 MB`** | Single stripped Rust binary (`lto = "thin"`, `strip = "symbols"`) |
| **Built-in tools** | **`4`** | `read`, in-process `grep`, `bash`, `apply_patch` |
| **System prompt tax** | **`< 1,000` tokens** | Frozen minimal rules + 4 compact tool schemas |
| **Runtime dependencies** | **`0`** | No Node.js, Python, or external `rg` binary required |

## Philosophy & Core Architecture

- **Four core tools only:** `read` (dedup guard + symbol outline), in-process `grep` (`ripgrep`), stateless `bash` (0ms `stdin` EOF, `&` daemon preservation, 15s zero-poll async detach, Pass-Quiet test output slicing), and 4-pass fuzzy `apply_patch`.
- **Ultra-low overhead:** `<1k`-token system prompt, single `10.9 MB` stripped Rust binary, `~4.2 ms` startup, zero external runtime dependencies.
- **Three native wire protocols:**
  - OpenAI Responses API (WebSocket with `previous_response_id` + SSE fallback + Lark Grammar for Codex models)
  - OpenAI Chat Completions (`reasoning_content` preservation for DeepSeek / OpenRouter / OpenCode Go / Local OpenAI-compatible servers)
  - Anthropic Messages API (`ephemeral` prompt-cache breakpoints for Anthropic & Vercel AI Gateway)
- **Modern `ratatui` TUI built for real terminals:**
  - Streaming Markdown with live column-aligned table preview & responsive wrapping
  - Provider-agnostic `/connect` and self-updating `/model` + model-aware `Shift+Tab` thinking picker
  - Inline `[Image #N]` multimodal paste (`Alt+V` / `Ctrl+V` / drag-drop, including WSL2 Windows clipboard)
  - Safe-by-default `auto-edit` approval gate (read-only & local verify commands auto-allowed; destructive ops & `.env`/auth paths strictly guarded)
  - Per-turn byte-snapshot `/undo`, unified `/rewind` (or double-`Esc`), branching `.jsonl` sessions (`/fork`, `/tree`, `/resume`, `baekji -c`)
  - Opt-in zero-token shell hooks (`~/.config/baekji/hooks.yaml` or `<repo>/.baekji/hooks.yaml`)
  - Native terminal drag-to-copy enabled by default (`/mouse` to toggle wheel capture)

## Quick Start

### Build from source

```bash
git clone https://github.com/10o0o/baekji.git
cd baekji
cargo build --release --bin baekji
```

Install into your `PATH` (optional short alias `bkj`):

```bash
ln -sfn "$PWD/target/release/baekji" ~/.local/bin/baekji
ln -sfn "$PWD/target/release/baekji" ~/.local/bin/bkj   # optional 3-letter shortcut
```

Or add a shell alias instead:

```bash
alias bkj='baekji'
```

### Run

```bash
baekji            # Launch interactive TUI (type /connect to link a provider)
baekji -c         # Resume the latest session for this repository
baekji -p "..."   # Headless single-shot mode (--mode json supported)
baekji doctor     # Check config, provider connection status, and local tools
```

## Connecting Providers

Inside `baekji`, run `/connect` (or export standard API keys):

| Provider | Auth Method | Notes |
| :--- | :--- | :--- |
| `openai-codex` | Official PKCE OAuth (`baekji login openai [--device-code]`) | ChatGPT Plus/Pro sanctioned PKCE flow; stored `0600` in `~/.config/baekji/auth.json` |
| `openai` | `OPENAI_API_KEY` | Standard OpenAI Responses API |
| `anthropic` | `ANTHROPIC_API_KEY` | Native Anthropic Messages API with prompt caching |
| `openrouter` | `OPENROUTER_API_KEY` | OpenAI-compatible multi-model gateway |
| `opencode-go` | `OPENCODE_API_KEY` | OpenAI Chat Completions wire |
| `vercel` | `AI_GATEWAY_API_KEY` | Anthropic Messages wire with cache breakpoints |
| `local` | `BAEKJI_LOCAL_BASE_URL` (default `http://127.0.0.1:8080/v1`) | Any local OpenAI-compatible server (llama.cpp, vLLM, Ollama) |

> `baekji` never reads or extracts credentials from third-party tools (`~/.codex/`, `~/.claude/`, `~/.pi/`). All auth uses official API keys or sanctioned PKCE OAuth.

## Everyday Commands & Shortcuts

| Command / Key | Action |
| :--- | :--- |
| `/connect` | Connect providers via API key or official OpenAI PKCE OAuth |
| `/model` / `/model refresh` | Switch provider & model (auto-refreshes catalog via `models.dev`) |
| `Shift+Tab` / `/thinking` | Cycle thinking/reasoning effort supported by the active model |
| `/mode` | Switch approval mode (`suggest` · `auto-edit` · `full-auto`) |
| `@path/to/file[:start-end]` | Safely attach workspace file slices to your prompt |
| `Alt+V` / `Ctrl+V` / `/paste-image` | Paste clipboard image as an inline `[Image #N]` pill |
| `/undo` / `/rewind` / `Esc Esc` | Revert last file edit or rewind both conversation & files |
| `/fork` / `/tree` / `/resume` | Branch or resume `.jsonl` conversation trees |
| `/review [--claude]` | Read-only diff review via active model (or isolated `claude -p`) |
| `/hooks` | Inspect active `pre_tool` / `post_edit` shell hooks |
| `/theme dark\|light\|ansi` | Switch TUI color theme at runtime |
| `Ctrl+O` | Toggle tool output collapse/expand |
| `/mouse` | Toggle wheel scroll capture vs native terminal text selection |
| `!<command>` | Run a local shell command inline |

## Optional Configuration

`baekji` boots with zero config files required. To customize defaults, copy templates from [`examples/`](examples/) to `~/.config/baekji/`:

- [`examples/harness.yaml`](examples/harness.yaml) — timeouts, async bash floor, output slicer, thinking overrides, sandbox flags
- [`examples/profiles.yaml`](examples/profiles.yaml) — multi-provider profiles, fallback chains, optional peak-window routing
- [`examples/hooks.yaml`](examples/hooks.yaml) — opt-in zero-token `pre_tool` and `post_edit` shell hooks

## Workspace Crates

| Crate | Responsibility |
| :--- | :--- |
| `crates/baekji-protocol` | Message types, config schemas, usage/cost ledger, branching JSONL session tree |
| `crates/baekji-providers` | 3 native wire clients, sanctioned PKCE auth store, multi-provider router & 429 fallback |
| `crates/baekji-tools` | `read`, in-process `grep`, stateless `bash`, 4-pass `apply_patch`, secret/destructive guards, output slicer |
| `crates/baekji-core` | Agent loop, 15s zero-poll async bash, approval gate, turn checkpoints, shell hooks, compaction |
| `crates/baekji` | CLI entrypoint (`baekji`) and `ratatui` TUI |

## Development

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## License

[MIT](LICENSE)
