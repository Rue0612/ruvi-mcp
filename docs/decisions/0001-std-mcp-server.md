# 0001: Small MCP server on `std`

**Date:** 2026-12-21, revised 2026-12-23

## Context

- `rmcp` and `tokio` pulled in 90 crates, most for HTTP and OAuth that a local
  socket never uses, and `rmcp` had 5 advisories in 2026.
- "Always allow" trusted the name an agent gives, which any program can copy.

## Decisions

1. **Serve MCP with `std`:** Unix sockets, one thread per agent and one per
   tool call, and JSON lines with limits on size, connections, calls and write
   time. An open review does not hold up the agent's other requests.
2. **Ask at every connection.** Nothing is saved, and files from older versions
   are ignored.
3. **Check the user of each connection** with tokio's `peer_cred`, on top of the
   `0700` folder and `0600` socket. tokio keeps only its `net` and `rt` features
   and does nothing else.
4. **Small release binary:** `lto = "fat"`, `codegen-units = 1`,
   `opt-level = "z"`, `panic = "abort"` and no symbols.

## Rejected

- **Remembering the connecting program's path and hash:** agents connect through
  `ruvi-mcp connect`, so the program is the same for all of them. The kernel
  also hides it from a plugin in a sandbox.

- **`rustix` for the user check:** it fails in a sandbox, where the kernel hides
  the other process's id.
- **`nix` for the user check:** a new crate, with an open report on the function
  we need.
- **Folder and socket permissions alone:** one lock instead of two.

## Consequences

- New MCP features (resources, prompts) are written by hand in `src/bridge/`.
- tokio can go when `UnixStream::peer_cred` is stable in `std`.
- You answer one question each time an agent starts.
