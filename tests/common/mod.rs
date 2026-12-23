//! Test harness: runs the real `ruvi-mcp` binary as Ruvi would (plugin mode,
//! `Content-Length` framing on stdio) and as an agent would (`connect`,
//! newline-delimited MCP on stdio).

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// How long a test waits for any one message before failing.
pub const TIMEOUT: Duration = Duration::from_secs(10);
/// How often the tests look for the socket file.
const POLL: Duration = Duration::from_millis(20);
/// MCP protocol version the fake agent asks for.
pub const MCP_VERSION: &str = "2025-06-18";

const BIN: &str = env!("CARGO_BIN_EXE_ruvi-mcp");

/// The plugin, seen from Ruvi's side.
pub struct FakeRuvi {
    child: Child,
    stdin: ChildStdin,
    messages: Receiver<Value>,
}

impl FakeRuvi {
    pub fn start() -> Self {
        Self::spawn(&mut Command::new(BIN))
    }

    /// Starts the plugin in namespaces of its own, as Ruvi does with bwrap.
    /// `None` where bwrap cannot run, which is an error in CI.
    #[cfg(target_os = "linux")]
    pub fn start_sandboxed(data_dir: &Path) -> Option<Self> {
        let sandbox = |program: &str| {
            let mut command = Command::new("bwrap");
            command
                .args(["--unshare-all", "--die-with-parent", "--new-session"])
                .args(["--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc"])
                .arg("--bind")
                .args([data_dir, data_dir])
                .arg(program);
            command
        };
        let works = sandbox("true")
            .status()
            .is_ok_and(|status| status.success());
        if !works {
            assert!(
                std::env::var_os("GITHUB_ACTIONS").is_none(),
                "bwrap must work in CI"
            );
            eprintln!("skipped: bwrap cannot run here");
            return None;
        }
        Some(Self::spawn(&mut sandbox(BIN)))
    }

    fn spawn(command: &mut Command) -> Self {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("start ruvi-mcp");
        let stdin = child.stdin.take().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let (tx, messages) = mpsc::channel();
        thread::spawn(move || {
            while let Some(message) = read_frame(&mut stdout) {
                if tx.send(message).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            stdin,
            messages,
        }
    }

    pub fn send(&mut self, message: &Value) {
        let body = serde_json::to_vec(message).unwrap();
        write!(self.stdin, "Content-Length: {}\r\n\r\n", body.len()).unwrap();
        self.stdin.write_all(&body).unwrap();
        self.stdin.flush().unwrap();
    }

    pub fn recv(&self) -> Value {
        self.messages
            .recv_timeout(TIMEOUT)
            .expect("a message from the plugin")
    }

    /// The next request with `method`, skipping notifications such as `log`.
    pub fn expect_request(&self, method: &str) -> Value {
        loop {
            let message = self.recv();
            if message.get("id").is_some() {
                assert_eq!(message["method"], method, "unexpected request {message}");
                return message;
            }
        }
    }

    pub fn answer(&mut self, request: &Value, result: &Value) {
        self.send(&json!({ "jsonrpc": "2.0", "id": request["id"], "result": result }));
    }

    /// Runs `initialize` and `initialized` with every grant the plugin needs.
    pub fn initialize(&mut self, data_dir: &Path, root: &Path) {
        let grants = [
            "ui",
            "editor-read",
            "project-read",
            "review",
            "listen-local",
        ];
        self.send(
            &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": 1, "ruviVersion": "0.1.0", "name": "ruvi-mcp",
            "granted": grants, "dataDir": data_dir, "root": root } }),
        );
        let answer = self.recv();
        assert_eq!(answer["result"]["protocolVersion"], 1, "{answer}");
        self.send(&json!({ "jsonrpc": "2.0", "method": "initialized" }));
    }

    /// Sends `shutdown` and `exit` and waits for the process to end.
    pub fn stop(mut self) {
        self.send(&json!({ "jsonrpc": "2.0", "id": 99, "method": "shutdown" }));
        let answer = self.recv();
        assert_eq!(answer["id"], 99);
        self.send(&json!({ "jsonrpc": "2.0", "method": "exit" }));
        let status = self.child.wait().unwrap();
        assert!(status.success(), "{status}");
    }
}

fn read_frame(reader: &mut impl BufRead) -> Option<Value> {
    let mut length = 0;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some(value) = line.strip_prefix("Content-Length: ") {
            length = value.parse().ok()?;
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body).ok()
}

/// An agent connected through `ruvi-mcp connect`.
pub struct Agent {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<Value>,
    next_id: u64,
}

impl Agent {
    /// Starts the relay in `cwd`, finding the socket under `xdg_data_home`.
    pub fn connect(cwd: &Path, xdg_data_home: &Path) -> Self {
        let mut child = Command::new(BIN)
            .arg("connect")
            .current_dir(cwd)
            .env("XDG_DATA_HOME", xdg_data_home)
            .env_remove("RUVI_MCP_SOCKET")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("start ruvi-mcp connect");
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let (tx, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in stdout.lines().map_while(Result::ok) {
                if let Ok(value) = serde_json::from_str(&line)
                    && tx.send(value).is_err()
                {
                    break;
                }
            }
        });
        Self {
            child,
            stdin,
            lines,
            next_id: 1,
        }
    }

    pub fn send(&mut self, message: &Value) {
        writeln!(self.stdin, "{message}").unwrap();
        self.stdin.flush().unwrap();
    }

    /// Sends a request; returns its id.
    pub fn request(&mut self, method: &str, params: &Value) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        id
    }

    /// The answer to request `id`, skipping anything else.
    pub fn response(&self, id: u64) -> Value {
        loop {
            let message = self
                .lines
                .recv_timeout(TIMEOUT)
                .expect("an answer from the bridge");
            if message["id"] == id {
                return message;
            }
        }
    }

    pub fn initialize_request(&mut self) -> u64 {
        self.request(
            "initialize",
            &json!({ "protocolVersion": MCP_VERSION, "capabilities": {},
                     "clientInfo": { "name": "test-agent", "version": "1.0" } }),
        )
    }

    pub fn initialized(&mut self) {
        self.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
    }

    pub fn call(&mut self, tool: &str, arguments: &Value) -> u64 {
        self.request(
            "tools/call",
            &json!({ "name": tool, "arguments": arguments }),
        )
    }

    /// Closes the agent's stdin and waits for the relay to end.
    pub fn close(mut self) {
        drop(self.stdin);
        let deadline = Instant::now() + TIMEOUT;
        while Instant::now() < deadline {
            if self.child.try_wait().unwrap().is_some() {
                return;
            }
            thread::sleep(POLL);
        }
        let _ = self.child.kill();
        panic!("relay did not end after its stdin closed");
    }
}

/// The text of a tool result, parsed as JSON when it is JSON.
pub fn tool_output(response: &Value) -> Value {
    let text = response["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("{response}"));
    serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_owned()))
}

/// Waits until the bridge has created a socket in `dir`.
pub fn wait_for_socket(dir: &Path) -> PathBuf {
    let deadline = Instant::now() + TIMEOUT;
    while Instant::now() < deadline {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().is_some_and(|e| e == "sock")
                    && path.with_extension("json").exists()
                {
                    return path;
                }
            }
        }
        thread::sleep(POLL);
    }
    panic!("no socket in {}", dir.display());
}
