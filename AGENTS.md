# AGENTS.md — GDB MCP Server

> Project-specific instructions for working on the GDB MCP server integration.
> This file is read automatically by Grok Build, Claude Code, and compatible agents.

## Project Overview

**Purpose**: High-quality GDB/MI protocol MCP server for AI coding agents (Grok Build, Claude, Cursor, etc.) with a first-class ratatui TUI for human observation of agent-driven debugging sessions.

**Why this project exists**:
- Reference implementation and testbed for ptrace-based debugger work (`cdebug`)
- Reliable remote GDB control for agents using the real Machine Interface (MI) protocol instead of fragile CLI scraping
- Visual TUI lets developers watch exactly what the AI is doing with GDB in real time

**Source location**: All Rust code lives in `mcp-server-gdb/`. The repo root contains the convenience wrapper script `gdb-mcp` and documentation.

**Upstream**: Vendored from https://github.com/pansila/mcp_server_gdb (MIT). Full history preserved in `mcp-server-gdb/`.

## Critical Architecture (Non-Negotiable — Do Not Change Without Explicit Discussion)

### Two Separate GDBManager Worlds (Core Design)

- **MCP tools world**: Global singleton `tools::GDB_MANAGER: LazyLock<Arc<GDBManager>>` (in `tools.rs`). All MCP tool calls (`create_session`, `step_execution`, etc.) delegate here. This is what Grok Build / agents use.
- **TUI world**: The ratatui `App` owns its **own private** `GDBManager` instance (`App.gdb`). The TUI drives and observes its own sessions locally.

**This separation is intentional and must be preserved.** It enables the key user experience: "I can manually debug in the beautiful TUI while an agent simultaneously uses the MCP tools on completely separate sessions."

Never merge the two managers. Never force the TUI to use the global one.

### Transport & Startup Modes

- **`--stdio`** (default for normal use): Clean stdio MCP server. Primary path for Grok Build (`gdb` entry in config).
- **`--enable-tui`** (or default `./gdb-mcp`): Starts **both**:
  - Full original ratatui TUI (with its private GDBManager)
  - SSE MCP server on port 9090 (global GDBManager for agents)
- TUI requires a **real controlling terminal** (tty). Explicit early validation + clean error if not (prevents silent failure in bwrap/agent panes).
- SSE uses rmcp 0.1.5's `transport-sse-server` (legacy HTTP+SSE: GET `/sse`). Modern single-endpoint Streamable HTTP is not available in this rmcp version.

### Notification Architecture

Real-time async stop/breakpoint events must flow from GDB → OOB task → MCP client.

- Old global `TRANSPORT` static has been removed.
- Replacement: Per-session notification registry + forwarder tasks owned via `JoinHandle` in `GDBSessionHandle`.
- `GdbServer` (the rmcp `ServerHandler`) registers sinks when sessions are created via MCP tools.
- TUI never participates in the MCP notification path.

Proper `Drop` implementations on `GDBSessionHandle` and `GDB` are required to kill child GDB processes and abort OOB/notification tasks.

## Current Migration Status (as of 2026-05-15)

**See [MCP.md](./MCP.md) for the full historical plan.** The work took a pragmatic but effective path.

**Major Progress (This Extended Session)**
- **Phase 3 rmcp cutover complete**: All 17+ tools converted to proper `#[tool(description=...)]` + `Parameters<T>` with rich `#[schemars(required)]` structs and excellent field documentation. `tool_box!(@derive)` generates `list_tools`/`call_tool`. Manual `empty_schema` style eliminated.
- **Rich schemas**: Dedicated high-quality parameter structs for `CreateSessionParams`, `SetBreakpointParams`, `ReadMemoryParams`, `DeleteBreakpointsParams`, `GetRegisterNamesParams`, `GetRegistersParams`, `FrameParams`, and `SessionIdParams` (now first-class). `reg_list` handling improved to `Vec<u64>` at the tool boundary.
- **Integration tests**: 12 fast unit/parser tests + 7 ignored GDB-spawning tests (marked `#[ignore]`).
  - A `TestSession` RAII helper and small debug target (`tests/test_target.c`) were added.
  - The status regression guard and several tool-layer tests exist but are currently limited by the test binary quality and the global singleton.
  - A real end-to-end async notification + breakpoint test with a proper `-g` victim is still the highest-value missing piece.
- **TUI + shutdown hygiene**: `main.rs` god-function work largely complete. Key extractions: `handle_key`, `execute_command`, `set_mode_from_f_key`, `handle_scroll_key`, `jump_to_heap`/`jump_to_stack`, `shutdown_and_restore_tui`, and `best_effort_restore_tui`. The previous `pending()` hack in the TUI+SSE `select!` was removed; pressing `q` now cleanly shuts down the SSE server.
- **Zero warnings**: Aggressive dead-code hygiene passes (multiple rounds of "1") brought the project from ~34 warnings down to a completely clean `cargo check`.
- **Concurrency & RAII**: `gdb.rs` is in excellent shape (`GDBSessionHandle` owns its resources, short-lock pattern, proper `Drop` implementations, notification sinks + forwarders).
- **Dual GDBManager worlds**: Strictly preserved (global `GDB_MANAGER` for MCP tools vs. private `App.gdb` for the TUI).

**Current State**: The GDB MCP server is production-usable for agents. It offers rich, self-documenting tools via modern rmcp, real async stop/breakpoint notifications, a beautiful ratatui TUI for human observation, and proper resource cleanup. Both `--stdio` (for Grok Build / Cursor) and `--enable-tui` (TUI + SSE on 9090) modes work reliably.

