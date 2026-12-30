# baekji (백지)

> **Simple is best.**
> A blank-sheet coding agent written in Rust — four tools, `< 1k`-token prompt, zero bloat.

[한국어 (Korean)](README.ko.md)

---

## Why `baekji`?

*Baekji* (백지) means a blank sheet of white paper.

Most coding agents keep adding layers — longer system prompts, dozens of overlapping tools, background daemons, and plugin frameworks — until the harness itself starts getting in the way of the model and the developer.

`baekji` bets on the opposite idea: **simple is best.**
A good harness should feel like clean paper under good ink. It should boot instantly, stay light on context, talk natively to the models you already use, and get out of your way so the model spends its tokens on your codebase instead of its own instructions.

- **Four tools, done right:** `read` (with duplicate-read guard and symbol outline), in-process `grep` (`ripgrep`), stateless `bash` (instant `stdin` EOF, `&` daemon preservation, 15s zero-poll async detach, Pass-Quiet test log slicing), and 4-pass fuzzy `apply_patch`.
- **Direct native wires:** Talks straight to OpenAI Responses (WebSocket + SSE fallback + Codex Lark Grammar), OpenAI Chat Completions (`reasoning_content` preserved), and Anthropic Messages (prompt-cache breakpoints) — no heavy wrapper runtime in between.
- **Built for real terminal work:** Smooth streaming Markdown with live column-aligned tables, inline `[Image #N]` clipboard paste (`Alt+V` / `Ctrl+V`), safe-by-default `auto-edit` approvals, `/undo` & `/rewind`, branching `.jsonl` sessions, opt-in zero-token shell hooks, and native terminal drag-to-copy enabled by default.
- **Deliberately left out:** No sprawling plugin runtime, no 15k-token prompt tax, no Node.js or Python dependency, and no reading tokens from other tools' config directories.

## By the Numbers

Measured on Linux `x86_64` with the default release build (`cargo build --release --bin baekji`):

| Metric | `baekji` | Notes |
| :--- | :--- | :--- |
| **CLI startup** | **`~4.2 ms`** | 10-run median of `baekji --version` (`3.3–7.4 ms`) |
| **Peak memory (RSS)** | **`~7.2 MB`** | Measured via `/usr/bin/time -f "%MKB"` |
| **Binary size** | **`10.9 MB`** | Single stripped Rust binary (`lto = "thin"`, `strip = "symbols"`) |
| **Built-in tools** | **`4`** | `read`, in-process `grep`, `bash`, `apply_patch` |
| **System prompt tax** | **`< 1,000` tokens** | Frozen minimal rules + 4 compact tool schemas |
| **Runtime dependencies** | **`0`** | No Node.js, Python, or external `rg` binary required |

## Quick Start

### Build from source

```bash
git clone https://github.com/10o0o/baekji.git
cd baekji
cargo build --release --bin baekji
```

Link it into your `PATH` (and optionally add the 3-letter shortcut `bkj`):

```bash
ln -sfn "$PWD/target/release/baekji" ~/.local/bin/baekji
ln -sfn "$PWD/target/release/baekji" ~/.local/bin/bkj   # optional shortcut
```

Or use a shell alias:

```bash
alias bkj='baekji'
```

### Start coding

No config file is required — just run `baekji` inside any project and type `/connect`:

```bash
baekji            # Launch interactive TUI
baekji -c         # Continue the latest session for this repository
baekji -p "..."   # Headless single-shot run (--mode json supported)
baekji doctor     # Check config, connected providers, and local tools
```

## Connecting Providers

Run `/connect` inside the TUI, or export standard API key environment variables:

| Provider | Auth Method | Notes |
| :--- | :--- | :--- |
| `openai-codex` | Official PKCE OAuth (`baekji login openai [--device-code]`) | ChatGPT Plus/Pro sanctioned PKCE flow (`~/.config/baekji/auth.json`, mode `0600`) |
| `openai` | `OPENAI_API_KEY` | OpenAI Responses API |
| `anthropic` | `ANTHROPIC_API_KEY` | Anthropic Messages API with prompt caching |
| `openrouter` | `OPENROUTER_API_KEY` | OpenRouter multi-model gateway |
| `opencode-go` | `OPENCODE_API_KEY` | OpenAI Chat Completions wire |
| `vercel` | `AI_GATEWAY_API_KEY` | Vercel AI Gateway (Anthropic Messages wire with caching) |
| `local` | `BAEKJI_LOCAL_BASE_URL` (default `http://127.0.0.1:8080/v1`) | Any local OpenAI-compatible server (llama.cpp, vLLM, Ollama) |

> `baekji` never reads or extracts credentials from third-party tools (`~/.codex/`, `~/.claude/`, `~/.pi/`). Only official API keys and sanctioned PKCE OAuth are used.

## Everyday Commands & Shortcuts

| Command / Key | What it does |
| :--- | :--- |
| `/connect` | Connect providers via API key or official OpenAI PKCE OAuth |
| `/model` / `/model refresh` | Switch provider and model (catalog auto-refreshes via `models.dev`) |
| `Shift+Tab` / `/thinking` | Cycle thinking effort supported by the active model |
| `/mode` | Switch approval mode (`suggest` · `auto-edit` · `full-auto`) |
| `@path/to/file[:start-end]` | Attach a workspace file or line range safely |
| `Alt+V` / `Ctrl+V` / `/paste-image` | Paste a clipboard image as an inline `[Image #N]` pill |
| `/undo` / `/rewind` / `Esc Esc` | Undo the last edit, or rewind both conversation and files |
| `/fork` / `/tree` / `/resume` | Branch or resume `.jsonl` conversation trees |
| `/review [--claude]` | Read-only diff review with the active model (or isolated `claude -p`) |
| `/hooks` | Show active `pre_tool` and `post_edit` shell hooks |
| `/theme dark\|light\|ansi` | Switch TUI color theme on the fly |
| `Ctrl+O` | Collapse or expand tool outputs |
| `/mouse` | Toggle wheel scroll capture vs native terminal text selection |
| `!<command>` | Run a local shell command inline |

## Optional Configuration

`baekji` works out of the box with zero configuration. When you want custom routing, timeouts, or hooks, copy any template from [`examples/`](examples/) into `~/.config/baekji/`:

- [`examples/harness.yaml`](examples/harness.yaml) — timeouts, async bash threshold, output slicer, thinking overrides, sandbox options
- [`examples/profiles.yaml`](examples/profiles.yaml) — multi-provider profiles, 429 quota fallback chains, optional peak-window routing
- [`examples/hooks.yaml`](examples/hooks.yaml) — zero-token `pre_tool` / `post_edit` shell hooks (also supported per-repo at `.baekji/hooks.yaml`)

## Workspace Structure

| Crate | Role |
| :--- | :--- |
| `crates/baekji-protocol` | Message protocol, config schemas, usage/cost ledger, branching `.jsonl` session tree |
| `crates/baekji-providers` | Native wire clients, PKCE auth store, multi-provider router, and 429 fallback |
| `crates/baekji-tools` | `read`, in-process `grep`, `bash`, 4-pass `apply_patch`, safety guards, output slicer |
| `crates/baekji-core` | Agent loop, 15s zero-poll async bash, approval gate, checkpoints, hooks, compaction |
| `crates/baekji` | CLI entrypoint (`baekji`) and `ratatui` TUI |

## Development

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## License

[MIT](LICENSE)
