# Shared rules for Google Antigravity and Codex

- Read `STATE.md` before planning or editing.
- Limit each PR to one or two crates. Coordinate parallel runs so their crates never overlap.
- Never hand-edit `Cargo.lock`. Let `.githooks/pre-commit` or `cargo check --workspace --all-targets` refresh it.
- Keep default tests headless and CI-safe. Mark every test that requires `DS2_GAME_DIR` with `#[ignore]`.
- Before committing, run all three checks and review the diff for unrelated changes.

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --locked
```
