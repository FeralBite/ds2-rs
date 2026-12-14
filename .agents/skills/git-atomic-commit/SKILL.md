---
name: git-atomic-commit
description: >-
  Enforces an atomic Git workflow for ds2-rs: always work on a feature branch,
  run cargo test before every commit, and write Conventional Commits (feat:, fix:, re:).
  Activate whenever creating branches, staging files, or committing changes in this repository.
---

# Git Atomic Commit Workflow (`ds2-rs`)

Follow this workflow for every code, asset-parser, documentation, or CI change in `ds2-rs`.

## 1. Always Work on a Feature Branch

- **Never commit new development directly to `main`.**
- Check your current branch before editing or committing:
  ```bash
  git branch --show-current
  ```
- If you are on `main`, branch off immediately using a descriptive prefix matching your task:
  - `feat/<short-slug>` — new engine features, crate capabilities, or subsystem APIs
  - `fix/<short-slug>` — bug fixes, CI fixes, or formula/parser corrections
  - `re/<short-slug>` — clean-room reverse-engineering notes, format findings, or `STATE.md` updates
  ```bash
  git checkout -b feat/bhd5-aes-decrypt
  ```

## 2. Mandatory Pre-Commit Verification Gate & `Cargo.lock` Hook

Ensure the version-controlled `Cargo.lock` pre-commit hook is enabled in your local clone:

```bash
chmod +x .githooks/pre-commit
git config core.hooksPath .githooks
```

Whenever any `Cargo.toml` changes, `.githooks/pre-commit` verifies `cargo metadata --format-version 1 --locked` and automatically runs `cargo generate-lockfile && git add Cargo.lock` if `Cargo.lock` is out of sync. Never manually edit `Cargo.lock`.

Before staging or committing **any** change, run the full workspace check and test suite (using `--locked` to match CI):

```bash
cargo check --workspace --all-targets --locked
cargo test --workspace --locked
```

- **Zero failures allowed**: If any compilation warning, check, or test fails, fix it before committing.
- Never bypass tests or commit broken intermediate states.

## 3. Keep Every Commit Atomic

- Each commit must represent **one** cohesive, self-contained logical change (for example, adding a single format parser or fixing one state-machine bug).
- Inspect your working tree before staging so unrelated files never leak into the same commit:
  ```bash
  git status
  git diff
  git add <specific-paths>
  ```
- If you touched multiple unrelated areas, split them into separate commits (or separate feature branches).

## 4. Conventional Commits (`feat:`, `fix:`, `re:`)

Use Conventional Commit prefixes—optionally scoped by crate name (e.g., `ds2-formats`, `ds2-core`, `ds2-vfs`, `ds2-render`, `ds2-mod`, `ds2-app`, `ci`):

- `feat:` / `feat(<scope>):` — New engine capability, parser, API, or subsystem behavior.
  - Example: `feat(ds2-formats): parse BND4 entry headers and extract slices`
- `fix:` / `fix(<scope>):` — Bug fix, edge-case guard, or CI/platform build fix.
  - Example: `fix(ds2-core): clamp elemental resistance at 99 percent`
- `re:` / `re(<scope>):` — Clean-room format/mechanic research findings, `STATE.md` discrepancy updates, or structural refactoring driven by specification clarity.
  - Example: `re(ds2-formats): document SotFS FLVER 0x20014 header layout`

## 5. Pre-Push Checklist

1. Confirm branch is not `main` (`git branch --show-current`).
2. Confirm `cargo check --workspace --all-targets` and `cargo test --workspace` pass cleanly after the final edit.
3. Confirm `git status` shows only the intended atomic changes committed.
4. Push the feature branch and open a Pull Request into `main`.