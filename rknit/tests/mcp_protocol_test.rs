//! Tests of the built `rknit mcp`. The tests talk to it the way a client
//! does: JSON-RPC messages, one per line, on its standard input and output,
//! over a library in a temporary folder. Nothing here uses the network.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use tempfile::TempDir;

/// The server as a child process, after the protocol has started.
struct Client {
    server: Child,
    to_server: ChildStdin,
    from_server: BufReader<ChildStdout>,
    asked: i64,
    /// Keeps the library until the server exits.
    _folder: TempDir,
}

impl Client {
    /// Starts the server on a new library and initializes the protocol.
    fn start() -> Client {
        let folder = TempDir::new().unwrap();
        let mut server = Command::new(env!("CARGO_BIN_EXE_rknit"))
            .arg("--library")
            .arg(folder.path().join("library.sqlite"))
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut client = Client {
            to_server: server.stdin.take().unwrap(),
            from_server: BufReader::new(server.stdout.take().unwrap()),
            server,
            asked: 0,
            _folder: folder,
        };
        let started = client.ask(
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": { "name": "protocol_test", "version": "0" },
            }),
        );
        assert_eq!(started["serverInfo"]["name"], "readknit");
        assert!(started["capabilities"]["tools"].is_object());
        client.send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
        client
    }

    fn send(&mut self, message: Value) {
        writeln!(self.to_server, "{}", message).unwrap();
        self.to_server.flush().unwrap();
    }

    /// Sends the request `method` and returns the result. Every line the
    /// server writes must be a protocol message.
    fn ask(&mut self, method: &str, params: Value) -> Value {
        self.asked += 1;
        self.send(json!({ "jsonrpc": "2.0", "id": self.asked, "method": method, "params": params }));
        loop {
            let mut line = String::new();
            assert!(
                self.from_server.read_line(&mut line).unwrap() > 0,
                "the server closed its output"
            );
            let message: Value =
                serde_json::from_str(&line).unwrap_or_else(|e| panic!("not a message: {} ({})", line, e));
            if message["id"] == self.asked {
                assert!(message["error"].is_null(), "{}", message["error"]);
                return message["result"].clone();
            }
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.server.kill();
        let _ = self.server.wait();
    }
}

#[test]
fn the_server_lists_its_tools_and_answers_a_call_over_stdio() {
    let mut client = Client::start();

    let listed = client.ask("tools/list", json!({}));
    let tools = listed["tools"].as_array().unwrap();
    let mut names: Vec<&str> = tools.iter().map(|tool| tool["name"].as_str().unwrap()).collect();
    names.sort();
    assert_eq!(
        names,
        [
            "delete_document",
            "discover_toc",
            "export",
            "fetch",
            "get_document",
            "list_documents",
            "list_tokenizers",
            "read_section",
            "refetch",
            "retry_missing",
            "search",
            "update_details",
        ]
    );
    for tool in tools {
        assert!(tool["description"].as_str().unwrap().len() > 80, "{}", tool);
        assert_eq!(tool["inputSchema"]["type"], "object", "{}", tool);
    }
    let fetch = tools.iter().find(|tool| tool["name"] == "fetch").unwrap();
    assert!(fetch["inputSchema"]["properties"]["urls"]["description"]
        .as_str()
        .unwrap()
        .contains("reading order"));

    let books = client.ask("tools/call", json!({ "name": "list_documents", "arguments": {} }));
    assert_eq!(books["content"], json!([{ "type": "text", "text": "[]" }]));
    assert_ne!(books["isError"], true);
}

#[test]
fn an_engine_error_is_the_tools_answer_with_its_cause_and_code() {
    let mut client = Client::start();

    let answer = client.ask(
        "tools/call",
        json!({ "name": "get_document", "arguments": { "id": 7 } }),
    );
    assert_eq!(answer["isError"], true);
    assert_eq!(
        serde_json::from_str::<Value>(answer["content"][0]["text"].as_str().unwrap()).unwrap(),
        json!({ "cause": "The library has no document 7", "code": "unspecified" })
    );
}
