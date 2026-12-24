#![cfg(unix)]
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};
use tempfile::TempDir;

const EXTENSION: &str = "abcdefghijklmnopabcdefghijklmnop";
const PROFILE: &str = "123456789abcdef0123456789abcdef0";

fn send(pipe: &mut impl Write, value: Value) {
    let body = value.to_string();
    pipe.write_all(&(body.len() as u32).to_ne_bytes()).unwrap();
    pipe.write_all(body.as_bytes()).unwrap();
    pipe.flush().unwrap();
}

fn receive(pipe: &mut impl Read) -> Value {
    let mut len = [0; 4];
    pipe.read_exact(&mut len).unwrap();
    let mut data = vec![0; u32::from_ne_bytes(len) as usize];
    pipe.read_exact(&mut data).unwrap();
    serde_json::from_slice(&data).unwrap()
}

#[test]
fn advertises_collections_and_exits_even_with_unsolicited_replies() {
    let folder = TempDir::new_in("/tmp").unwrap();
    let mut host = Command::new(env!("CARGO_BIN_EXE_rknit"))
        .arg("browser-host")
        .env("HOME", folder.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = host.stdin.take().unwrap();
    send(&mut input, json!({"profile":PROFILE,"protocol":1}));
    assert_eq!(
        receive(host.stdout.as_mut().unwrap()),
        json!({"ready":true,"protocol":1,"capabilities":["collections"]})
    );
    for id in 1..4 {
        send(&mut input, json!({"id":id,"result":[]}));
    }
    drop(input);
    for _ in 0..200 {
        if let Some(status) = host.try_wait().unwrap() {
            assert!(status.success());
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let _ = host.kill();
    let _ = host.wait();
    panic!("unsolicited replies blocked shutdown");
}

#[test]
fn only_requested_reads_reach_chrome_and_disconnect_does_not_fall_back() {
    let folder = TempDir::new_in("/tmp").unwrap();
    let home = folder.path();
    let binary = env!("CARGO_BIN_EXE_rknit");
    let installed = Command::new(binary)
        .args(["share", "--extension", EXTENSION, "--into"])
        .arg(home)
        .output()
        .unwrap();
    assert!(installed.status.success());
    let manifest: Value =
        serde_json::from_slice(&std::fs::read(home.join("org.readknit.library.json")).unwrap()).unwrap();
    assert_eq!(
        manifest["allowed_origins"],
        json!([format!("chrome-extension://{EXTENSION}/")])
    );
    let mut host = Command::new(manifest["path"].as_str().unwrap())
        .env("HOME", home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = host.stdin.take().unwrap();
    let mut output = host.stdout.take().unwrap();
    send(&mut input, json!({"profile":PROFILE}));
    assert_eq!(receive(&mut output), json!({"ready":true}));

    let mut server = Command::new(binary)
        .args(["mcp", "--chrome", PROFILE])
        .env("HOME", home)
        .env("READKNIT_LIBRARY", home.join("unused.sqlite"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut request = server.stdin.take().unwrap();
    let mut response = BufReader::new(server.stdout.take().unwrap()).lines();
    let mut next = || serde_json::from_str::<Value>(&response.next().unwrap().unwrap()).unwrap();
    writeln!(request,"{}",json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"0"}}})).unwrap();
    assert_eq!(next()["id"], 1);
    writeln!(
        request,
        "{}",
        json!({"jsonrpc":"2.0","method":"notifications/initialized"})
    )
    .unwrap();
    let mut call = |id, name: &str| {
        writeln!(request,"{}",json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":{"id":7,"section":1}}})).unwrap()
    };
    call(2, "delete_document");
    let rejected = next();
    assert!(rejected["error"].is_object() || rejected["result"]["isError"] == true);
    for id in 3..5 {
        call(id, "read_section");
        let asked = receive(&mut output);
        assert_eq!(asked["query"], json!({"method":"read_section","id":7,"section":1}));
        send(&mut input, json!({"id":0,"error":"late reply"}));
        send(
            &mut input,
            json!({"id":asked["id"],"result":{"title":format!("Chapter {id}"),"blocks":[],"sections":[],"attribution":{}}}),
        );
        assert_eq!(next()["result"]["content"][0]["text"], format!("# Chapter {id}\n\n"));
    }
    call(5, "list_documents");
    let asked = receive(&mut output);
    assert_eq!(asked["query"], json!({"method":"list_documents"}));
    send(
        &mut input,
        json!({"id":asked["id"], "result":[{
            "id":7,"title":"Book","section_count":1,"author":"","source":"large","favicon":"data:image/png"
        }]}),
    );
    let listed = next();
    assert_eq!(
        serde_json::from_str::<Value>(listed["result"]["content"][0]["text"].as_str().unwrap()).unwrap(),
        json!([{"id":7,"title":"Book","section_count":1}])
    );
    drop(input);
    assert!(host.wait().unwrap().success());
    call(6, "list_documents");
    assert_eq!(next()["result"]["isError"], true);
    assert!(!home.join("unused.sqlite").exists());
    server.kill().unwrap();
    server.wait().unwrap();
}
