# Contributing to `baekji`

Thanks for your interest in contributing to `baekji`! Issues and pull requests are welcome in **English or Korean**.

## Design Principles (*Simple is best*)

Before opening a large feature PR, please open an issue to align on scope. `baekji` intentionally stays lean:

- **Minimal headless core:** Keep headless (`-p`) mode strictly at 4 core tools (`read`, `grep`, `bash`, `apply_patch`) with a `< 1k`-token system prompt.
- **Zero runtime bloat:** Avoid adding heavy dependencies, plugin runtimes, or Node.js/Python requirements.
- **Sanctioned authentication only:** Never read, extract, or spoof credentials or OAuth tokens from third-party tools (`~/.codex/`, `~/.claude/`, `~/.pi/`). Only standard API keys and official PKCE OAuth flows are accepted.
- **No secrets in repo:** Never commit `.env*`, API keys, tokens, or personal host paths.

## Local Development & Verification

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

All three checks (plus `cargo build --release --bin baekji`) run automatically in GitHub Actions CI on `ubuntu-latest` and `macos-latest`.

## Pull Request Tips

- Keep PRs focused on a single bug fix or feature.
- Add or update unit tests covering behavioral changes.
- Update `README.md` and `README.ko.md` if user-facing commands or flags change.
- PRs are merged with **Squash and merge**.
