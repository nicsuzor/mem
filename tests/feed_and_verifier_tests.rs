//! Integration tests for the MCP `feed` tool, HTTP `GET /events` SSE stream,
//! and SQLite WAL event persistence.
//!
//! Exercises strictly public interfaces:
//! - `mem::mcp_server::PkbSearchServer::get_published_tools()`
//! - `pkb mcp --http --port 0` (`/mcp` JSON-RPC and `GET /events` SSE)

use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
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

fn http_post_mcp(port: u16, body: &str, method: &str, tool_name: Option<&str>) -> (u16, String) {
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
    // and release_task emits task.released before unblocked task.ready.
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
        "release_task",
        json!({
            "id": created_task_id,
            "status": "done",
            "summary": "Completed via release_task",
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
        .expect("events after create + release_task");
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
        .expect("release_task must emit task.released");
    let unblocked_ready = cc_events
        .iter()
        .find(|ev| event_type_of(ev) == "task.ready" && event_matches_id(ev, &dependent_task_id))
        .expect("release_task must emit task.ready for unblocked dependent");
    assert!(
        completed_released["seq"].as_u64().unwrap() < unblocked_ready["seq"].as_u64().unwrap(),
        "task.released must precede unblocked task.ready"
    );
    assert!(
        completed_released["artifacts"]
            .to_string()
            .contains("https://example.com/pr/99"),
        "release_task task.released must carry pr_url artifact: {completed_released}"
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

fn http_post_raw(
    port: u16,
    path: &str,
    body: &str,
    extra_headers: &[(&str, &str)],
) -> (u16, String) {
    let mut stream = connect_with_timeout(port, IO_TIMEOUT);
    let mut req = format!(
        "POST {path} HTTP/1.1\r\n\
         Host: 127.0.0.1:{port}\r\n\
         Content-Type: application/json\r\n\
         Content-Length: {}\r\n",
        body.len()
    );
    for (k, v) in extra_headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("Connection: close\r\n\r\n");
    req.push_str(body);

    stream
        .write_all(req.as_bytes())
        .expect("write HTTP POST request");
    stream.flush().expect("flush HTTP POST request");

    let mut raw = Vec::new();
    let deadline = Instant::now() + IO_TIMEOUT;
    loop {
        assert!(
            Instant::now() < deadline,
            "HTTP POST {path} timed out reading response"
        );
        let mut buf = [0u8; 4096];
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => raw.extend_from_slice(&buf[..n]),
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                panic!("HTTP POST {path} read timed out: {e}");
            }
            Err(e) => panic!("HTTP POST {path} read error: {e}"),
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

#[test]
fn test_post_events_ingestion_validation_sse_broadcast_and_mcp_attribution() {
    let (_temp_dir, pkb_root, db_path) = create_test_pkb();
    let server = TestServer::start(&pkb_root, &db_path, &[]);
    let port = server.port;

    // 1. Validation failures must return 400 Bad Request
    for (label, bad_body) in [
        ("malformed json", "{not json".to_string()),
        (
            "missing event_type",
            json!({"summary": "hello"}).to_string(),
        ),
        (
            "blank event_type",
            json!({"event_type": "   ", "summary": "hello"}).to_string(),
        ),
        (
            "newline in event_type",
            json!({"event_type": "bad\nevent", "summary": "hello"}).to_string(),
        ),
        (
            "missing summary",
            json!({"event_type": "external.ok"}).to_string(),
        ),
        (
            "blank summary",
            json!({"event_type": "external.ok", "summary": " \n\t "}).to_string(),
        ),
        (
            "wrong type for artifacts",
            json!({"event_type": "external.ok", "summary": "ok", "artifacts": "not-an-array"})
                .to_string(),
        ),
    ] {
        let (status, resp_body) = http_post_raw(port, "/events", &bad_body, &[]);
        assert_eq!(
            status, 400,
            "POST /events ({label}) must return 400, got {status}: {resp_body}"
        );
    }

    // 2. Open SSE listener on extproj before posting
    let mut sse = SseClient::connect(port, "/events?project=extproj&since_seq=0");

    // 3. POST /events with full generic payload + overly long multi-line summary (must truncate)
    let long_summary = format!("Line 1 {}\nLine 2\nLine 3 dropped", "x".repeat(320));
    let full_payload = json!({
        "event_type": "external.job.completed",
        "summary": long_summary,
        "project": "ExtProj",
        "role": "ci",
        "actor": "pipeline-bot",
        "task_id": "ext-task-1",
        "doc_id": "ext-doc-1",
        "verdict_id": "v-1",
        "artifacts": ["https://example.com/run/42", "https://example.com/run/42"],
        "client_name": "external-service",
        "user_agent": "ExternalService/1.2",
        "session_id": "ext-sess-1",
        "trace_id": "11111111111111111111111111111111"
    })
    .to_string();
    let (status1, body1) = http_post_raw(port, "/events", &full_payload, &[]);
    assert_eq!(status1, 201, "POST /events full payload failed: {body1}");
    let rec1: Value = serde_json::from_str(&body1).expect("201 response JSON");
    assert_eq!(rec1["event_type"], json!("external.job.completed"));
    assert_eq!(rec1["project"], json!("extproj"));
    assert_eq!(rec1["role"], json!("ci"));
    assert_eq!(rec1["actor"], json!("pipeline-bot"));
    assert_eq!(rec1["task_id"], json!("ext-task-1"));
    assert_eq!(rec1["doc_id"], json!("ext-doc-1"));
    assert_eq!(rec1["verdict_id"], json!("v-1"));
    assert_eq!(rec1["artifacts"], json!(["https://example.com/run/42"]));
    assert_eq!(rec1["client_name"], json!("external-service"));
    assert_eq!(rec1["user_agent"], json!("ExternalService/1.2"));
    assert_eq!(rec1["session_id"], json!("ext-sess-1"));
    assert_eq!(rec1["trace_id"], json!("11111111111111111111111111111111"));
    let s1 = rec1["summary"].as_str().unwrap();
    assert!(
        s1.len() <= 280 && s1.ends_with("..."),
        "summary not truncated: {s1:?}"
    );
    assert!(
        !s1.contains("Line 3"),
        "third line must be truncated: {s1:?}"
    );

    let frame1 = sse.next_frame(SSE_TIMEOUT);
    assert_eq!(frame1.event.as_deref(), Some("external.job.completed"));
    assert_eq!(frame1.id.as_deref(), Some(rec1["seq"].to_string().as_str()));
    assert_eq!(frame1.data, rec1);

    // 4. POST /events with minimal JSON + HTTP header attribution fallbacks
    let hdr_payload = json!({
        "event_type": "external.heartbeat",
        "summary": "Service healthy",
        "project": "extproj"
    })
    .to_string();
    let (status2, body2) = http_post_raw(
        port,
        "/events",
        &hdr_payload,
        &[
            ("X-Client-Name", "hdr-client"),
            ("User-Agent", "HeaderAgent/2.0"),
            ("X-Session-Id", "hdr-sess-2"),
            (
                "traceparent",
                "00-22222222222222222222222222222222-3333333333333333-01",
            ),
        ],
    );
    assert_eq!(status2, 201, "POST /events header fallback failed: {body2}");
    let rec2: Value = serde_json::from_str(&body2).expect("201 header fallback JSON");
    assert_eq!(rec2["client_name"], json!("hdr-client"));
    assert_eq!(rec2["user_agent"], json!("HeaderAgent/2.0"));
    assert_eq!(rec2["session_id"], json!("hdr-sess-2"));
    assert_eq!(rec2["trace_id"], json!("22222222222222222222222222222222"));
    assert!(rec2["actor"].is_null());

    let frame2 = sse.next_frame(SSE_TIMEOUT);
    assert_eq!(frame2.data, rec2);

    // 5. POST /events with minimal JSON and no attribution headers returns nulls consistently
    let min_payload = json!({
        "event_type": "external.bare",
        "summary": "Minimal event",
        "project": "extproj"
    })
    .to_string();
    let (status3, body3) = http_post_raw(port, "/events", &min_payload, &[]);
    assert_eq!(status3, 201, "POST /events minimal failed: {body3}");
    let rec3: Value = serde_json::from_str(&body3).expect("201 minimal JSON");
    assert!(rec3["client_name"].is_null());
    assert!(rec3["user_agent"].is_null());
    assert!(rec3["session_id"].is_null());
    assert!(rec3["trace_id"].is_null());
    assert!(rec3["actor"].is_null());
    let frame3 = sse.next_frame(SSE_TIMEOUT);
    assert_eq!(frame3.data, rec3);

    // 6. Real HTTP POST /mcp mutation carries HTTP headers + _meta clientInfo into both feed & SSE
    let mcp_body = json!({
        "jsonrpc": "2.0",
        "id": 99,
        "method": "tools/call",
        "params": {
            "name": "create",
            "arguments": {
                "title": "HTTP Attributed Doc",
                "type": "knowledge",
                "slug": "http-attributed-doc",
                "project": "extproj",
                "body": "Written over HTTP MCP."
            },
            "_meta": {
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientCapabilities": {},
                "io.modelcontextprotocol/clientInfo": {
                    "name": "http-mcp-surface",
                    "version": "1.0"
                }
            }
        }
    })
    .to_string();
    let (mcp_status, mcp_resp_raw) = http_post_raw(
        port,
        "/mcp",
        &mcp_body,
        &[
            ("Accept", "application/json, text/event-stream"),
            ("MCP-Protocol-Version", "2026-07-28"),
            ("Mcp-Method", "tools/call"),
            ("Mcp-Name", "create"),
            ("X-Forwarded-User-Agent", "HostedSurface/4.2"),
            ("X-Session-Id", "http-sess-99"),
            (
                "traceparent",
                "00-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-bbbbbbbbbbbbbbbb-01",
            ),
        ],
    );
    assert_eq!(mcp_status, 200, "POST /mcp create failed: {mcp_resp_raw}");

    let frame4 = sse.next_frame(SSE_TIMEOUT);
    assert_eq!(frame4.event.as_deref(), Some("knowledge.updated"));
    assert_eq!(frame4.data["client_name"], json!("http-mcp-surface"));
    assert_eq!(frame4.data["user_agent"], json!("HostedSurface/4.2"));
    assert_eq!(frame4.data["session_id"], json!("http-sess-99"));
    assert_eq!(
        frame4.data["trace_id"],
        json!("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
    );
    assert_eq!(frame4.data["actor"], json!("http-sess-99"));
    drop(sse);

    // 7. MCP feed tool returns all 4 events with full attribution fields
    let feed_page = call_tool_ok(
        port,
        100,
        "feed",
        json!({"project": "extproj", "since_seq": 0, "limit": 50}),
    );
    let feed_events = feed_page["events"].as_array().expect("events array");
    assert_eq!(feed_events.len(), 4);
    assert_eq!(feed_events[0], rec1);
    assert_eq!(feed_events[1], rec2);
    assert_eq!(feed_events[2], rec3);
    assert_eq!(feed_events[3], frame4.data);
}
