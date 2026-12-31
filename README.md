# baekji (백지)

[![CI](https://github.com/10o0o/baekji/actions/workflows/ci.yml/badge.svg)](https://github.com/10o0o/baekji/actions/workflows/ci.yml)
[![Crates.io](https://img.shields.io/crates/v/baekji.svg)](https://crates.io/crates/baekji)
[![GitHub Release](https://img.shields.io/github/v/release/10o0o/baekji)](https://github.com/10o0o/baekji/releases/latest)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](https://github.com/10o0o/baekji/blob/main/LICENSE)

**English** · **[한국어 문서 (Korean)](https://github.com/10o0o/baekji/blob/main/README.ko.md)**

> **Simple is best.**
> A blank-sheet coding agent written in Rust — four tools, `< 1k`-token prompt, zero bloat.

---

## Quick Start

### 1. Install

**Shell Installer (macOS & Linux — zero dependencies, SHA-256 verified)**

```bash
curl -fsSL https://raw.githubusercontent.com/10o0o/baekji/main/install.sh | sh
```

**Homebrew (macOS & Linux)**

```bash
brew install 10o0o/tap/baekji
```

**Cargo (`crates.io` / `cargo-binstall`)**

```bash
cargo install baekji          # build from crates.io
cargo binstall baekji         # or fetch prebuilt binary directly
```

<details>
<summary>Prebuilt archives, build from source, or add the optional 3-letter bkj shortcut</summary>

Prebuilt tarballs with `.sha256` checksums (`macos-arm64`, `macos-x86_64`, `linux-x86_64`, static `linux-x86_64-musl`) are also published on [GitHub Releases](https://github.com/10o0o/baekji/releases/latest).

Install with the optional `bkj` shortcut via `install.sh`:

```bash
curl -fsSL https://raw.githubusercontent.com/10o0o/baekji/main/install.sh | BAEKJI_ALIAS_BKJ=1 sh
```

Or add an alias / symlink manually:

```bash
alias bkj='baekji'
# or: ln -sfn "$(command -v baekji)" ~/.local/bin/bkj
```

Build from source:

```bash
git clone https://github.com/10o0o/baekji.git
cd baekji
cargo build --release --bin baekji
ln -sfn "$PWD/target/release/baekji" ~/.local/bin/baekji
```

</details>

### 2. Run

No config file is required — launch `baekji` inside any project and run `/connect`:

```bash
baekji            # Launch interactive TUI
baekji -c         # Continue the latest session for this repository
baekji -p "..."   # Headless single-shot run (--mode json supported)
baekji doctor     # Check config, connected providers, OS sandbox, and local tools
```

---

## Why `baekji`?

*Baekji* (백지) means a blank sheet of white paper.

Most coding agents keep adding layers — longer system prompts, dozens of overlapping tools, background daemons, and plugin frameworks — until the harness itself starts getting in the way of the model and the developer.

`baekji` bets on the opposite idea: **simple is best.**
A good harness should feel like clean paper under good ink. It should boot instantly, stay light on context, talk natively to the models you already use, and get out of your way so the model spends its tokens on your codebase instead of its own instructions.

- **Four tools, done right:** `read` (with duplicate-read guard and symbol outline), in-process `grep` (`ripgrep`), stateless `bash` (instant `stdin` EOF, `&` daemon preservation, 15s zero-poll async detach, Pass-Quiet test log slicing), and 4-pass fuzzy `apply_patch`.
- **Direct native wires:** Talks straight to OpenAI Responses (WebSocket + SSE fallback + Codex Lark Grammar), OpenAI Chat Completions (`reasoning_content` preserved), and Anthropic Messages (prompt-cache breakpoints) — no heavy wrapper runtime in between.
- **Built for real terminal work:** Bottom-anchored inline TUI with native terminal scrollback and drag-to-copy always active, smooth streaming Markdown with live column-aligned tables, structured `ask_user` interactive prompts (TUI-only), inline `[Image #N]` clipboard paste (`Alt+V` / `Ctrl+V`), OS-sandboxed `auto-edit` approvals, `/undo` & `/rewind`, branching `.jsonl` sessions, and opt-in zero-token shell hooks.
- **Deliberately left out:** No sprawling plugin runtime, no 15k-token prompt tax, no Node.js or Python dependency, and no reading tokens from other tools' config directories.

## Benchmarks

All numbers below were measured on the same Linux `x86_64` host inside isolated `bwrap` + Docker cleanrooms with zero cherry-picking, 3-layer anti-reward-hacking isolation (blocking GitHub/HuggingFace/benchmark hosts during agent execution), and deterministic test oracles, cross-checked live against official `harbor 0.32.0` (`3/3 PASS`, `100%` parity on static `musl` binary). Raw per-run traces, rejected experiments, and the official [Harbor](https://github.com/10o0o/agent-harness-lab/blob/main/bench/harbor_baekji_agent.py) adapter (`1,612` cumulative trials) are published in [10o0o/agent-harness-lab](https://github.com/10o0o/agent-harness-lab).

### 1. Footprint & 1-Turn Prompt Tax (4 Harnesses)

Measured via `bench/run_footprint_bench.py` (`--version` 15-run median, `/usr/bin/time -f "%M"` cold peak RSS, and minimal 1-turn input tokens for `"Reply with ONLY OK. Do not run any tools."` in an empty Git repo):

![4-Way Harness Footprint and 1-Turn Prompt Tax](https://raw.githubusercontent.com/10o0o/baekji/main/docs/assets/footprint-prompt-tax.svg)

| Harness | Runtime Stack | Cold Start (Median / p95) | Cold Peak RSS | Install Size (Binary) | External Runtimes / npm | 1-Turn Prompt Tax (DeepSeek / GPT-6.2) |
| :--- | :--- | ---: | ---: | ---: | :--- | ---: |
| **`baekji`** (`0.0.1`) | Native Rust (ELF) | **`2.1 ms`** / `4.6 ms` | **`6.9 MB`** | **`10.9 MB`** (`10.9 MB`) | `0` / `0` | **`1,202`** / **`985`** tok (`1.00x`) |
| `opencode` (`v2.6.7`) | Bundled Bun/JS ELF | `48.9 ms` / `66.5 ms` | `84.5 MB` | `258.7 MB` (`258.7 MB`) | `0` / `0` | `5,459` tok (`4.54x`) / — |
| `codex-cli` (`0.180.0`) | Node launcher + Rust/musl | `75.9 ms` / `92.5 ms` | `59.1 MB` | `416.2 MB` (`302.7 MB`) | `1` (Node) / `1` | — / `12,067` tok (`12.25x`) |
| `dsh` (`0.4.0-rc.2`) | Node.js + npm tree | `117.9 ms` / `135.2 ms` | `77.5 MB` | `738.8 MB` (`0.0 MB`) | `1` (Node) / `824` | `5,063` tok (`4.21x`) / — |

### 2. Head-to-Head vs. First-Party Official Harnesses

To avoid inflated comparisons against weak baselines, each model is benchmarked directly against its own vendor's first-party CLI harness (`Codex CLI` for GPT-6.2/6.3, `@deepseek-ai/dsh` for DeepSeek V4.1 Flash):

![Cost vs Solve-Rate Pareto Frontier](https://raw.githubusercontent.com/10o0o/baekji/main/docs/assets/pareto-efficiency.svg)

#### GPT-6.2 Sol `#medium` (`baekji` vs. Stock `Codex CLI 0.180.0`)

| Suite | Tasks (Runs) | `baekji` Pass | `Codex CLI` Pass | Peak Context Delta | Cost Delta | Notes |
| :--- | :---: | :---: | :---: | ---: | ---: | :--- |
| **Hard-9 Discriminating** (`exp19`: Senior-SWE · TB-2.0 · FB) | `9` (`18`) | `5/9` (`55.6%`) | `5/9` (`55.6%`) | **`-42.2%`** | **`-36.1%`** | `-50.2%` cost on common PASSes |
| **Fullstack 3-Layer Invariants v2** (`exp22`) | `4` (`8`) | `4/4` (`100%`) | `4/4` (`100%`) | **`-53.7%`** | **`-28.6%`** | `-7.0%` wall-clock, `-26.7%` steps |
| **Rust Target Validation** (`exp23`: FFI · `unsafe` · lifetimes) | `3` (`6`) | `3/3` (`100%`) | `3/3` (`100%`) | **`-56.3%`** | **`-23.0%`** | `56x` lower fixed overhead |
| **L1 Behavioral Micro-Evals** (`k=1`, serial) | `6` (`12`) | `6/6` (`100%`) | `6/6` (`100%`) | **`-86.5%`** | **`-62.2%`** | `-26.7%` wall-clock (`95.7s` vs `130.7s`) |
| **L3 3-Turn Evolving Session** (`--session` vs `codex exec resume`) | `3` turns (`6`) | `3/3` (`100%`) | `3/3` (`100%`) | **`-51.6%`** | **`-11.0%`** | `24.2k` vs `50.0k` T3 peak (`$0.231` vs `$0.259`)* |
| **Extreme DeepSeek-Failed-3** (`turborepo` · `gitea` · `torch-pp`) | `3` (`6`) | `1/3` (`33.3%`) | `1/3` (`33.3%`) | **`-36.2%`** | **`-32.5%`** | Exact tie on all sub-tests (`1/3`, `2/7`, `PASS`); `-58.2%` cost on `torch-pp` |

*\*`codex exec resume` emits cumulative thread usage in `turn.completed`; comparisons use the exact final session total.*

#### DeepSeek V4.1 Flash `#high` (`baekji` vs. Official `@deepseek-ai/dsh 0.4.0-rc.2`)

| Suite | Scope | `baekji` Pass | Official `dsh` Pass | McNemar `p` | Wall-Clock Delta | Peak Context Delta | Cost Delta |
| :--- | :--- | :---: | :---: | :---: | ---: | ---: | ---: |
| **Senior SWE-bench Full-25** (`exp30`) | Unfiltered `25/25` (`50` runs) | `8/25` (`32.0%`) | `9/25` (`36.0%`) | `1.000` | **`-12.1%`** | **`-36.9%`** | `+3.8%` |
| **SWE-bench-Live Core-12** (`exp31a`) | Post-cutoff PRs `12/12` (`24` runs) | `4/12` (`33.3%`) | `5/12` (`41.7%`) | `1.000` | `+41.8%` | **`-2.3%`** | `+21.0%` |
| **Terminal-Bench 2.0 Prefix-40** (`exp32`) | Unfiltered `40/88` (`80` runs, 7h cap) | **`29/40` (`72.5%`)** | `29/40` (`72.5%`) | `1.000` | `+0.8%` | **`-8.7%`** | **`-4.0%`** |
| **Combined Unfiltered Full-Split** | **`77` tasks (`154` sealed runs)** | **`41/77` (`53.2%`)** | **`43/77` (`55.8%`)** | **All `1.000`** | **`-3.4%`** | **`-25.9%`** | `+3.4%` |
| **L1 Repeated Reliability (`k=3`)** (`exp31b`) | `6` scenarios × 3 (`36` runs) | **`18/18` (`pass^3 100%`)** | `13/18` (`5` HTTP 429 aborts) | — | — | **`-59.1%`** | — |
| **L3 3-Turn Evolving Session** (`exp29`) | `3` turns (`6` runs) | `3/3` (`100%`) | `3/3` (`100%`) | — | **`-31.3%`** | **`-35.5%`** | **`-37.0%`** |

**Honest trade-off note:** Across the 77 unfiltered public tasks, `baekji` matches DeepSeek's 824-package first-party harness within statistical noise (`p = 1.000` on every suite, exact `29/40` tie on `Terminal-Bench 2.0`) while cutting peak context by `25.9%` and total runtime by `3.4%`. On all four `Senior SWE-bench` tasks where `dsh` passed alone, `baekji` hit its default `--max-steps 120` limit while keeping context around `105k` (vs. `dsh`'s `179k–217k`), pointing to a clear knob (`--max-steps`) for deep monorepo investigations. In `exp31b`, all five `dsh` failures were `HTTP 429` rate-limit early aborts (`4` at step 1, `1` at step 3), whereas `baekji`'s built-in exponential backoff recovered `18/18`.

These empirical findings align with UC Berkeley's *HarnessTax* (`arXiv:2612.05657`) thesis: heavy prompt/tool layers and multi-agent coordination often add `2–5x` fixed overhead without reliably lifting solve rates. Full raw traces, aborted/rejected feature ablations (`ShadowVerifier`, sub-15s async detach, automatic `/plan`, local `codemode`), and third-party Harbor reproduction scripts live in [10o0o/agent-harness-lab](https://github.com/10o0o/agent-harness-lab).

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
| `/permissions [allow\|ask\|deny\|remove\|reset]` | Inspect or edit OS sandbox & `permissions.yaml` rules (`--local` for per-repo) |
| `/theme dark\|light\|ansi` | Switch TUI color theme on the fly (works even while streaming) |
| `Ctrl+O` | Collapse or expand tool outputs |
| `!<command>` | Run a local shell command inline |

## Optional Configuration

`baekji` works out of the box with zero configuration. When you want custom routing, timeouts, or hooks, copy any template from [`examples/`](https://github.com/10o0o/baekji/tree/main/examples) into `~/.config/baekji/`:

- [`examples/harness.yaml`](https://github.com/10o0o/baekji/blob/main/examples/harness.yaml) — timeouts, async bash threshold, output slicer, thinking overrides, sandbox options
- [`examples/profiles.yaml`](https://github.com/10o0o/baekji/blob/main/examples/profiles.yaml) — multi-provider profiles, 429 quota fallback chains, optional peak-window routing
- [`examples/hooks.yaml`](https://github.com/10o0o/baekji/blob/main/examples/hooks.yaml) — zero-token `pre_tool` / `post_edit` shell hooks (also supported per-repo at `.baekji/hooks.yaml`)
- [`examples/permissions.yaml`](https://github.com/10o0o/baekji/blob/main/examples/permissions.yaml) — declarative `allow` / `ask` / `deny` command-prefix rules (auto-learned when you press `[a]` on an approval card)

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

Issues and pull requests are welcome in English or Korean.

## License

[MIT](https://github.com/10o0o/baekji/blob/main/LICENSE)
