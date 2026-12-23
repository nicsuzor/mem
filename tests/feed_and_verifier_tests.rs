//! Integration tests for the MCP `feed` tool, HTTP `GET /events` SSE stream,
//! SQLite WAL event persistence, and `release_task` verifier gating.
//!
//! Exercises strictly public interfaces:
//! - `mem::mcp_server::PkbSearchServer::get_published_tools()`
//! - `pkb mcp --http --port 0` (`/mcp` JSON-RPC and `GET /events` SSE)
//! - Local `TcpListener` mock verifier configured via `MEM_VERIFIER_URL`

use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const IO_TIMEOUT: Duration = Duration::from_secs(10);
const SSE_TIMEOUT: Duration = Duration::from_secs(5);

#[cfg(target_os = "linux")]
trait KillOnParentDeath {
    fn kill_on_parent_death(&mut self) -> &mut Self;
}

#[cfg(target_os = "linux")]
impl KillOnParentDeath for Command {
    fn kill_on_parent_death(&mut self) -> &mut Self {
        use std::os::unix::process::CommandExt;
        unsafe {
            self.pre_exec(|| {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        self
    }
}

#[cfg(not(target_os = "linux"))]
trait KillOnParentDeath {
    fn kill_on_parent_death(&mut self) -> &mut Self;
}

#[cfg(not(target_os = "linux"))]
impl KillOnParentDeath for Command {
    fn kill_on_parent_death(&mut self) -> &mut Self {
        self
    }
}

fn pkb_binary() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_pkb"))
}

fn create_test_pkb() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let temp_dir = tempfile::tempdir().expect("create tempdir for test PKB");
    let pkb_root = temp_dir.path().to_path_buf();
    std::fs::create_dir_all(pkb_root.join("tasks")).expect("create tasks dir");
    std::fs::create_dir_all(pkb_root.join("epics")).expect("create epics dir");
    std::fs::create_dir_all(pkb_root.join("memories")).expect("create memories dir");

    let polecat_yaml = "\
projects:
  alpha:
    slug: alpha
  beta:
    slug: beta
";
    std::fs::write(pkb_root.join("polecat.yaml"), polecat_yaml).expect("write polecat.yaml");

    let db_path = pkb_root.join("test_vectors.bin");
    (temp_dir, pkb_root, db_path)
}

struct TestServer {
    child: Option<Child>,
    port: u16,
}

impl TestServer {
    fn start(pkb_root: &Path, db_path: &Path, extra_env: &[(&str, Option<&str>)]) -> Self {
        let mut cmd = Command::new(pkb_binary());
        cmd.env_remove("PKB_DB_PATH")
            .env_remove("PKB_MCP_URL")
            .env_remove("MEM_VERIFIER_URL")
            .env_remove("MEM_VERIFIER_FAIL_OPEN")
            .env_remove("MEM_VERIFIER_DETERMINISTIC_CLIENTS")
            .env("ACA_DATA", pkb_root.to_str().unwrap())
            .env("AOPS_DUMMY_EMBEDDER", "1")
            .env(
                "RAYON_NUM_THREADS",
                std::env::var("RAYON_NUM_THREADS").unwrap_or_else(|_| "2".into()),
            )
            .args([
                "--pkb-root",
                pkb_root.to_str().unwrap(),
                "--db-path",
                db_path.to_str().unwrap(),
                "mcp",
                "--http",
                "--port",
                "0",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_parent_death();

        for (key, val) in extra_env {
            match val {
                Some(v) => {
                    cmd.env(key, v);
                }
                None => {
                    cmd.env_remove(key);
                }
            }
        }

        let mut child = cmd.spawn().expect("spawn pkb mcp --http");
        let stderr = child.stderr.take().expect("take stderr");
        let (tx, rx) = std::sync::mpsc::channel();
        let stderr_lines = Arc::new(Mutex::new(Vec::new()));
        let stderr_lines_clone = stderr_lines.clone();

        std::thread::spawn(move || {
            let mut reader = BufReader::new(stderr);
            let mut line = String::new();
            let mut sent = false;
            while let Ok(bytes) = reader.read_line(&mut line) {
                if bytes == 0 {
                    break;
                }
                stderr_lines_clone.lock().unwrap().push(line.clone());
                if !sent {
                    if let Some(idx) = line.find("Starting MCP HTTP/SSE server on http://") {
                        let url = &line[idx + "Starting MCP HTTP/SSE server on http://".len()..];
                        if let Some(end) = url.find("/mcp") {
                            if let Some(port_str) = url[..end].split(':').next_back() {
                                if let Ok(port) = port_str.parse::<u16>() {
                                    let _ = tx.send(port);
                                    sent = true;
                                }
                            }
                        }
                    }
                }
                line.clear();
            }
        });

        let startup_timeout = std::env::var("MCP_TEST_STARTUP_TIMEOUT_SECS")
            .ok()
            .and_then(|s| s.parse().ok())
            .map(Duration::from_secs)
            .unwrap_or(Duration::from_secs(60));
        let port = rx.recv_timeout(startup_timeout).unwrap_or_else(|err| {
            let _ = child.kill();
            let _ = child.wait();
            let lines = stderr_lines.lock().unwrap().join("");
            panic!("failed to parse port from stderr ({err:?}). Server stderr:\n{lines}");
        });

        let srv = Self {
            child: Some(child),
            port,
        };
        srv.wait_ready();
        srv
    }

    fn wait_ready(&self) {
        let addr: SocketAddr = format!("127.0.0.1:{}", self.port).parse().unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            if TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok() {
                std::thread::sleep(Duration::from_millis(100));
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("HTTP server on port {} not ready within 30s", self.port);
    }

    fn stop(mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn connect_with_timeout(port: u16, read_timeout: Duration) -> TcpStream {
    let addr: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
    let stream = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT)
        .unwrap_or_else(|e| panic!("connect to 127.0.0.1:{port} failed: {e}"));
    stream.set_read_timeout(Some(read_timeout)).unwrap();
    stream.set_write_timeout(Some(IO_TIMEOUT)).unwrap();
    stream
}

fn http_post_mcp_with_headers(
    port: u16,
    body: &str,
    method: &str,
    tool_name: Option<&str>,
    extra_headers: &[(&str, &str)],
) -> (u16, String) {
    let mut stream = connect_with_timeout(port, IO_TIMEOUT);
    let mut req = format!(
        "POST /mcp HTTP/1.1\r\n\
         Host: 127.0.0.1:{port}\r\n\
         Content-Type: application/json\r\n\
         Accept: application/json, text/event-stream\r\n\
         MCP-Protocol-Version: 2026-07-28\r\n\
         Mcp-Method: {method}\r\n\
         Content-Length: {}\r\n",
        body.len()
    );
    if let Some(name) = tool_name {
        req.push_str(&format!("Mcp-Name: {name}\r\n"));
    }
    for (k, v) in extra_headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("Connection: close\r\n\r\n");
    req.push_str(body);

    stream
        .write_all(req.as_bytes())
        .expect("write HTTP request");
    stream.flush().expect("flush HTTP request");

    let mut raw = Vec::new();
    let deadline = Instant::now() + IO_TIMEOUT;
    loop {
        assert!(
            Instant::now() < deadline,
            "HTTP POST /mcp timed out reading response"
        );
        let mut buf = [0u8; 4096];
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => raw.extend_from_slice(&buf[..n]),
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                panic!("HTTP POST /mcp read timed out: {e}");
            }
            Err(e) => panic!("HTTP POST /mcp read error: {e}"),
        }
    }

    let text = String::from_utf8_lossy(&raw).to_string();
    let (head, resp_body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or_else(|| panic!("invalid HTTP status line in response:\n{text}"));
    (status, resp_body.to_string())
}

fn http_post_mcp(port: u16, body: &str, method: &str, tool_name: Option<&str>) -> (u16, String) {
    http_post_mcp_with_headers(port, body, method, tool_name, &[])
}

fn call_tool_with_transport(
    port: u16,
    id: u64,
    tool: &str,
    args: Value,
    extra_headers: &[(&str, &str)],
    meta: Value,
) -> (u16, Value) {
    let body = json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": {
            "name": tool,
            "arguments": args,
            "_meta": meta,
        }
    })
    .to_string();

    let (status, resp_body) =
        http_post_mcp_with_headers(port, &body, "tools/call", Some(tool), extra_headers);
    let parsed: Value = serde_json::from_str(&resp_body).unwrap_or_else(|e| {
        panic!("invalid JSON from tool '{tool}' (status {status}): {e}\nBody:\n{resp_body}")
    });
    (status, parsed)
}

fn extract_tool_ok(tool: &str, status: u16, resp: Value) -> Value {
    assert_eq!(
        status, 200,
        "tool '{tool}' expected HTTP 200, got {status}: {resp}"
    );
    assert!(
        resp.get("error").is_none(),
        "tool '{tool}' returned JSON-RPC error: {resp}"
    );
    let result = resp
        .get("result")
        .unwrap_or_else(|| panic!("tool '{tool}' missing 'result': {resp}"));
    assert_ne!(
        result.get("isError").and_then(|v| v.as_bool()),
        Some(true),
        "tool '{tool}' returned isError=true: {resp}"
    );
    if let Some(sc) = result.get("structuredContent") {
        return sc.clone();
    }
    let text = result["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("tool '{tool}' missing structuredContent and text: {resp}"));
    serde_json::from_str(text).unwrap_or_else(|_| json!({ "text": text }))
}

fn extract_tool_err_message(tool: &str, status: u16, resp: Value) -> String {
    if let Some(err) = resp.get("error") {
        return err["message"]
            .as_str()
            .map(String::from)
            .unwrap_or_else(|| err.to_string());
    }
    if let Some(result) = resp.get("result") {
        if result.get("isError").and_then(|v| v.as_bool()) == Some(true) {
            return result["content"][0]["text"]
                .as_str()
                .map(String::from)
                .unwrap_or_else(|| result.to_string());
        }
    }
    panic!("expected tool '{tool}' to fail, but got HTTP {status}: {resp}");
}

fn call_tool_raw(port: u16, id: u64, tool: &str, mut args: Value) -> (u16, Value) {
    if let Some(obj) = args.as_object_mut() {
        obj.entry("session_id".to_string())
            .or_insert_with(|| json!("test-feed-verifier-session"));
    }
    let body = json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": {
            "name": tool,
            "arguments": args,
            "_meta": {
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientCapabilities": {},
                "io.modelcontextprotocol/clientInfo": {
                    "name": "feed-verifier-test",
                    "version": "0.1"
                }
            }
        }
    })
    .to_string();

    let (status, resp_body) = http_post_mcp(port, &body, "tools/call", Some(tool));
    let parsed: Value = serde_json::from_str(&resp_body).unwrap_or_else(|e| {
        panic!("invalid JSON from tool '{tool}' (status {status}): {e}\nBody:\n{resp_body}")
    });
    (status, parsed)
}

fn call_tool_ok(port: u16, id: u64, tool: &str, args: Value) -> Value {
    let (status, resp) = call_tool_raw(port, id, tool, args);
    assert_eq!(
        status, 200,
        "tool '{tool}' expected HTTP 200, got {status}: {resp}"
    );
    assert!(
        resp.get("error").is_none(),
        "tool '{tool}' returned JSON-RPC error: {resp}"
    );
    let result = resp
        .get("result")
        .unwrap_or_else(|| panic!("tool '{tool}' missing 'result': {resp}"));
    assert_ne!(
        result.get("isError").and_then(|v| v.as_bool()),
        Some(true),
        "tool '{tool}' returned isError=true: {resp}"
    );

    if let Some(sc) = result.get("structuredContent") {
        return sc.clone();
    }
    let text = result["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("tool '{tool}' missing structuredContent and text: {resp}"));
    serde_json::from_str(text).unwrap_or_else(|_| json!({ "text": text }))
}

fn call_tool_err_message(port: u16, id: u64, tool: &str, args: Value) -> String {
    let (status, resp) = call_tool_raw(port, id, tool, args);
    if let Some(err) = resp.get("error") {
        return err["message"]
            .as_str()
            .map(String::from)
            .unwrap_or_else(|| err.to_string());
    }
    if let Some(result) = resp.get("result") {
        if result.get("isError").and_then(|v| v.as_bool()) == Some(true) {
            return result["content"][0]["text"]
                .as_str()
                .map(String::from)
                .unwrap_or_else(|| result.to_string());
        }
    }
    panic!("expected tool '{tool}' to fail, but got HTTP {status}: {resp}");
}

#[derive(Debug)]
struct SseFrame {
    id: Option<String>,
    event: Option<String>,
    data: Value,
}

struct SseClient {
    reader: BufReader<TcpStream>,
    chunked: bool,
    chunk_remaining: usize,
    eof: bool,
    line_buf: Vec<u8>,
}

enum SseLine {
    Line(String),
    Eof,
    TimedOut,
}

fn is_timeout_err(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
    )
}

impl SseClient {
    fn connect(port: u16, path_and_query: &str) -> Self {
        let mut stream = connect_with_timeout(port, SSE_TIMEOUT);
        let req = format!(
            "GET {path_and_query} HTTP/1.1\r\n\
             Host: 127.0.0.1:{port}\r\n\
             Accept: text/event-stream\r\n\
             Connection: keep-alive\r\n\r\n"
        );
        stream.write_all(req.as_bytes()).expect("write SSE request");
        stream.flush().expect("flush SSE request");

        let mut reader = BufReader::new(stream);
        let mut status_line = String::new();
        reader
            .read_line(&mut status_line)
            .expect("read SSE status line");
        assert!(
            status_line.starts_with("HTTP/1.") && status_line.contains(" 200 "),
            "expected HTTP 200 OK from GET {path_and_query}, got: {status_line:?}"
        );

        let mut headers = HashMap::new();
        loop {
            let mut line = String::new();
            let n = reader.read_line(&mut line).expect("read SSE header line");
            assert!(n > 0, "unexpected EOF while reading SSE headers");
            let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
            if trimmed.is_empty() {
                break;
            }
            if let Some((k, v)) = trimmed.split_once(':') {
                headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
            }
        }

        let content_type = headers
            .get("content-type")
            .map(String::as_str)
            .unwrap_or("");
        assert!(
            content_type
                .to_ascii_lowercase()
                .contains("text/event-stream"),
            "expected Content-Type text/event-stream, got {content_type:?} (headers: {headers:?})"
        );
        let chunked = headers
            .get("transfer-encoding")
            .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));

        Self {
            reader,
            chunked,
            chunk_remaining: 0,
            eof: false,
            line_buf: Vec::new(),
        }
    }

    fn set_timeout_until(&self, deadline: Instant) -> bool {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return false;
        }
        self.reader
            .get_ref()
            .set_read_timeout(Some(remaining))
            .expect("set SSE read timeout");
        true
    }

    fn read_exact_until(&mut self, buf: &mut [u8], deadline: Instant) -> Result<bool, SseLine> {
        let mut read = 0;
        while read < buf.len() {
            if !self.set_timeout_until(deadline) {
                return Err(SseLine::TimedOut);
            }
            match self.reader.read(&mut buf[read..]) {
                Ok(0) => {
                    self.eof = true;
                    return Err(SseLine::Eof);
                }
                Ok(n) => read += n,
                Err(e) if is_timeout_err(&e) => {
                    if Instant::now() >= deadline {
                        return Err(SseLine::TimedOut);
                    }
                }
                Err(e) => panic!("read HTTP chunk bytes: {e}"),
            }
        }
        Ok(true)
    }

    fn read_decoded_line(&mut self, deadline: Instant) -> SseLine {
        if self.eof {
            return SseLine::Eof;
        }
        loop {
            if let Some(pos) = self.line_buf.iter().position(|&b| b == b'\n') {
                let mut line_bytes: Vec<u8> = self.line_buf.drain(..=pos).collect();
                if line_bytes.ends_with(b"\n") {
                    line_bytes.pop();
                }
                if line_bytes.ends_with(b"\r") {
                    line_bytes.pop();
                }
                return SseLine::Line(String::from_utf8_lossy(&line_bytes).to_string());
            }

            if self.chunked {
                if self.chunk_remaining == 0 {
                    let mut size_line = String::new();
                    loop {
                        if !self.set_timeout_until(deadline) {
                            return SseLine::TimedOut;
                        }
                        match self.reader.read_line(&mut size_line) {
                            Ok(0) => {
                                self.eof = true;
                                return SseLine::Eof;
                            }
                            Ok(_) if size_line.ends_with('\n') => break,
                            Ok(_) => {
                                self.eof = true;
                                return SseLine::Eof;
                            }
                            Err(e) if is_timeout_err(&e) => {
                                if Instant::now() >= deadline {
                                    return SseLine::TimedOut;
                                }
                            }
                            Err(e) => panic!("read HTTP chunk size: {e}"),
                        }
                    }
                    let hex_part = size_line.trim().split(';').next().unwrap_or("").trim();
                    let size = usize::from_str_radix(hex_part, 16)
                        .unwrap_or_else(|e| panic!("invalid chunk size {size_line:?}: {e}"));
                    if size == 0 {
                        self.eof = true;
                        return SseLine::Eof;
                    }
                    self.chunk_remaining = size;
                }
                let to_read = self.chunk_remaining.min(4096);
                let mut buf = vec![0u8; to_read];
                if let Err(outcome) = self.read_exact_until(&mut buf, deadline) {
                    return outcome;
                }
                self.line_buf.extend_from_slice(&buf);
                self.chunk_remaining -= to_read;
                if self.chunk_remaining == 0 {
                    let mut crlf = [0u8; 2];
                    if let Err(outcome) = self.read_exact_until(&mut crlf, deadline) {
                        return outcome;
                    }
                }
            } else {
                if !self.set_timeout_until(deadline) {
                    return SseLine::TimedOut;
                }
                let mut buf = [0u8; 4096];
                match self.reader.read(&mut buf) {
                    Ok(0) => {
                        self.eof = true;
                        return SseLine::Eof;
                    }
                    Ok(n) => self.line_buf.extend_from_slice(&buf[..n]),
                    Err(e) if is_timeout_err(&e) => {
                        if Instant::now() >= deadline {
                            return SseLine::TimedOut;
                        }
                    }
                    Err(e) => panic!("read SSE stream: {e}"),
                }
            }
        }
    }

    fn next_frame(&mut self, timeout: Duration) -> SseFrame {
        let deadline = Instant::now() + timeout;
        let mut id = None;
        let mut event = None;
        let mut data_lines = Vec::new();

        while Instant::now() < deadline {
            let line = match self.read_decoded_line(deadline) {
                SseLine::Line(line) => line,
                SseLine::Eof => panic!("SSE stream ended before frame arrived"),
                SseLine::TimedOut => break,
            };
            if line.is_empty() {
                if id.is_some() || event.is_some() || !data_lines.is_empty() {
                    let data_raw = data_lines.join("\n");
                    let data: Value = serde_json::from_str(&data_raw).unwrap_or_else(|e| {
                        panic!("SSE frame data is not valid JSON: {e}\nRaw:\n{data_raw}")
                    });
                    return SseFrame { id, event, data };
                }
                continue;
            }
            if line.starts_with(':') {
                continue;
            }
            if let Some(rest) = line.strip_prefix("id:") {
                id = Some(rest.trim().to_string());
            } else if let Some(rest) = line.strip_prefix("event:") {
                event = Some(rest.trim().to_string());
            } else if let Some(rest) = line.strip_prefix("data:") {
                data_lines.push(rest.trim_start().to_string());
            }
        }

        panic!("timed out after {timeout:?} waiting for SSE frame");
    }
}

fn event_type_of(ev: &Value) -> &str {
    ev.get("event_type")
        .or_else(|| ev.get("type"))
        .or_else(|| ev.get("event"))
        .and_then(|v| v.as_str())
        .unwrap_or_else(|| panic!("event missing event_type/type: {ev}"))
}

fn event_matches_id(ev: &Value, id: &str) -> bool {
    ["task_id", "doc_id", "entity_id", "target_id", "id"]
        .iter()
        .any(|k| ev.get(*k).and_then(|v| v.as_str()) == Some(id))
        || ev
            .get("summary")
            .and_then(|v| v.as_str())
            .is_some_and(|s| s.contains(id))
}

