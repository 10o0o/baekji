# baekji (백지)

[![CI](https://github.com/10o0o/baekji/actions/workflows/ci.yml/badge.svg)](https://github.com/10o0o/baekji/actions/workflows/ci.yml)
[![Crates.io](https://img.shields.io/crates/v/baekji.svg)](https://crates.io/crates/baekji)
[![GitHub Release](https://img.shields.io/github/v/release/10o0o/baekji)](https://github.com/10o0o/baekji/releases/latest)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](https://github.com/10o0o/baekji/blob/main/LICENSE)

**English** | **[한국어 문서](https://github.com/10o0o/baekji/blob/main/README.ko.md)**

> **Simple is best.**
> A blank-sheet Rust coding agent with four core tools, a sub-1k-token prompt, and zero runtime bloat.

[Quick Start](#quick-start) · [Why baekji?](#why-baekji) · [Benchmarks](#benchmarks) · [Providers](#connecting-providers) · [Commands](#everyday-commands-and-shortcuts) · [Config](#optional-configuration) · [Architecture](https://github.com/10o0o/baekji/blob/main/docs/architecture.md)

![baekji interactive TUI demo](https://raw.githubusercontent.com/10o0o/baekji/main/docs/assets/demo.gif)

*Unedited 1x real-time recording (`opencode-go/deepseek-v4.1-flash#high` — 19.3s, 4 steps, 78% cached, $0.0021).*

---

## Quick Start

### 1. Install

Shell installer (macOS and Linux, zero dependencies, SHA-256 verified):

```bash
curl -fsSL https://raw.githubusercontent.com/10o0o/baekji/main/install.sh | sh
```

Homebrew (macOS and Linux):

```bash
brew install 10o0o/tap/baekji
```

Cargo (`crates.io` or `cargo-binstall`):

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

Or add an alias or symlink manually:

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

No config file is required. Launch `baekji` inside any project and run `/connect`:

```bash
baekji            # Launch interactive TUI
baekji -c         # Continue the latest session for this repository
baekji -p "..."   # Headless single-shot run (--mode json supported)
baekji doctor     # Check config, connected providers, OS sandbox, and local tools
```

---

## Why baekji?

*Baekji* (백지) means a blank sheet of white paper.

Most coding agents keep adding layers: longer system prompts, dozens of overlapping tools, background daemons, and plugin frameworks. Eventually the harness itself takes more tokens and attention than the codebase.

`baekji` takes the opposite path: **simple is best.** It boots in milliseconds, keeps context light, speaks natively to the models you already use, and stays out of your way.

- Four focused tools: `read` (duplicate-read guard, symbol outline, and multimodal PNG/JPEG/GIF/WEBP image reading with vision fallback), in-process `grep` (`ripgrep`), stateless `bash` (instant `stdin` EOF, `&` daemon preservation, 15s zero-poll async detach, pass-quiet test log slicing), and 4-pass fuzzy `apply_patch`.
- Direct native wires: OpenAI Responses (WebSocket with SSE fallback and Codex Lark Grammar), OpenAI Chat Completions (`reasoning_content` preserved), and Anthropic Messages (prompt-cache breakpoints) with no wrapper runtime in between.
- Practical terminal UI: AlternateScreen TUI with clean terminal restore on exit, smooth mouse-wheel scrolling with history scroll-lock, drag/double-click/triple-click auto-copy, streaming Markdown with live column-aligned tables, interactive 4-tab `/permissions` panel, TUI-only structured `ask_user` prompts, inline `[Image #N]` clipboard paste (`Alt+V` / `Ctrl+V`), OS-sandboxed `auto-edit` approvals, `/undo` and `/rewind`, branching `.jsonl` sessions, and opt-in zero-token shell hooks.
- Intentionally omitted: no plugin runtime, no multi-thousand-token prompt overhead, no Node.js or Python dependency, and no reading credentials from third-party tools.

## Benchmarks

Every number below was measured on the same Linux `x86_64` host inside isolated `bwrap` and Docker cleanrooms. Network access to GitHub, HuggingFace, and benchmark hosts was blocked during runs, and every task used deterministic test oracles. Live cross-checks against official Harbor 0.32.0 passed 3/3 with 100% parity on the static `musl` binary. Full run logs, excluded experiments, and the official [Harbor adapter](https://github.com/10o0o/agent-harness-lab/blob/main/bench/harbor_baekji_agent.py) (1,694 cumulative trials) are published in [10o0o/agent-harness-lab](https://github.com/10o0o/agent-harness-lab).

### 1. Footprint and 1-Turn Prompt Overhead (4 Harnesses)

Measured under identical cleanroom conditions: 15-run `--version` median, `/usr/bin/time -f "%M"` cold peak RSS, and minimal 1-turn input tokens for `"Reply with ONLY OK. Do not run any tools."` in an empty Git repository.

![4-Way Harness Footprint and 1-Turn Prompt Overhead](https://raw.githubusercontent.com/10o0o/baekji/main/docs/assets/footprint-prompt-tax.svg)

| Harness | Runtime Stack | Cold Start (Median / p95) | Cold Peak RSS | Install Size (Binary) | External Runtimes / npm | 1-Turn Prompt Overhead (DeepSeek / GPT-6.2) |
| :--- | :--- | ---: | ---: | ---: | :--- | ---: |
| **baekji** (0.0.5) | Native Rust (ELF) | **1.9 ms** / 2.3 ms | **5.3 MB** | **9.3 MB** (9.3 MB) | 0 / 0 | **1,345** / **1,101** tok (1.00x) |
| opencode (v2.6.7) | Bundled Bun/JS ELF | 48.0 ms / 49.9 ms | 84.4 MB | 258.7 MB (258.7 MB) | 0 / 0 | 5,459 tok (4.06x) / - |
| codex-cli (0.180.0) | Node launcher + Rust/musl | 77.9 ms / 81.3 ms | 59.1 MB | 416.2 MB (302.7 MB) | 1 (Node) / 1 | - / 12,067 tok (10.96x) |
| dsh (0.4.0-rc.2) | Node.js + npm tree | 115.8 ms / 117.9 ms | 77.5 MB | 738.8 MB (0.0 MB) | 1 (Node) / 824 | 5,067 tok (3.77x) / - |

### 2. Head-to-Head vs. First-Party Official Harnesses

Each model is benchmarked directly against its own vendor's first-party CLI harness: Codex CLI for GPT-6.2 Sol, and `@deepseek-ai/dsh` for DeepSeek V4.1 Flash.

![Cost vs Solve-Rate Pareto Frontier](https://raw.githubusercontent.com/10o0o/baekji/main/docs/assets/pareto-efficiency.svg)

#### GPT-6.2 Sol and GPT-6.3 Astra: baekji vs. Stock Codex CLI 0.180.0

| Suite | Tasks (Runs) | baekji Pass | Codex CLI Pass | Peak Context Delta | Cost Delta | Notes |
| :--- | :---: | :---: | :---: | ---: | ---: | :--- |
| Hard-9 Discriminating (GPT-6.2 Sol, medium) | 9 (18) | 5/9 (55.6%) | 5/9 (55.6%) | **-42.2%** | **-36.1%** | -50.2% cost on common passes |
| Fullstack 3-Layer Checks (GPT-6.2 Sol, medium) | 4 (8) | 4/4 (100%) | 4/4 (100%) | **-53.7%** | **-28.6%** | -7.0% wall-clock, -26.7% steps |
| Rust Target Validation (GPT-6.2 Sol, medium) | 3 (6) | 3/3 (100%) | 3/3 (100%) | **-56.3%** | **-23.0%** | 56x lower fixed overhead |
| L1 Behavioral Micro-Evals (GPT-6.2 Sol, k=1 serial) | 6 (12) | 6/6 (100%) | 6/6 (100%) | **-86.5%** | **-62.2%** | -26.7% wall-clock (95.7s vs 130.7s) |
| L3 3-Turn Evolving Session (`--session` vs `codex exec resume`) | 3 turns (6) | 3/3 (100%) | 3/3 (100%) | **-51.6%** | **-11.0%** | 24.2k vs 50.0k T3 peak ($0.231 vs $0.259)* |
| Extreme 3-Task Subset (GPT-6.2 Sol, medium) | 3 (6) | 1/3 (33.3%) | 1/3 (33.3%) | **-36.2%** | **-32.5%** | Exact tie on all sub-tests (1/3, 2/7, PASS); -58.2% cost on torch-pp |
| GPT-6.3 Astra Hard-4 Rescue and Neutral xarray (medium, high) | 4 + 1 (18) | Medium 0/4; neutral 18/18 | Medium 0/4; neutral 18/18 | **-37.9% to -40.0%** | **-27.9% to -38.9%** | Symmetric runs only; steps -19.3% to -32.7% |
| GPT-6.3 Astra Extreme Long-Horizon (max, 25m) | 1 (2) | 0/1 (2/4) | 0/1 (2/4) | **-54.8%** | **-49.8%** | 32k–35k reasoning tok, $5.09 vs $10.13, 82.4k vs 182.4k peak, 65 vs 132 steps (-50.8%) |

*\*`codex exec resume` reports cumulative thread usage in `turn.completed`; comparisons use the exact final session total. GPT-6.3 Astra rows include strictly symmetric wire-effort runs only.*

#### DeepSeek V4.1 Flash (high reasoning): baekji 0.0.4 vs. Official `@deepseek-ai/dsh` 0.4.0-rc.2

| Suite | Scope | baekji 0.0.4 Pass | Official dsh Pass | McNemar p | Wall-Clock Delta | Peak Context Delta | Cost Delta |
| :--- | :--- | :---: | :---: | :---: | ---: | ---: | ---: |
| Senior SWE-bench Full-25 | Unfiltered 25/25 (50 runs) | **11/25 (44.0%)** | 9/25 (36.0%) | 0.625 | +13.8% | **-14.8%** | **-39.7%** |
| SWE-bench-Live Core-12 | Post-cutoff PRs 12/12 (24 runs) | **6/12 (50.0%)** | 5/12 (41.7%) | 1.000 | +15.9% | **-11.8%** | **-53.6%*** |
| Terminal-Bench 2.0 Prefix-40 | Unfiltered 40/88 (80 runs, 600s cap) | 27/40 (67.5%) | **29/40 (72.5%)** | 0.727 | +36.0% | **-13.6%** | **-28.3%** |
| **Combined Unfiltered Full-Split** | **77 tasks (154 sealed runs)** | **44/77 (57.1%)** | **43/77 (55.8%)** | **1.000** | +22.6% | **-14.2%** | **-38.1%** |
| L1 Repeated Reliability (k=3) | 6 scenarios x 3 (36 runs) | **18/18 (100%)** | 13/18 (5 HTTP 429 aborts) | - | - | **-59.1%** | - |
| L3 3-Turn Evolving Session | 3 turns (6 runs) | 3/3 (100%) | 3/3 (100%) | - | **-31.3%** | **-35.5%** | **-37.0%** |

*\*Provider routing matched 73/77 tasks (100% on Senior SWE-bench and Terminal-Bench 2.0; -36.3% cost across those 65 strictly matched tasks). Four SWE-bench-Live tasks fell back from Vercel to OpenCode Go after a transient transport error.*

### Trade-Offs and Limitations

Across the 77 unfiltered public tasks, a single frozen `baekji` 0.0.4 binary matches DeepSeek's 824-package official harness within statistical noise (44/77 vs 43/77, pooled McNemar p = 1.000). At the same time, it cuts average peak context by 14.2% (capped near 240k tokens via `auto_compact_cap_tokens`) and total cost by 38.1% (-36.3% on the 65 strictly provider-matched tasks).

The main trade-off is wall-clock time (+22.6% pooled). Allowing deeper monorepo runs up to `--max-steps 200` lifted Senior SWE-bench from 8/25 to 11/25 at +13.8% runtime. On Terminal-Bench 2.0 (27/40 vs 29/40), raw trace audits show three external or scope factors rather than harness regressions: daytime Vercel AI Gateway decoding throughput dropped by half compared with nighttime runs (140.1 to 70.4 tok/s overall; 134.5 to 69.4 tok/s on Terminal-Bench 2.0), pushing Vercel-lane tasks with under 80s of tool time past 600s due to over 500s of LLM streaming wait; `gcode-to-text` favored `dsh`'s built-in `read_image` vision tool (107.3s) over `baekji` 0.0.4's text-only `read` (586.3s ASCII reasoning); and `compile-compcert` spent 465.7s waiting on container `apt-get` mirrors. We seal the unedited single-binary result as-is without partial reruns. v0.0.5 extends `read` with multimodal image inspection (verified separately in [exp35](https://github.com/10o0o/agent-harness-lab/blob/main/bench/results/exp35-multimodal-read-ablation/summary.md) without altering the sealed 0.0.4 table). In the k=3 reliability suite, all five `dsh` failures were HTTP 429 rate-limit early aborts (4 at step 1, 1 at step 3), whereas `baekji` recovered 18/18 with built-in exponential backoff.

These results align with UC Berkeley's [HarnessTax paper](https://arxiv.org/abs/2612.05657): heavy prompt layers, tool bloat, and multi-agent coordination often add 2–5x fixed overhead without reliably lifting solve rates. Full run logs, excluded feature ablations (background auto-verify, sub-15s async detach, automatic `/plan`, local code-execution mode), and third-party Harbor reproduction scripts are published in [10o0o/agent-harness-lab](https://github.com/10o0o/agent-harness-lab).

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

### Custom Providers & Coding Plan Subscriptions

Any OpenAI- or Anthropic-compatible provider — including flat-rate coding plans (Z.ai GLM Coding Plan, Kimi For Coding, MiniMax Coding Plan), DeepSeek direct API, or internal gateways — can be declared under `providers:` in `~/.config/baekji/harness.yaml` without touching code:

```yaml
schema_version: 1
providers:
  zai-coding:
    label: "Z.ai GLM Coding Plan"
    wire: openai-completions        # openai-completions | openai-responses | anthropic-messages
    base_url: "https://api.z.ai/api/coding/paas/v4"
    api_key_env: "ZAI_API_KEY"
    models_dev_id: "zai"            # optional: auto-populate models & context windows
```

Once declared, run `/connect zai-coding` (or export `ZAI_API_KEY`), switch via `/model`, and inspect status with `baekji doctor`. Secrets are never stored in YAML (`api_key_env` and `extra_headers` reject raw keys and secret headers). Built-in API-key providers (everything except reserved `openai-codex`) can also be overridden the same way. See [`examples/harness.yaml`](https://github.com/10o0o/baekji/blob/main/examples/harness.yaml) for Z.ai, Kimi, MiniMax, DeepSeek, and gateway templates.

## Everyday Commands and Shortcuts

| Command / Key | What it does |
| :--- | :--- |
| `/connect` | Connect providers via API key or official OpenAI PKCE OAuth |
| `/model` / `/model refresh` | Switch provider and model (catalog auto-refreshes via `models.dev`) |
| `Shift+Tab` / `/thinking` | Cycle thinking effort supported by the active model |
| `/mode` | Switch approval mode (`suggest`, `auto-edit`, `full-auto`) |
| `@path/to/file[:start-end]` | Attach a workspace file or line range safely |
| `Alt+V` / `Ctrl+V` / `/paste-image` | Paste a clipboard image as an inline `[Image #N]` pill |
| `/undo` / `/rewind` / `Esc Esc` | Undo the last edit, or rewind both conversation and files |
| `/fork` / `/tree` / `/resume` | Branch or resume `.jsonl` conversation trees |
| `/review` | Read-only diff review with the active model |
| `/hooks` | Show active `pre_tool` and `post_edit` shell hooks |
| `/permissions [allow\|ask\|deny\|remove\|reset]` | Inspect or edit OS sandbox and `permissions.yaml` rules (`--local` for per-repo) |
| `/theme dark\|light\|ansi` | Switch TUI color theme on the fly (works even while streaming) |
| `Ctrl+O` | Collapse or expand tool outputs |
| `!<command>` | Run a local shell command inline |

## Optional Configuration

`baekji` works out of the box with zero configuration. When you want custom routing, timeouts, or hooks, copy any template from [`examples/`](https://github.com/10o0o/baekji/tree/main/examples) into `~/.config/baekji/`:

- [`examples/harness.yaml`](https://github.com/10o0o/baekji/blob/main/examples/harness.yaml): timeouts, async bash threshold, output slicer, thinking overrides, sandbox options
- [`examples/profiles.yaml`](https://github.com/10o0o/baekji/blob/main/examples/profiles.yaml): multi-provider profiles and HTTP 429 fallback chains
- [`examples/hooks.yaml`](https://github.com/10o0o/baekji/blob/main/examples/hooks.yaml): zero-token `pre_tool` and `post_edit` shell hooks (also supported per-repo at `.baekji/hooks.yaml`)
- [`examples/permissions.yaml`](https://github.com/10o0o/baekji/blob/main/examples/permissions.yaml): declarative `allow`, `ask`, and `deny` command-prefix rules (auto-learned when you press `[a]` on an approval card)

## Workspace Structure

| Crate | Role |
| :--- | :--- |
| `crates/baekji-protocol` | Message protocol, config schemas, usage/cost ledger, branching `.jsonl` session tree |
| `crates/baekji-providers` | Native wire clients, PKCE auth store, multi-provider router, and HTTP 429 fallback |
| `crates/baekji-tools` | `read`, in-process `grep`, `bash`, 4-pass `apply_patch`, safety guards, output slicer |
| `crates/baekji-core` | Agent loop, 15s zero-poll async bash, approval gate, checkpoints, hooks, compaction |
| `crates/baekji` | CLI entrypoint (`baekji`) and `ratatui` TUI |

See [`docs/architecture.md`](https://github.com/10o0o/baekji/blob/main/docs/architecture.md) for the design overview, [`CHANGELOG.md`](https://github.com/10o0o/baekji/blob/main/CHANGELOG.md) for release history, and the [5-part engineering blog series (Korean)](https://10o0o.inktrim.com/blog/baekji-intro) for build and benchmark deep dives.

## Development

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Issues and pull requests are welcome in English or Korean.

## License

[MIT](https://github.com/10o0o/baekji/blob/main/LICENSE)
