# 0001: MCP server on `std` alone

**Date:** 2026-12-21, revised 2026-12-23

## Context

- `rmcp` and `tokio` pulled in 90 crates, most for HTTP and OAuth that a local
  socket never uses, and `rmcp` had 5 advisories in 2026.
- "Always allow" trusted the name an agent gives, which any program can copy.

## Decisions

1. **Serve MCP with `std` only:** Unix sockets, one thread per agent and one per
   tool call, and JSON lines with limits on size, connections, calls and write
   time. An open review does not hold up the agent's other requests.
2. **Ask at every connection.** Nothing is saved, and files from older versions
   are ignored.
3. **Small release binary:** `lto = "fat"`, `codegen-units = 1`,
   `opt-level = "z"`, `panic = "abort"` and no symbols.

## Rejected

- **Remembering the connecting program's path and hash:** agents connect through
  `ruvi-mcp connect`, so the program is the same for all of them. The kernel
  also hides it from a plugin in a sandbox.

## Consequences

- New MCP features (resources, prompts) are written by hand in `src/bridge/`.
- You answer one question each time an agent starts.
