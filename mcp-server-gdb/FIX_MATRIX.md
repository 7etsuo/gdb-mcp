# GDB MCP Server — Fix Matrix & Refactoring Plan

**Date**: 2026-05-14  
**Status**: Phase 0 in progress

This document is the single source of truth for all fixes identified during the multi-agent review of the `rmcp` migration.

All entries have been double-checked against the live source code and the actual `rmcp-0.1.5` / `ratatui-0.29` crate sources.

---

## Prioritized Fix Matrix

| ID   | Issue                                      | Priority | Phase | Fix Description                                                                 | Key Files                  | Dependencies | Verification                              | Status      | Notes |
|------|--------------------------------------------|----------|-------|-----------------------------------------------------------------------------------|----------------------------|--------------|-------------------------------------------|-------------|-------|
| P0-1 | `list_tools` lies — many advertised tools not implemented in `call_tool` | Critical | 0 | Implement the missing tool arms (`set_breakpoint`, `get_breakpoints`, `delete_breakpoint`, `get_stack_frames`, `get_local_variables`, `get_registers`, `get_register_names`, `read_memory`, etc.) | `tools.rs` | None | MCP client can successfully call all advertised tools | **Completed** (2026-05-14) | All 17 tools now implemented and wired |
| P0-2 | GDB processes + tasks leak on client disconnect | Critical | 0 | Add `Drop` impls for `GDBSessionHandle` and `GDB` (kill process, abort OOB task, clean sinks). Call from both global and TUI managers. | `gdb.rs`, `main.rs` | P0-4 | No zombie `gdb` processes after disconnect without `close_session` | Not started | Core reliability issue |
| P0-3 | TUI hexdump hotkeys (`H`/`T`) use the wrong `GDBManager` | High | 0 | Change the two calls from global `GDB_MANAGER.read_memory("", ...)` to `app.gdb` + `local_session_id` | `main.rs:540,557` | None | H/T keys work correctly when a local TUI session is loaded | **Completed** (2026-05-14) | Now correctly uses TUI's private manager |
| P0-4 | TUI local sessions are never closed on exit | High | 0 | On TUI quit (`'q'` or App drop), call `close_session` on `local_session_id` using the private manager | `main.rs` (run_app / App) | P0-2 | TUI local sessions are cleaned up when user quits | **Completed** (2026-05-14) | 'q' now closes local TUI session |
| P1-1 | No ownership model for sessions + notification tasks | Critical | 1 | Introduce `SessionHandle` type that owns `oob_handle`, forwarder `JoinHandle`, and `GDB`. Return it from `create_session`. | `gdb.rs`, `tools.rs` | P0-2 | All session lifecycle goes through one owned handle | **First increment complete** (forwarder_handle field + attach method + wiring in create_session tool + updated Drop) ; Next: Make `create_session` return `SessionHandle` | Architectural root cause - in progress |
| P1-2 | Unbounded notification channels + blocking `notify` | High | 1 | Replace `UnboundedSender` with bounded channel + backpressure policy (drop oldest or timeout) | `gdb.rs`, `tools.rs` | P1-1 | No unbounded growth under slow client | Not started | OOM / starvation risk |
| P1-3 | `sessions.lock().await` held across `.await` | High | 1 | Refactor command methods to never hold the `sessions` mutex across an await (per-session lock or command queue) | `gdb.rs` | None | No lock held across await in hot paths | Not started | Classic async anti-pattern |
| P1-4 | TUI draw loop starves / fights async commands | Medium | 1 | Improve TUI draw loop coordination (avoid `blocking_lock` on same mutexes used by command execution) | `main.rs` | P1-3 | Smooth input while MCP is driving sessions | Not started | UX impact when both modes used |
| P2-1 | 700-line `main.rs` god file + migration scars | High | 2 | Extract `TuiApp`, `server.rs`, clean all "Phase X removed" / "old TRANSPORT" comments | `main.rs` | P1-1 | New developer can understand the dual-mode design quickly | **Small cleanups done** (removed some Phase/migration comments) ; Note: full split is larger work | Maintainability disaster - in progress |
| P2-2 | Two parallel `GDBManager` universes (confusion + bugs) | High | 2 | Create `TuiGDBManager` newtype. Make accidental mixing between private and global impossible at compile time. | `main.rs`, `gdb.rs`, `tools.rs` | P2-1 | Clean separation enforced by types | Not started | Architectural smell |
| P3-1 | Stuck on ancient `rmcp` 0.1.5 (forces bad patterns) | Medium-High | 3 | Decision record: either heavily document the current hacks, or create a plan to upgrade to rmcp ≥ 0.15+ | `Cargo.toml`, docs | None | Clear decision documented | Not started | Long-term technical debt |
| P3-2 | TUI command input is too basic; many panes are decorative | Medium | 3 | Either implement proper input widget + history, **or** make the TUI a read-only observer of the global manager in `--enable-tui` mode | `main.rs`, `ui/` | P2-1 | TUI is either genuinely useful or clearly documented as observer-only | Not started | User experience gap |

---

## Execution Order (Recommended)

**Phase 0 (Unblock users immediately)**
1. P0-1 — Wire the missing tools
2. P0-3 — Fix the wrong manager calls in TUI
3. P0-4 — Close TUI sessions on quit
4. P0-2 — Add Drop / RAII cleanup

**Phase 1 (Stop leaks and concurrency problems)**
- P1-1 → P1-4

**Phase 2 (Make the codebase maintainable)**
- P2-1, P2-2

**Phase 3 (Strategic decisions)**
- P3-1, P3-2

---

**Current Status**: Phase 0 started. Working on **P0-1** (implement missing `call_tool` arms).

All fixes in this matrix have been verified against the actual source code as of 2026-05-14.