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

## Zero-Hardcoded-ID / Open-Data Guardrail

These rules apply permanently, including Phases 9 and 10.

- **Keep retail identifiers out of runtime logic.** Never hardcode vanilla item IDs, weapon or shield names, animation or clip IDs, `TimeAct` IDs, or Morpheme state or node IDs in `ds2-core` or `ds2-app`. Vanilla identifiers belong only in `#[ignore]` live-retail parity or audit tests against `DS2_GAME_DIR`.
- **Derive behavior from parsed data.** Use `PARAM`, `.nmb`, `FLVER2`, `TimeAct` and `ESD` data to resolve combat actions (`Guard`, `Parry`, `Attack`), cancel windows, postures, attachments, sockets and world or AI triggers. Never guess from classes or buttons or patch transforms by hand. The only special rule between `2H_R` and `2H_L` is generic `L <-> R` hand mirroring across `(Main1, Main2, Sub1, Sub2)`.
- **Keep lookups open.** Use numeric values and table lookups for motion and action categories, `SpEffect` IDs and `.nmb` and `ESD` IDs. Never use closed vanilla-only Rust enums that reject, clamp or panic on custom rows or categories.
- **Preserve moddability.** Overrides of `PARAM`, `.nmb`, `TimeAct`, `FLVER2` or `ESD` through `ds2-vfs` must take effect automatically without Rust edits.
- **Maintain one retail runtime.** Never restore `LEGACY` gameplay animation paths or runtime `NMB`/`LEGACY` toggles. Isolate synthetic and headless fixtures in CI tests that run without `DS2_GAME_DIR`.
