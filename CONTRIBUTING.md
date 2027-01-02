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

## Releasing (Maintainers)

1. Add a `## [X.Y.Z] - YYYY-MM-DD` section to `CHANGELOG.md`.
2. Run the release helper from a clean working tree:

```bash
./scripts/release.sh X.Y.Z --push
```

`scripts/release.sh` bumps the workspace and internal crate versions in `Cargo.toml`, syncs `Cargo.lock`, runs `cargo fmt`, `clippy`, `test`, and `cargo publish --dry-run -p baekji-protocol`, then commits, tags `vX.Y.Z`, and pushes to `origin`.

Pushing a `v*` tag triggers `.github/workflows/release.yml`:
- `verify` → 5-target `build` → atomic `publish-release` (GitHub Release assets, `.sha256` checksums, and `CHANGELOG.md` notes) → `publish-crates` (crates.io OIDC Trusted Publishing in dependency order) + `update-homebrew` (`10o0o/homebrew-tap` `Formula/baekji.rb`).

One-time release credentials required on GitHub / crates.io:
- **crates.io Trusted Publishing**: registered for all 5 crates (`baekji-protocol`, `baekji-providers`, `baekji-tools`, `baekji-core`, `baekji`) with `10o0o/baekji`, workflow `release.yml`, and empty environment.
- **Homebrew Tap secret**: repository secret `HOMEBREW_TAP_TOKEN` (fallback: `HOME_BREW_TAP_TOKEN`) using a Fine-grained PAT with `Contents: Read and write` on `10o0o/homebrew-tap`.

If a downstream publish job fails transiently, rerun only the failed job (`gh run rerun <run-id> --failed`); both `publish-crates` and `update-homebrew` skip already-synced versions safely.
