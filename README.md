# ruvi-mcp

A [Ruvi](https://github.com/Rue0612/ruvi) plugin that lets MCP agents, such as
Claude Code, work with the editor: see open buffers, the selection and
diagnostics, open files, and propose edits that you review before anything
changes.

It follows Ruvi's decision 0007: the plugin listens on a local socket, a small
relay (`ruvi-mcp connect`) joins an agent to it, and Ruvi asks you before a new
agent gets in.

```
agent ──stdio──▶ ruvi-mcp connect ──socket──▶ ruvi-mcp (plugin) ──JSON-RPC──▶ Ruvi
```

## Install

Add the plugin to Ruvi's `config.toml`:

```toml
[[plugin]]
name  = "ruvi-mcp"
url   = "https://github.com/Rue0612/ruvi-mcp"
allow = ["ui", "editor-read", "project-read", "review", "listen-local"]
```

Ruvi only fetches the source, so build it once (and again after each
update). It needs Rust 1.89 or newer:

```sh
cd ~/.local/share/ruvi/plugins/ruvi-mcp/source
cargo build --release --locked
```

## Connect an agent

1. In Ruvi, run `:Mcp`. The plugin starts listening and tells you the exact
   command for the next step.
2. Register the relay with your agent once. For Claude Code:

   ```sh
   claude mcp add ruvi -- ~/.local/share/ruvi/plugins/ruvi-mcp/source/target/release/ruvi-mcp connect
   ```

3. Start the agent inside your project. The first time it connects, Ruvi asks
   whether to let it in: **once**, **always** (remembered by the agent's name)
   or **no**.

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

- Agents never write to your files directly: every edit goes through Ruvi's
  review, where you accept or reject each change. There is no tool that runs
  commands.
- The socket lives in the plugin's data directory
  (`~/.local/share/ruvi/plugin-data/ruvi-mcp/sockets/`, mode `0700`), so only
  your user can reach it, and Ruvi still asks before each new agent.
- Agents you allowed with **always** are kept in
  `~/.local/share/ruvi/plugin-data/ruvi-mcp/approved-clients.json`. Delete a
  name from it (or the file) to be asked again.

## Platforms

Linux and macOS. Windows is not supported yet because the bridge uses Unix
sockets; WSL works.

A socket path can be at most 108 bytes on Linux and 104 on macOS. The default
data directory stays well under that, but a long `$XDG_DATA_HOME` can go over
it; `:Mcp` then says it cannot listen.

## Development

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
cargo deny --locked check
```

The tests in `tests/` run the real binary twice, once as the plugin driven by
a fake Ruvi and once as the relay driven by a fake agent.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT), at your option.