**Still Outstanding (non-blocking)**
- A few pre-existing TODOs remain in the TUI layer (hexdump population, register caching, etc.). These are intentionally untouched per the "TUI fidelity is sacred" rule.
- One parser limitation in `get_registers` for certain vector register formats on some targets (affects only the full "all registers" case).
- `main()` and `run_app` are still the longest functions (though significantly improved).
- More end-to-end tool-layer integration tests would be nice.

**Priority going forward**:
- More integration tests (especially exercising the tool layer + specific `reg_list` / memory cases).
- Optional further splitting of `run_app` if it grows again.
- Continue documentation polish (examples, usage guides).
- Keep the "edit → `cargo check`" discipline and run `/techdebt` before ending sessions with changes.

## Development Workflow (Follow Strictly)

1. **Edit → Check cycle**: After every batch of changes in `mcp-server-gdb/`, run:
   ```bash
   cd mcp-server-gdb && cargo check
   ```
   Zero warnings, zero errors before moving on. Use `cargo build --release` for final validation.

2. **Exploration before editing**:
   - Use `read_file` with precise `offset`/`limit` for large files (especially `main.rs`, `gdb.rs`, `tools.rs`).
   - Use `grep` extensively to find all references before any `search_replace`.
   - Anchor replacements on unique ASCII strings or line numbers from the read output.

3. **Complex work**: Use the `todo_write` tool to break work into tracked phases. Update status as you go.

4. **Major changes / architecture / refactors**:
   - Spawn parallel subagents with specialized personas:
     - Senior Rust Systems Engineer
     - Terminal UI / Ratatui Architect
     - MCP / rmcp Protocol Expert
     - Async & Concurrency Specialist
     - Codebase Health Reviewer
   - Require explicit review before landing.

5. **Testing** (after every phase):
   - `./gdb-mcp --stdio` — Grok Build (or equivalent) sees all tools via `/mcps`, can create sessions, step, inspect state, and receives real async stop notifications.
   - `./gdb-mcp --enable-tui` — Launches the full beautiful ratatui interface **and** SSE server on 9090 simultaneously. User can drive local sessions in TUI while agent uses separate MCP sessions.
   - Verify resource cleanup: no leaked GDB processes after `close_session` or binary exit.
   - Full checklist is in MCP.md.

6. **Victim binaries**: Always build test programs with `-g` (debug symbols). See parent project Makefiles.

## Key Constraints & Gotchas

- **TUI fidelity is sacred**. Do not "improve" the ratatui App unless the user explicitly asks. All 9 `ui/` modules, key event ordering (Tab/F1–F7 before generic input), hexdump hotkeys, etc. must behave exactly as the vendored original.
- **Mutex / async hygiene**: Never hold `Mutex` guards across `.await`. TUI draw loop uses `blocking_lock()` carefully (every 10ms) — watch for starvation.
- **Channel backpressure**: Use bounded channels for `OutOfBandRecord` where possible.
- **rmcp 0.1.5 limitations**: `Peer` lifetime, notification registration, and SSE behavior are tied to this specific version. Do not assume newer rmcp APIs.
- **Terminal restoration**: Panic hook + careful shutdown required when TUI is active. `--enable-tui` + SSE had racy restoration issues historically.
- **main.rs is a god file** (~700+ lines mixing CLI, logging, TUI loops, server startup). Plan extractions carefully.

## Important Files & Modules

| Path | Responsibility |
|------|----------------|
| `mcp-server-gdb/src/tools.rs` | `GdbServer` impl, all 17+ MCP tools, `#[tool_router]`, global `GDB_MANAGER` |
| `mcp-server-gdb/src/main.rs` | CLI (`clap`), logging/tracing, TUI spawn (`run_app`), server startup for stdio/SSE |
| `mcp-server-gdb/src/gdb.rs` | `GDBManager`, `GDBSessionHandle`, `GDB` wrapper, OOB task, notification sinks, Drop impls |
| `mcp-server-gdb/src/mi/` | Low-level GDB/MI protocol (`commands.rs`, `output.rs`, nom-based parsing) |
| `mcp-server-gdb/src/ui/` | 9 ratatui views: asm, bt, hexdump, registers, stack, title, mapping, output, mod.rs |
| `mcp-server-gdb/src/models.rs` / `config.rs` / `error.rs` | Data models, configuration, error types |
| `gdb-mcp` (root) | Convenience wrapper script (defaults to TUI+SSE on 9090) |
| `MCP.md` | Detailed current-state + multi-phase migration plan. Read this first for historical context and current priorities. |

## Git & Repository Notes

- This workspace is often used as a focused environment for MCP server development (sometimes as a git worktree).
- Follow the global rules in `~/.claude/CLAUDE.md` (feature branch before implementation work, Conventional Commits, never force-add ignored files, etc.).
- Parent `.gitignore` excludes `target/` and worktree directories.
- Changes are typically committed to `main` in this repo after review.

## Quick Commands

```bash
# Build
cd mcp-server-gdb && cargo build --release

# Run modes (from repo root)
./gdb-mcp                 # TUI + SSE on 9090 (for watching)
./gdb-mcp --stdio         # Clean stdio MCP server (for agents)
./gdb-mcp --port 1234     # Custom SSE port

# Check (always after edits)
cd mcp-server-gdb && cargo check
```

For the full current plan, open issues, and testing checklist, **read MCP.md first**.

---

This document was synthesized from cross-session memory of GDB MCP development work (2026-05-15 synthesis) and the active migration plan in MCP.md. Update it as the architecture and status evolve.