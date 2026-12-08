use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

const RESPONSE_TIMEOUT: Duration = Duration::from_secs(20);

struct Session {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: mpsc::Receiver<String>,
    next_id: u64,
}

impl Session {
    fn start() -> Self {
        Self::launch(&["mcp"], None)
    }

    fn launch(args: &[&str], token: Option<&str>) -> Self {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let mut command = Command::new(env!("CARGO_BIN_EXE_likoma"));
        if let Some(token) = token {
            command.env("LIKOMA_ATTACH_TOKEN", token);
        }
        let mut child = command
            .args(args)
            .env("PDFIUM_LIBRARY_PATH", root.join("vendor/pdfium/lib"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("start likoma mcp");
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (sender, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            stdin: Some(stdin),
            lines,
            next_id: 1,
        }
    }

    fn send(&mut self, message: Value) {
        let stdin = self.stdin.as_mut().expect("stdin is open");
        writeln!(stdin, "{message}").unwrap();
        stdin.flush().unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let line = self
                .lines
                .recv_timeout(RESPONSE_TIMEOUT)
                .expect("server responded in time");
            let message: Value = serde_json::from_str(&line).expect("stdout carries only JSON-RPC");
            if message["id"] == json!(id) {
                return message;
            }
        }
    }

    fn call(&mut self, tool: &str, arguments: Value) -> Value {
        let response = self.request("tools/call", json!({"name": tool, "arguments": arguments}));
        response["result"].clone()
    }
}

impl Session {
    fn close(&mut self) -> std::process::ExitStatus {
        drop(self.stdin.take());
        let deadline = std::time::Instant::now() + RESPONSE_TIMEOUT;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "server did not exit after stdin closed"
            );
            thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn fixture(name: &str) -> String {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
        .to_string_lossy()
        .into_owned()
}

#[test]
#[ignore = "requires PDFium installed by scripts/setup_pdfium.py"]
fn mcp_server_serves_read_only_pdf_tools_over_stdio() {
    let mut session = Session::start();
    let initialized = session.request(
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "likoma-test", "version": "1"}
        }),
    );
    assert_eq!(initialized["result"]["serverInfo"]["name"], "likoma");
    assert!(initialized["result"]["capabilities"]["tools"].is_object());
    session.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));

    let listed = session.request("tools/list", json!({}));
    let mut names: Vec<String> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_string())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "document_info",
            "get_outline",
            "get_text",
            "list_form_fields",
            "ocr_page",
            "render_page_image",
            "search"
        ]
    );
    for tool in listed["result"]["tools"].as_array().unwrap() {
        assert_eq!(
            tool["annotations"]["readOnlyHint"], true,
            "{}",
            tool["name"]
        );
    }

    let info = session.call("document_info", json!({"path": fixture("selection.pdf")}));
    assert_eq!(info["structuredContent"]["page_count"], 3);
    assert_eq!(info["structuredContent"]["pages_without_text"], json!([3]));

    let rendered = session.call(
        "render_page_image",
        json!({"path": fixture("selection.pdf"), "page": 3, "max_side": 512}),
    );
    let content = rendered["content"].as_array().unwrap();
    assert_eq!(content[0]["type"], "image");
    assert_eq!(content[0]["mimeType"], "image/png");
    assert!(!content[0]["data"].as_str().unwrap().is_empty());

    let outline = session.call("get_outline", json!({"path": fixture("outline.pdf")}));
    let entries = outline["structuredContent"]["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 6);
    assert_eq!(entries[1]["title"], "Begin with the page");
    assert_eq!(entries[1]["level"], 2);
    assert_eq!(entries[5]["page"], 3);

    let found = session.call(
        "search",
        json!({"path": fixture("reading.pdf"), "query": "step aside"}),
    );
    assert_eq!(found["structuredContent"]["matches"][0]["page"], 1);
    assert_eq!(
        found["structuredContent"]["matches"][0]["matched"],
        "step aside"
    );

    let mut page = json!(1);
    let mut pages_read = Vec::new();
    while !page.is_null() {
        let range = session.call(
            "get_text",
            json!({"path": fixture("reading.pdf"), "from_page": page, "max_chars": 400}),
        );
        assert_ne!(range["isError"], true, "{range}");
        for entry in range["structuredContent"]["pages"].as_array().unwrap() {
            pages_read.push(entry["page"].as_u64().unwrap());
        }
        page = range["structuredContent"]["next_page"].clone();
    }
    assert_eq!(pages_read, [1, 2, 3]);

    let rejected = session.call("get_text", json!({"path": "/etc/hosts"}));
    assert_eq!(rejected["isError"], true);
    assert!(
        rejected["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("not a .pdf")
    );

    let empty_query = session.call(
        "search",
        json!({"path": fixture("reading.pdf"), "query": "  "}),
    );
    assert_eq!(empty_query["isError"], true);

    let status = session.close();
    assert!(status.success(), "server exited with {status}");
}

#[cfg(unix)]
#[test]
#[ignore = "requires PDFium installed by scripts/setup_pdfium.py"]
fn attached_mcp_server_acts_on_the_open_window() {
    use std::os::unix::net::UnixListener;

    let folder = std::env::temp_dir().join(format!("likoma-mcp-attach-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    let socket = folder.join("agent.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let reading = fixture("reading.pdf");
    let open = PathBuf::from(&reading).canonicalize().unwrap();
    let (seen, requests) = mpsc::channel::<Value>();
    let path_for_reader = open.to_string_lossy().into_owned();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut line = String::new();
            BufReader::new(&stream).read_line(&mut line).unwrap();
            let request: Value = serde_json::from_str(&line).unwrap();
            let reply = if request["token"] != "secret" {
                json!({"reply": "error", "message": "The attach token is not valid."})
            } else {
                match request["request"].as_str().unwrap() {
                    "tab" => {
                        json!({"reply": "tab", "path": path_for_reader, "title": "reading.pdf", "page": 2, "page_count": 3, "locked": false, "active": true})
                    }
                    "tabs" => {
                        json!({"reply": "tabs", "documents": [{"path": path_for_reader, "title": "reading.pdf", "page": 2, "page_count": 3, "locked": false, "active": true}]})
                    }
                    "selection" => {
                        json!({"reply": "selection", "path": path_for_reader, "page": 1, "text": "Begin with the page"})
                    }
                    "goto_page" => {
                        json!({"reply": "done", "message": "Showing page 3 of reading.pdf."})
                    }
                    "password" => {
                        json!({"reply": "password", "password": null})
                    }
                    "highlight" => {
                        json!({"reply": "done", "message": "Highlighted on page 1 of reading.pdf and page 2 of reading.pdf."})
                    }
                    "add_note" => {
                        json!({"reply": "done", "message": "Added note on page 1 of reading.pdf."})
                    }
                    other => json!({"reply": "error", "message": other}),
                }
            };
            seen.send(request).unwrap();
            writeln!(stream, "{reply}").unwrap();
        }
    });

    let endpoint = format!("unix:{}", socket.display());
    let mut session = Session::launch(&["mcp", "--attach", &endpoint], Some("secret"));
    session.request(
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "likoma-test", "version": "1"}
        }),
    );
    session.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    let listed = session.request("tools/list", json!({}));
    let mut names: Vec<String> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_string())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "add_note",
            "document_info",
            "fill_form_fields",
            "get_open_document",
            "get_open_documents",
            "get_outline",
            "get_selection",
            "get_text",
            "goto_page",
            "highlight",
            "list_form_fields",
            "ocr_page",
            "redact",
            "render_page_image",
            "search"
        ]
    );

    let tab = session.call("get_open_document", json!({}));
    assert_eq!(tab["structuredContent"]["page"], 2);
    assert_eq!(requests.recv().unwrap()["request"], "tab");

    let shared = session.call("get_open_documents", json!({}));
    assert_eq!(
        shared["structuredContent"]["documents"][0]["active"], true,
        "{shared}"
    );
    assert_eq!(requests.recv().unwrap()["request"], "tabs");

    let info = session.call("document_info", json!({}));
    assert_eq!(info["structuredContent"]["page_count"], 3, "{info}");
    assert_eq!(requests.recv().unwrap()["request"], "tab");
    assert_eq!(requests.recv().unwrap()["request"], "password");

    let added = session.call(
        "add_note",
        json!({"notes": [{"page": 1, "body": "Check this section."}]}),
    );
    assert_eq!(added["structuredContent"]["notes"][0]["page"], 1);
    assert_eq!(requests.recv().unwrap()["request"], "tab");
    assert_eq!(requests.recv().unwrap()["request"], "password");
    let note_request = requests.recv().unwrap();
    assert_eq!(note_request["request"], "add_note");
    assert_eq!(note_request["notes"][0]["body"], "Check this section.");

    let selection = session.call("get_selection", json!({}));
    assert_eq!(
        selection["structuredContent"]["text"],
        "Begin with the page"
    );
    requests.recv().unwrap();

    let moved = session.call("goto_page", json!({"page": 3}));
    assert_ne!(moved["isError"], true, "{moved}");
    let goto = requests.recv().unwrap();
    assert_eq!(goto["page"], 3);
    assert!(goto["path"].is_null());

    let marked = session.call(
        "highlight",
        json!({"passages": [
            {"page": 1, "text": "Step  Aside"},
            {"path": reading, "page": 2, "text": "Find your own pace"}
        ]}),
    );
    assert_ne!(marked["isError"], true, "{marked}");
    assert_eq!(
        marked["structuredContent"]["passages"][0]["text"],
        "step aside"
    );
    assert_eq!(marked["structuredContent"]["passages"][1]["page"], 2);
    assert_eq!(requests.recv().unwrap()["request"], "tab");
    assert_eq!(requests.recv().unwrap()["request"], "password");
    assert_eq!(requests.recv().unwrap()["request"], "password");
    let highlight = requests.recv().unwrap();
    assert_eq!(highlight["request"], "highlight");
    let marks = highlight["marks"].as_array().unwrap();
    assert_eq!(marks.len(), 2);
    assert_eq!(marks[0]["page"], 1);
    assert_eq!(marks[0]["path"], json!(open.to_string_lossy()));
    assert_eq!(marks[1]["path"], json!(open.to_string_lossy()));
    let rects = marks[0]["rects"].as_array().unwrap();
    assert!(!rects.is_empty());
    for rect in rects {
        let [left, top, right, bottom] = [0, 1, 2, 3].map(|index| rect[index].as_f64().unwrap());
        assert!(0.0 <= left && left < right && right <= 1.0, "{rect}");
        assert!(0.0 <= top && top < bottom && bottom <= 1.0, "{rect}");
    }

    let missing = session.call(
        "highlight",
        json!({"passages": [{"page": 1, "text": "not on this page at all"}]}),
    );
    assert_eq!(missing["isError"], true);
    assert!(
        missing["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("was not found on page 1")
    );
    requests.recv().unwrap();

    let status = session.close();
    assert!(status.success(), "server exited with {status}");
    std::fs::remove_dir_all(&folder).unwrap();
}
