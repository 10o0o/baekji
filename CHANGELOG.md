# Changelog

All notable changes to `baekji` are documented in this file.
Format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.1] - 2027-01-02

### Changed
- Automated full release synchronization in `.github/workflows/release.yml` (manifest/tag verification, atomic GitHub Release publishing with `CHANGELOG.md` release notes, crates.io workspace publishing via OIDC Trusted Publishing, and `10o0o/homebrew-tap` Formula updates) alongside `scripts/release.sh`.
- Trimmed redundant zero-error / zero-HTTP-429 notes from benchmark tables and footnotes in `README.md` and `README.ko.md`.

## [0.1.0] - 2027-01-01

### Added
- 3-tier `AGENTS.md` instruction loader (global, repository root, and active path) with independent budget and fair allocation, plus `/context` and `baekji doctor` inspection.
- `/new` command with full kernel session reset, and automatic per-session provider, model, and thinking effort restoration on `/resume` and `baekji -c`.
- Full-timeline session restore in TUI with compact 1-line tool cards and an incremental line-wrapping cache.
- Interactive right-side TUI scrollbar with click-to-jump and drag scrolling, effective context ceiling display, and automatic compaction notifications.
- Wire-level `tool_image` epoch masking and a cleanroom zero-token skill index.
- Optional companion wrappers and on-demand skills under `examples/`: `bkj-web` (WSL2 Windows Chrome CDP), `bkj-tui` (workspace-isolated `tmux` REPL/TUI controller), and `bkj-win` (Windows `csc.exe` + UIA single-window controller with scancode input, proportional coordinates, and auto-scaled screenshots).

### Changed
- Removed the implicit default 200-step cap so long-running tasks run to completion by default, while explicit `--max-steps` pauses cleanly with a resume banner.
- Improved custom provider default thinking effort handling.
- Updated benchmark tables and SVG charts in `README.md` / `README.ko.md` with official Harbor 0.32.0 `Terminal-Bench 2.1 Verified Full-89` (DeepSeek), `Hard-30` (GPT-6.2), and `Terminal-Bench 4.1 CPU-Only` early checkpoint (GPT-6.3 Astra) results.

### Fixed
- Prevented `Ctrl+Shift+C` copy from cancelling active streaming responses and refined Kitty keyboard protocol and toast UX.
- Stabilized `bkj-win`, `bkj-web`, and `bkj-tui` wrappers (mouse click frame-hold, `.baekji/tmp` nesting guard, lighter screenshots, and repeated input support).

## [0.0.7] - 2026-12-31

### Added
- `--no-hooks` CLI flag to disable workspace lifecycle hooks (`.baekji/hooks.yaml`, `.ah/hooks.yaml`) for untrusted repositories and benchmark containers.
- `cargo-binstall` prebuilt binary overrides for `aarch64-unknown-linux-musl` and `aarch64-unknown-linux-gnu`.

### Security
- Scrubbed credential-like environment variables (`*_API_KEY`, `*_SECRET*`, `*_TOKEN`, `*_PASSWORD`, `AWS_*`, etc.) from workspace hook subprocess environments before execution.

## [0.0.6] - 2026-12-31

### Added
- Data-driven `ProviderRegistry` merging the 7 minimal built-in providers with declarative `providers:` entries in `harness.yaml`, supporting custom OpenAI- and Anthropic-compatible gateways, flat-rate coding plans (Z.ai GLM, Kimi For Coding, MiniMax, DeepSeek), and built-in API-key provider overrides (while reserving `openai-codex` for PKCE OAuth).
- Schema validation guardrails rejecting raw API keys in `api_key_env`, secret headers or CR/LF in `extra_headers`, and non-HTTP base URLs.
- Automatic `models.dev` syncing via `models_dev_id`, static `models:` precedence, and live `/models` probing for connected OpenAI-compatible custom providers across `/connect`, `/disconnect`, `/model`, tab completion, and `baekji doctor`.
- Native `linux-aarch64-musl` static release binary target (`ubuntu-24.04-arm`) and ARM64 Linux support in `install.sh`.

## [0.0.5] - 2026-12-31

### Added
- Multimodal image reading (`PNG`, `JPEG`, `GIF`, `WEBP`) directly in the `read` tool across all three native wires, with automatic fallback for text-only models.
- Unedited 1x real-time TUI demo GIF (`opencode-go/deepseek-v4.1-flash#high`) and single-line inline section navigation bar in `README.md` / `README.ko.md`.

