# Contributing to Inquisitor

Thank you for your interest in Inquisitor.

## Development Commands

```bash
cargo check --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D unused_imports -D dead_code
```

## Pull Request Guidelines

- All Git safety policies live in Rust (`crates/inquisitor-core/src/decision.rs` and `validate.rs`).
- Never introduce `--force`, `--no-verify`, `--amend`, `git add -A`, `git reset --hard`, or `git clean`.
- Commit with Conventional Commits (`feat`, `fix`, `refactor`, `test`, `docs`, `chore`).

## For AI Agents

If you are an AI coding agent working on this repository:

1. Read `Cargo.toml` and `crates/inquisitor-core/src/lib.rs` before editing.
2. Keep `crates/inquisitor-core` free of CLI/MCP I/O and LLM calls.
3. Verify every change with `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D unused_imports -D dead_code`.

## Security

To report a vulnerability or policy bypass, contact `me@dakuar.com`.