fn collect_md_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name.starts_with('.') {
            continue;
        }
        if path.is_dir() {
            collect_md_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("md") {
            out.push(path);
        }
    }
}

fn read_task_frontmatter_on_disk(pkb_root: &Path, task_id: &str) -> Value {
    let mut files = Vec::new();
    collect_md_files(pkb_root, &mut files);
    for path in files {
        let raw = std::fs::read_to_string(&path).expect("read markdown file");
        let Some(rest) = raw.strip_prefix("---\n") else {
            continue;
        };
        let Some(end) = rest.find("\n---") else {
            continue;
        };
        let yaml_block = &rest[..end];
        let val: Value = serde_yaml::from_str(yaml_block)
            .unwrap_or_else(|e| panic!("invalid YAML frontmatter in {}: {e}", path.display()));
        if val.get("id").and_then(|v| v.as_str()) == Some(task_id) {
            return val;
        }
    }
    panic!(
        "task '{task_id}' markdown file not found under {}",
        pkb_root.display()
    );
}

fn read_task_raw_on_disk(pkb_root: &Path, task_id: &str) -> String {
    let mut files = Vec::new();
    collect_md_files(pkb_root, &mut files);
    for path in files {
        let raw = std::fs::read_to_string(&path).expect("read markdown file");
        let Some(rest) = raw.strip_prefix("---\n") else {
            continue;
        };
        let Some(end) = rest.find("\n---") else {
            continue;
        };
        let yaml_block = &rest[..end];
        let val: Value = serde_yaml::from_str(yaml_block)
            .unwrap_or_else(|e| panic!("invalid YAML frontmatter in {}: {e}", path.display()));
        if val.get("id").and_then(|v| v.as_str()) == Some(task_id) {
            return raw;
        }
    }
    panic!(
        "task '{task_id}' markdown file not found under {}",
        pkb_root.display()
    );
}

const VALID_ARGDOWN_HANDBACK: &str = "\
(1) [Work-Completed]: Implemented requested behavior and inspected outputs.\n\
-- Passing automated checks and verified artifacts demonstrate acceptance satisfaction --\n\
(2) [Task-Ready-For-Settlement]: Deliverable satisfies all acceptance criteria.\n";

struct MockVerifier {
    url: String,
    received: Arc<Mutex<Vec<Value>>>,
    count: Arc<AtomicUsize>,
    responses: Arc<Mutex<VecDeque<(u16, Value, Option<std::sync::mpsc::Receiver<()>>)>>>,
    stop: Arc<AtomicBool>,
    addr: SocketAddr,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl MockVerifier {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock verifier");
        listener.set_nonblocking(true).expect("set nonblocking");
        let addr = listener.local_addr().unwrap();
        let url = format!("http://127.0.0.1:{}/verify", addr.port());

        let received = Arc::new(Mutex::new(Vec::new()));
        let count = Arc::new(AtomicUsize::new(0));
        let responses: Arc<Mutex<VecDeque<(u16, Value, Option<std::sync::mpsc::Receiver<()>>)>>> =
            Arc::new(Mutex::new(VecDeque::new()));
        let stop = Arc::new(AtomicBool::new(false));

        let received_c = received.clone();
        let count_c = count.clone();
        let responses_c = responses.clone();
        let stop_c = stop.clone();

        let handle = std::thread::spawn(move || {
            while !stop_c.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        if stop_c.load(Ordering::Relaxed) {
                            break;
                        }
                        stream.set_nonblocking(false).ok();
                        stream.set_read_timeout(Some(IO_TIMEOUT)).ok();
                        stream.set_write_timeout(Some(IO_TIMEOUT)).ok();

                        let mut buf = Vec::new();
                        let mut tmp = [0u8; 4096];
                        let header_end;
                        loop {
                            let n = stream.read(&mut tmp).unwrap_or(0);
                            if n == 0 {
                                header_end = buf.windows(4).position(|w| w == b"\r\n\r\n");
                                break;
                            }
                            buf.extend_from_slice(&tmp[..n]);
                            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                header_end = Some(pos);
                                break;
                            }
                        }

                        if let Some(pos) = header_end {
                            let head_str = String::from_utf8_lossy(&buf[..pos]);
                            let content_len: usize = head_str
                                .lines()
                                .skip(1)
                                .find_map(|l| {
                                    let (k, v) = l.split_once(':')?;
                                    if k.trim().eq_ignore_ascii_case("content-length") {
                                        v.trim().parse().ok()
                                    } else {
                                        None
                                    }
                                })
                                .unwrap_or(0);

                            let body_start = pos + 4;
                            while buf.len() - body_start < content_len {
                                let n = stream.read(&mut tmp).unwrap_or(0);
                                if n == 0 {
                                    break;
                                }
                                buf.extend_from_slice(&tmp[..n]);
                            }
                            let body_bytes = &buf
                                [body_start..body_start + content_len.min(buf.len() - body_start)];
                            let body_json: Value = serde_json::from_slice(body_bytes)
                                .unwrap_or_else(|e| {
                                    panic!(
                                        "mock verifier received invalid JSON: {e}\nRaw:\n{}",
                                        String::from_utf8_lossy(body_bytes)
                                    )
                                });
                            received_c.lock().unwrap().push(body_json);
                            count_c.fetch_add(1, Ordering::SeqCst);

                            let (status, resp_json, gate_rx) =
                                responses_c.lock().unwrap().pop_front().unwrap_or_else(|| {
                                    (
                                        200,
                                        json!({
                                            "ref_id": "hearsay-00000000",
                                            "clean": true,
                                            "format_valid": true,
                                            "incomplete": false,
                                            "argdown": "[Default]: Clean.",
                                            "module_findings": []
                                        }),
                                        None,
                                    )
                                });
                            if let Some(rx) = gate_rx {
                                let wait_start = Instant::now();
                                while !stop_c.load(Ordering::Relaxed)
                                    && wait_start.elapsed() < IO_TIMEOUT
                                {
                                    match rx.recv_timeout(Duration::from_millis(25)) {
                                        Ok(())
                                        | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                                            break
                                        }
                                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                                    }
                                }
                            }
                            let resp_body = resp_json.to_string();
                            let reason_phrase = if status == 200 { "OK" } else { "Error" };
                            let http_resp = format!(
                                "HTTP/1.1 {status} {reason_phrase}\r\n\
                                 Content-Type: application/json\r\n\
                                 Content-Length: {}\r\n\
                                 Connection: close\r\n\r\n{}",
                                resp_body.len(),
                                resp_body
                            );
                            let _ = stream.write_all(http_resp.as_bytes());
                            let _ = stream.flush();
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            url,
            received,
            count,
            responses,
            stop,
            addr,
            handle: Some(handle),
        }
    }

    fn push_response(&self, status: u16, body: Value) {
        self.responses
            .lock()
            .unwrap()
            .push_back((status, body, None));
    }