### Changed
- Simplified `/review` and `--eval` to use the connected native provider exclusively (`NativeProviderEvaluator`), removing the external `claude -p` CLI bridge.
- Removed personal `peak_routing` scheduling, `chrono-tz` dependency, and unused `shadow_verify` engine (cutting release binary size by nearly 2 MB while preserving legacy config compatibility).
- Upgraded core dependencies (`ratatui 0.30`, `crossterm 0.29`, `rand 0.10`, `dirs 7`, `sha2 0.11`, `base64 0.23`, and GitHub Actions).

## [0.0.4] - 2026-12-31

### Added
- Interactive 4-tab `/permissions` panel for inspecting and editing `allow`/`ask`/`deny` command rules and approval modes (`suggest`, `auto-edit`, `full-auto`).
- Full-screen AlternateScreen TUI with clean terminal restore on exit, smooth mouse-wheel scrolling, history scroll-lock while streaming, and built-in drag / double-click / triple-click auto-copy.
- Effective 240k automatic compaction ceiling and improved manual `compact_now` retention.
- Real TUI demo GIF, static screenshot, GitHub social preview, `docs/architecture.md`, PR template, and Dependabot configuration.

### Changed
- Polished TUI visual hierarchy: distinct user prompt block, fixed 2-column assistant alignment axis, tool tree rails, and status bar badges.
- Improved `Ctrl+C` ergonomics (clears active input first; double `Ctrl+C` on an empty prompt exits cleanly).
- Added 60ms debounced full-transcript reflow on split/fullscreen terminal resize.

## [0.0.3] - 2026-12-31

### Added
- One-line native installer (`install.sh` with SHA-256 verification and optional `bkj` alias), Homebrew tap (`brew install 10o0o/tap/baekji`), `crates.io` package, and `[package.metadata.binstall]` prebuilt binary support.
- Community docs: `CONTRIBUTING.md`, `SECURITY.md`, and GitHub issue templates.
- TUI-only structured `ask_user` prompt cards, `/permissions` CLI CRUD, and `bwrap` cache directory allowance.
- Synchronous `bash` `wait: true` parameter for sequential builds/installs that should not auto-detach after 15s.

### Fixed
- Compaction amnesia on long sessions and tighter context-budget tracking.
- Raised default `--max-steps` to `200` for deep monorepo investigations.

## [0.0.2] - 2026-12-31

### Added
- Static `x86_64-unknown-linux-musl` release binary for container/cleanroom compatibility.
- Codex-style OS child sandboxing (`bwrap` / Landlock / `sandbox-exec`), auto-escalation prompts, and learned command-prefix approvals (`[a]`).
- Dynamic automatic compaction using real context windows from the remote model catalog (`models.dev`) with 90% effective budget scaling.
- 4-way footprint & 1st-party benchmark tables and SVG charts in README.

### Fixed
- DeepSeek `reasoning_effort` forwarding and exponential backoff retries on transient HTTP 429 rate limits.
- macOS release workflow (`macos-latest`) and `musl-gcc` cross-build flags.

## [0.0.1] - 2026-12-30

### Added
- Initial public release of `baekji`: five-crate Rust workspace (`baekji-protocol`, `baekji-providers`, `baekji-tools`, `baekji-core`, `baekji`).
- Four core tools (`read`, in-process `grep`, stateless `bash`, 4-pass fuzzy `apply_patch`), native OpenAI Responses / Chat Completions / Anthropic Messages wires, branching `.jsonl` sessions, `/undo` and `/rewind` checkpoints, and zero-token shell hooks.

[0.1.0]: https://github.com/10o0o/baekji/compare/v0.0.7...v0.1.0
[0.0.7]: https://github.com/10o0o/baekji/compare/v0.0.6...v0.0.7
[0.0.6]: https://github.com/10o0o/baekji/compare/v0.0.5...v0.0.6
[0.0.5]: https://github.com/10o0o/baekji/compare/v0.0.4...v0.0.5
[0.0.4]: https://github.com/10o0o/baekji/compare/v0.0.3...v0.0.4
[0.0.3]: https://github.com/10o0o/baekji/compare/v0.0.2...v0.0.3
[0.0.2]: https://github.com/10o0o/baekji/compare/v0.0.1...v0.0.2
[0.0.1]: https://github.com/10o0o/baekji/releases/tag/v0.0.1
