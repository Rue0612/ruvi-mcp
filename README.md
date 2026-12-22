# ruvi-mcp

[![CI](https://img.shields.io/github/actions/workflow/status/Rue0612/ruvi-mcp/ci.yml?branch=main&style=flat-square&label=CI)](https://github.com/Rue0612/ruvi-mcp/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/Rue0612/ruvi-mcp?style=flat-square&label=Release)](https://github.com/Rue0612/ruvi-mcp/releases)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue?style=flat-square)](./Cargo.toml)
[![GitHub Sponsors](https://img.shields.io/github/sponsors/Rue0612?style=flat-square&logo=githubsponsors&logoColor=white&color=ea4aaa&label=Sponsor)](https://github.com/sponsors/Rue0612)

A [Ruvi](https://github.com/Rue0612/ruvi) plugin that lets **MCP agents**, such as Claude Code, work with the editor: see open buffers, the selection and diagnostics, open files, and **propose edits that you review** before anything changes.

> **Early stage:** like Ruvi itself, ruvi-mcp is under active development — expect rough edges and breaking changes.

![Demo GIF: :Mcp starts the bridge, Ruvi asks before an agent connects, the agent's edit opens in Ruvi's review view and is applied only after it is accepted](./docs/demo.gif)

*Recorded from a real run of Ruvi and this plugin; the agent is a small scripted MCP client (`demo-agent`) talking to the relay over stdio, exactly as Claude Code would.*

## Why ruvi-mcp?

- **You stay in charge:** agents never write to your files. Every edit opens in Ruvi's review view, hunk by hunk, and nothing changes until you accept.
- **Ruvi asks first:** a new agent gets in only after you allow it, once or always (bound to its verified executable on Linux).
- **Sandboxed like every Ruvi plugin:** it runs out of process under Ruvi's Bubblewrap + Landlock sandbox, with only the capabilities you grant in `allow`.
- **Lean pure-`std` binary:** implements the 7-tool JSON-RPC 2.0 MCP server directly on `std` threads and Unix sockets without `rmcp` or `tokio`, and ships a small prebuilt executable verified by SHA-256 against `packages.lock` ([decision 0014](https://github.com/Rue0612/ruvi/blob/main/docs/decisions/0014-plugins-ship-prebuilt-executables.md)).

It follows Ruvi's [decision 0007](https://github.com/Rue0612/ruvi/blob/main/docs/decisions/0007-ai-bridge-mcp-plugin.md): the plugin listens on a local socket, a small relay (`ruvi-mcp connect`) joins an agent to it, and Ruvi asks you before a new agent gets in.

```
agent ──stdio──▶ ruvi-mcp connect ──socket──▶ ruvi-mcp (plugin) ──JSON-RPC──▶ Ruvi
```

## Install

Add the plugin to Ruvi's `config.toml`:

```toml
[plugin.ruvi-mcp]
url     = "https://github.com/Rue0612/ruvi-mcp"
version = "0.1"
allow   = ["ui", "editor-read", "project-read", "review", "listen-local"]
```

Then run `ruvi --sync` (or install it from `:Packages`). Ruvi downloads the
prebuilt executable for your platform from the release, checks its SHA-256
and records it in `packages.lock`; you do not need Rust. `:Packages` updates
it the same way.

## Connect an agent

1. In Ruvi, run `:Mcp`. The plugin starts listening and tells you the exact
   command for the next step.
2. Register the relay with your agent once. For Claude Code:

   ```sh
   claude mcp add ruvi -- ~/.local/share/ruvi/plugins/ruvi-mcp/source/target/release/ruvi-mcp connect
   ```

3. Start the agent inside your project. The first time it connects, Ruvi asks
   whether to let it in: **Allow this time**, **Always allow** (when the peer
   executable identity can be verified on Linux), or **Deny**.

The relay finds the right Ruvi by the directory the agent runs in: it picks
the instance whose project contains that directory, the deepest one first,
then the newest. To choose a socket yourself, pass `--socket <path>` or set
`RUVI_MCP_SOCKET`.

## Tools

| Tool               | What it does                                                    |
| ------------------ | --------------------------------------------------------------- |
| `get_open_buffers` | The active buffer, cursor, mode and every open buffer           |
| `read_buffer`      | Text of the active buffer or an open file, optionally some lines |
| `get_selection`    | The Visual selection and its text, or nothing                   |
| `get_diagnostics`  | Diagnostics for one file or all buffers                         |
| `open_file`        | Opens a file in Ruvi, optionally at a line and column           |
| `propose_edit`     | Proposes edits; you accept or reject them in Ruvi's review view |
| `show_message`     | Shows a message in Ruvi                                         |

Lines and columns are 0-based and columns count characters, as in Ruvi's
plugin API. `propose_edit` waits for your decision and returns it
(`accepted`, `partial` or `rejected`).

## Security

- **Review-only edits:** agents never write to your files directly. Every edit
  goes through Ruvi's review view, where you accept or reject each hunk. There
  is no tool that runs commands.
- **Path confinement:** all file paths passed to `open_file`, `read_buffer`,
  `get_diagnostics`, and `propose_edit` are resolved component-by-component
  (including dangling symlinks), confined to the active project root, and
  explicitly denied access to the plugin's own `data_dir` (`approved-clients.json`
  and `sockets/`).
- **Local socket hardening:** sockets live in
  `~/.local/share/ruvi/plugin-data/ruvi-mcp/sockets/` (real directory, mode
  `0700`), each socket and metadata file is mode `0600` (written atomically),
  concurrent client sessions are capped at `16`, and Linux verifies same-UID
  credentials via `SO_PEERCRED` (`rustix`, `#![forbid(unsafe_code)]`).
- **Sanitized prompts and bounded framing:** `ui/confirm` strips control and
  bidirectional override characters and truncates untrusted client strings;
  both plugin `Content-Length` framing and NDJSON MCP frames enforce strict
  size limits.
- **Schema v2 approvals (`approved-clients.json`):** agents allowed with
  **Always allow** are persisted in
  `~/.local/share/ruvi/plugin-data/ruvi-mcp/approved-clients.json` (mode
  `0600`, atomic write, cached in memory by `(mtime, len, ino)`):

  ```json
  {
    "version": 2,
    "clients": [
      {
        "client_name": "claude-code",
        "peer_exe_path": "/path/to/executable",
        "peer_exe_sha256": "<64 lowercase hex chars>"
      }
    ]
  }
  ```

  - On Linux, `ruvi-mcp` resolves `/proc/<pid>/exe` from `SO_PEERCRED`, verifies
    the open inode matches the path (rejecting `(deleted)` or unreadable
    binaries), and computes its SHA-256 using an in-house FIPS 180-4 hasher.
  - Note that when an agent connects through `ruvi-mcp connect`, the direct
    Unix socket peer is the `ruvi-mcp` relay executable; direct socket clients
    are bound to their own executable.
  - When peer binary identity cannot be verified — including deleted/unreadable
    binaries, cross-PID-namespace sandboxes, and non-Linux platforms (macOS,
    which has no `/proc/<pid>/exe`) — **Always allow** is disabled and the
    bridge fails safe to **Allow this time** (never falling back to name-only
    persistence).
  - **Migration from v1:** older v1 name-only `approved-clients.json` files are
    cleanly invalidated on load without failing, so clients re-approve once
    with v2 binary binding; delete an entry or the file to be asked again.

## Architecture & Binary Economy

See [docs/decisions/0001-std-mcp-server-and-v2-approvals.md](./docs/decisions/0001-std-mcp-server-and-v2-approvals.md)
for the local architectural decisions:

- **Pure-`std` JSON-RPC 2.0 MCP server:** replaces `rmcp` and `tokio` with a
  synchronous `std::os::unix::net` + `std::thread` + bounded `mpsc::sync_channel`
  server implementing `initialize`, `notifications/initialized`, `ping`,
  `tools/list` (static JSON schemas for all 7 tools), and `tools/call`.
- **Minimal dependencies:** only `serde`, `serde_json`, and Unix-only `rustix`
  (`default-features = false, features = ["std", "net", "process"]`) at runtime
  (plus `tempfile` for tests).
- **Release profile:** `[profile.release]` enables `lto = "fat"`,
  `codegen-units = 1`, `strip = "symbols"`, `panic = "abort"`, and
  `opt-level = "z"`. Because `ruvi-mcp` has zero production `Drop`
  implementations (stale sockets are cleaned on bind), `panic = "abort"` is
  safe and avoids unwinding tables in the shipped plugin binary.

## Platforms

Releases ship executables for Linux (x86_64 and aarch64, static) and macOS
(Apple silicon and Intel). Windows is not supported yet because the bridge
uses Unix sockets; WSL works.

A socket path can be at most 108 bytes on Linux and 104 on macOS. The default
data directory stays well under that, but a long `$XDG_DATA_HOME` can go over
it; `:Mcp` then says it cannot listen.

## Development

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --locked --document-private-items
cargo test --locked
cargo deny --locked check
```

The tests in `tests/` run the real binary twice, once as the plugin driven by
a fake Ruvi and once as the relay driven by a fake agent.

To try a change in Ruvi, pin the plugin to a commit with `rev = "<full
hash>"` instead of `version`: Ruvi then installs the source only, and you
build it in place with `cargo build --release --locked` in
`~/.local/share/ruvi/plugins/ruvi-mcp/source` (`:help plugin-release`).

## Releasing

Bump `version` in both `Cargo.toml` and `ruvi-plugin.toml`, merge, then push a
signed tag such as `v0.2.0`. `.github/workflows/release.yml` runs the full CI,
builds the four executables listed in `[release.assets]`, checks that the
tag matches both versions and that every listed asset was built, and
publishes them with `SHA256SUMS` on the GitHub release.

## Transparency & Sponsorship

ruvi-mcp is built with the same rules as Ruvi: `unsafe` forbidden, files under
500 lines, `clippy::pedantic` and tests against the real binary. If it saves
you time, consider supporting development via
**[GitHub Sponsors](https://github.com/sponsors/Rue0612)**.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT), at your option.
