# GDB MCP Server Migration & Integration Plan (Gap-Free)

**Status**: Migration Largely Complete (Core Phases 0–4 Done, Phase 5 Polish In Progress)  
**Last Audit Date**: 2026-05-15

---

## Current State (as of 2026-05-15)

The project has progressed significantly beyond the May 2026 snapshot.

### What Has Been Achieved

- **rmcp 0.1.5 migration**: Complete. The server is fully on `rmcp` 0.1.5 with `rmcp-macros`.
- **Phase 3 cutover (`#[tool]` + rich schemas)**: All ~17–19 tools converted to proper `#[tool(description = "...")]` + `Parameters<T>` form with `#[schemars(required)]` and high-quality field documentation. `tool_box!(@derive)` generates `list_tools` and routing. The old manual `empty_schema` + giant `call_tool` match god function has been removed.
- **Async notifications**: The old global `TRANSPORT` static has been removed. Replaced with a proper per-session architecture (`notification_sinks` + owned `forwarder_handle` in `GDBSessionHandle` + `mark_session_stopped`/`mark_session_running`). Real async stop/breakpoint events flow to MCP clients.
- **TUI**: Fully functional again. `./gdb-mcp --enable-tui` launches the complete original ratatui interface (all 9 views, F1–F7, hexdump hotkeys, etc.) **and** an SSE server on 9090 simultaneously. The "two GDBManager worlds" design is strictly preserved.
- **TUI + SSE shutdown**: Significantly improved. The previous `pending()` hack was removed. Pressing `q` in the TUI now cleanly cancels the SSE server and restores the terminal. `shutdown_and_restore_tui` and `best_effort_restore_tui` helpers were extracted.
- **Code quality**: Warnings reduced from ~34 to **0**. Extensive dead-code removal and god-function extraction performed in both `main.rs` and `tools.rs`.
- **Testing**: Two real `#[tokio::test]` integration tests exist against a live `-g` binary:
  - Full async stop notification + status update flow.
  - Register tools (`get_register_names` + `get_registers`) after a stop (including the important `reg_list=None` "cleaned full list" behavior).
- **Concurrency hygiene**: `gdb.rs` uses short-lived locks + `Arc<Mutex<GDB>>` ownership. The dangerous global `sessions` lock is no longer held across `.await`.

### Remaining Limitations

- `main()` and `run_app()` are still the longest and most complex functions (improved, but not fully decomposed).
- Vector register parsing in `get_registers(None)` remains fragile on some targets (pre-existing limitation).
- Integration test coverage is still mostly at the `GDBManager` level rather than the full tool layer.
- Documentation (especially READMEs and this file) needs refreshing.

---

## Goals (Unchanged — Still Valid)

1. Full migration off `mcp-core` onto `rmcp` 0.1.5 (achieved).
2. **Preserve the TUI exactly** — the full original ratatui experience must remain intact (achieved).
3. Support both `stdio` (primary for agents) and SSE via `transport-sse-server` (achieved).
4. Restore real async stop/breakpoint notifications to MCP clients (achieved).
5. Maintain the original "two GDBManager worlds" separation (TUI private vs global for MCP tools) — strictly preserved.
6. Clean compilation and reliable operation in both modes (achieved).

---

## High-Level Architecture (Unchanged)

The target architecture described in the original document remains accurate:

- Two separate `GDBManager` instances (TUI private vs global `tools::GDB_MANAGER`).
- `GdbServer` (with `#[tool_router]` + `tool_box!`) as the single MCP entry point.
- Legacy SSE (`transport-sse-server`) for the TUI + remote clients; stdio for normal agent use.
- Per-session notification sinks + forwarders for async events (replacing the old global `TRANSPORT`).

---

## Migration Phases — Updated Status

### Phase 0: Immediate Compilation Hygiene
**Status**: **Complete**

Old `src/bin/gdb_client.rs` and other `mcp-core` blockers were removed. Baseline compilation was achieved early in the work.

