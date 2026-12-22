# 0001: Pure-`std` JSON-RPC 2.0 MCP Server, `approved-clients.json` v2, and Release Profile

**Date:** 2026-12-21  
**Status:** Accepted (Rue)

## Context

`ruvi-mcp` implements Ruvi decision 0007: a local Unix-socket bridge exposing 7
static MCP tools (`open_file`, `get_open_buffers`, `read_buffer`,
`get_selection`, `get_diagnostics`, `propose_edit`, `show_message`).

Three problems surfaced during the Phase 2 security and binary-economy audit:

1. **Heavy dependency footprint & CVE surface (`P3(a)`):** Depending on `rmcp`
   and `tokio` pulled 90 external crates into `Cargo.lock` (~1.24 MiB `.gz`
   on `x86_64-linux`), dragged in HTTP/OAuth/schema/time/Unicode dependencies
   unused by our 7-tool local socket bridge, required a bare `#[allow]` for
   `rmcp`'s macro expansion, and exposed `ruvi-mcp` to `rmcp`'s rapid advisory
   churn (5 advisories in 2026).
2. **Name-only `"Always allow"` spoofing (`HTR-SEC-3(a)`):** Schema v1 of
   `approved-clients.json` stored only `clientInfo.name`, letting any same-UID
   process claim an approved client name and bypass `ui/confirm`.
3. **Suboptimal release binary economy (`P7`):** `[profile.release]` used
   `lto = "thin"`, default `opt-level = 3`, and `panic = "unwind"` despite
   `ruvi-mcp` being an I/O-bound bridge with zero production `Drop` impls.

## Decisions

### 1. Replace `rmcp` and `tokio` with a pure-`std` JSON-RPC 2.0 MCP server (`P3(a)`)

- Remove `rmcp` and `tokio` from `Cargo.toml`.
- Serve MCP directly over `std::os::unix::net::{UnixListener, UnixStream}`,
  `std::thread`, bounded `std::sync::mpsc::sync_channel`, and an `AtomicUsize`
  connection cap (`MAX_MCP_CONNECTIONS = 16`).
- Implement `initialize`, `notifications/initialized`, `ping`, `tools/list`
  (static JSON schemas in `src/bridge/schemas.rs`), and `tools/call` with
  bounded NDJSON line reads (`8 MiB`) and write timeouts (`30 s`).
- Promote `rustix = { version = "1.1", default-features = false, features = ["std", "net", "process"] }`
  under `[target.'cfg(unix)'.dependencies]` (already locked via `tempfile`) for
  safe Linux `SO_PEERCRED` (`uid` + `pid`) under `#![forbid(unsafe_code)]`. On
  non-Linux Unix (macOS), owner-only `0700`/`0600` socket permissions enforce
  same-user access without `unsafe`.

### 2. Upgrade `approved-clients.json` to schema v2 (`HTR-SEC-3(a)`) + metadata cache (`PERF-H09`)

- Store `{ "version": 2, "clients": [{ "client_name", "peer_exe_path", "peer_exe_sha256" }] }`.
- On Linux, resolve `/proc/<pid>/exe` from `SO_PEERCRED`, reject `(deleted)` or
  unreadable targets, verify `(dev, ino)` matches the opened file, and hash the
  executable using an in-house FIPS 180-4 SHA-256 (`src/sha256.rs`, zero extra
  crates, bounded to 256 MiB).
- If peer binary identity cannot be verified (deleted/unreadable binary,
  cross-PID-namespace sandbox, or non-Linux Unix such as macOS), omit
  `"Always allow"` from `ui/confirm` and fail safe to `"Allow once"`. Never
  fall back to name-only persistence.
- Invalidate legacy v1 name-only files cleanly on load without erroring; write
  schema v2 atomically (`0600`) on the next approval and cache parsed entries
  in memory keyed by `(mtime, len, ino)`.

### 3. Tune `[profile.release]` for binary size (`P7`)

- Configure `lto = "fat"`, `codegen-units = 1`, `strip = "symbols"`,
  `panic = "abort"`, and `opt-level = "z"`.
- Verified zero production `impl Drop` sites in `src/`; stale sockets are
  cleaned up on next bind.

## Consequences

- `Cargo.lock` shrinks from 90 external crates to 24 (18 runtime + 6 dev-only
  from `tempfile`), with 0 duplicate versions and 0 bare `#[allow]` attributes.
- Release binary size drops substantially across all 4 shipped targets.
- Existing v1 `"Always allow"` entries require one-time re-approval under v2
  on Linux; macOS prompts per connection until an `unsafe`-free stable peer
  binary verification primitive exists.
- Future MCP protocol features beyond the 7 tools (resources, prompts,
  subscriptions) would be added manually in `src/bridge/`.
