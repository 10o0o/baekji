# baekji (백지)

[![CI](https://github.com/10o0o/baekji/actions/workflows/ci.yml/badge.svg)](https://github.com/10o0o/baekji/actions/workflows/ci.yml)
[![Crates.io](https://img.shields.io/crates/v/baekji.svg)](https://crates.io/crates/baekji)
[![GitHub Release](https://img.shields.io/github/v/release/10o0o/baekji)](https://github.com/10o0o/baekji/releases/latest)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](https://github.com/10o0o/baekji/blob/main/LICENSE)

**English** | **[한국어 문서](https://github.com/10o0o/baekji/blob/main/README.ko.md)**

> **Simple is best.**
> A blank-sheet Rust coding agent with four core tools, a sub-1k-token prompt, and zero runtime bloat.

[Quick Start](#quick-start) | [Why baekji?](#why-baekji) | [Benchmarks](#benchmarks) | [Providers](#connecting-providers) | [Commands](#everyday-commands-and-shortcuts) | [Config](#optional-configuration) | [Architecture](https://github.com/10o0o/baekji/blob/main/docs/architecture.md)

![baekji interactive TUI demo](https://raw.githubusercontent.com/10o0o/baekji/main/docs/assets/demo.gif)

*Unedited 1x real-time recording (`opencode-go/deepseek-v4.1-flash#high`: 19.3s, 4 steps, 78% cached, $0.0021).*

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

External container benchmarks run through stock official Harbor 0.32.0 (`harbor run`) with official `task.toml` timeouts and resource limits; repository and behavioral micro suites run on the same Linux `x86_64` host inside isolated `bwrap` and Docker cleanrooms with benchmark/GitHub hosts blocked and deterministic test oracles. Full run logs, excluded feature ablations, and the official [Harbor adapter](https://github.com/10o0o/agent-harness-lab/blob/main/bench/harbor_baekji_agent.py) (1,954 cumulative trials) are published in [10o0o/agent-harness-lab](https://github.com/10o0o/agent-harness-lab).

### 1. Footprint and 1-Turn Prompt Overhead (4 Harnesses)

Measured under identical cleanroom conditions: 15-run `--version` median, `/usr/bin/time -f "%M"` cold peak RSS, and minimal 1-turn input tokens for `"Reply with ONLY OK. Do not run any tools."` in an empty Git repository.

![4-Way Harness Footprint and 1-Turn Prompt Overhead](https://raw.githubusercontent.com/10o0o/baekji/main/docs/assets/footprint-prompt-tax.svg)

| Harness | Runtime Stack | Cold Start (Median / p95) | Cold Peak RSS | Install Size (Binary) | External Runtimes / npm | 1-Turn Prompt Overhead (DeepSeek / GPT-6.2) |
| :--- | :--- | ---: | ---: | ---: | :--- | ---: |
| **baekji** (0.0.7) | Native Rust (ELF) | **1.9 ms** / 2.3 ms | **5.4 MB** | **9.5 MB** (9.5 MB) | 0 / 0 | **1,346** / **1,100** tok (1.00x) |
| opencode (v2.6.7) | Bundled Bun/JS ELF | 49.4 ms / 51.8 ms | 84.4 MB | 258.7 MB (258.7 MB) | 0 / 0 | 5,457 tok (4.05x) / - |
| codex-cli (0.180.0) | Node launcher + Rust/musl | 80.2 ms / 82.4 ms | 59.1 MB | 416.2 MB (302.7 MB) | 1 (Node) / 1 | - / 12,070 tok (10.97x) |
| dsh (0.4.0-rc.2) | Node.js + npm tree | 115.3 ms / 119.0 ms | 77.6 MB | 738.8 MB (0.0 MB) | 1 (Node) / 824 | 5,064 tok (3.76x) / - |

### 2. Head-to-Head vs. First-Party Official Harnesses

Each model is benchmarked directly against its own vendor's first-party CLI harness: Codex CLI for GPT-6.2 Sol and GPT-6.3 Astra, and `@deepseek-ai/dsh` for DeepSeek V4.1 Flash.

![Cost vs Solve-Rate Pareto Frontier](https://raw.githubusercontent.com/10o0o/baekji/main/docs/assets/pareto-efficiency.svg)

#### DeepSeek V4.1 Flash (high reasoning): baekji vs. Official `@deepseek-ai/dsh` 0.4.0-rc.2

| Suite (Tier) | Scope | baekji Pass | Official dsh Pass | McNemar p | Agent Exec Delta | Peak Context Delta | Cost Delta |
| :--- | :--- | :---: | :---: | :---: | ---: | ---: | ---: |
| **Terminal-Bench 2.1 Verified Full-89** (Primary, Harbor 0.32.0) | Unfiltered 89/89 (178 runs, `baekji` 0.0.6 `musl`) | **72/89 (80.9%)** | 70/89 (78.7%) | 0.791 | **-16.8%** | **-31.3%** | **-32.6%** |
| **Senior SWE-bench Full-25** (Repository Verified) | Unfiltered 25/25 (50 runs, `baekji` 0.0.4) | **11/25 (44.0%)** | 9/25 (36.0%) | 0.625 | +11.3% | **-15.0%** | **-40.6%** |
| **Verified Core Total (114 tasks)** | **228 runs (100% provider-matched, 0 HTTP 429)** | **83/114 (72.8%)** | **79/114 (69.3%)** | **0.481** | **-8.2%** | **-24.0%** | **-37.0%** |
| SWE-bench-Live Core-12 (Supplementary Post-Cutoff Check) | Automated / unverified PRs 12/12 (24 runs, `baekji` 0.0.4) | 6/12 (50.0%) | 5/12 (41.7%) | 1.000 | +15.9% | -11.8% | -53.6%* |
| **Pooled All-Suite Total (126 tasks)** | **252 runs (0 HTTP 429)** | **89/126 (70.6%)** | **84/126 (66.7%)** | **0.359** | **-7.4%** | **-23.2%** | **-38.3%** |
| L1 Repeated Reliability (k=3) | 6 scenarios x 3 (36 runs) | **18/18 (100%)** | 13/18 (5 HTTP 429 aborts) | - | - | **-59.1%** | - |
| L3 3-Turn Evolving Session | 3 turns (6 runs) | 3/3 (100%) | 3/3 (100%) | - | **-31.3%** | **-35.5%** | **-37.0%** |

*\*Terminal-Bench 2.1 Verified Full-89 ran interleaved on 100% OpenCode Go with stock Harbor 0.32.0, official `task.toml` timeouts, and symmetric `max_tokens=65536`. Batch 1 (10 tasks) measured cold container setup (`dsh` npm install 1,890.3s vs `baekji` static binary upload 2.3s); Batches 2–9 (79 tasks) mounted a read-only frozen Node 24 + `dsh` bundle via stock Harbor `--mounts` (0% container PATH pollution, setup 20.4s vs 20.1s). Pure `agent_execution` time excludes setup. On SWE-bench-Live Core-12 (retained as an unverified automated post-cutoff check), 4 tasks fell back from Vercel to OpenCode Go after a transient transport error.*

#### GPT-6.2 Sol and GPT-6.3 Astra: baekji vs. Stock Codex CLI 0.180.0

| Suite | Tasks (Runs) | baekji Pass | Codex CLI Pass | Peak Context Delta | Cost Delta | Notes |
| :--- | :---: | :---: | :---: | ---: | ---: | :--- |
| **Terminal-Bench 2.1 Verified Hard-30** (Primary, Harbor 0.32.0, Unfiltered 30/30, GPT-6.2 Sol medium) | 30 (60) | **26/30 (86.7%)** | 25/30 (83.3%) | **-39.1%** | **-7.0%** | McNemar p = 1.000; $3.39 vs $3.64; exec +30.9% (Codex `unified_exec` + `code-mode`)* |
| Terminal-Bench 2.1 Hard-30: Excl. 4 Turn-1 Upstream Safety Refusals (26/30 Executed Engineering Pairs) | 26 (52) | **24/26 (92.3%)** | 23/26 (88.5%) | **-40.6%** | **-11.5%** | Excl. 2:2 turn-1 refusals (`baekji`-only 1, `codex`-only 0); shared PASS 23/23 peak **-44.3%**, cost **-20.8%** |
| Hard-9 Discriminating (GPT-6.2 Sol, medium) | 9 (18) | 5/9 (55.6%) | 5/9 (55.6%) | **-42.2%** | **-36.1%** | -50.2% cost on common passes |
| Fullstack 3-Layer Checks (GPT-6.2 Sol, medium) | 4 (8) | 4/4 (100%) | 4/4 (100%) | **-53.7%** | **-28.6%** | -7.0% wall-clock, -26.7% steps |
| Rust Target Validation (GPT-6.2 Sol, medium) | 3 (6) | 3/3 (100%) | 3/3 (100%) | **-56.3%** | **-23.0%** | 56x lower fixed overhead |
| L1 Behavioral Micro-Evals (GPT-6.2 Sol, k=1 serial) | 6 (12) | 6/6 (100%) | 6/6 (100%) | **-86.5%** | **-62.2%** | -26.7% wall-clock (95.7s vs 130.7s) |
| L3 3-Turn Evolving Session (`--session` vs `codex exec resume`) | 3 turns (6) | 3/3 (100%) | 3/3 (100%) | **-51.6%** | **-11.0%** | 24.2k vs 50.0k T3 peak ($0.231 vs $0.259)* |
| Extreme 3-Task Subset (GPT-6.2 Sol, medium) | 3 (6) | 1/3 (33.3%) | 1/3 (33.3%) | **-36.2%** | **-32.5%** | Exact tie on all sub-tests (1/3, 2/7, PASS); -58.2% cost on torch-pp |
| GPT-6.3 Astra Hard-4 Rescue and Neutral xarray (medium, high) | 4 + 1 (18) | Medium 0/4; neutral 18/18 | Medium 0/4; neutral 18/18 | **-37.9% to -40.0%** | **-27.9% to -38.9%** | Symmetric runs only; steps -19.3% to -32.7% |
| GPT-6.3 Astra Extreme Long-Horizon (max, 25m) | 1 (2) | 0/1 (2/4) | 0/1 (2/4) | **-54.8%** | **-49.8%** | 32k–35k reasoning tok, $5.09 vs $10.13, 82.4k vs 182.4k peak, 65 vs 132 steps (-50.8%) |

*\*Terminal-Bench 2.1 Verified Hard-30 ran serially (`-n 1`) task-by-task on stock Harbor 0.32.0 with 0 quota or infra errors (`baekji` 0.0.6 `musl` vs Harbor built-in `codex` 0.180.0 `musl` with read-only static binary and CA bundle mounts). Four tasks triggered symmetric 2:2 turn-1 upstream safety refusals (Codex refused `dna-assembly`, `protein-assembly`; `baekji` refused `feal-differential-cryptanalysis`, `feal-linear-cryptanalysis`), so both unfiltered 30/30 and executed 26/30 totals are shown. On L3, `codex exec resume` reports cumulative thread usage in `turn.completed`; comparisons use the exact final session total. GPT-6.3 Astra rows include strictly symmetric wire-effort runs only.*

#### Terminal-Bench 4.1 CPU-Only (GPT-6.3 Astra high): Early Prefix Checkpoint (10/63 Pairs, In Progress)

Because GPT-6.3 Astra high consumes heavy reasoning tokens per task pair, we publish an unedited 10-pair early checkpoint within a single personal subscription's weekly quota budget (alphabetical prefix tasks 1–9 plus the non-root preflight canary `risk-scorer-replay`, 20 stock Harbor 0.32.0 serial runs, 0 infra or quota errors). Remaining tasks will resume from task 10 (`data-anonymization`) via `state.json` once quota resets.

| Scope | Tasks (Runs) | baekji 0.0.7 (`musl`) | Codex CLI 0.180.0 (`musl`) | Steps Delta | Peak Context Delta | Cost Delta | Notes |
| :--- | :---: | :---: | :---: | ---: | ---: | ---: | :--- |
| Unfiltered Early Prefix Checkpoint (10/63) | 10 (20) | 6/10 (60.0%) | 7/10 (70.0%) | **-36.8%** | **-33.7%** | **-40.0%** | McNemar p = 1.000; $14.46 vs $24.07; 296 vs 468 st |
| Excl. Upstream Sequence-Label Bug (`atrx-vep-crispr`) | 9 (18) | **6/9 (66.7%)** | 6/9 (66.7%) | **-38.0%** | **-33.2%** | **-40.6%** | Exact 9/9 parity; shared PASS 6/6 cost **-44.3%** ($10.76 vs $19.32)* |

*\*Upstream bug: [harbor-framework/terminal-bench#1646](https://github.com/harbor-framework/terminal-bench/issues/1646) and [PR #2852](https://github.com/harbor-framework/terminal-bench/pull/2852). Both arms passed `ctr-optimization` (48h real-time simulator, $2.88 vs $4.73), `cumulative-layout-shift` (`skills_dir`, $4.22 vs $9.22, -54.2%), and non-root `USER nobody` `risk-scorer-replay` ($1.07 vs $1.43). Full ledger: [agent-harness-lab Report 35](https://github.com/10o0o/agent-harness-lab/blob/main/docs/research/35-exp39-harbor-tb41-astra-high-canary10-2027.md).*

### Trade-Offs and Limitations

Across the 114 human-verified public DeepSeek tasks (Terminal-Bench 2.1 Verified Full-89 plus Senior SWE-bench Full-25, 228 runs, 100% provider-matched, 0 HTTP 429), `baekji` matches DeepSeek's 824-package first-party harness within statistical variance (83/114 vs 79/114, McNemar p = 0.481) while reducing execution time by 8.2% (-16.8% on Harbor TB-2.1 Full-89), average peak context by 24.0% (-31.3% on TB-2.1 Full-89), and total cost by 37.0% ($3.57 vs $5.67). On Terminal-Bench 2.1 Verified Hard-30 (GPT-6.2 Sol medium, 60 serial stock Harbor runs), `baekji` similarly reached 26/30 vs 25/30 unfiltered (24/26 vs 23/26 excluding 2:2 turn-1 safety refusals, McNemar p = 1.000) while cutting peak context by 39.1%–40.6% and API-equivalent cost by 7.0%–11.5% (-20.8% on the 23 shared passes).

Trade-offs remain transparent. First, pass-rate differences of 1 to 4 tasks at n = 26–126 are within sampling noise (p = 0.36–1.00), so the reproducible advantage is efficiency and footprint rather than claimed accuracy superiority. Second, on Senior SWE-bench Full-25, allowing up to `--max-steps 200` lifted passes from 8/25 to 11/25 at +11.3% execution time (15,305.7s vs 13,745.8s). Third, on Terminal-Bench 2.1 Full-89, both arms still hit official `task.toml` timeouts on 4 long-horizon tasks (`extract-moves-from-video`, `gpt2-codegolf`, `make-doom-for-mips`, `train-fasttext`), and `dsh` won 6 exclusive tasks including `gcode-to-text` (single-shot failure even with `baekji` 0.0.6 multimodal `read`) while `baekji` won 8 exclusive tasks (`db-wal-recovery`, `extract-elf`, `hf-model-inference`, `kv-store-grpc`, `mcmc-sampling-stan`, `raman-fitting`, `regex-chess`, `sanitize-git-repo`). Fourth, across GPT-6.2 Sol suites (TB-2.1 Hard-30, 3-turn L3, and extreme 3-task runs), Codex CLI finished 17%–27% faster on wall-clock (`baekji` +30.9% on Hard-30 unfiltered, +26.2% on executed 26/30) via native `unified_exec` and `code-mode` multi-command chaining, while `baekji` cut peak context by 36%–52% and cost by 7%–33%.

These results align with UC Berkeley's [HarnessTax paper](https://arxiv.org/abs/2612.05657): heavy prompt layers, tool bloat, and multi-agent coordination often add 2–5x fixed overhead without reliably lifting solve rates. Full run logs, excluded feature ablations (background auto-verify, sub-15s async detach, automatic `/plan`, local code-execution mode, automatic 3-tier model escalation), and official Harbor reproduction scripts are published in [10o0o/agent-harness-lab](https://github.com/10o0o/agent-harness-lab).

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

Custom providers (including flat-rate coding plans such as Z.ai GLM Coding Plan, Kimi For Coding, and MiniMax Coding Plan, DeepSeek direct API, or internal OpenAI/Anthropic-compatible gateways) can be declared under `providers:` in `~/.config/baekji/harness.yaml` without touching code:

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
| `/new` / `/fork` / `/tree` / `/resume` | Start fresh, branch, or resume `.jsonl` conversation trees (restores model and thinking) |
| `/context` | Inspect loaded `AGENTS.md` instruction tiers and active context budget |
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
- [`examples/web/`](https://github.com/10o0o/baekji/tree/main/examples/web): WSL2 Windows Chrome CDP wrapper (`bkj-web`), permission template, and on-demand `web` skill
- [`examples/tui/`](https://github.com/10o0o/baekji/tree/main/examples/tui): workspace-isolated `tmux` wrapper (`bkj-tui`) for interactive REPLs/TUIs, permission template, and `tui` skill
- [`examples/win/`](https://github.com/10o0o/baekji/tree/main/examples/win): built-in Windows `csc.exe` + UIA single-window wrapper (`bkj-win`), permission template, and `win` skill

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