### Phase 1: Replace the TRANSPORT Async Notification Mechanism
**Status**: **Complete**

The global `TRANSPORT` static was removed. Replaced with:
- Per-session `notification_sinks: Arc<Mutex<HashMap<...>>>`
- `register_notification` + `attach_notification_forwarder`
- Owned `forwarder_handle` inside `GDBSessionHandle`
- `mark_session_stopped` / `mark_session_running` helpers

Async `Stopped`/`Running` events now flow correctly to MCP clients.

### Phase 2: Finish tools.rs Parameter & Return Type Cleanup
**Status**: **Complete**

All tools were converted to the modern rmcp 0.1.5 form:
- Rich `Parameters<T>` structs with `#[schemars(required)]`
- Excellent field-level documentation
- `GetRegisterNamesParams` and `GetRegistersParams` added (with `Vec<u64>` for `reg_list`)
- `tool_box!` cutover completed

### Phase 3: Restore a Working TUI
**Status**: **Largely Complete**

- The full original ratatui TUI is runnable again.
- `./gdb-mcp --enable-tui` starts both the TUI and the SSE server on 9090.
- Major god-function extraction performed in `main.rs` (`handle_key`, `execute_command`, `shutdown_and_restore_tui`, `best_effort_restore_tui`, etc.).
- TUI + SSE shutdown coordination was cleaned up (removed the `pending()` hack).

Minor remaining work: further decomposition of `main()` / `run_app()`.

### Phase 4: Stdio Transport Path
**Status**: **Complete**

The pure `--stdio` path works cleanly with the new `GdbServer`.

### Phase 5: Polish, Documentation, and Final Transport Decision
**Status**: **In Progress**

Completed in this phase:
- Warnings driven to zero
- Two integration tests added
- Extensive dead-code hygiene
- AGENTS.md updated with accurate status

Remaining work in this phase:
- Update documentation (`MCP.md`, READMEs)
- Add more tool-layer integration tests
- Address vector register parsing fragility
- Decide long-term `rmcp` transport strategy (stay on 0.1.5 + legacy SSE or plan an upgrade)

---

## Current Priority (as of 2026-05-15)

**Primary Focus**: Phase 5 Polish + Documentation

### Recommended Next Items (in rough priority order)

1. **Update documentation**
   - Refresh this `MCP.md` file (current state, phases, priorities)
   - Update root `README.md` and `mcp-server-gdb/README.md`

2. **More integration tests**
   - Add tests that exercise the tool layer (`GdbServer`) rather than just `GDBManager` directly.
   - Consider adding a test that covers memory reading or breakpoint listing after a stop.

3. **Further `main.rs` / `run_app` hygiene**
   - Continue extracting responsibilities from the still-large `main()` and `run_app` functions.

4. **Address vector register parsing**
   - Improve robustness of `get_registers(None)` for targets that return complex vector register values, or document the limitation clearly.

5. **Long-term transport decision**
   - Decide whether to remain on `rmcp` 0.1.5 + legacy SSE indefinitely or schedule an upgrade to a newer version with proper Streamable HTTP support.

---

## Open Decisions (Updated)

- Do we ever want the AI to control the TUI directly? (Still **no** — the TUI remains a human observation surface.)
- Should the TUI's private `GDBManager` ever be merged with the global one? (Recommendation remains **no**.)
- When (if ever) do we upgrade beyond `rmcp` 0.1.5 for true Streamable HTTP support?

---

## Testing Checklist (Current)

- `cd mcp-server-gdb && cargo check` → **0 warnings, 0 errors** (passing)
- `./gdb-mcp --stdio` → Works with async notifications
- `./gdb-mcp --enable-tui` → Full ratatui + SSE server on 9090 (working)
- Two integration tests pass reliably

---

**This document has been refreshed to reflect the significant progress made since the original May 2026 version.** The core migration goals have been achieved. The project is now in a healthy, usable state with the remaining work focused on polish, testing, and documentation.