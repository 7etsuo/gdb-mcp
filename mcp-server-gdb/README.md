# MCP Server GDB

A high-quality GDB/MI protocol MCP server for AI coding agents, with a first-class ratatui TUI for human observation.

## Current Status (2026-05-15)

This server is **production-usable**.

- Full migration to `rmcp` 0.1.5 is complete.
- All tools expose rich, self-documenting JSON schemas via modern `#[tool]` + `Parameters<T>`.
- Real async stop/breakpoint notifications work reliably.
- The original ratatui TUI is fully functional and can run alongside the MCP server.
- Zero compiler warnings. Two integration tests are present.
- The "two GDBManager worlds" design is preserved (TUI has its private manager; agents use the global one exposed via MCP).

---

## Features

- Proper GDB/MI protocol implementation (not CLI scraping)
- Rich tool schemas for agents (far beyond empty objects)
- Real-time async `stopped` / breakpoint notifications
- Multi-session debugging
- Full original ratatui TUI (registers, stack, assembly, hexdump, memory, breakpoints, etc.)
- Clean separation between human-driven TUI sessions and agent-driven MCP sessions
- Clean Rust codebase with zero warnings

## Why This Exists

- Reference implementation for ptrace-based debugger work (`cdebug`)
- Reliable remote GDB control for AI agents using the real Machine Interface
- Visual TUI so developers can watch exactly what the AI is doing during debugging

## Running

From the project root (recommended):

```bash
./gdb-mcp                 # TUI + SSE on 9090 (best for observation)
./gdb-mcp --stdio         # Clean stdio MCP server (normal agent use)
./gdb-mcp --port 1234     # Custom SSE port
```

Directly (inside `mcp-server-gdb/`):

```bash
cargo run -- --stdio
cargo run -- --enable-tui
```

## Usage with MCP Clients

**Recommended (stdio mode):**

```json
{
  "mcpServers": {
    "gdb": {
      "command": "./gdb-mcp",
      "args": ["--stdio"]
    }
  }
}
```

**TUI + Observation Mode:**

Run `./gdb-mcp` (no arguments). This starts both the full ratatui TUI **and** an SSE server on port 9090. You can connect other clients to `http://127.0.0.1:9090/sse` while using the TUI locally.

## Supported MCP Tools

All tools now have rich, documented input schemas.

### Session Management
- `create_session`
- `get_session`
- `get_all_sessions`
- `close_session`

### Debug Control
- `start_debugging`
- `stop_debugging`
- `continue_execution`
- `step_execution`
- `next_execution`

### Breakpoint Management
- `get_breakpoints`
- `set_breakpoint`
- `delete_breakpoint`

### Debug Information
- `get_stack_frames`
- `get_local_variables`
- `get_registers`
- `get_register_names`
- `read_memory`

## Architecture Notes

- The TUI (`--enable-tui`) and the MCP server can (and should) run at the same time.
- The TUI uses its own private `GDBManager`.
- Agents use the global `GDB_MANAGER` exposed through the MCP tools.
- Pressing `q` in the TUI cleanly shuts down both the interface and the SSE server.

## Building

```bash
cargo build --release
cargo test
cargo check          # Must stay at 0 warnings
```

## Upstream

This is a heavily evolved fork of https://github.com/pansila/mcp_server_gdb (MIT).

See `MCP.md` in the project root for the detailed migration history and current priorities.

## License

MIT