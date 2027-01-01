# Ruvi MCP Agent Guidelines

Read `README.md` and `ruvi-plugin.toml` before changing an area. Code cites these rule numbers: never renumber them.

## Rules

1. **Permission first.** Explain and wait for approval before leaving the sandbox, using the network or installing anything. The only exceptions are fetching locked dependencies and pushing your own branch.
2. **No known CVEs.** Run `cargo deny check` after every dependency change.
3. **Dependencies are a last resort.** Get approval first. Only well-known, maintained crates, never from git.
4. **Review first.** Every proposed edit opens for user review in Ruvi; never write files without explicit acceptance.
5. **Safe and local.** No `unsafe`, no telemetry, and keep `panic = "abort"` safe (no production `impl Drop` sites requiring unwinding).
6. **Permissive licenses only,** as listed in `deny.toml`.
7. **Clean code,** KISS and YAGNI.
8. **No npm.** Use verified official binaries or `cargo install --locked`. Never call a system package manager.
9. **Small files and functions.** Up to 500 and 100 lines.
10. **Zero trust.** Treat every connecting agent as untrusted, and fail closed:
    - Verify the peer UID on every local Unix socket connection.
    - Ask Ruvi on every new connection; never persist or remember approved clients across sessions.
    - Never execute shell commands and restrict file operations to the open project.
11. **Clippy pedantic, zero warnings.** Never use a bare `allow`.
12. **Never merge, force-push or change repository settings** without explicit approval.

## Workflow

- Security comes first. For any other design decision that is hard to reverse, recommend an option and wait. When it is cheap to reverse, take your recommendation and say so. Ask one question at a time.
- Fix bugs by testing hypotheses, and add a regression test. No workarounds: fix the cause where it lives. If only a workaround is possible, say so and ask first.
- Say what a change does to a security rule, looser or stricter, before anybody merges it.
- Everything in the repository is in English.
- Sign every commit. Hand over a PR only when CI is green.

## Checks

- `./scripts/check.sh --fast`: formatting, 500-line file-size limit, and strict Clippy. `.githooks/pre-commit` runs the same; its header says how to install a copy. If you previously enabled `core.hooksPath`, clear it first with `git config --unset core.hooksPath`.
- `./scripts/check.sh`: full CI parity. In default `--strict` mode it requires Rust 1.89, `cargo-deny`, and on Linux `bwrap` (`bubblewrap`) with unprivileged user namespace access (probed via `bwrap --unshare-all --ro-bind / / true`; on Ubuntu 24.04+, enable with `sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns=0`). Pass `--allow-missing-tools` to warn and exit 0 when optional local prerequisites are unavailable.
- macOS CI (`.github/workflows/macos.yml`) enforces strict Clippy (`-D warnings`) on macOS before running tests. Locally on macOS, run `cargo clippy --all-targets --locked -- -D warnings`.

Individual CI gates:

- `cargo fmt --all --check`
- 500-line Rust file-size check on all tracked `.rs` files (`git ls-files '*.rs'`)
- `cargo clippy --all-targets --locked -- -D warnings`
- `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --locked --document-private-items`
- `cargo test --locked`
- `RUSTUP_TOOLCHAIN=1.89 cargo check --locked` (MSRV from `Cargo.toml`)
- `cargo deny --locked check licenses bans sources` and `cargo deny --locked check advisories`
- `cargo build --release --locked`, `./target/release/ruvi-mcp --version`, and `./target/release/ruvi-mcp --help`
