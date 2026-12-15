# Inquisitor

> Deterministic Git workflow CLI and MCP server in Rust.

**Status:** Experimental (`v0.1.x`). Published automatically as zero-history snapshots from the private Nostrum Parlamento monorepo.

## What is inside

```text
crates/
  inquisitor-core/   Git policy engine, Conventional Commits, validation, worktrees, and content-addressed test cache
agents/
  inquisitor/        CLI and compact stdio MCP server (`git_*` tools, <= 4096 B responses)
```

## Quickstart

Requirements: Rust 1.80+, `git`, and GitHub CLI (`gh`) for PR operations.

```bash
cargo build --release -p inquisitor
cargo test --workspace
cargo run -p inquisitor -- state .
```

## MCP Server

Connect any MCP client (stdio JSON-RPC 2.0):

```json
{
  "command": "inquisitor",
  "args": ["mcp"]
}
```

Tools: `git_state`, `git_decide`, `git_validate`, `git_run_tests`, `git_start_task`, `git_commit`, `git_push`, `git_pr_open_or_update`, `git_pr_status`, `git_pr_comment`, `git_pr_merge`, `git_cleanup`, `git_memory`.

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