    fn push_gated_response(&self, status: u16, body: Value) -> std::sync::mpsc::Sender<()> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.responses
            .lock()
            .unwrap()
            .push_back((status, body, Some(rx)));
        tx
    }

    fn wait_for_requests(&self, min_count: usize, timeout: Duration) {
        let start = Instant::now();
        while self.request_count() < min_count {
            assert!(
                start.elapsed() < timeout,
                "timed out after {timeout:?} waiting for mock verifier request count >= {min_count} (actual: {})",
                self.request_count()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn request_count(&self) -> usize {
        self.count.load(Ordering::SeqCst)
    }

    fn last_request(&self) -> Value {
        self.received
            .lock()
            .unwrap()
            .last()
            .cloned()
            .expect("no requests received by mock verifier")
    }
}

impl Drop for MockVerifier {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(100));
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn hearsay_clean(ref_id: &str) -> Value {
    json!({
        "exchange_id": "ex_test",
        "trace_id": "00000000000000000000000000000001",
        "ref_id": ref_id,
        "clean": true,
        "conclusion": "[Verified]: Complete.",
        "format_valid": true,
        "format_gate_us": 12,
        "incomplete": false,
        "modules_run": 3,
        "total_duration_ms": 42.5,
        "total_cost_usd": 0.0,
        "restated_argdown": "[Verified]: Complete.",
        "argdown": "[Verified]: Complete.",
        "module_findings": [
            { "module_id": "logic", "status": "COMPLETED", "objections_argdown": null, "error_detail": null },
            { "module_id": "hearsay", "status": "COMPLETED", "objections_argdown": null, "error_detail": null },
            { "module_id": "axioms", "status": "COMPLETED", "objections_argdown": null, "error_detail": null }
        ],
        "findings": [
            { "module_id": "logic", "status": "COMPLETED", "objections_argdown": null, "error_detail": null },
            { "module_id": "hearsay", "status": "COMPLETED", "objections_argdown": null, "error_detail": null },
            { "module_id": "axioms", "status": "COMPLETED", "objections_argdown": null, "error_detail": null }
        ],
        "latency_ms": 42.5
    })
}

fn hearsay_objected(ref_id: &str, module_id: &str, objection: &str) -> Value {
    let finding = json!({
        "module_id": module_id,
        "status": "COMPLETED",
        "objections_argdown": objection,
        "error_detail": null
    });
    let clean_mod = json!({
        "module_id": "hearsay",
        "status": "COMPLETED",
        "objections_argdown": null,
        "error_detail": null
    });
    let argdown = format!(
        "[Main]: Submitted claim.\n\n// {module_id} objections\n{objection}"
    );
    json!({
        "exchange_id": "ex_test",
        "trace_id": "00000000000000000000000000000002",
        "ref_id": ref_id,
        "clean": false,
        "conclusion": "[Main]: Submitted claim.",
        "format_valid": true,
        "incomplete": false,
        "modules_run": 2,
        "restated_argdown": "[Main]: Submitted claim.",
        "argdown": argdown,
        "module_findings": [finding.clone(), clean_mod.clone()],
        "findings": [finding, clean_mod],
        "latency_ms": 55.0
    })
}

fn hearsay_restate_gaps(ref_id: &str, gap: &str) -> Value {
    let restated = format!("[Main]: Submitted claim.\n\n// restate gaps\n{gap}");
    json!({
        "exchange_id": "ex_test",
        "trace_id": "00000000000000000000000000000003",
        "ref_id": ref_id,
        "clean": false,
        "conclusion": "[Main]: Submitted claim.",
        "format_valid": true,
        "incomplete": false,
        "modules_run": 1,
        "restated_argdown": restated,
        "argdown": restated,
        "module_findings": [
            { "module_id": "logic", "status": "COMPLETED", "objections_argdown": null, "error_detail": null }
        ],
        "latency_ms": 38.0
    })
}

fn hearsay_incomplete(detail: &str) -> Value {
    json!({
        "exchange_id": "ex_test",
        "trace_id": "00000000000000000000000000000004",
        "ref_id": null,
        "clean": false,
        "conclusion": "",
        "format_valid": true,
        "incomplete": true,
        "modules_run": 0,
        "restated_argdown": "",
        "argdown": format!("[Restate-Failed]: {detail}"),
        "module_findings": [],
        "findings": [],
        "latency_ms": 50000.0
    })
}

fn hearsay_input_rejected() -> Value {
    json!({
        "exchange_id": "ex_test",
        "trace_id": "00000000000000000000000000000005",
        "ref_id": null,
        "clean": false,
        "conclusion": "",
        "format_valid": false,
        "incomplete": true,
        "modules_run": 0,
        "restated_argdown": "",
        "argdown": "",
        "module_findings": [],
        "findings": [],
        "latency_ms": 0.1
    })
}

#[test]
fn test_feed_tool_schema_and_annotations() {
    let tools = mem::mcp_server::PkbSearchServer::get_published_tools();
    let feed = tools
        .iter()
        .find(|t| t.name.as_ref() == "feed")
        .expect("PkbSearchServer::get_published_tools() must publish 'feed'");

    let in_schema = serde_json::to_value(feed.input_schema.as_ref()).unwrap();
    assert_eq!(
        in_schema.get("additionalProperties"),
        Some(&json!(false)),
        "feed input_schema must set additionalProperties: false"
    );
    let props = in_schema["properties"]
        .as_object()
        .expect("feed input_schema must declare properties");
    for key in ["project", "since_seq", "limit", "post_comment"] {
        assert!(
            props.contains_key(key),
            "feed input_schema.properties missing '{key}'"
        );
    }
    let feed_desc = feed.description.as_deref().unwrap_or("");
    assert!(
        feed_desc.contains("latest_seq") && feed_desc.contains("since_seq"),
        "feed description must document omitted since_seq and latest_seq: {feed_desc}"
    );
    let since_seq_desc = props["since_seq"]["description"].as_str().unwrap_or("");
    assert!(
        since_seq_desc.contains("Omit") && since_seq_desc.contains("chronological"),
        "feed.since_seq description must document omitted default: {since_seq_desc}"
    );
    jsonschema::meta::validate(&in_schema)
        .unwrap_or_else(|e| panic!("feed input_schema invalid: {e}"));

    let ann = feed
        .annotations
        .as_ref()
        .expect("feed must set explicit ToolAnnotations");
    assert_eq!(ann.read_only_hint, Some(false));
    assert_eq!(ann.destructive_hint, Some(false));
    assert_eq!(ann.idempotent_hint, Some(false));
    assert_eq!(ann.open_world_hint, Some(false));

    let out_schema = serde_json::to_value(
        feed.output_schema
            .as_ref()
            .expect("feed must set output_schema")
            .as_ref(),
    )
    .unwrap();
    assert_eq!(
        out_schema.get("$schema").and_then(|v| v.as_str()),
        Some("https://json-schema.org/draft/2020-12/schema"),
        "feed output_schema must declare Draft 2020-12 $schema"
    );
    assert_eq!(
        out_schema["properties"]["latest_seq"]["type"],
        json!("integer"),
        "feed output_schema must declare integer latest_seq"
    );
    jsonschema::meta::validate(&out_schema)
        .unwrap_or_else(|e| panic!("feed output_schema failed meta::validate: {e}"));
    jsonschema::draft202012::new(&out_schema)
        .expect("feed output_schema must compile as Draft 2020-12");
}

#[test]
fn test_event_feed_mutations_sse_replay_broadcast_and_persistence() {
    let (_temp_dir, pkb_root, db_path) = create_test_pkb();
    let server = TestServer::start(&pkb_root, &db_path, &[]);
    let port = server.port;

    // 1. Immediate ready task in alpha
    let immediate = call_tool_ok(
        port,
        1,
        "create_task",
        json!({
            "title": "Alpha Immediate Task",
            "slug": "alpha-immediate",
            "project": "alpha",
            "status": "ready",
            "role": "builder",
            "body": "Immediate ready task."
        }),
    );
    let immediate_id = immediate["id"].as_str().unwrap().to_string();

    // 2. Parent task in alpha (ready -> claimed in_progress)
    let parent = call_tool_ok(
        port,
        2,
        "create_task",
        json!({
            "title": "Alpha Parent Task",
            "slug": "alpha-parent",
            "project": "alpha",
            "status": "ready",
            "role": "builder",
            "body": "## Acceptance\n- [x] Parent ready\n"
        }),
    );
    let parent_id = parent["id"].as_str().unwrap().to_string();

    call_tool_ok(
        port,
        3,
        "claim_task",
        json!({
            "id": parent_id,
            "assignee": "builder-1"
        }),
    );

    // 3. Blocked ready task in alpha depending on in_progress parent
    let blocked = call_tool_ok(
        port,
        4,
        "create_task",
        json!({
            "title": "Alpha Blocked Task",
            "slug": "alpha-blocked",
            "project": "alpha",
            "status": "ready",
            "role": "builder",
            "depends_on": [parent_id],
            "body": "Blocked until parent finishes."
        }),
    );
    let blocked_id = blocked["id"].as_str().unwrap().to_string();

    // 4. Inbox task in beta (must be isolated from alpha and must not emit task.ready)
    let beta_inbox = call_tool_ok(
        port,
        5,
        "create_task",
        json!({
            "title": "Beta Inbox Task",
            "slug": "beta-inbox",
            "project": "beta",
            "status": "inbox",
            "body": "Beta inbox work."
        }),
    );
    let beta_inbox_id = beta_inbox["id"].as_str().unwrap().to_string();

    // 5. Knowledge note create + upsert_section in alpha
    let note = call_tool_ok(
        port,
        6,
        "create",
        json!({
            "title": "Alpha Architecture Note",
            "type": "knowledge",
            "slug": "alpha-arch-note",
            "project": "alpha",
            "body": "# Alpha Architecture\n\nInitial content.\n"
        }),
    );
    let note_id = note["id"].as_str().unwrap().to_string();

    call_tool_ok(
        port,
        7,
        "upsert_section",
        json!({
            "id": note_id,
            "heading": "Decisions",
            "content": "Recorded architecture decision for alpha."
        }),
    );

    // 6. Comment posted via feed
    call_tool_ok(
        port,
        8,
        "feed",
        json!({
            "post_comment": "Looks solid",
            "project": "alpha"
        }),
    );

    // Verify blocked task has NOT emitted task.ready prior to parent release
    let pre_release_feed = call_tool_ok(
        port,
        9,
        "feed",
        json!({
            "project": "alpha",
            "since_seq": 0,
            "limit": 50
        }),
    );
    let pre_events = pre_release_feed["events"]
        .as_array()
        .expect("feed must return events array");
    assert!(
        !pre_events
            .iter()
            .any(|ev| event_type_of(ev) == "task.ready" && event_matches_id(ev, &blocked_id)),
        "blocked task '{blocked_id}' must not emit task.ready while parent '{parent_id}' is in_progress: {pre_events:?}"
    );

    // 7. Release parent task -> done, unblocking blocked task
    call_tool_ok(
        port,
        10,
        "release_task",
        json!({
            "id": parent_id,
            "status": "done",
            "summary": "Parent completed with PR",
            "pr_url": "https://example.com/pr/1",
            "branch": "feat/alpha-parent"
        }),
    );

    // 8. Query feed(project: "alpha", since_seq: 0, limit: 50)
    let feed_page = call_tool_ok(
        port,
        11,
        "feed",
        json!({
            "project": "alpha",
            "since_seq": 0,
            "limit": 50
        }),
    );
    let events = feed_page["events"]
        .as_array()
        .expect("feed must return events array");
    assert!(!events.is_empty(), "alpha feed must not be empty");

    let mut prev_seq = 0u64;
    for ev in events {
        let seq = ev["seq"]
            .as_u64()
            .unwrap_or_else(|| panic!("event missing integer seq: {ev}"));
        assert!(
            seq > prev_seq,
            "event seq must be strictly monotonic: {seq} <= {prev_seq}"
        );
        prev_seq = seq;

        assert_eq!(
            ev["project"].as_str(),
            Some("alpha"),
            "alpha feed leaked non-alpha event: {ev}"
        );
        assert!(
            !event_matches_id(ev, &beta_inbox_id),
            "alpha feed must not include beta task '{beta_inbox_id}': {ev}"
        );

        let summary = ev["summary"]
            .as_str()
            .unwrap_or_else(|| panic!("event missing string summary: {ev}"));
        assert!(
            !summary.trim().is_empty() && summary.len() <= 512,
            "event summary must be concise and non-empty: {summary:?}"
        );
    }

    for expected_kind in [
        "task.created",
        "task.ready",
        "task.claimed",
        "knowledge.updated",
        "comment.posted",
        "task.released",
    ] {
        assert!(
            events.iter().any(|ev| event_type_of(ev) == expected_kind),
            "missing expected event kind '{expected_kind}' in alpha feed: {events:?}"
        );
    }

    // task.ready checks: immediate + unblocked carry role and project, and blocked transitioned after release
    let ready_events: Vec<&Value> = events
        .iter()
        .filter(|ev| event_type_of(ev) == "task.ready")
        .collect();
    for ready_ev in &ready_events {
        assert_eq!(ready_ev["project"].as_str(), Some("alpha"));
        assert!(
            ready_ev["role"]
                .as_str()
                .is_some_and(|r| !r.trim().is_empty()),
            "task.ready event must carry role: {ready_ev}"
        );
    }
    assert!(
        ready_events
            .iter()
            .any(|ev| event_matches_id(ev, &immediate_id)),
        "immediate ready task must emit task.ready: {ready_events:?}"
    );
    let released_seq = events
        .iter()
        .find(|ev| event_type_of(ev) == "task.released" && event_matches_id(ev, &parent_id))
        .expect("task.released for parent")["seq"]
        .as_u64()
        .unwrap();
    let blocked_ready_evs: Vec<&&Value> = ready_events
        .iter()
        .filter(|ev| event_matches_id(ev, &blocked_id))
        .collect();
    assert_eq!(
        blocked_ready_evs.len(),
        1,
        "blocked task must emit task.ready exactly once upon unblock: {blocked_ready_evs:?}"
    );
    assert!(
        blocked_ready_evs[0]["seq"].as_u64().unwrap() > released_seq,
        "blocked task task.ready must follow parent task.released"
    );

    // task.released carries artifacts
    let released_ev = events
        .iter()
        .find(|ev| event_type_of(ev) == "task.released" && event_matches_id(ev, &parent_id))
        .unwrap();
    let artifacts = released_ev
        .get("artifacts")
        .filter(|a| !a.is_null())
        .unwrap_or_else(|| panic!("task.released must carry artifacts: {released_ev}"));
    let artifacts_json = serde_json::to_string(artifacts).unwrap();
    assert!(
        artifacts_json.contains("https://example.com/pr/1"),
        "task.released artifacts must include pr_url: {artifacts_json}"
    );

    // Comment check
    assert!(
        events.iter().any(|ev| {
            event_type_of(ev) == "comment.posted" && ev.to_string().contains("Looks solid")
        }),
        "comment.posted event missing 'Looks solid': {events:?}"
    );

    // Pagination check: since_seq + limit
    let head_seq = feed_page["latest_seq"]
        .as_u64()
        .expect("feed response must include integer latest_seq");
    assert!(
        head_seq >= prev_seq,
        "latest_seq {head_seq} must be >= last returned alpha seq {prev_seq}"
    );

    let first_seq = events[0]["seq"].as_u64().unwrap();
    let paged = call_tool_ok(
        port,
        12,
        "feed",
        json!({
            "project": "alpha",
            "since_seq": first_seq,
            "limit": 2
        }),
    );
    let paged_events = paged["events"].as_array().expect("paged events array");
    assert_eq!(
        paged_events.len(),
        2,
        "feed limit=2 must return 2 events: {paged_events:?}"
    );
    assert_eq!(paged_events[0]["seq"], events[1]["seq"]);
    assert_eq!(paged_events[1]["seq"], events[2]["seq"]);
    let paged_latest_seq = paged["latest_seq"]
        .as_u64()
        .expect("paged feed response must include integer latest_seq");
    let paged_next_seq = paged["next_seq"]
        .as_u64()
        .expect("paged feed response must include integer next_seq");
    assert_eq!(paged_latest_seq, head_seq);
    assert!(
        paged_latest_seq > paged_next_seq,
        "latest_seq {paged_latest_seq} must exceed truncated next_seq {paged_next_seq}"
    );

    // Omitted since_seq returns the newest `limit` alpha events in chronological order
    let newest_alpha = call_tool_ok(
        port,
        121,
        "feed",
        json!({
            "project": "alpha",
            "limit": 2
        }),
    );
    let newest_alpha_events = newest_alpha["events"]
        .as_array()
        .expect("newest alpha events array");
    assert_eq!(newest_alpha_events.len(), 2);
    assert_eq!(
        newest_alpha_events[0]["seq"],
        events[events.len() - 2]["seq"]
    );
    assert_eq!(
        newest_alpha_events[1]["seq"],
        events[events.len() - 1]["seq"]
    );
    assert_eq!(newest_alpha["latest_seq"].as_u64(), Some(head_seq));

    // Empty filtered query with omitted since_seq still reports current head latest_seq
    let empty_filtered = call_tool_ok(
        port,
        122,
        "feed",
        json!({
            "project": "nonexistent",
            "limit": 10
        }),
    );
    assert_eq!(
        empty_filtered["events"].as_array().map(|a| a.len()),
        Some(0)
    );
    assert_eq!(empty_filtered["latest_seq"].as_u64(), Some(head_seq));
    assert!(head_seq > 0);

    // 9. SSE GET /events?project=alpha&since_seq=<first_seq> replay + live broadcast
    let mut sse = SseClient::connect(
        port,
        &format!("/events?project=alpha&since_seq={first_seq}"),
    );
    let expected_replay_count = events.len() - 1;
    let mut last_replay_seq = first_seq;
    for idx in 0..expected_replay_count {
        let frame = sse.next_frame(SSE_TIMEOUT);
        let frame_id = frame
            .id
            .as_deref()
            .unwrap_or_else(|| panic!("SSE replay frame {idx} missing id:"));
        let frame_event = frame
            .event
            .as_deref()
            .unwrap_or_else(|| panic!("SSE replay frame {idx} missing event:"));
        let frame_seq = frame.data["seq"]
            .as_u64()
            .unwrap_or_else(|| panic!("SSE replay frame {idx} missing data.seq: {:?}", frame.data));
        assert!(frame_seq > first_seq);
        assert_eq!(frame_id, frame_seq.to_string());
        assert_eq!(frame_event, event_type_of(&frame.data));
        assert_eq!(frame.data["project"].as_str(), Some("alpha"));
        assert_eq!(frame_seq, events[idx + 1]["seq"].as_u64().unwrap());
        last_replay_seq = frame_seq;
    }

    // Trigger beta mutation first, then alpha comment while SSE stream is open
    call_tool_ok(
        port,
        13,
        "create_task",
        json!({
            "title": "Beta Live Mutation",
            "slug": "beta-live",
            "project": "beta",
            "status": "ready",
            "body": "Must not leak onto alpha SSE stream."
        }),
    );
    call_tool_ok(
        port,
        14,
        "feed",
        json!({
            "post_comment": "Live SSE check",
            "project": "alpha"
        }),
    );

    let live_frame = sse.next_frame(SSE_TIMEOUT);
    assert_eq!(live_frame.event.as_deref(), Some("comment.posted"));
    assert_eq!(live_frame.data["project"].as_str(), Some("alpha"));
    assert!(
        live_frame.data.to_string().contains("Live SSE check"),
        "expected live SSE frame for 'Live SSE check', got {:?}",
        live_frame.data
    );
    let live_seq = live_frame.data["seq"].as_u64().unwrap();
    assert!(
        live_seq > last_replay_seq,
        "live SSE seq {live_seq} must exceed replay seq {last_replay_seq}"
    );
    drop(sse);

    // 10. Restart server on same pkb_root + db_path and verify SQLite WAL persistence
    server.stop();
    let restarted = TestServer::start(&pkb_root, &db_path, &[]);
    let port2 = restarted.port;

    let persisted_feed = call_tool_ok(
        port2,
        15,
        "feed",
        json!({
            "project": "alpha",
            "since_seq": 0,
            "limit": 100
        }),
    );
    let persisted_events = persisted_feed["events"]
        .as_array()
        .expect("persisted events array");
    assert!(
        persisted_events.iter().any(|ev| ev["seq"] == json!(live_seq) && ev.to_string().contains("Live SSE check")),
        "SQLite WAL replay must preserve pre-restart events including seq={live_seq}: {persisted_events:?}"
    );

    let mut sse_restarted = SseClient::connect(port2, "/events?project=alpha&since_seq=0");
    let mut saw_live_seq_via_sse = false;
    for _ in 0..persisted_events.len() {
        let f = sse_restarted.next_frame(SSE_TIMEOUT);
        assert_eq!(f.data["project"].as_str(), Some("alpha"));
        if f.data["seq"] == json!(live_seq) {
            saw_live_seq_via_sse = true;
        }
    }
    assert!(
        saw_live_seq_via_sse,
        "GET /events after restart must replay pre-restart events from SQLite WAL"
    );
    drop(sse_restarted);

    call_tool_ok(
        port2,
        16,
        "feed",
        json!({
            "post_comment": "Post-restart event",
            "project": "alpha"
        }),
    );
    let post_restart_feed = call_tool_ok(
        port2,
        17,
        "feed",
        json!({
            "project": "alpha",
            "since_seq": live_seq,
            "limit": 50
        }),
    );
    let post_events = post_restart_feed["events"]
        .as_array()
        .expect("post-restart events array");
    let new_seq = post_events
        .iter()
        .find(|ev| ev.to_string().contains("Post-restart event"))
        .expect("post-restart comment missing")["seq"]
        .as_u64()
        .unwrap();
    assert!(
        new_seq > live_seq,
        "post-restart seq {new_seq} must be strictly greater than pre-restart max seq {live_seq}"
    );

    // 11. create(type: "task") emits task.created + task.ready (not knowledge.updated),
    // and complete_task emits task.released before unblocked task.ready.
    let created_via_doc = call_tool_ok(
        port2,
        18,
        "create",
        json!({
            "type": "task",
            "title": "Created Via Document Tool",
            "slug": "created-via-doc",
            "project": "alpha",
            "status": "ready",
            "role": "builder",
            "body": "Task created through generic create tool."
        }),
    );
    let created_task_id = created_via_doc["id"].as_str().unwrap().to_string();

    let dependent_via_doc = call_tool_ok(
        port2,
        19,
        "create",
        json!({
            "type": "task",
            "title": "Dependent Via Document Tool",
            "slug": "dependent-via-doc",
            "project": "alpha",
            "status": "ready",
            "role": "builder",
            "depends_on": [created_task_id],
            "body": "Blocked until created_via_doc completes."
        }),
    );
    let dependent_task_id = dependent_via_doc["id"].as_str().unwrap().to_string();

    call_tool_ok(
        port2,
        20,
        "complete_task",
        json!({
            "id": created_task_id,
            "completion_evidence": "Completed via complete_task",
            "pr_url": "https://example.com/pr/99"
        }),
    );

    let after_create_complete = call_tool_ok(
        port2,
        21,
        "feed",
        json!({
            "project": "alpha",
            "since_seq": new_seq,
            "limit": 50
        }),
    );
    let cc_events = after_create_complete["events"]
        .as_array()
        .expect("events after create + complete_task");
    assert!(
        cc_events
            .iter()
            .any(|ev| event_type_of(ev) == "task.created" && event_matches_id(ev, &created_task_id)),
        "create(type: \"task\") must emit task.created: {cc_events:?}"
    );
    assert!(
        cc_events
            .iter()
            .any(|ev| event_type_of(ev) == "task.ready" && event_matches_id(ev, &created_task_id)),
        "create(type: \"task\", status: \"ready\") must emit task.ready: {cc_events:?}"
    );
    assert!(
        !cc_events
            .iter()
            .any(|ev| event_type_of(ev) == "knowledge.updated"
                && event_matches_id(ev, &created_task_id)),
        "create(type: \"task\") must not emit knowledge.updated: {cc_events:?}"
    );
    let completed_released = cc_events
        .iter()
        .find(|ev| event_type_of(ev) == "task.released" && event_matches_id(ev, &created_task_id))
        .expect("complete_task must emit task.released");
    let unblocked_ready = cc_events
        .iter()
        .find(|ev| event_type_of(ev) == "task.ready" && event_matches_id(ev, &dependent_task_id))
        .expect("complete_task must emit task.ready for unblocked dependent");
    assert!(
        completed_released["seq"].as_u64().unwrap() < unblocked_ready["seq"].as_u64().unwrap(),
        "task.released must precede unblocked task.ready"
    );
    assert!(
        completed_released["artifacts"]
            .to_string()
            .contains("https://example.com/pr/99"),
        "complete_task task.released must carry pr_url artifact: {completed_released}"
    );
}

#[test]
fn test_release_task_verifier_gating_and_immutability() {
    let (_temp_dir, pkb_root, db_path) = create_test_pkb();

    let task_body = "\
## Ask
Implement feature cleanly.

## Acceptance
- [x] Behavior verified

## Standard of Proof
Integration test passes.
";

    // 1. Unset MEM_VERIFIER_URL -> release_task(done) succeeds with no verdict_id
    let srv_unset = TestServer::start(&pkb_root, &db_path, &[]);
    let t_unset = call_tool_ok(
        srv_unset.port,
        1,
        "create_task",
        json!({
            "title": "Unset Verifier Task",
            "slug": "unset-verifier",
            "project": "alpha",
            "status": "ready",
            "body": task_body
        }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    call_tool_ok(
        srv_unset.port,
        2,
        "claim_task",
        json!({ "id": t_unset, "assignee": "builder-1" }),
    );
    call_tool_ok(
        srv_unset.port,
        3,
        "release_task",
        json!({
            "id": t_unset,
            "status": "done",
            "summary": "Completed without verifier",
            "pr_url": "https://example.com/pr/10"
        }),
    );
    let fm_unset = read_task_frontmatter_on_disk(&pkb_root, &t_unset);
    assert_eq!(fm_unset["status"].as_str(), Some("done"));
    assert!(
        fm_unset.get("verdict_id").is_none_or(|v| v.is_null()),
        "unset MEM_VERIFIER_URL must not stamp verdict_id: {fm_unset}"
    );
    srv_unset.stop();

    // 2. Local mock verifier: Stage 2 objections, Stage 1 gaps, non-done bypass, clean check, input rejection, update_task immutability
    let mock = MockVerifier::start();
    let srv_mock = TestServer::start(
        &pkb_root,
        &db_path,
        &[("MEM_VERIFIER_URL", Some(&mock.url))],
    );
    let port = srv_mock.port;

    let t_gate = call_tool_ok(
        port,
        10,
        "create_task",
        json!({
            "title": "Verified Gate Task",
            "slug": "verified-gate",
            "project": "alpha",
            "status": "ready",
            "body": task_body
        }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    call_tool_ok(
        port,
        11,
        "claim_task",
        json!({ "id": t_gate, "assignee": "builder-1" }),
    );

    // 2a. Stage 2 objections
    mock.push_response(
        200,
        hearsay_objected(
            "hearsay-11111111",
            "logic",
            "[Gap]: Missing edge-case assertion\n  -> [Main]",
        ),
    );
    let obj_err = call_tool_err_message(
        port,
        12,
        "release_task",
        json!({
            "id": t_gate,
            "status": "done",
            "summary": "Attempt 1 summary",
            "handback": VALID_ARGDOWN_HANDBACK,
            "wait": true,
            "pr_url": "https://example.com/pr/20",
            "branch": "feat/gate"
        }),
    );
    assert!(
        obj_err.contains("objections")
            && obj_err.contains("hearsay-11111111")
            && obj_err.contains("Missing edge-case assertion"),
        "objections error must include ref_id and findings: {obj_err}"
    );
    let req_payload = mock.last_request();
    assert_eq!(
        req_payload,
        json!({ "claims": VALID_ARGDOWN_HANDBACK.trim() }),
        "verifier POST JSON must send only claims (no harness fields or provider_override): {req_payload}"
    );
    let fm_after_obj = read_task_frontmatter_on_disk(&pkb_root, &t_gate);
    assert_eq!(fm_after_obj["status"].as_str(), Some("in_progress"));
    assert!(fm_after_obj
        .get("verdict_id")
        .is_none_or(|v| v.is_null()));

    // 2b. Stage 1 restate gaps (with zero Stage 2 objections)
    mock.push_response(
        200,
        hearsay_restate_gaps(
            "hearsay-22222222",
            "[Unsupported: Proof]: Proof artifact does not match acceptance\n  -> [Main]",
        ),
    );
    let gap_err = call_tool_err_message(
        port,
        13,
        "release_task",
        json!({
            "id": t_gate,
            "status": "done",
            "summary": "Attempt 2 summary",
            "handback": VALID_ARGDOWN_HANDBACK,
            "wait": true,
            "pr_url": "https://example.com/pr/20",
            "branch": "feat/gate"
        }),
    );
    assert!(
        gap_err.contains("objections")
            && gap_err.contains("Proof artifact does not match acceptance"),
        "Stage 1 gap error must surface restate gaps: {gap_err}"
    );
    let fm_after_gap = read_task_frontmatter_on_disk(&pkb_root, &t_gate);
    assert_eq!(fm_after_gap["status"].as_str(), Some("in_progress"));
    assert!(fm_after_gap.get("verdict_id").is_none_or(|v| v.is_null()));

    let feed_before_pass = call_tool_ok(
        port,
        14,
        "feed",
        json!({ "project": "alpha", "since_seq": 0, "limit": 100 }),
    );
    let events_before_pass = feed_before_pass["events"].as_array().unwrap();
    assert!(
        !events_before_pass
            .iter()
            .any(|ev| event_type_of(ev) == "task.released" && event_matches_id(ev, &t_gate)),
        "objected release must not emit task.released for '{t_gate}': {events_before_pass:?}"
    );

    // 2c. Non-done status (partial with reason) bypasses verifier (0 HTTP calls)
    let t_partial = call_tool_ok(
        port,
        15,
        "create_task",
        json!({
            "title": "Partial Handback Task",
            "slug": "partial-handback",
            "project": "alpha",
            "status": "ready",
            "body": task_body
        }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    call_tool_ok(
        port,
        16,
        "claim_task",
        json!({ "id": t_partial, "assignee": "builder-1" }),
    );
    let calls_before_partial = mock.request_count();
    call_tool_ok(
        port,
        17,
        "release_task",
        json!({
            "id": t_partial,
            "status": "partial",
            "summary": "Partial progress saved",
            "reason": "Blocked on external dependency"
        }),
    );
    assert_eq!(
        mock.request_count(),
        calls_before_partial,
        "non-done release_task(partial) must bypass verifier with 0 HTTP calls"
    );

    // 2d. Clean check stamps ref_id into verdict_id, emits task.released with verdict_id, and update_task cannot mutate verdict_id
    mock.push_response(200, hearsay_clean("hearsay-a1b2c3d4"));
    call_tool_ok(
        port,
        18,
        "release_task",
        json!({
            "id": t_gate,
            "status": "done",
            "summary": "All acceptance criteria verified",
            "handback": VALID_ARGDOWN_HANDBACK,
            "wait": true,
            "pr_url": "https://example.com/pr/20",
            "branch": "feat/gate"
        }),
    );
    let fm_pass = read_task_frontmatter_on_disk(&pkb_root, &t_gate);
    assert_eq!(fm_pass["status"].as_str(), Some("done"));
    assert_eq!(fm_pass["verdict_id"].as_str(), Some("hearsay-a1b2c3d4"));

    let feed_after_pass = call_tool_ok(
        port,
        19,
        "feed",
        json!({ "project": "alpha", "since_seq": 0, "limit": 100 }),
    );
    let pass_released = feed_after_pass["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|ev| event_type_of(ev) == "task.released" && event_matches_id(ev, &t_gate))
        .expect("clean release_task must emit task.released");
    assert_eq!(
        pass_released["verdict_id"].as_str(),
        Some("hearsay-a1b2c3d4"),
        "task.released must carry verdict_id: {pass_released}"
    );

    let _tamper_err = call_tool_err_message(
        port,
        20,
        "update_task",
        json!({
            "id": t_gate,
            "verdict_id": "hearsay-tampered"
        }),
    );
    let fm_pass_after = read_task_frontmatter_on_disk(&pkb_root, &t_gate);
    assert_eq!(
        fm_pass_after["verdict_id"].as_str(),
        Some("hearsay-a1b2c3d4"),
        "verdict_id must remain immutable after rejected update_task"
    );

    // update_body(preserve_frontmatter: false) cannot strip or alter verdict_id
    let assert_validation_err = |resp: Value, context: &str| {
        assert_eq!(
            resp["result"]["isError"],
            json!(true),
            "{context} must fail with isError=true: {resp}"
        );
        assert_eq!(
            resp["result"]["structuredContent"]["error_type"],
            json!("validation_error"),
            "{context} must return validation_error: {resp}"
        );
        let msg = resp["result"]["content"][0]["text"].as_str().unwrap_or("");
        assert!(
            msg.contains("verdict_id"),
            "{context} error message must mention verdict_id: {resp}"
        );
    };

    let (_, strip_resp) = call_tool_raw(
        port,
        201,
        "update_body",
        json!({
            "id": t_gate,
            "new_body": "---\nid: stripped\ntitle: Stripped\ntype: task\nstatus: done\n---\n\nTampered body.\n",
            "preserve_frontmatter": false
        }),
    );
    assert_validation_err(
        strip_resp,
        "update_body(preserve_frontmatter=false) stripping verdict_id",
    );

    let (_, alter_resp) = call_tool_raw(
        port,
        202,
        "update_body",
        json!({
            "id": t_gate,
            "new_body": format!("---\nid: {t_gate}\ntitle: Gate Task\ntype: task\nstatus: done\nverdict_id: hearsay-tampered\n---\n\nTampered body.\n"),
            "preserve_frontmatter": false
        }),
    );
    assert_validation_err(
        alter_resp,
        "update_body(preserve_frontmatter=false) altering verdict_id",
    );

    let (_, edit_alter_resp) = call_tool_raw(
        port,
        203,
        "edit_body",
        json!({
            "id": t_gate,
            "old_str": "verdict_id: hearsay-a1b2c3d4",
            "new_str": "verdict_id: hearsay-tampered",
            "preserve_frontmatter": false
        }),
    );
    assert_validation_err(
        edit_alter_resp,
        "edit_body(preserve_frontmatter=false) altering verdict_id",
    );

    let (_, add_verdict_resp) = call_tool_raw(
        port,
        204,
        "update_body",
        json!({
            "id": t_partial,
            "new_body": format!("---\nid: {t_partial}\ntitle: Partial Handback Task\ntype: task\nstatus: partial\nverdict_id: hearsay-forged00\n---\n\nForged verdict.\n"),
            "preserve_frontmatter": false
        }),
    );
    assert_validation_err(
        add_verdict_resp,
        "update_body(preserve_frontmatter=false) manually adding verdict_id",
    );

    let fm_pass_after_body = read_task_frontmatter_on_disk(&pkb_root, &t_gate);
    assert_eq!(
        fm_pass_after_body["verdict_id"].as_str(),
        Some("hearsay-a1b2c3d4"),
        "verdict_id must remain immutable after rejected update_body/edit_body"
    );
    let fm_partial_after_body = read_task_frontmatter_on_disk(&pkb_root, &t_partial);
    assert!(
        fm_partial_after_body
            .get("verdict_id")
            .is_none_or(|v| v.is_null()),
        "verdict_id must remain absent after rejected manual add via update_body"
    );

    // 2e. Input safety rejection (format_valid=false) rejects release and is never bypassed; clean check afterwards succeeds
    let t_safety = call_tool_ok(
        port,
        21,
        "create_task",
        json!({
            "title": "Input Safety Gate Task",
            "slug": "input-safety-gate",
            "project": "alpha",
            "status": "ready",
            "body": task_body
        }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    call_tool_ok(
        port,
        22,
        "claim_task",
        json!({ "id": t_safety, "assignee": "builder-1" }),
    );
    mock.push_response(200, hearsay_input_rejected());
    let safety_err = call_tool_err_message(
        port,
        23,
        "release_task",
        json!({
            "id": t_safety,
            "status": "done",
            "summary": "Input rejected release",
            "handback": VALID_ARGDOWN_HANDBACK,
            "wait": true
        }),
    );
    assert!(
        safety_err.contains("rejected before review"),
        "format_valid=false must surface input rejection: {safety_err}"
    );
    assert_eq!(
        read_task_frontmatter_on_disk(&pkb_root, &t_safety)["status"].as_str(),
        Some("in_progress")
    );

    mock.push_response(200, hearsay_clean("hearsay-deadbeef"));
    call_tool_ok(
        port,
        24,
        "release_task",
        json!({
            "id": t_safety,
            "status": "done",
            "summary": "Clean release completed",
            "handback": VALID_ARGDOWN_HANDBACK,
            "wait": true,
            "pr_url": "https://example.com/pr/21"
        }),
    );
    let fm_safety = read_task_frontmatter_on_disk(&pkb_root, &t_safety);
    assert_eq!(fm_safety["status"].as_str(), Some("done"));
    assert_eq!(fm_safety["verdict_id"].as_str(), Some("hearsay-deadbeef"));
    let raw_safety = read_task_raw_on_disk(&pkb_root, &t_safety);
    assert!(
        !raw_safety.contains("## Verifier Verdict"),
        "the verdict must not be written on the task: {raw_safety}"
    );

    let feed_after_safety = call_tool_ok(
        port,
        25,
        "feed",
        json!({ "project": "alpha", "since_seq": 0, "limit": 100 }),
    );
    let safety_released = feed_after_safety["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|ev| event_type_of(ev) == "task.released" && event_matches_id(ev, &t_safety))
        .expect("clean release_task must emit task.released");
    assert_eq!(
        safety_released["verdict_id"].as_str(),
        Some("hearsay-deadbeef"),
        "task.released must carry verdict_id: {safety_released}"
    );

    let _tamper_safety_err = call_tool_err_message(
        port,
        26,
        "update_task",
        json!({
            "id": t_safety,
            "updates": { "verdict_id": "hearsay-tampered" }
        }),
    );
    let fm_safety_after = read_task_frontmatter_on_disk(&pkb_root, &t_safety);
    assert_eq!(
        fm_safety_after["verdict_id"].as_str(),
        Some("hearsay-deadbeef"),
        "verdict_id must remain immutable after rejected nested update_task"
    );
    srv_mock.stop();

    // 3. Unreachable port + MEM_VERIFIER_FAIL_OPEN unset -> fails closed keeping task in_progress
    let dead_listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    let dead_port = dead_listener.local_addr().unwrap().port();
    drop(dead_listener);
    let dead_url = format!("http://127.0.0.1:{dead_port}/verify");

    let srv_closed = TestServer::start(
        &pkb_root,
        &db_path,
        &[("MEM_VERIFIER_URL", Some(&dead_url))],
    );
    let t_fail_open_test = call_tool_ok(
        srv_closed.port,
        30,
        "create_task",
        json!({
            "title": "Unreachable Verifier Task",
            "slug": "unreachable-verifier",
            "project": "alpha",
            "status": "ready",
            "body": task_body
        }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    call_tool_ok(
        srv_closed.port,
        31,
        "claim_task",
        json!({ "id": t_fail_open_test, "assignee": "builder-1" }),
    );
    let _closed_err = call_tool_err_message(
        srv_closed.port,
        32,
        "release_task",
        json!({
            "id": t_fail_open_test,
            "status": "done",
            "summary": "Should fail closed when verifier is unreachable",
            "handback": VALID_ARGDOWN_HANDBACK,
            "wait": true,
            "pr_url": "https://example.com/pr/30"
        }),
    );
    let fm_closed = read_task_frontmatter_on_disk(&pkb_root, &t_fail_open_test);
    assert_eq!(fm_closed["status"].as_str(), Some("in_progress"));
    assert!(fm_closed.get("verdict_id").is_none_or(|v| v.is_null()));
    srv_closed.stop();

    // 4. Unreachable port + MEM_VERIFIER_FAIL_OPEN=true -> succeeds without verdict_id
    let srv_open = TestServer::start(
        &pkb_root,
        &db_path,
        &[
            ("MEM_VERIFIER_URL", Some(&dead_url)),
            ("MEM_VERIFIER_FAIL_OPEN", Some("true")),
        ],
    );
    call_tool_ok(
        srv_open.port,
        40,
        "release_task",
        json!({
            "id": t_fail_open_test,
            "status": "done",
            "summary": "Should fail open when MEM_VERIFIER_FAIL_OPEN=true",
            "handback": VALID_ARGDOWN_HANDBACK,
            "wait": true,
            "pr_url": "https://example.com/pr/30"
        }),
    );
    let fm_open = read_task_frontmatter_on_disk(&pkb_root, &t_fail_open_test);
    assert_eq!(fm_open["status"].as_str(), Some("done"));
    assert!(
        fm_open.get("verdict_id").is_none_or(|v| v.is_null()),
        "fail-open release must not stamp verdict_id: {fm_open}"
    );
}

#[test]
fn test_create_target_emits_knowledge_updated_not_task_created_and_decompose_accepts_role() {
    let (_temp_dir, pkb_root, db_path) = create_test_pkb();
    let server = TestServer::start(&pkb_root, &db_path, &[]);
    let port = server.port;

    let target = call_tool_ok(
        port,
        1,
        "create",
        json!({
            "title": "Alpha Strategic Target",
            "type": "target",
            "slug": "alpha-strategic-target",
            "project": "alpha",
            "worth": 5.0,
            "body": "Target destination."
        }),
    );
    let target_id = target["id"].as_str().unwrap().to_string();

    let parent_task = call_tool_ok(
        port,
        2,
        "create_task",
        json!({
            "title": "Alpha Parent For Decompose",
            "slug": "alpha-parent-decompose",
            "project": "alpha",
            "status": "inbox",
            "body": "Parent container."
        }),
    );
    let parent_id = parent_task["id"].as_str().unwrap().to_string();

    let decomposed = call_tool_ok(
        port,
        3,
        "decompose_task",
        json!({
            "parent_id": parent_id,
            "subtasks": [
                {
                    "title": "Reviewer Subtask",
                    "role": "reviewer",
                    "body": "## Acceptance\n- [ ] Check work\n"
                }
            ]
        }),
    );
    let sub_id = decomposed["created_ids"][0].as_str().unwrap().to_string();
    let sub_fm = read_task_frontmatter_on_disk(&pkb_root, &sub_id);
    assert_eq!(sub_fm["role"].as_str(), Some("reviewer"));

    let feed = call_tool_ok(
        port,
        4,
        "feed",
        json!({ "project": "alpha", "since_seq": 0, "limit": 50 }),
    );
    let events = feed["events"].as_array().unwrap();

    assert!(
        !events
            .iter()
            .any(|ev| event_type_of(ev) == "task.created" && event_matches_id(ev, &target_id)),
        "create(type='target') must NOT emit task.created: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|ev| event_type_of(ev) == "task.ready" && event_matches_id(ev, &target_id)),
        "create(type='target') must NOT emit task.ready: {events:?}"
    );
    assert!(
        events.iter().any(|ev| {
            event_type_of(ev) == "knowledge.updated"
                && ev["doc_id"].as_str() == Some(target_id.as_str())
                && ev["project"].as_str() == Some("alpha")
        }),
        "create(type='target') must emit knowledge.updated: {events:?}"
    );
    assert!(
        events.iter().any(|ev| {
            event_type_of(ev) == "task.created"
                && ev["task_id"].as_str() == Some(sub_id.as_str())
                && ev["role"].as_str() == Some("reviewer")
        }),
        "decompose_task subtask must emit task.created with role='reviewer': {events:?}"
    );
}

#[test]
fn test_release_task_adhoc_revise_writes_no_file_or_events() {
    let (_temp_dir, pkb_root, db_path) = create_test_pkb();
    let mock = MockVerifier::start();
    let server = TestServer::start(
        &pkb_root,
        &db_path,
        &[("MEM_VERIFIER_URL", Some(&mock.url))],
    );
    let port = server.port;

    let mut files_before = Vec::new();
    collect_md_files(&pkb_root, &mut files_before);
    files_before.sort();

    // Objections on ad-hoc release_task(status="done") must create zero files and emit zero events
    mock.push_response(
        200,
        hearsay_objected(
            "hearsay-33333333",
            "logic",
            "[Gap]: Missing verification proof\n  -> [Main]",
        ),
    );
    let err = call_tool_err_message(
        port,
        1,
        "release_task",
        json!({
            "project": "alpha",
            "status": "done",
            "summary": "Ad-hoc release attempt 1",
            "handback": VALID_ARGDOWN_HANDBACK,
            "wait": true,
            "pr_url": "https://example.com/pr/44",
            "body": "## Ask\nShip ad-hoc change.\n\n## Acceptance\n- [x] Verified\n"
        }),
    );
    assert!(
        err.contains("objections") && err.contains("Missing verification proof"),
        "expected objections error with findings, got: {err}"
    );
    let revise_req = mock.last_request();
    assert_eq!(
        revise_req,
        json!({ "claims": VALID_ARGDOWN_HANDBACK.trim() }),
        "ad-hoc verifier request must send claims only: {revise_req}"
    );

    let mut files_after_revise = Vec::new();
    collect_md_files(&pkb_root, &mut files_after_revise);
    files_after_revise.sort();
    assert_eq!(
        files_after_revise, files_before,
        "objections on ad-hoc release_task must create zero markdown files on disk"
    );

    let feed_after_revise = call_tool_ok(
        port,
        2,
        "feed",
        json!({ "project": "alpha", "since_seq": 0, "limit": 50 }),
    );
    let events_after_revise = feed_after_revise["events"].as_array().unwrap();
    assert!(
        events_after_revise.is_empty(),
        "objections on ad-hoc release_task must emit zero feed events, got: {events_after_revise:?}"
    );

    // Subsequent clean check persists the ad-hoc task, stamps ref_id into verdict_id, and emits task.created + task.released
    mock.push_response(200, hearsay_clean("hearsay-44444444"));
    let pass_res = call_tool_ok(
        port,
        3,
        "release_task",
        json!({
            "project": "alpha",
            "status": "done",
            "summary": "Ad-hoc release attempt 2",
            "handback": VALID_ARGDOWN_HANDBACK,
            "wait": true,
            "pr_url": "https://example.com/pr/44",
            "body": "## Ask\nShip ad-hoc change.\n\n## Acceptance\n- [x] Verified\n"
        }),
    );
    let created_id = pass_res["created_id"]
        .as_str()
        .expect("clean ad-hoc release must return created_id");
    assert_eq!(
        pass_res["verdict_id"].as_str(),
        Some("hearsay-44444444")
    );
    let pass_req = mock.last_request();
    assert_eq!(
        pass_req,
        json!({ "claims": VALID_ARGDOWN_HANDBACK.trim() })
    );

    let fm_pass = read_task_frontmatter_on_disk(&pkb_root, created_id);
    assert_eq!(fm_pass["status"].as_str(), Some("done"));
    assert_eq!(fm_pass["verdict_id"].as_str(), Some("hearsay-44444444"));

    let feed_after_pass = call_tool_ok(
        port,
        4,
        "feed",
        json!({ "project": "alpha", "since_seq": 0, "limit": 50 }),
    );
    let events_after_pass = feed_after_pass["events"].as_array().unwrap();
    assert!(
        events_after_pass
            .iter()
            .any(|ev| event_type_of(ev) == "task.created" && event_matches_id(ev, created_id)),
        "clean ad-hoc release must emit task.created: {events_after_pass:?}"
    );
    assert!(
        events_after_pass.iter().any(|ev| {
            event_type_of(ev) == "task.released"
                && event_matches_id(ev, created_id)
                && ev["verdict_id"].as_str() == Some("hearsay-44444444")
        }),
        "clean ad-hoc release must emit task.released with verdict_id: {events_after_pass:?}"
    );
}

#[test]
fn test_update_task_and_complete_task_verifier_gating() {
    let (_temp_dir, pkb_root, db_path) = create_test_pkb();
    let mock = MockVerifier::start();
    let server = TestServer::start(
        &pkb_root,
        &db_path,
        &[("MEM_VERIFIER_URL", Some(&mock.url))],
    );
    let port = server.port;

    let task_body = "## Goal\nClose task only after verifier passes.\n\n## Acceptance\n- [x] Verified on branch\n";

    // 1. update_task(status="done"): non-done update bypasses verifier; REVISE blocks closure
    //    (including recursive open-child cascade); PASS stamps verdict_id and emits task.released.
    let t_upd = call_tool_ok(
        port,
        1,
        "create_task",
        json!({
            "title": "Update Task Verifier Parent",
            "slug": "update-verifier-parent",
            "project": "alpha",
            "status": "ready",
            "body": task_body
        }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    let t_upd_child = call_tool_ok(
        port,
        2,
        "create_task",
        json!({
            "title": "Update Task Verifier Child",
            "slug": "update-verifier-child",
            "project": "alpha",
            "parent": t_upd,
            "status": "ready",
            "body": "Child task for recursive update_task test."
        }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    call_tool_ok(
        port,
        3,
        "claim_task",
        json!({ "id": t_upd, "assignee": "builder-1" }),
    );

    call_tool_ok(
        port,
        4,
        "update_task",
        json!({
            "id": t_upd,
            "tags": ["precheck"]
        }),
    );
    assert_eq!(
        mock.request_count(),
        0,
        "non-done update_task must bypass MEM_VERIFIER_URL"
    );

    mock.push_response(
        200,
        hearsay_objected(
            "hearsay-55555555",
            "logic",
            "[Gap]: Missing test output in completion_evidence\n  -> [Main]",
        ),
    );
    let upd_revise_err = call_tool_err_message(
        port,
        5,
        "update_task",
        json!({
            "id": t_upd,
            "status": "done",
            "recursive": true,
            "completion_evidence": "Initial update_task attempt"
        }),
    );
    assert!(
        upd_revise_err.contains("objections")
            && upd_revise_err.contains("Missing test output in completion_evidence"),
        "update_task objections error must include findings: {upd_revise_err}"
    );
    assert_eq!(mock.request_count(), 1);
    let upd_req = mock.last_request();
    assert_eq!(
        upd_req,
        json!({ "claims": "Initial update_task attempt" })
    );

    let fm_upd_after_revise = read_task_frontmatter_on_disk(&pkb_root, &t_upd);
    assert_eq!(fm_upd_after_revise["status"].as_str(), Some("in_progress"));
    assert!(fm_upd_after_revise
        .get("verdict_id")
        .is_none_or(|v| v.is_null()));
    let fm_upd_child_after_revise = read_task_frontmatter_on_disk(&pkb_root, &t_upd_child);
    assert_eq!(
        fm_upd_child_after_revise["status"].as_str(),
        Some("ready"),
        "objections on update_task must not cascade-close open children"
    );

    let feed_before_upd_pass = call_tool_ok(
        port,
        6,
        "feed",
        json!({ "project": "alpha", "since_seq": 0, "limit": 100 }),
    );
    assert!(
        !feed_before_upd_pass["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|ev| event_type_of(ev) == "task.released" && event_matches_id(ev, &t_upd)),
        "objections on update_task must emit zero task.released events"
    );

    mock.push_response(200, hearsay_clean("hearsay-66666666"));
    let upd_pass_res = call_tool_ok(
        port,
        7,
        "update_task",
        json!({
            "id": t_upd,
            "status": "done",
            "recursive": true,
            "completion_evidence": "Verified update_task closure"
        }),
    );
    assert_eq!(
        upd_pass_res["verdict_id"].as_str(),
        Some("hearsay-66666666")
    );
    let fm_upd_pass = read_task_frontmatter_on_disk(&pkb_root, &t_upd);
    assert_eq!(fm_upd_pass["status"].as_str(), Some("done"));
    assert_eq!(
        fm_upd_pass["verdict_id"].as_str(),
        Some("hearsay-66666666")
    );
    let fm_upd_child_pass = read_task_frontmatter_on_disk(&pkb_root, &t_upd_child);
    assert_eq!(fm_upd_child_pass["status"].as_str(), Some("done"));

    let feed_after_upd_pass = call_tool_ok(
        port,
        8,
        "feed",
        json!({ "project": "alpha", "since_seq": 0, "limit": 100 }),
    );
    let upd_released = feed_after_upd_pass["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|ev| event_type_of(ev) == "task.released" && event_matches_id(ev, &t_upd))
        .expect("clean update_task(status=\"done\") must emit task.released");
    assert_eq!(
        upd_released["verdict_id"].as_str(),
        Some("hearsay-66666666"),
        "update_task task.released must carry verdict_id: {upd_released}"
    );

    // Verdict retirement on reopen: reopening retires verdict_id into verdict_history and clears
    // active verdict_id; re-closing via update_task stamps the new reference while keeping the old
    // one on record, and manual edits to verdict_id / verdict_history remain rejected.
    call_tool_ok(
        port,
        9,
        "update_task",
        json!({
            "id": t_upd,
            "status": "in_progress"
        }),
    );
    let fm_upd_reopened = read_task_frontmatter_on_disk(&pkb_root, &t_upd);
    assert!(
        fm_upd_reopened
            .get("verdict_id")
            .is_none_or(|v| v.is_null()),
        "reopening must clear active verdict_id: {fm_upd_reopened}"
    );
    assert_eq!(
        fm_upd_reopened["verdict_history"],
        json!(["hearsay-66666666"]),
        "reopening must retire prior verdict_id into verdict_history: {fm_upd_reopened}"
    );
    mock.push_response(200, hearsay_clean("hearsay-77777777"));
    let reclose_res = call_tool_ok(
        port,
        10,
        "update_task",
        json!({
            "id": t_upd,
            "status": "done",
            "completion_evidence": "Re-closing after reopen"
        }),
    );
    assert_eq!(
        reclose_res["verdict_id"].as_str(),
        Some("hearsay-77777777"),
        "re-close via update_task must return new verdict_id: {reclose_res}"
    );
    let fm_upd_after_reclose = read_task_frontmatter_on_disk(&pkb_root, &t_upd);
    assert_eq!(fm_upd_after_reclose["status"].as_str(), Some("done"));
    assert_eq!(
        fm_upd_after_reclose["verdict_id"].as_str(),
        Some("hearsay-77777777")
    );
    assert_eq!(
        fm_upd_after_reclose["verdict_history"],
        json!(["hearsay-66666666"])
    );
    let raw_upd_after_reclose = read_task_raw_on_disk(&pkb_root, &t_upd);
    assert!(
        raw_upd_after_reclose.contains("hearsay-66666666")
            && raw_upd_after_reclose.contains("hearsay-77777777"),
        "task frontmatter must keep both references: {raw_upd_after_reclose}"
    );

    let tamper_vid_err = call_tool_err_message(
        port,
        101,
        "update_task",
        json!({
            "id": t_upd,
            "verdict_id": "hearsay-tampered"
        }),
    );
    assert!(
        tamper_vid_err.contains("verdict_id"),
        "expected verdict_id immutability error: {tamper_vid_err}"
    );
    let tamper_hist_err = call_tool_err_message(
        port,
        102,
        "update_task",
        json!({
            "id": t_upd,
            "verdict_history": ["hearsay-tampered"]
        }),
    );
    assert!(
        tamper_hist_err.contains("verdict_history"),
        "expected verdict_history immutability error: {tamper_hist_err}"
    );
    let fm_upd_after_tamper = read_task_frontmatter_on_disk(&pkb_root, &t_upd);
    assert_eq!(
        fm_upd_after_tamper["verdict_id"].as_str(),
        Some("hearsay-77777777")
    );
    assert_eq!(
        fm_upd_after_tamper["verdict_history"],
        json!(["hearsay-66666666"])
    );

    // 2. complete_task: objections block closure; clean check stamps verdict_id and emits task.released.
    let t_cmp = call_tool_ok(
        port,
        11,
        "create_task",
        json!({
            "title": "Complete Task Verifier Parent",
            "slug": "complete-verifier-parent",
            "project": "alpha",
            "status": "ready",
            "body": task_body
        }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    let t_cmp_child = call_tool_ok(
        port,
        12,
        "create_task",
        json!({
            "title": "Complete Task Verifier Child",
            "slug": "complete-verifier-child",
            "project": "alpha",
            "parent": t_cmp,
            "status": "ready",
            "body": "Child task for recursive complete_task test."
        }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    call_tool_ok(
        port,
        13,
        "claim_task",
        json!({ "id": t_cmp, "assignee": "builder-1" }),
    );

    mock.push_response(
        200,
        hearsay_objected(
            "hearsay-88888888",
            "hearsay",
            "[Attribution]: Artifact URL missing test log\n  -> [Main]",
        ),
    );
    let cmp_revise_err = call_tool_err_message(
        port,
        14,
        "complete_task",
        json!({
            "id": t_cmp,
            "recursive": true,
            "completion_evidence": "Initial complete_task attempt",
            "pr_url": "https://example.com/pr/60"
        }),
    );
    assert!(
        cmp_revise_err.contains("objections")
            && cmp_revise_err.contains("Artifact URL missing test log"),
        "complete_task objections error must include findings: {cmp_revise_err}"
    );
    assert_eq!(
        read_task_frontmatter_on_disk(&pkb_root, &t_cmp)["status"].as_str(),
        Some("in_progress")
    );
    assert!(read_task_frontmatter_on_disk(&pkb_root, &t_cmp)
        .get("verdict_id")
        .is_none_or(|v| v.is_null()));
    assert_eq!(
        read_task_frontmatter_on_disk(&pkb_root, &t_cmp_child)["status"].as_str(),
        Some("ready"),
        "objections on complete_task must not cascade-close open children"
    );

    let feed_before_cmp_pass = call_tool_ok(
        port,
        15,
        "feed",
        json!({ "project": "alpha", "since_seq": 0, "limit": 100 }),
    );
    assert!(
        !feed_before_cmp_pass["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|ev| event_type_of(ev) == "task.released" && event_matches_id(ev, &t_cmp)),
        "objections on complete_task must emit zero task.released events"
    );

    mock.push_response(200, hearsay_clean("hearsay-99999999"));
    let cmp_pass_res = call_tool_ok(
        port,
        16,
        "complete_task",
        json!({
            "id": t_cmp,
            "recursive": true,
            "completion_evidence": "Verified complete_task closure",
            "pr_url": "https://example.com/pr/60"
        }),
    );
    assert_eq!(
        cmp_pass_res["verdict_id"].as_str(),
        Some("hearsay-99999999")
    );
    let fm_cmp_pass = read_task_frontmatter_on_disk(&pkb_root, &t_cmp);
    assert_eq!(fm_cmp_pass["status"].as_str(), Some("done"));
    assert_eq!(
        fm_cmp_pass["verdict_id"].as_str(),
        Some("hearsay-99999999")
    );
    assert_eq!(
        read_task_frontmatter_on_disk(&pkb_root, &t_cmp_child)["status"].as_str(),
        Some("done")
    );

    let feed_after_cmp_pass = call_tool_ok(
        port,
        17,
        "feed",
        json!({ "project": "alpha", "since_seq": 0, "limit": 100 }),
    );
    let cmp_released = feed_after_cmp_pass["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|ev| event_type_of(ev) == "task.released" && event_matches_id(ev, &t_cmp))
        .expect("clean complete_task must emit task.released");
    assert_eq!(
        cmp_released["verdict_id"].as_str(),
        Some("hearsay-99999999"),
        "complete_task task.released must carry verdict_id: {cmp_released}"
    );
}

#[test]
fn test_release_task_verdict_on_record_and_no_format_gate() {
    let (_temp_dir, pkb_root, db_path) = create_test_pkb();
    let mock = MockVerifier::start();
    let server = TestServer::start(
        &pkb_root,
        &db_path,
        &[("MEM_VERIFIER_URL", Some(&mock.url))],
    );
    let port = server.port;

    let t = call_tool_ok(
        port,
        1,
        "create_task",
        json!({
            "title": "Verdict On Record Task",
            "slug": "verdict-on-record",
            "project": "alpha",
            "status": "ready",
            "body": "## Ask\nOriginal ask: fix the widget.\n\n## Goal\nA later paraphrase.\n\n## Acceptance\n- [x] Widget fixed\n"
        }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    call_tool_ok(
        port,
        2,
        "claim_task",
        json!({ "id": t, "assignee": "builder-1" }),
    );

    // A. Incomplete check: never accepted, told plainly, task stays in progress.
    mock.push_response(200, hearsay_incomplete("judge timed out"));
    let err = call_tool_err_message(
        port,
        3,
        "release_task",
        json!({ "id": t, "status": "done", "summary": "Plain prose, not Argdown.", "wait": true }),
    );
    assert!(
        err.contains("could not run") && err.contains("NOT accepted"),
        "incomplete check must say the check could not run: {err}"
    );
    assert_eq!(
        read_task_frontmatter_on_disk(&pkb_root, &t)["status"].as_str(),
        Some("in_progress")
    );

    // B. Prose handback reaches the verifier (no format gate), sending claims only.
    mock.push_response(200, hearsay_clean("hearsay-abcd1234"));
    let ok = call_tool_ok(
        port,
        4,
        "release_task",
        json!({ "id": t, "status": "done", "summary": "I fixed the widget and ran the test.", "wait": true }),
    );
    assert_eq!(ok["status"].as_str(), Some("done"));
    assert_eq!(ok["verdict_id"].as_str(), Some("hearsay-abcd1234"));
    let req = mock.last_request();
    assert_eq!(
        req,
        json!({ "claims": "I fixed the widget and ran the test." })
    );

    // C. No verifier block is appended to the task body.
    let raw = read_task_raw_on_disk(&pkb_root, &t);
    assert!(
        !raw.contains("## Verifier Verdict"),
        "the verdict must not be written on the task: {raw}"
    );
}

#[test]
fn test_release_task_wait_true_failure_writes_critique_on_task() {
    let (_temp_dir, pkb_root, db_path) = create_test_pkb();
    let mock = MockVerifier::start();
    let server = TestServer::start(
        &pkb_root,
        &db_path,
        &[("MEM_VERIFIER_URL", Some(&mock.url))],
    );
    let port = server.port;

    let t = call_tool_ok(
        port,
        1,
        "create_task",
        json!({
            "title": "Sync Failure Critique Task",
            "slug": "sync-failure-critique",
            "project": "alpha",
            "status": "ready",
            "body": "## Ask\nFix it.\n\n## Acceptance\n- [x] Fixed\n"
        }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    call_tool_ok(
        port,
        2,
        "claim_task",
        json!({ "id": t, "assignee": "builder-1" }),
    );

    mock.push_response(
        200,
        hearsay_objected(
            "hearsay-beef0001",
            "logic",
            "[Fixed]: unsupported — nothing shown",
        ),
    );
    let err = call_tool_err_message(
        port,
        3,
        "release_task",
        json!({ "id": t, "status": "done", "summary": "All tests pass.", "wait": true }),
    );
    assert!(
        err.contains("objections") && err.contains("nothing shown"),
        "caller still gets the objections: {err}"
    );
    assert_eq!(
        read_task_frontmatter_on_disk(&pkb_root, &t)["status"].as_str(),
        Some("in_progress")
    );
    let raw = read_task_raw_on_disk(&pkb_root, &t);
    assert!(
        !raw.contains("## Verifier Critique"),
        "the critique must not be written on the task: {raw}"
    );
}

#[test]
fn test_release_task_summary_argdown_fallback() {
    let (_temp_dir, pkb_root, db_path) = create_test_pkb();
    let mock = MockVerifier::start();
    let server = TestServer::start(
        &pkb_root,
        &db_path,
        &[("MEM_VERIFIER_URL", Some(&mock.url))],
    );
    let port = server.port;

    let t_fallback = call_tool_ok(
        port,
        1,
        "create_task",
        json!({
            "title": "Summary Argdown Fallback Task",
            "slug": "summary-argdown-fallback",
            "project": "alpha",
            "status": "ready",
            "body": "## Ask\nVerify summary fallback.\n\n## Acceptance\n- [x] Verified\n"
        }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    call_tool_ok(
        port,
        2,
        "claim_task",
        json!({ "id": t_fallback, "assignee": "builder-1" }),
    );

    mock.push_response(200, hearsay_clean("hearsay-fb000001"));

    let summary_argdown = "[Fallback-Claim]: Completed summary fallback test.\n  +> [Evidence]: Verified tests locally.";
    let res = call_tool_ok(
        port,
        3,
        "release_task",
        json!({
            "id": t_fallback,
            "status": "done",
            "summary": summary_argdown,
            "wait": true
        }),
    );
    assert_eq!(res["status"].as_str(), Some("done"));
    assert_eq!(res["verdict_id"].as_str(), Some("hearsay-fb000001"));
    assert_eq!(mock.request_count(), 1);
    let req = mock.last_request();
    assert_eq!(req, json!({ "claims": summary_argdown }));
}

#[test]
fn test_release_task_two_phase_wait_false_settlement_and_locking() {
    let (_temp_dir, pkb_root, db_path) = create_test_pkb();
    let mock = MockVerifier::start();
    let server = TestServer::start(
        &pkb_root,
        &db_path,
        &[("MEM_VERIFIER_URL", Some(&mock.url))],
    );
    let port = server.port;

    let original_ask = "Implement two-phase asynchronous settlement.";
    let original_acceptance = "- [x] Phase 2 returns settling immediately";
    let original_sop = "Integration test passes end-to-end.";
    let t_up = call_tool_ok(
        port,
        1,
        "create_task",
        json!({
            "title": "Two Phase Upstream Task",
            "slug": "two-phase-up",
            "project": "alpha",
            "status": "ready",
            "body": format!("## Ask\n{original_ask}\n\n## Acceptance\n{original_acceptance}\n\n## Standard of Proof\n{original_sop}\n")
        }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    let t_down = call_tool_ok(
        port,
        2,
        "create_task",
        json!({
            "title": "Two Phase Downstream Task",
            "slug": "two-phase-down",
            "project": "alpha",
            "status": "ready",
            "depends_on": [t_up],
            "body": "## Ask\nBlocked downstream work.\n\n## Acceptance\n- [ ] Ready after upstream\n"
        }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    call_tool_ok(
        port,
        3,
        "claim_task",
        json!({ "id": t_up, "assignee": "builder-1" }),
    );

    let seed_feed = call_tool_ok(
        port,
        4,
        "feed",
        json!({ "project": "alpha", "since_seq": 0, "limit": 100 }),
    );
    let latest_seq = seed_feed["events"]
        .as_array()
        .unwrap()
        .last()
        .and_then(|e| e["seq"].as_u64())
        .unwrap_or(0);
    let mut sse = SseClient::connect(
        port,
        &format!("/events?project=alpha&since_seq={latest_seq}"),
    );

    // 1. Omitted wait (wait=false default) with gated Stage 2 objection
    let gate_revise = mock.push_gated_response(
        200,
        hearsay_objected(
            "hearsay-a51c0001",
            "logic",
            "[Gap]: Missing boundary check.\n  -> [Main]",
        ),
    );

    let settle_res = call_tool_ok(
        port,
        5,
        "release_task",
        json!({
            "id": t_up,
            "status": "done",
            "summary": "Submitting Phase 2 release for review",
            "handback": VALID_ARGDOWN_HANDBACK,
            "pr_url": "https://example.com/pr/70",
            "branch": "feat/two-phase"
        }),
    );
    assert_eq!(settle_res["status"].as_str(), Some("settling"));
    assert_eq!(settle_res["accepted"].as_bool(), Some(true));
    assert_eq!(settle_res["http_status"].as_u64(), Some(202));

    // Wait for background task to deliver HTTP POST to mock verifier while still gated in settling
    mock.wait_for_requests(1, IO_TIMEOUT);

    // Verify handback persisted & status=settling on disk
    let fm_settling = read_task_frontmatter_on_disk(&pkb_root, &t_up);
    assert_eq!(fm_settling["status"].as_str(), Some("settling"));
    let raw_settling = read_task_raw_on_disk(&pkb_root, &t_up);
    assert!(
        !raw_settling.contains("[Work-Completed]"),
        "handback must not be written to the task body"
    );

    // Verify downstream depends_on task remains blocked while upstream is settling
    let down_status = call_tool_ok(port, 6, "get_task_status", json!({ "id": t_down }));
    assert_eq!(down_status["blocked"].as_bool(), Some(true));
    assert_eq!(down_status["ready"].as_bool(), Some(false));

    // Verify claim_task, release_task, complete_task, and update_task status mutations are locked while settling
    let claim_locked = call_tool_err_message(
        port,
        7,
        "claim_task",
        json!({ "id": t_up, "assignee": "builder-2" }),
    );
    assert!(
        claim_locked.to_lowercase().contains("settling"),
        "claim_task must reject settling task: {claim_locked}"
    );
    let release_locked = call_tool_err_message(
        port,
        8,
        "release_task",
        json!({
            "id": t_up,
            "status": "done",
            "summary": "Duplicate release",
            "handback": VALID_ARGDOWN_HANDBACK
        }),
    );
    assert!(
        release_locked.to_lowercase().contains("settling"),
        "release_task must reject settling task: {release_locked}"
    );
    let complete_locked = call_tool_err_message(
        port,
        108,
        "complete_task",
        json!({
            "id": t_up,
            "completion_evidence": "Duplicate complete while settling"
        }),
    );
    assert!(
        complete_locked.to_lowercase().contains("settling"),
        "complete_task must reject settling task: {complete_locked}"
    );
    let update_locked = call_tool_err_message(
        port,
        109,
        "update_task",
        json!({
            "id": t_up,
            "status": "done",
            "completion_evidence": "Duplicate status update while settling"
        }),
    );
    assert!(
        update_locked.to_lowercase().contains("settling"),
        "update_task status mutation must reject settling task: {update_locked}"
    );
    let update_title_locked = call_tool_err_message(
        port,
        110,
        "update_task",
        json!({
            "id": t_up,
            "title": "Tampered title while settling",
            "body": "Tampered body while settling"
        }),
    );
    assert!(
        update_title_locked.to_lowercase().contains("settling"),
        "update_task title/body edit must reject settling task: {update_title_locked}"
    );
    let update_body_locked = call_tool_err_message(
        port,
        111,
        "update_body",
        json!({
            "id": t_up,
            "new_body": "---\nid: tampered\ntitle: Tampered\ntype: task\nstatus: done\n---\n\nTampered.\n",
            "preserve_frontmatter": false
        }),
    );
    assert!(
        update_body_locked.to_lowercase().contains("settling"),
        "update_body(preserve_frontmatter=false) must reject settling task: {update_body_locked}"
    );
    let edit_body_locked = call_tool_err_message(
        port,
        112,
        "edit_body",
        json!({
            "id": t_up,
            "old_str": "status: settling",
            "new_str": "status: done",
            "preserve_frontmatter": false
        }),
    );
    assert!(
        edit_body_locked.to_lowercase().contains("settling"),
        "edit_body(preserve_frontmatter=false) must reject settling task: {edit_body_locked}"
    );
    let delete_locked = call_tool_err_message(port, 113, "delete", json!({ "id": t_up }));
    assert!(
        delete_locked.to_lowercase().contains("settling"),
        "delete must reject settling task: {delete_locked}"
    );
    let manual_update_settling = call_tool_err_message(
        port,
        114,
        "update_task",
        json!({ "id": t_down, "status": "settling" }),
    );
    assert!(
        manual_update_settling.to_lowercase().contains("settling"),
        "manual update_task(status=\"settling\") must be rejected: {manual_update_settling}"
    );
    let manual_create_task_settling = call_tool_err_message(
        port,
        115,
        "create_task",
        json!({
            "title": "Manual Settling Task",
            "slug": "manual-settling-task",
            "project": "alpha",
            "status": "settling"
        }),
    );
    assert!(
        manual_create_task_settling
            .to_lowercase()
            .contains("settling"),
        "manual create_task(status=\"settling\") must be rejected: {manual_create_task_settling}"
    );
    let manual_create_settling = call_tool_err_message(
        port,
        116,
        "create",
        json!({
            "title": "Manual Settling Doc",
            "type": "task",
            "slug": "manual-settling-doc",
            "project": "alpha",
            "status": "settling"
        }),
    );
    assert!(
        manual_create_settling.to_lowercase().contains("settling"),
        "manual create(status=\"settling\") must be rejected: {manual_create_settling}"
    );

    // Verify claims-only payload reached mock verifier (omitting provider_override and harness fields)
    let req1 = mock.last_request();
    assert_eq!(
        req1,
        json!({ "claims": VALID_ARGDOWN_HANDBACK.trim() }),
        "verifier POST JSON must send only claims: {req1}"
    );

    // Release objection gate -> expect task.remanded on SSE, revert to in_progress, critique in event summary, verdict_id unstamped
    gate_revise.send(()).unwrap();
    let revise_frame = loop {
        let f = sse.next_frame(SSE_TIMEOUT);
        if f.event.as_deref() == Some("task.remanded") {
            break f;
        }
    };
    assert!(
        event_matches_id(&revise_frame.data, &t_up),
        "task.remanded must identify '{t_up}': {:?}",
        revise_frame.data
    );
    assert!(
        revise_frame.data["summary"]
            .as_str()
            .is_some_and(|s| !s.contains('\n')
                && s.contains("OBJECTIONS")
                && s.contains("Missing boundary check")),
        "task.remanded summary must include single-line critique: {:?}",
        revise_frame.data
    );
    assert!(
        revise_frame.data["artifacts"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v.as_str() == Some("https://example.com/pr/70"))),
        "task.remanded must retain artifacts: {:?}",
        revise_frame.data
    );

    // Confirm on-disk state after objection remand
    let fm_after_revise = read_task_frontmatter_on_disk(&pkb_root, &t_up);
    assert_eq!(fm_after_revise["status"].as_str(), Some("in_progress"));
    assert!(
        fm_after_revise
            .get("verdict_id")
            .is_none_or(|v| v.is_null()),
        "objection remand must leave verdict_id unstamped so re-release can pass: {fm_after_revise}"
    );
    assert!(
        fm_after_revise.get("reason").is_none(),
        "objection remand must not stamp the critique on frontmatter: {fm_after_revise}"
    );
    let raw_after_revise = read_task_raw_on_disk(&pkb_root, &t_up);
    assert!(
        !raw_after_revise.contains("## Verifier Critique"),
        "objection remand must not write a critique into the task body"
    );
    let down_after_revise = call_tool_ok(port, 9, "get_task_status", json!({ "id": t_down }));
    assert_eq!(down_after_revise["blocked"].as_bool(), Some(true));

    // 2. Re-release with Stage 1 restate gaps -> reverts to in_progress, stamps no verdict_id, emits task.remanded
    mock.push_response(
        200,
        hearsay_restate_gaps(
            "hearsay-a51c0002",
            "[Defect]: Missing negative path proof.\n  -> [Main]",
        ),
    );
    let fail_settle = call_tool_ok(
        port,
        10,
        "release_task",
        json!({
            "id": t_up,
            "status": "done",
            "summary": "Second attempt before final pass",
            "handback": VALID_ARGDOWN_HANDBACK
        }),
    );
    assert_eq!(fail_settle["status"].as_str(), Some("settling"));
    let fail_frame = loop {
        let f = sse.next_frame(SSE_TIMEOUT);
        if f.event.as_deref() == Some("task.remanded") {
            break f;
        }
    };
    assert!(event_matches_id(&fail_frame.data, &t_up));
    assert!(
        fail_frame.data["summary"]
            .as_str()
            .is_some_and(|s| s.contains("Missing negative path proof")),
        "restate-gap task.remanded summary must include critique: {:?}",
        fail_frame.data
    );
    let fm_after_fail = read_task_frontmatter_on_disk(&pkb_root, &t_up);
    assert_eq!(fm_after_fail["status"].as_str(), Some("in_progress"));
    assert!(fm_after_fail.get("verdict_id").is_none_or(|v| v.is_null()));

    // 3. Re-release with clean check -> transitions settling -> done, stamps verdict_id, emits task.done + task.ready
    mock.push_response(200, hearsay_clean("hearsay-a51c0003"));
    let pass_settle = call_tool_ok(
        port,
        11,
        "release_task",
        json!({
            "id": t_up,
            "status": "done",
            "summary": "Final clean release",
            "handback": VALID_ARGDOWN_HANDBACK
        }),
    );
    assert_eq!(pass_settle["status"].as_str(), Some("settling"));

    let mut saw_done = false;
    let mut saw_ready = false;
    let wait_done = Instant::now();
    while !(saw_done && saw_ready) && wait_done.elapsed() < SSE_TIMEOUT {
        let f = sse.next_frame(SSE_TIMEOUT);
        if f.event.as_deref() == Some("task.done") && event_matches_id(&f.data, &t_up) {
            assert_eq!(f.data["verdict_id"].as_str(), Some("hearsay-a51c0003"));
            assert!(
                f.data["summary"]
                    .as_str()
                    .is_some_and(|s| s.contains("(CLEAN)")),
                "task.done summary must note CLEAN: {:?}",
                f.data
            );
            saw_done = true;
        } else if f.event.as_deref() == Some("task.ready") && event_matches_id(&f.data, &t_down) {
            saw_ready = true;
        }
    }
    assert!(saw_done, "clean async settlement must emit SSE task.done");
    assert!(
        saw_ready,
        "clean async settlement must emit SSE task.ready for downstream depends_on task"
    );

    let fm_after_pass = read_task_frontmatter_on_disk(&pkb_root, &t_up);
    assert_eq!(fm_after_pass["status"].as_str(), Some("done"));
    assert_eq!(
        fm_after_pass["verdict_id"].as_str(),
        Some("hearsay-a51c0003")
    );
    let down_after_pass = call_tool_ok(port, 12, "get_task_status", json!({ "id": t_down }));
    assert_eq!(down_after_pass["blocked"].as_bool(), Some(false));
    assert_eq!(down_after_pass["ready"].as_bool(), Some(true));

    // 4. Incomplete Stage 2 lens under wait=false remands as UNAVAILABLE with lens timeout detail
    let t_incomplete_async = call_tool_ok(
        port,
        13,
        "create_task",
        json!({
            "title": "Two Phase Incomplete Lens Task",
            "slug": "two-phase-incomplete",
            "project": "alpha",
            "status": "ready",
            "body": "## Ask\nTest incomplete async settlement.\n\n## Acceptance\n- [x] Verified\n"
        }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    call_tool_ok(
        port,
        14,
        "claim_task",
        json!({ "id": t_incomplete_async, "assignee": "builder-1" }),
    );
    mock.push_response(
        200,
        json!({
            "ref_id": "hearsay-a51c0004",
            "clean": false,
            "format_valid": true,
            "incomplete": true,
            "argdown": "[Main]: ok\n\n[Check-Incomplete-axioms]: timeout",
            "module_findings": [
                { "module_id": "logic", "status": "COMPLETED", "objections_argdown": null, "error_detail": null },
                { "module_id": "axioms", "status": "TIMEOUT", "objections_argdown": null, "error_detail": "module timed out after 50000 ms" }
            ]
        }),
    );
    let inc_res = call_tool_ok(
        port,
        15,
        "release_task",
        json!({
            "id": t_incomplete_async,
            "status": "done",
            "summary": "Incomplete async settlement",
            "handback": VALID_ARGDOWN_HANDBACK
        }),
    );
    assert_eq!(inc_res["status"].as_str(), Some("settling"));

    let inc_remand_frame = loop {
        let f = sse.next_frame(SSE_TIMEOUT);
        if f.event.as_deref() == Some("task.remanded")
            && event_matches_id(&f.data, &t_incomplete_async)
        {
            break f;
        }
    };
    assert!(
        inc_remand_frame.data["summary"]
            .as_str()
            .is_some_and(|s| s.contains("UNAVAILABLE") && s.contains("axioms (TIMEOUT)")),
        "incomplete lens remand summary must report UNAVAILABLE and lens timeout: {:?}",
        inc_remand_frame.data
    );
    let fm_inc_async = read_task_frontmatter_on_disk(&pkb_root, &t_incomplete_async);
    assert_eq!(fm_inc_async["status"].as_str(), Some("in_progress"));
    assert!(fm_inc_async.get("verdict_id").is_none_or(|v| v.is_null()));
}

#[test]
fn test_release_task_adhoc_wait_false_settlement() {
    let (_temp_dir, pkb_root, db_path) = create_test_pkb();
    let mock = MockVerifier::start();
    let server = TestServer::start(
        &pkb_root,
        &db_path,
        &[("MEM_VERIFIER_URL", Some(&mock.url))],
    );
    let port = server.port;

    let mut sse = SseClient::connect(port, "/events?project=alpha&since_seq=0");
    mock.push_response(200, hearsay_clean("hearsay-ad0c0001"));

    let res = call_tool_ok(
        port,
        1,
        "release_task",
        json!({
            "project": "alpha",
            "status": "done",
            "summary": "Ad-hoc async settlement",
            "handback": VALID_ARGDOWN_HANDBACK,
            "pr_url": "https://example.com/pr/77",
            "body": "## Ask\nShip ad-hoc async deliverable.\n\n## Acceptance\n- [x] Verified\n"
        }),
    );
    let created_id = res["created_id"]
        .as_str()
        .expect("ad-hoc wait=false release must return created_id")
        .to_string();
    assert_eq!(res["status"].as_str(), Some("settling"));
    assert_eq!(res["accepted"].as_bool(), Some(true));
    assert_eq!(res["http_status"].as_u64(), Some(202));

    let mut saw_created = false;
    let mut saw_done = false;
    let started = Instant::now();
    while !(saw_created && saw_done) && started.elapsed() < SSE_TIMEOUT {
        let f = sse.next_frame(SSE_TIMEOUT);
        if f.event.as_deref() == Some("task.created") && event_matches_id(&f.data, &created_id) {
            saw_created = true;
        } else if f.event.as_deref() == Some("task.done") && event_matches_id(&f.data, &created_id)
        {
            assert_eq!(f.data["verdict_id"].as_str(), Some("hearsay-ad0c0001"));
            saw_done = true;
        }
    }
    assert!(saw_created, "ad-hoc wait=false must emit task.created");
    assert!(saw_done, "ad-hoc wait=false clean check must emit task.done");

    let fm = read_task_frontmatter_on_disk(&pkb_root, &created_id);
    assert_eq!(fm["status"].as_str(), Some("done"));
    assert_eq!(fm["verdict_id"].as_str(), Some("hearsay-ad0c0001"));
}

fn find_task_path_on_disk(pkb_root: &Path, task_id: &str) -> PathBuf {
    let mut files = Vec::new();
    collect_md_files(pkb_root, &mut files);
    for path in files {
        let raw = std::fs::read_to_string(&path).expect("read markdown file");
        let Some(rest) = raw.strip_prefix("---\n") else {
            continue;
        };
        let Some(end) = rest.find("\n---") else {
            continue;
        };
        let val: Value = serde_yaml::from_str(&rest[..end]).unwrap();
        if val.get("id").and_then(|v| v.as_str()) == Some(task_id) {
            return path;
        }
    }
    panic!(
        "task '{task_id}' markdown file not found under {}",
        pkb_root.display()
    );
}

#[test]
fn test_release_task_wait_false_recursive_cascade_fail_open_and_unreachable_remand() {
    let (_temp_dir, pkb_root, db_path) = create_test_pkb();
    let mock = MockVerifier::start();
    let srv_mock = TestServer::start(
        &pkb_root,
        &db_path,
        &[("MEM_VERIFIER_URL", Some(&mock.url))],
    );
    let port = srv_mock.port;
    let mut sse = SseClient::connect(port, "/events?project=alpha&since_seq=0");

    // 1. wait=false + recursive=true + PASS -> cascade-closes children before task.done
    let rec_parent = call_tool_ok(
        port,
        1,
        "create_task",
        json!({
            "title": "Async Recursive Parent",
            "slug": "async-rec-parent",
            "project": "alpha",
            "status": "ready",
            "body": "## Ask\nClose parent and child asynchronously.\n\n## Acceptance\n- [x] Verified\n"
        }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    let rec_child = call_tool_ok(
        port,
        2,
        "create_task",
        json!({
            "title": "Async Recursive Child",
            "slug": "async-rec-child",
            "project": "alpha",
            "parent": rec_parent,
            "status": "ready",
            "body": "Open child task."
        }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    call_tool_ok(
        port,
        3,
        "claim_task",
        json!({ "id": rec_parent, "assignee": "builder-1" }),
    );
    mock.push_response(200, hearsay_clean("hearsay-0ec00001"));
    let rec_res = call_tool_ok(
        port,
        4,
        "release_task",
        json!({
            "id": rec_parent,
            "status": "done",
            "recursive": true,
            "summary": "Async recursive close",
            "handback": VALID_ARGDOWN_HANDBACK
        }),
    );
    assert_eq!(rec_res["status"].as_str(), Some("settling"));
    let rec_done = loop {
        let f = sse.next_frame(SSE_TIMEOUT);
        if f.event.as_deref() == Some("task.done") && event_matches_id(&f.data, &rec_parent) {
            break f;
        }
    };
    assert_eq!(
        rec_done.data["verdict_id"].as_str(),
        Some("hearsay-0ec00001")
    );
    assert_eq!(
        read_task_frontmatter_on_disk(&pkb_root, &rec_parent)["status"].as_str(),
        Some("done")
    );
    assert_eq!(
        read_task_frontmatter_on_disk(&pkb_root, &rec_child)["status"].as_str(),
        Some("done"),
        "wait=false recursive=true PASS must cascade-close child to done"
    );

    // 2. wait=false + recursive=true where cascade fails (child removed before PASS completes)
    //    -> must revert parent settling -> in_progress and emit task.remanded (NEVER task.done!)
    let fail_parent = call_tool_ok(
        port,
        5,
        "create_task",
        json!({
            "title": "Async Cascade Fail Parent",
            "slug": "async-cascade-fail-parent",
            "project": "alpha",
            "status": "ready",
            "body": "## Ask\nTest cascade failure rollback.\n\n## Acceptance\n- [x] Verified\n"
        }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    let fail_child = call_tool_ok(
        port,
        6,
        "create_task",
        json!({
            "title": "Async Cascade Fail Child",
            "slug": "async-cascade-fail-child",
            "project": "alpha",
            "parent": fail_parent,
            "status": "ready",
            "body": "Child whose backing file will vanish mid-flight."
        }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    call_tool_ok(
        port,
        7,
        "claim_task",
        json!({ "id": fail_parent, "assignee": "builder-1" }),
    );
    let gate_cascade_pass =
        mock.push_gated_response(200, hearsay_clean("hearsay-0ec00002"));
    let calls_before = mock.request_count();
    let fail_settle = call_tool_ok(
        port,
        8,
        "release_task",
        json!({
            "id": fail_parent,
            "status": "done",
            "recursive": true,
            "summary": "Cascade failure rollback test",
            "handback": VALID_ARGDOWN_HANDBACK
        }),
    );
    assert_eq!(fail_settle["status"].as_str(), Some("settling"));
    mock.wait_for_requests(calls_before + 1, IO_TIMEOUT);

    // Delete child file on disk while parent is gated in settling so cascade fails
    let fail_child_path = find_task_path_on_disk(&pkb_root, &fail_child);
    std::fs::remove_file(&fail_child_path).expect("remove child file to force cascade error");
    gate_cascade_pass.send(()).unwrap();

    let remand_frame = loop {
        let f = sse.next_frame(SSE_TIMEOUT);
        if event_matches_id(&f.data, &fail_parent) {
            if f.event.as_deref() == Some("task.done") {
                panic!(
                    "parent must NOT emit task.done when cascade close fails: {:?}",
                    f.data
                );
            }
            if f.event.as_deref() == Some("task.remanded") {
                break f;
            }
        }
    };
    assert!(
        remand_frame.data["summary"]
            .as_str()
            .is_some_and(|s| s.contains("SETTLEMENT_ERROR") || s.contains("recursively close")),
        "cascade failure remand summary must surface error: {:?}",
        remand_frame.data
    );
    let fm_cascade_fail = read_task_frontmatter_on_disk(&pkb_root, &fail_parent);
    assert_eq!(fm_cascade_fail["status"].as_str(), Some("in_progress"));
    assert!(
        fm_cascade_fail
            .get("verdict_id")
            .is_none_or(|v| v.is_null()),
        "failed cascade settlement must leave verdict_id unstamped: {fm_cascade_fail}"
    );
    srv_mock.stop();

    // 3. Unreachable verifier with wait=false and FAIL_OPEN unset -> reverts to in_progress + task.remanded
    let dead_listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    let dead_port = dead_listener.local_addr().unwrap().port();
    drop(dead_listener);
    let dead_url = format!("http://127.0.0.1:{dead_port}/verify");

    let srv_closed = TestServer::start(
        &pkb_root,
        &db_path,
        &[("MEM_VERIFIER_URL", Some(&dead_url))],
    );
    let mut sse_closed = SseClient::connect(srv_closed.port, "/events?project=alpha&since_seq=0");
    let t_unreach = call_tool_ok(
        srv_closed.port,
        20,
        "create_task",
        json!({
            "title": "Async Unreachable Verifier Task",
            "slug": "async-unreachable-verifier",
            "project": "alpha",
            "status": "ready",
            "body": "## Ask\nTest unreachable wait=false.\n\n## Acceptance\n- [x] Verified\n"
        }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    call_tool_ok(
        srv_closed.port,
        21,
        "claim_task",
        json!({ "id": t_unreach, "assignee": "builder-1" }),
    );
    let unreach_res = call_tool_ok(
        srv_closed.port,
        22,
        "release_task",
        json!({
            "id": t_unreach,
            "status": "done",
            "summary": "Unreachable wait=false test",
            "handback": VALID_ARGDOWN_HANDBACK
        }),
    );
    assert_eq!(unreach_res["status"].as_str(), Some("settling"));
    let unreach_remand = loop {
        let f = sse_closed.next_frame(SSE_TIMEOUT);
        if f.event.as_deref() == Some("task.remanded") && event_matches_id(&f.data, &t_unreach) {
            break f;
        }
    };
    assert!(
        unreach_remand.data["summary"]
            .as_str()
            .is_some_and(|s| s.contains("UNAVAILABLE")),
        "unreachable wait=false must remand with error summary: {:?}",
        unreach_remand.data
    );
    let fm_unreach = read_task_frontmatter_on_disk(&pkb_root, &t_unreach);
    assert_eq!(fm_unreach["status"].as_str(), Some("in_progress"));
    assert!(fm_unreach.get("verdict_id").is_none_or(|v| v.is_null()));
    srv_closed.stop();

    // 4. Unreachable verifier with wait=false and MEM_VERIFIER_FAIL_OPEN=true -> settles to done + task.done without verdict_id
    let srv_open = TestServer::start(
        &pkb_root,
        &db_path,
        &[
            ("MEM_VERIFIER_URL", Some(&dead_url)),
            ("MEM_VERIFIER_FAIL_OPEN", Some("true")),
        ],
    );
    let mut sse_open = SseClient::connect(srv_open.port, "/events?project=alpha&since_seq=0");
    let open_res = call_tool_ok(
        srv_open.port,
        30,
        "release_task",
        json!({
            "id": t_unreach,
            "status": "done",
            "summary": "Fail-open wait=false test",
            "handback": VALID_ARGDOWN_HANDBACK
        }),
    );
    assert_eq!(open_res["status"].as_str(), Some("settling"));
    let open_done = loop {
        let f = sse_open.next_frame(SSE_TIMEOUT);
        if f.event.as_deref() == Some("task.done") && event_matches_id(&f.data, &t_unreach) {
            break f;
        }
    };
    assert!(open_done.data.get("verdict_id").is_none_or(|v| v.is_null()));
    let fm_open = read_task_frontmatter_on_disk(&pkb_root, &t_unreach);
    assert_eq!(fm_open["status"].as_str(), Some("done"));
    assert!(fm_open.get("verdict_id").is_none_or(|v| v.is_null()));
}

#[test]
fn test_release_task_wait_false_atomic_cascade_and_parent_rollback() {
    let (_temp_dir, pkb_root, db_path) = create_test_pkb();
    let mock = MockVerifier::start();
    let srv = TestServer::start(
        &pkb_root,
        &db_path,
        &[("MEM_VERIFIER_URL", Some(&mock.url))],
    );
    let port = srv.port;
    let mut sse = SseClient::connect(port, "/events?project=alpha&since_seq=0");

    // 1. Multi-child (>= 2 descendants) partial cascade failure:
    //    child 1 is updated on disk first, child 2 is read-only so update fails ->
    //    child 1 MUST roll back to "ready" on disk & in the graph, and parent reverts settling -> in_progress + task.remanded.
    let p1 = call_tool_ok(
        port,
        1,
        "create_task",
        json!({
            "title": "Atomic Multi-Child Partial Fail Parent",
            "slug": "atomic-multi-partial-parent",
            "project": "alpha",
            "status": "ready",
            "body": "## Ask\nVerify atomic rollback on partial multi-child cascade.\n\n## Acceptance\n- [x] Verified\n"
        }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    let c1_a = call_tool_ok(
        port,
        2,
        "create_task",
        json!({
            "title": "Atomic Child A",
            "slug": "atomic-child-a",
            "project": "alpha",
            "parent": p1,
            "status": "ready",
            "body": "Child A ready."
        }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    let c1_b = call_tool_ok(
        port,
        3,
        "create_task",
        json!({
            "title": "Atomic Child B",
            "slug": "atomic-child-b",
            "project": "alpha",
            "parent": p1,
            "status": "ready",
            "body": "Child B ready."
        }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    let (first_child_id, second_child_id) = if c1_a < c1_b {
        (c1_a.clone(), c1_b.clone())
    } else {
        (c1_b.clone(), c1_a.clone())
    };
    call_tool_ok(
        port,
        4,
        "claim_task",
        json!({ "id": p1, "assignee": "builder-1" }),
    );

    let gate_partial = mock.push_gated_response(200, hearsay_clean("hearsay-ca5c0001"));
    let calls_before_1 = mock.request_count();
    let settle_p1 = call_tool_ok(
        port,
        5,
        "release_task",
        json!({
            "id": p1,
            "status": "done",
            "recursive": true,
            "summary": "Partial cascade rollback test",
            "handback": VALID_ARGDOWN_HANDBACK
        }),
    );
    assert_eq!(settle_p1["status"].as_str(), Some("settling"));
    mock.wait_for_requests(calls_before_1 + 1, IO_TIMEOUT);

    // Make the lexicographically second child read-only while gated in settling so child 1 writes
    // "done" on disk before child 2 fails, forcing rollback of child 1.
    let second_child_path = find_task_path_on_disk(&pkb_root, &second_child_id);
    let orig_perms = std::fs::metadata(&second_child_path).unwrap().permissions();
    let mut readonly_perms = orig_perms.clone();
    readonly_perms.set_readonly(true);
    std::fs::set_permissions(&second_child_path, readonly_perms).unwrap();

    gate_partial.send(()).unwrap();

    let remand_p1 = loop {
        let f = sse.next_frame(SSE_TIMEOUT);
        if event_matches_id(&f.data, &p1) {
            if f.event.as_deref() == Some("task.done") {
                let _ = std::fs::set_permissions(&second_child_path, orig_perms);
                panic!(
                    "parent '{p1}' must NOT emit task.done on partial cascade failure: {:?}",
                    f.data
                );
            }
            if f.event.as_deref() == Some("task.remanded") {
                break f;
            }
        }
    };
    assert!(
        remand_p1.data["summary"]
            .as_str()
            .is_some_and(|s| s.contains("SETTLEMENT_ERROR") || s.contains("recursively close")),
        "partial cascade remand summary must surface error: {:?}",
        remand_p1.data
    );

    // Both children remain "ready" on disk AND in the live graph (never "done")
    assert_eq!(
        read_task_frontmatter_on_disk(&pkb_root, &first_child_id)["status"].as_str(),
        Some("ready"),
        "child 1 '{first_child_id}' must roll back to ready on disk after child 2 failure"
    );
    assert_eq!(
        read_task_frontmatter_on_disk(&pkb_root, &second_child_id)["status"].as_str(),
        Some("ready"),
        "child 2 '{second_child_id}' must remain ready on disk"
    );
    for child_id in [&first_child_id, &second_child_id] {
        let st = call_tool_ok(port, 6, "get_task_status", json!({ "id": child_id }));
        assert_eq!(
            st["status"].as_str(),
            Some("ready"),
            "child '{child_id}' must be ready in graph after rollback: {st}"
        );
        assert_eq!(
            st["ready"].as_bool(),
            Some(true),
            "child '{child_id}' must report ready=true in graph after rollback: {st}"
        );
    }

    // Restore write permission for cleanup
    std::fs::set_permissions(&second_child_path, orig_perms).unwrap();

    let fm_p1 = read_task_frontmatter_on_disk(&pkb_root, &p1);
    assert_eq!(fm_p1["status"].as_str(), Some("in_progress"));
    assert!(fm_p1.get("verdict_id").is_none_or(|v| v.is_null()));
    let raw_p1 = read_task_raw_on_disk(&pkb_root, &p1);
    assert!(
        !raw_p1.contains("## Release: done"),
        "remanded parent '{p1}' must not retain '## Release: done': {raw_p1}"
    );
    assert!(
        !raw_p1.contains("## Verifier Critique"),
        "remanded parent '{p1}' must not gain a critique section: {raw_p1}"
    );
    let p1_graph = call_tool_ok(port, 7, "get_task_status", json!({ "id": p1 }));
    assert_eq!(p1_graph["status"].as_str(), Some("in_progress"));

    // 2. Multi-child partial failure when second child is deleted mid-flight ->
    //    pre-flight snapshot aborts before child 1 is touched; child 1 stays ready on disk & graph.
    let p2 = call_tool_ok(
        port,
        8,
        "create_task",
        json!({
            "title": "Atomic Multi-Child Deleted Second Parent",
            "slug": "atomic-multi-deleted-parent",
            "project": "alpha",
            "status": "ready",
            "body": "## Ask\nVerify pre-flight snapshot abort when one of two children vanishes.\n\n## Acceptance\n- [x] Verified\n"
        }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    let c2_a = call_tool_ok(
        port,
        9,
        "create_task",
        json!({
            "title": "Deleted Test Child A",
            "slug": "deleted-test-child-a",
            "project": "alpha",
            "parent": p2,
            "status": "ready",
            "body": "Child A."
        }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    let c2_b = call_tool_ok(
        port,
        10,
        "create_task",
        json!({
            "title": "Deleted Test Child B",
            "slug": "deleted-test-child-b",
            "project": "alpha",
            "parent": p2,
            "status": "ready",
            "body": "Child B."
        }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    let (keep_id, drop_id) = if c2_a < c2_b {
        (c2_a, c2_b)
    } else {
        (c2_b, c2_a)
    };
    call_tool_ok(
        port,
        11,
        "claim_task",
        json!({ "id": p2, "assignee": "builder-1" }),
    );
    let gate_deleted = mock.push_gated_response(200, hearsay_clean("hearsay-ca5c0002"));
    let calls_before_2 = mock.request_count();
    let settle_p2 = call_tool_ok(
        port,
        12,
        "release_task",
        json!({
            "id": p2,
            "status": "done",
            "recursive": true,
            "summary": "Deleted second child cascade test",
            "handback": VALID_ARGDOWN_HANDBACK
        }),
    );
    assert_eq!(settle_p2["status"].as_str(), Some("settling"));
    mock.wait_for_requests(calls_before_2 + 1, IO_TIMEOUT);

    let drop_path = find_task_path_on_disk(&pkb_root, &drop_id);
    std::fs::remove_file(&drop_path).expect("delete second child while settling");
    gate_deleted.send(()).unwrap();

    let remand_p2 = loop {
        let f = sse.next_frame(SSE_TIMEOUT);
        if event_matches_id(&f.data, &p2) {
            if f.event.as_deref() == Some("task.done") {
                panic!(
                    "parent '{p2}' must NOT emit task.done when child 2 vanished: {:?}",
                    f.data
                );
            }
            if f.event.as_deref() == Some("task.remanded") {
                break f;
            }
        }
    };
    assert!(
        remand_p2.data["summary"]
            .as_str()
            .is_some_and(|s| s.contains("SETTLEMENT_ERROR") || s.contains("recursively close")),
        "deleted child remand summary must surface error: {:?}",
        remand_p2.data
    );
    assert_eq!(
        read_task_frontmatter_on_disk(&pkb_root, &keep_id)["status"].as_str(),
        Some("ready"),
        "surviving child '{keep_id}' must stay ready on disk"
    );
    let keep_graph = call_tool_ok(port, 13, "get_task_status", json!({ "id": keep_id }));
    assert_eq!(keep_graph["status"].as_str(), Some("ready"));
    assert_eq!(keep_graph["ready"].as_bool(), Some(true));
    assert_eq!(
        read_task_frontmatter_on_disk(&pkb_root, &p2)["status"].as_str(),
        Some("in_progress")
    );
    assert!(!read_task_raw_on_disk(&pkb_root, &p2).contains("## Release: done"));

    // 3. Post-cascade parent failure (verdict_id conflict on parent after both descendants cascade) ->
    //    rolls back BOTH closed descendants to "ready" on disk & in the graph,
    //    leaves ZERO "## Release: done" block on parent, and reverts parent settling -> in_progress + task.remanded.
    let p3 = call_tool_ok(
        port,
        14,
        "create_task",
        json!({
            "title": "Post-Cascade Parent Verdict Conflict",
            "slug": "post-cascade-verdict-conflict",
            "project": "alpha",
            "status": "ready",
            "body": "## Ask\nVerify post-cascade descendant rollback on parent failure.\n\n## Acceptance\n- [x] Verified\n"
        }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    let c3_a = call_tool_ok(
        port,
        15,
        "create_task",
        json!({
            "title": "Post-Cascade Child A",
            "slug": "post-cascade-child-a",
            "project": "alpha",
            "parent": p3,
            "status": "ready",
            "body": "Post-cascade child A."
        }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    let c3_b = call_tool_ok(
        port,
        16,
        "create_task",
        json!({
            "title": "Post-Cascade Child B",
            "slug": "post-cascade-child-b",
            "project": "alpha",
            "parent": p3,
            "status": "ready",
            "body": "Post-cascade child B."
        }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    call_tool_ok(
        port,
        17,
        "claim_task",
        json!({ "id": p3, "assignee": "builder-1" }),
    );

    let gate_conflict = mock.push_gated_response(200, hearsay_clean("hearsay-ca5c0003"));
    let calls_before_3 = mock.request_count();
    let settle_p3 = call_tool_ok(
        port,
        18,
        "release_task",
        json!({
            "id": p3,
            "status": "done",
            "recursive": true,
            "summary": "Post-cascade parent failure test",
            "handback": VALID_ARGDOWN_HANDBACK
        }),
    );
    assert_eq!(settle_p3["status"].as_str(), Some("settling"));
    mock.wait_for_requests(calls_before_3 + 1, IO_TIMEOUT);

    // Inject conflicting verdict_id into parent frontmatter on disk while gated in settling.
    // Descendants cascade to done, then parent update_document_from_settling fails before
    // append_raw_block_unchecked -> all descendants roll back and parent has zero Release: done.
    let p3_path = find_task_path_on_disk(&pkb_root, &p3);
    let p3_raw_settling = std::fs::read_to_string(&p3_path).unwrap();
    let p3_injected = p3_raw_settling.replacen(
        "status: settling\n",
        "status: settling\nverdict_id: verdict-existing-conflict\n",
        1,
    );
    assert_ne!(
        p3_raw_settling, p3_injected,
        "failed to inject conflicting verdict_id into settling parent"
    );
    std::fs::write(&p3_path, p3_injected).unwrap();

    gate_conflict.send(()).unwrap();

    let remand_p3 = loop {
        let f = sse.next_frame(SSE_TIMEOUT);
        if event_matches_id(&f.data, &p3) {
            if f.event.as_deref() == Some("task.done") {
                panic!(
                    "parent '{p3}' must NOT emit task.done on verdict_id conflict: {:?}",
                    f.data
                );
            }
            if f.event.as_deref() == Some("task.remanded") {
                break f;
            }
        }
    };
    assert!(
        remand_p3.data["summary"]
            .as_str()
            .is_some_and(|s| s.contains("SETTLEMENT_ERROR") || s.contains("verdict_id")),
        "post-cascade conflict remand summary must surface error: {:?}",
        remand_p3.data
    );

    for child_id in [&c3_a, &c3_b] {
        assert_eq!(
            read_task_frontmatter_on_disk(&pkb_root, child_id)["status"].as_str(),
            Some("ready"),
            "descendant '{child_id}' must roll back to ready on disk after parent failure"
        );
        let child_graph = call_tool_ok(port, 19, "get_task_status", json!({ "id": child_id }));
        assert_eq!(
            child_graph["status"].as_str(),
            Some("ready"),
            "descendant '{child_id}' must roll back to ready in graph after parent failure: {child_graph}"
        );
        assert_eq!(
            child_graph["ready"].as_bool(),
            Some(true),
            "descendant '{child_id}' must report ready=true in graph after rollback: {child_graph}"
        );
    }

    let fm_p3 = read_task_frontmatter_on_disk(&pkb_root, &p3);
    assert_eq!(fm_p3["status"].as_str(), Some("in_progress"));
    let raw_p3 = read_task_raw_on_disk(&pkb_root, &p3);
    assert!(
        !raw_p3.contains("## Release: done"),
        "post-cascade remanded parent '{p3}' must contain ZERO '## Release: done' blocks: {raw_p3}"
    );
    assert!(
        !raw_p3.contains("## Verifier Critique"),
        "post-cascade remanded parent '{p3}' must not gain a critique section: {raw_p3}"
    );
    let p3_graph = call_tool_ok(port, 20, "get_task_status", json!({ "id": p3 }));
    assert_eq!(p3_graph["status"].as_str(), Some("in_progress"));
}

#[test]
fn test_reopened_task_release_keeps_verdict_history_and_refuses_before_verifier() {
    let (_temp_dir, pkb_root, db_path) = create_test_pkb();
    let mock = MockVerifier::start();
    let srv = TestServer::start(
        &pkb_root,
        &db_path,
        &[("MEM_VERIFIER_URL", Some(&mock.url))],
    );
    let port = srv.port;
    let mut sse = SseClient::connect(port, "/events?project=alpha&since_seq=0");

    // 1. Async (wait=false) release -> done (v1) -> reopen -> claim -> release -> done (v2)
    let t_async = call_tool_ok(
        port,
        1,
        "create_task",
        json!({
            "title": "Reopened Async Task",
            "slug": "reopened-async-task",
            "project": "alpha",
            "status": "ready",
            "body": "## Ask\nVerify reopened async task keeps both verdicts.\n\n## Acceptance\n- [x] Done\n"
        }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    call_tool_ok(
        port,
        2,
        "claim_task",
        json!({ "id": t_async, "assignee": "builder-1" }),
    );
    mock.push_response(200, hearsay_clean("hearsay-a1000001"));
    let r1 = call_tool_ok(
        port,
        3,
        "release_task",
        json!({
            "id": t_async,
            "status": "done",
            "summary": "First async release",
            "handback": VALID_ARGDOWN_HANDBACK
        }),
    );
    assert_eq!(r1["status"].as_str(), Some("settling"));
    loop {
        let f = sse.next_frame(SSE_TIMEOUT);
        if f.event.as_deref() == Some("task.done") && event_matches_id(&f.data, &t_async) {
            assert_eq!(f.data["verdict_id"].as_str(), Some("hearsay-a1000001"));
            break;
        }
    }
    let fm_v1 = read_task_frontmatter_on_disk(&pkb_root, &t_async);
    assert_eq!(fm_v1["verdict_id"].as_str(), Some("hearsay-a1000001"));

    // Reopen done -> ready retires hearsay-a1000001 to verdict_history
    call_tool_ok(
        port,
        4,
        "update_task",
        json!({ "id": t_async, "status": "ready" }),
    );
    let fm_reopened = read_task_frontmatter_on_disk(&pkb_root, &t_async);
    assert!(fm_reopened.get("verdict_id").is_none_or(|v| v.is_null()));
    assert_eq!(fm_reopened["verdict_history"], json!(["hearsay-a1000001"]));

    call_tool_ok(
        port,
        5,
        "claim_task",
        json!({ "id": t_async, "assignee": "builder-2" }),
    );
    mock.push_response(200, hearsay_clean("hearsay-a1000002"));
    let r2 = call_tool_ok(
        port,
        6,
        "release_task",
        json!({
            "id": t_async,
            "status": "done",
            "summary": "Second async release",
            "handback": VALID_ARGDOWN_HANDBACK
        }),
    );
    assert_eq!(r2["status"].as_str(), Some("settling"));
    loop {
        let f = sse.next_frame(SSE_TIMEOUT);
        if f.event.as_deref() == Some("task.done") && event_matches_id(&f.data, &t_async) {
            assert_eq!(f.data["verdict_id"].as_str(), Some("hearsay-a1000002"));
            break;
        }
    }

    let got_async = call_tool_ok(port, 7, "get_task", json!({ "id": t_async }));
    assert_eq!(
        got_async["frontmatter"]["verdict_id"],
        json!("hearsay-a1000002")
    );
    assert_eq!(
        got_async["frontmatter"]["verdict_history"],
        json!(["hearsay-a1000001"])
    );
    // Manual verdict_history edits via update_task and update_body are rejected
    let upd_hist_err = call_tool_err_message(
        port,
        8,
        "update_task",
        json!({ "id": t_async, "verdict_history": ["tampered"] }),
    );
    assert!(
        upd_hist_err.contains("verdict_history"),
        "got: {upd_hist_err}"
    );

    let (_, strip_hist_resp) = call_tool_raw(
        port,
        9,
        "update_body",
        json!({
            "id": t_async,
            "preserve_frontmatter": false,
            "new_body": format!("---\nid: {t_async}\ntitle: Reopened Async Task\ntype: task\nstatus: done\nverdict_id: hearsay-a1000002\n---\n\nTampered.\n")
        }),
    );
    assert_eq!(strip_hist_resp["result"]["isError"], json!(true));
    assert!(
        strip_hist_resp["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or("")
            .contains("verdict_history"),
        "expected verdict_history immutability error: {strip_hist_resp}"
    );

    // 2. Sync (wait=true) release -> reopen -> release -> reopen -> release (v1, v2, v3)
    let t_sync = call_tool_ok(
        port,
        10,
        "create_task",
        json!({
            "title": "Reopened Sync Task",
            "slug": "reopened-sync-task",
            "project": "alpha",
            "status": "ready",
            "body": "## Ask\nVerify three sync verdicts survive reopens.\n\n## Acceptance\n- [x] Done\n"
        }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    for (idx, vid) in ["hearsay-51000001", "hearsay-51000002", "hearsay-51000003"]
        .iter()
        .enumerate()
    {
        if idx > 0 {
            call_tool_ok(
                port,
                20 + idx as u64,
                "update_task",
                json!({ "id": t_sync, "status": "in_progress" }),
            );
        }
        mock.push_response(200, hearsay_clean(vid));
        let res = call_tool_ok(
            port,
            30 + idx as u64,
            "release_task",
            json!({
                "id": t_sync,
                "status": "done",
                "wait": true,
                "summary": format!("Sync release {}", idx + 1),
                "handback": VALID_ARGDOWN_HANDBACK
            }),
        );
        assert_eq!(res["status"].as_str(), Some("done"));
        assert_eq!(res["verdict_id"].as_str(), Some(*vid));
    }
    let got_sync = call_tool_ok(port, 40, "get_task", json!({ "id": t_sync }));
    assert_eq!(
        got_sync["frontmatter"]["verdict_id"],
        json!("hearsay-51000003")
    );
    assert_eq!(
        got_sync["frontmatter"]["verdict_history"],
        json!(["hearsay-51000001", "hearsay-51000002"])
    );

    // 3. Legacy already-reopened tasks (status=partial, verdict_id set, no verdict_history)
    for (is_wait, slug, old_vid, new_vid) in [
        (false, "legacy-partial-async", "v-legacy-a1", "hearsay-0e000001"),
        (true, "legacy-partial-sync", "v-legacy-s1", "hearsay-0e000002"),
    ] {
        let tid = call_tool_ok(
            port,
            if is_wait { 51 } else { 50 },
            "create_task",
            json!({
                "title": slug,
                "slug": slug,
                "project": "alpha",
                "status": "ready",
                "body": "## Ask\nLegacy reopened release.\n\n## Acceptance\n- [x] Done\n"
            }),
        )["id"]
            .as_str()
            .unwrap()
            .to_string();
        let tpath = find_task_path_on_disk(&pkb_root, &tid);
        let raw = std::fs::read_to_string(&tpath).unwrap();
        let patched = raw.replacen(
            "status: ready\n",
            &format!("status: partial\nverdict_id: {old_vid}\n"),
            1,
        );
        std::fs::write(&tpath, patched).unwrap();

        mock.push_response(200, hearsay_clean(new_vid));
        let rel = call_tool_ok(
            port,
            if is_wait { 53 } else { 52 },
            "release_task",
            json!({
                "id": tid,
                "status": "done",
                "wait": is_wait,
                "summary": "Release legacy reopened task",
                "handback": VALID_ARGDOWN_HANDBACK
            }),
        );
        if is_wait {
            assert_eq!(rel["status"].as_str(), Some("done"));
            assert_eq!(rel["verdict_id"].as_str(), Some(new_vid));
        } else {
            assert_eq!(rel["status"].as_str(), Some("settling"));
            loop {
                let f = sse.next_frame(SSE_TIMEOUT);
                if f.event.as_deref() == Some("task.done") && event_matches_id(&f.data, &tid) {
                    assert_eq!(f.data["verdict_id"].as_str(), Some(new_vid));
                    break;
                }
            }
        }
        let fm = read_task_frontmatter_on_disk(&pkb_root, &tid);
        assert_eq!(fm["status"].as_str(), Some("done"));
        assert_eq!(fm["verdict_id"].as_str(), Some(new_vid));
        assert_eq!(fm["verdict_history"], json!([old_vid]));
    }

    // 4. Pre-verifier refusals: verifier request_count must NOT increase on any refusal
    let calls_before = mock.request_count();

    // 4a. Stale graph thinks ready, disk is already done
    let t_stale_done = call_tool_ok(
        port,
        60,
        "create_task",
        json!({
            "title": "Stale Done On Disk",
            "slug": "stale-done-on-disk",
            "project": "alpha",
            "status": "ready",
            "body": "## Ask\nTest.\n\n## Acceptance\n- [x] Done\n"
        }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    let stale_path = find_task_path_on_disk(&pkb_root, &t_stale_done);
    let stale_raw = std::fs::read_to_string(&stale_path).unwrap();
    std::fs::write(
        &stale_path,
        stale_raw.replacen("status: ready\n", "status: done\n", 1),
    )
    .unwrap();
    let _ = call_tool_err_message(
        port,
        61,
        "release_task",
        json!({
            "id": t_stale_done,
            "status": "done",
            "wait": true,
            "summary": "Should refuse before verifier"
        }),
    );

    // 4b. Unticked acceptance item (wait=false and wait=true)
    let t_unticked = call_tool_ok(
        port,
        62,
        "create_task",
        json!({
            "title": "Unticked Task",
            "slug": "unticked-task",
            "project": "alpha",
            "status": "ready",
            "body": "## Ask\nTest.\n\n## Acceptance\n- [ ] Not done\n"
        }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    for (req_id, is_wait) in [(63, false), (64, true)] {
        let _ = call_tool_err_message(
            port,
            req_id,
            "release_task",
            json!({
                "id": t_unticked,
                "status": "done",
                "wait": is_wait,
                "summary": "Should refuse before verifier"
            }),
        );
    }

    // 4c. Open child with recursive=false (wait=false and wait=true)
    let t_parent = call_tool_ok(
        port,
        65,
        "create_task",
        json!({
            "title": "Open Child Parent",
            "slug": "open-child-parent",
            "project": "alpha",
            "status": "ready",
            "body": "## Ask\nTest.\n\n## Acceptance\n- [x] Done\n"
        }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    let t_child = call_tool_ok(
        port,
        66,
        "create_task",
        json!({
            "title": "Open Child",
            "slug": "open-child",
            "project": "alpha",
            "parent": t_parent,
            "status": "ready",
            "body": "Child."
        }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    for (req_id, is_wait) in [(67, false), (68, true)] {
        let _ = call_tool_err_message(
            port,
            req_id,
            "release_task",
            json!({
                "id": t_parent,
                "status": "done",
                "wait": is_wait,
                "recursive": false,
                "summary": "Should refuse before verifier"
            }),
        );
    }

    // 4d. recursive=true with a descendant in settling on disk (wait=false and wait=true)
    let child_path = find_task_path_on_disk(&pkb_root, &t_child);
    let child_raw = std::fs::read_to_string(&child_path).unwrap();
    std::fs::write(
        &child_path,
        child_raw.replacen("status: ready\n", "status: settling\n", 1),
    )
    .unwrap();
    for (req_id, is_wait) in [(69, false), (70, true)] {
        let msg = call_tool_err_message(
            port,
            req_id,
            "release_task",
            json!({
                "id": t_parent,
                "status": "done",
                "wait": is_wait,
                "recursive": true,
                "summary": "Should refuse settling child before verifier"
            }),
        );
        assert!(msg.contains("settling"), "expected settling error: {msg}");
    }

    // 4e. Duplicate-key malformed frontmatter on disk
    let t_dup = call_tool_ok(
        port,
        71,
        "create_task",
        json!({
            "title": "Malformed Dup Key",
            "slug": "malformed-dup-key",
            "project": "alpha",
            "status": "ready",
            "body": "## Ask\nTest.\n\n## Acceptance\n- [x] Done\n"
        }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    let dup_path = find_task_path_on_disk(&pkb_root, &t_dup);
    let dup_raw = std::fs::read_to_string(&dup_path).unwrap();
    std::fs::write(
        &dup_path,
        dup_raw.replacen("status: ready\n", "status: ready\nstatus: in_progress\n", 1),
    )
    .unwrap();
    let _ = call_tool_err_message(
        port,
        72,
        "release_task",
        json!({
            "id": t_dup,
            "status": "done",
            "wait": true,
            "summary": "Should refuse malformed frontmatter before verifier"
        }),
    );

    // 4f. complete_task on an already-done task holding verdict_id
    let cmp_err = call_tool_err_message(
        port,
        73,
        "complete_task",
        json!({
            "id": t_sync,
            "completion_evidence": "Already done with verdict"
        }),
    );
    assert!(
        cmp_err.contains("already \"done\"") && cmp_err.contains("hearsay-51000003"),
        "unexpected complete_task error: {cmp_err}"
    );

    assert_eq!(
        mock.request_count(),
        calls_before,
        "verifier must NOT be called for any locally refused release/complete"
    );
}

#[test]
fn test_deterministic_callers_bypass_verifier_while_agents_remain_checked() {
    let (_temp_dir, pkb_root, db_path) = create_test_pkb();
    let mock = MockVerifier::start();
    let server = TestServer::start(
        &pkb_root,
        &db_path,
        &[("MEM_VERIFIER_URL", Some(&mock.url))],
    );
    let port = server.port;

    let task_body = "## Goal\nDeterministic vs agent release gating.\n\n## Acceptance\n- [x] Done\n";
    let mut seq_id = 1u64;
    let mut next_id = || {
        let id = seq_id;
        seq_id += 1;
        id
    };
    let make_task = |next: &mut dyn FnMut() -> u64, slug: &str, parent: Option<&str>| -> String {
        let mut args = json!({
            "title": format!("Task {slug}"),
            "slug": slug,
            "project": "alpha",
            "status": "ready",
            "body": task_body
        });
        if let Some(p) = parent {
            args["parent"] = json!(p);
        }
        call_tool_ok(port, next(), "create_task", args)["id"]
            .as_str()
            .unwrap()
            .to_string()
    };

    let dash_meta = json!({
        "baggage": "session.id=overwhelm-dashboard",
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {},
        "io.modelcontextprotocol/clientInfo": {
            "name": "overwhelm-dashboard",
            "version": "1.0.0"
        }
    });
    let dash_headers = [("baggage", "session.id=overwhelm-dashboard")];

    // 1a. Dashboard update_task(status=done) with "Manually completed via dashboard" + recursive child
    let t_dash_upd = make_task(&mut next_id, "det-dash-upd", None);
    let t_dash_child = make_task(&mut next_id, "det-dash-child", Some(&t_dash_upd));
    let (st, resp) = call_tool_with_transport(
        port,
        next_id(),
        "update_task",
        json!({
            "id": t_dash_upd,
            "updates": { "status": "paused" }
        }),
        &dash_headers,
        dash_meta.clone(),
    );
    extract_tool_ok("update_task", st, resp);
    let (st, resp) = call_tool_with_transport(
        port,
        next_id(),
        "update_task",
        json!({
            "id": t_dash_upd,
            "updates": {
                "status": "done",
                "completion_evidence": "Manually completed via dashboard"
            },
            "completion_evidence": "Manually completed via dashboard",
            "recursive": true
        }),
        &dash_headers,
        dash_meta.clone(),
    );
    let upd_ok = extract_tool_ok("update_task", st, resp);
    assert_eq!(upd_ok["status"].as_str(), Some("done"));
    assert!(upd_ok.get("verdict_id").is_none_or(|v| v.is_null()));
    assert_eq!(read_task_frontmatter_on_disk(&pkb_root, &t_dash_upd)["status"], "done");
    assert_eq!(read_task_frontmatter_on_disk(&pkb_root, &t_dash_child)["status"], "done");
    assert!(read_task_frontmatter_on_disk(&pkb_root, &t_dash_upd)
        .get("verdict_id")
        .is_none_or(|v| v.is_null()));

    // Verify task.released emitted with verdict_id = null
    let feed = call_tool_ok(
        port,
        next_id(),
        "feed",
        json!({ "project": "alpha", "since_seq": 0, "limit": 200 }),
    );
    let rel_ev = feed["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|ev| event_type_of(ev) == "task.released" && event_matches_id(ev, &t_dash_upd))
        .expect("deterministic update_task(done) must emit task.released");
    assert!(
        rel_ev.get("verdict_id").is_none_or(|v| v.is_null()),
        "deterministic task.released must have null verdict_id: {rel_ev}"
    );

    // 1b. Dashboard update_task(status=done) without completion_evidence, plus non-done transitions
    let t_dash_no_ev = make_task(&mut next_id, "det-dash-no-ev", None);
    for st_val in ["in_progress", "ready", "cancelled", "done"] {
        let (st, resp) = call_tool_with_transport(
            port,
            next_id(),
            "update_task",
            json!({ "id": t_dash_no_ev, "status": st_val }),
            &dash_headers,
            dash_meta.clone(),
        );
        extract_tool_ok("update_task", st, resp);
        assert_eq!(
            read_task_frontmatter_on_disk(&pkb_root, &t_dash_no_ev)["status"],
            st_val
        );
    }

    // 2. Dashboard release_task(status=done) and complete_task succeed directly (no settling 202)
    let t_dash_rel = make_task(&mut next_id, "det-dash-rel", None);
    let (st, resp) = call_tool_with_transport(
        port,
        next_id(),
        "release_task",
        json!({
            "id": t_dash_rel,
            "status": "done",
            "summary": "Manually completed via dashboard"
        }),
        &dash_headers,
        dash_meta.clone(),
    );
    let rel_ok = extract_tool_ok("release_task", st, resp);
    assert_eq!(rel_ok["status"].as_str(), Some("done"));
    assert_ne!(rel_ok.get("http_status").and_then(|v| v.as_u64()), Some(202));
    assert_eq!(read_task_frontmatter_on_disk(&pkb_root, &t_dash_rel)["status"], "done");
    assert!(read_task_frontmatter_on_disk(&pkb_root, &t_dash_rel)
        .get("verdict_id")
        .is_none_or(|v| v.is_null()));

    let t_dash_cmp = make_task(&mut next_id, "det-dash-cmp", None);
    let (st, resp) = call_tool_with_transport(
        port,
        next_id(),
        "complete_task",
        json!({ "id": t_dash_cmp }),
        &dash_headers,
        dash_meta.clone(),
    );
    let cmp_ok = extract_tool_ok("complete_task", st, resp);
    assert_eq!(cmp_ok["status"].as_str(), Some("done"));
    assert_eq!(read_task_frontmatter_on_disk(&pkb_root, &t_dash_cmp)["status"], "done");

    // 3. Generic deterministic caller via HTTP header x-caller-kind: deterministic
    let webhook_meta = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {},
        "io.modelcontextprotocol/clientInfo": {
            "name": "github-webhook",
            "version": "1.0.0"
        }
    });
    for (tool, slug, extra) in [
        ("update_task", "det-hdr-upd", json!({ "status": "done" })),
        (
            "release_task",
            "det-hdr-rel",
            json!({ "status": "done", "summary": "Webhook closed PR" }),
        ),
        ("complete_task", "det-hdr-cmp", json!({})),
    ] {
        let tid = make_task(&mut next_id, slug, None);
        let mut args = extra;
        args["id"] = json!(tid);
        let (st, resp) = call_tool_with_transport(
            port,
            next_id(),
            tool,
            args,
            &[("x-caller-kind", "deterministic")],
            webhook_meta.clone(),
        );
        let ok = extract_tool_ok(tool, st, resp);
        assert_eq!(ok["status"].as_str(), Some("done"));
        assert_eq!(read_task_frontmatter_on_disk(&pkb_root, &tid)["status"], "done");
    }

    // 4. Generic deterministic caller via params._meta.caller_kind = "deterministic"
    let t_meta_det = make_task(&mut next_id, "det-meta-kind", None);
    let (st, resp) = call_tool_with_transport(
        port,
        next_id(),
        "release_task",
        json!({
            "id": t_meta_det,
            "status": "done",
            "summary": "Mechanical sync"
        }),
        &[],
        json!({
            "io.modelcontextprotocol/protocolVersion": "2026-07-28",
            "io.modelcontextprotocol/clientCapabilities": {},
            "caller_kind": "deterministic"
        }),
    );
    assert_eq!(extract_tool_ok("release_task", st, resp)["status"], "done");

    assert_eq!(
        mock.request_count(),
        0,
        "deterministic callers must never invoke MEM_VERIFIER_URL"
    );

    // 6. Agent callers (claude-code / unattributed) are still checked and rejected on objections
    let agent_meta = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {},
        "io.modelcontextprotocol/clientInfo": {
            "name": "claude-code",
            "version": "2.0.0"
        }
    });
    for (tool, slug, extra) in [
        (
            "release_task",
            "agent-rel-obj",
            json!({ "status": "done", "wait": true, "summary": "Claimed done" }),
        ),
        (
            "update_task",
            "agent-upd-obj",
            json!({ "status": "done", "completion_evidence": "Claimed done" }),
        ),
        (
            "complete_task",
            "agent-cmp-obj",
            json!({ "completion_evidence": "Claimed done" }),
        ),
    ] {
        let tid = make_task(&mut next_id, slug, None);
        let mut args = extra;
        args["id"] = json!(tid);
        mock.push_response(
            200,
            hearsay_objected("hearsay-aa112233", "hearsay", "[Unsupported]: No evidence"),
        );
        let (st, resp) = call_tool_with_transport(
            port,
            next_id(),
            tool,
            args,
            &[],
            agent_meta.clone(),
        );
        let err = extract_tool_err_message(tool, st, resp);
        assert!(
            err.contains("objections"),
            "agent {tool} must be rejected by verifier: {err}"
        );
    }

    // 7. Spoofing attempts in tool arguments are ignored and still checked
    let t_spoof = make_task(&mut next_id, "agent-spoof", None);
    mock.push_response(
        200,
        hearsay_objected("hearsay-bb223344", "hearsay", "[Unsupported]: Spoofed"),
    );
    let (st, resp) = call_tool_with_transport(
        port,
        next_id(),
        "update_task",
        json!({
            "id": t_spoof,
            "status": "done",
            "completion_evidence": "Completed via dashboard",
            "_client": "overwhelm-dashboard",
            "_meta": {
                "caller_kind": "deterministic",
                "io.modelcontextprotocol/clientInfo": { "name": "overwhelm-dashboard" }
            }
        }),
        &[],
        json!({
            "io.modelcontextprotocol/protocolVersion": "2026-07-28",
            "io.modelcontextprotocol/clientCapabilities": {}
        }),
    );
    let spoof_err = extract_tool_err_message("update_task", st, resp);
    assert!(
        spoof_err.contains("objections"),
        "spoofed arguments must still hit verifier: {spoof_err}"
    );

    // 8. Agent signals win over deterministic hints
    let cli_meta = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {},
        "io.modelcontextprotocol/clientInfo": {
            "name": "pkb-cli",
            "version": "2.0.0"
        }
    });
    for (idx, (hdrs, meta)) in [
        (vec![("x-agent-id", "agent-1")], cli_meta.clone()),
        (vec![("x-prompt-id", "prompt-1")], cli_meta.clone()),
        (
            vec![("x-caller-kind", "deterministic"), ("x-agent-id", "agent-2")],
            webhook_meta.clone(),
        ),
        (
            vec![("x-caller-kind", "agent")],
            cli_meta.clone(),
        ),
        (
            vec![("x-caller-kind", "deterministic")],
            json!({
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientCapabilities": {},
                "antigravity.google/conversation_id": "conv-123"
            }),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let tid = make_task(&mut next_id, &format!("agent-wins-{idx}"), None);
        mock.push_response(
            200,
            hearsay_objected("hearsay-cc334455", "logic", "[Gap]: Agent signal wins"),
        );
        let (st, resp) = call_tool_with_transport(
            port,
            next_id(),
            "update_task",
            json!({
                "id": tid,
                "status": "done",
                "completion_evidence": "Agent using CLI"
            }),
            &hdrs,
            meta,
        );
        let err = extract_tool_err_message("update_task", st, resp);
        assert!(
            err.contains("objections"),
            "case {idx}: agent signal must override deterministic hint: {err}"
        );
    }

    // 9. A task currently in `settling` still refuses deterministic mutations
    let t_settling = make_task(&mut next_id, "det-settling-lock", None);
    let settling_path = find_task_path_on_disk(&pkb_root, &t_settling);
    let raw = std::fs::read_to_string(&settling_path).unwrap();
    std::fs::write(
        &settling_path,
        raw.replacen("status: ready", "status: settling", 1),
    )
    .unwrap();
    for (tool, args) in [
        ("update_task", json!({ "id": t_settling, "status": "done" })),
        (
            "release_task",
            json!({ "id": t_settling, "status": "done", "summary": "Override settling" }),
        ),
        ("complete_task", json!({ "id": t_settling })),
    ] {
        let (st, resp) = call_tool_with_transport(
            port,
            next_id(),
            tool,
            args,
            &dash_headers,
            dash_meta.clone(),
        );
        let err = extract_tool_err_message(tool, st, resp);
        assert!(
            err.to_lowercase().contains("settling"),
            "settling task must still refuse deterministic {tool}: {err}"
        );
    }

    assert_eq!(mock.request_count(), 9);
    server.stop();

    // 5. Custom MEM_VERIFIER_DETERMINISTIC_CLIENTS override
    let mock_custom = MockVerifier::start();
    let srv_custom = TestServer::start(
        &pkb_root,
        &db_path,
        &[
            ("MEM_VERIFIER_URL", Some(&mock_custom.url)),
            ("MEM_VERIFIER_DETERMINISTIC_CLIENTS", Some("custom-bot")),
        ],
    );
    let cport = srv_custom.port;
    let t_custom_ok = call_tool_ok(
        cport,
        1,
        "create_task",
        json!({
            "title": "Custom Bot OK",
            "slug": "custom-bot-ok",
            "project": "alpha",
            "status": "ready",
            "body": task_body
        }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    let (st, resp) = call_tool_with_transport(
        cport,
        2,
        "update_task",
        json!({ "id": t_custom_ok, "status": "done" }),
        &[("x-client-name", "custom-bot")],
        json!({
            "io.modelcontextprotocol/protocolVersion": "2026-07-28",
            "io.modelcontextprotocol/clientCapabilities": {}
        }),
    );
    assert_eq!(extract_tool_ok("update_task", st, resp)["status"], "done");
    assert_eq!(mock_custom.request_count(), 0);

    let t_dash_denied = call_tool_ok(
        cport,
        3,
        "create_task",
        json!({
            "title": "Dash Denied By Custom Allowlist",
            "slug": "dash-denied-custom",
            "project": "alpha",
            "status": "ready",
            "body": task_body
        }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    mock_custom.push_response(
        200,
        hearsay_objected("hearsay-dd445566", "hearsay", "[Unsupported]: Not allowed"),
    );
    let (st, resp) = call_tool_with_transport(
        cport,
        4,
        "update_task",
        json!({
            "id": t_dash_denied,
            "status": "done",
            "completion_evidence": "Manually completed via dashboard"
        }),
        &dash_headers,
        dash_meta,
    );
    let denied_err = extract_tool_err_message("update_task", st, resp);
    assert!(
        denied_err.contains("objections"),
        "overwhelm-dashboard must be verified when overridden by MEM_VERIFIER_DETERMINISTIC_CLIENTS: {denied_err}"
    );
    assert_eq!(mock_custom.request_count(), 1);
}
