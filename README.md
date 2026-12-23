# ruvi-mcp

[![CI](https://img.shields.io/github/actions/workflow/status/Rue0612/ruvi-mcp/ci.yml?branch=main&style=flat-square&label=CI)](https://github.com/Rue0612/ruvi-mcp/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/Rue0612/ruvi-mcp?style=flat-square&label=Release)](https://github.com/Rue0612/ruvi-mcp/releases)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue?style=flat-square)](./Cargo.toml)
[![GitHub Sponsors](https://img.shields.io/github/sponsors/Rue0612?style=flat-square&logo=githubsponsors&logoColor=white&color=ea4aaa&label=Sponsor)](https://github.com/sponsors/Rue0612)

Lets any **MCP agent**, like Claude Code, work with [Ruvi](https://github.com/Rue0612/ruvi): it sees what you see, and proposes edits that you review before anything changes.

> **Early stage:** expect rough edges and breaking changes.

![Demo GIF: :Mcp starts the bridge, Ruvi asks before an agent connects, the agent's edit opens in Ruvi's review view and is applied only after it is accepted](./docs/demo.gif)

## Why ruvi-mcp?

- **You have the last word.** Every edit opens as a review in Ruvi, change by change. Nothing is written until you accept.
- **It sees what you see.** Open files with unsaved changes, your selection, and the errors from your language servers.
- **Nobody connects without asking.** Ruvi asks every time an agent connects.
- **It can't run commands,** and it only opens and edits files inside your project.
- **Sandboxed on Linux,** like every Ruvi plugin.

## Install

Add this to `~/.config/ruvi/config.toml`, then run `ruvi --sync`:

```toml
[plugin.ruvi-mcp]
url     = "https://github.com/Rue0612/ruvi-mcp"
version = "0.1"
allow   = ["ui", "editor-read", "project-read", "review", "listen-local"]
```

On macOS, and on Linux with neither Landlock nor bubblewrap, Ruvi has no sandbox for plugins. It then starts only with `allow_unsandboxed = true` in its table (`:help allow_unsandboxed`).

Releases have binaries for Linux and macOS, x86_64 and aarch64. On Windows, use WSL.

## Connect an agent

1. Run `:Mcp` in Ruvi. It shows the exact command for the next step.
2. Add it to your agent, once. For Claude Code:

   ```sh
   claude mcp add ruvi -- ~/.local/share/ruvi/plugins/ruvi-mcp/source/target/release/ruvi-mcp connect
   ```

3. Start the agent inside your project. Ruvi asks: allow this time, or deny.

The agent connects to the Ruvi that has its directory open. To choose another, use `--socket <path>` or `RUVI_MCP_SOCKET`.

## Tools

| Tool | What it does |
|---|---|
| `get_open_buffers` | Open files, the active one, the cursor and the mode |
| `read_buffer` | Text of an open file, all or some lines |
| `get_selection` | Your selection |
| `get_diagnostics` | Errors and warnings, for one file or all |
| `open_file` | Open a file, at a line if you want |
| `propose_edit` | Propose edits, and wait for your answer: `accepted`, `partial` or `rejected` |
| `show_message` | Show a message in Ruvi |

Lines and columns start at 0, and columns count characters.

## Security

- The socket is private to your user, in `~/.local/share/ruvi/plugin-data/ruvi-mcp/sockets/`, and the plugin checks the user of each connection.
- No agent is remembered, because another program could give the same name. Approvals saved by 0.1.0 in `approved-clients.json` no longer count, and you can delete the file.
- If `:Mcp` can't listen, your `$XDG_DATA_HOME` may be too long: a socket path fits 108 bytes on Linux and 104 on macOS.

## Development

```sh
cargo test --locked
cargo clippy --all-targets --locked -- -D warnings
cargo deny --locked check
```

- **Try a change in Ruvi:** use `rev = "<full hash>"` instead of `version`, then run `cargo build --release --locked` in `~/.local/share/ruvi/plugins/ruvi-mcp/source`.
- **Release:** bump `version` in `Cargo.toml` and `ruvi-plugin.toml`, merge, then push a signed tag like `v0.2.0`.

## Sponsor

Sponsorships pay for the AI and API costs of building Ruvi and its plugins.

[![Sponsor @Rue0612 on GitHub Sponsors](https://img.shields.io/badge/Sponsor-%40Rue0612-ea4aaa?style=for-the-badge&logo=githubsponsors&logoColor=white)](https://github.com/sponsors/Rue0612)

## License

[Apache-2.0](./LICENSE-APACHE) or [MIT](./LICENSE-MIT), at your option.
