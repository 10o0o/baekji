## Summary

<!-- Briefly describe what changed and why. English or Korean is welcome. -->

-

## Related Issue

<!-- Link any related issue, e.g. Closes #123 -->

-

## Design Check

- [ ] Keeps headless (`-p`) mode strictly within the 4-tool core and `< 1k`-token prompt budget (or explains any trade-off)
- [ ] Introduces no heavy runtime dependencies, plugin layers, or third-party credential scraping
- [ ] Updates `README.md` / `README.ko.md` or `docs/architecture.md` if user-facing behavior or contracts changed

## Verification

- [ ] `cargo fmt --all -- --check`
- [ ] `cargo clippy --workspace --all-targets -- -D warnings`
- [ ] `cargo test --workspace`

<!-- Add any extra manual test notes (TUI, OS sandbox, provider wire) below if relevant. -->
