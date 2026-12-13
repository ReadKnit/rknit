//! Tests of the built `rknit browser-host`. It is started the way a browser
//! starts it after `rknit share`, and the tests talk to it the way the
//! extension does: native messaging frames on its standard input and
//! output, over a library in a temporary folder.

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use tempfile::TempDir;

const EXTENSION: &str = "abcdefghijklmnopabcdefghijklmnop";

/// Spawned native-messaging host process, launched the same way a browser launches it.
struct Host {
    host: Child,
    to_host: ChildStdin,
    from_host: ChildStdout,
    asked: u64,
    /// Keeps the temporary library and installed manifest directory alive until the host exits.
    folder: TempDir,
}

/// Runs `rknit share` into `folder` and returns the generated native-messaging manifest.
fn shared(folder: &Path) -> Value {
    let shared = Command::new(env!("CARGO_BIN_EXE_rknit"))
        .arg("--library")
        .arg(folder.join("library.sqlite"))
        .args(["share", "--extension", EXTENSION, "--into"])
        .arg(folder.join("hosts"))
        .output()
        .unwrap();
    assert!(shared.status.success(), "{}", String::from_utf8_lossy(&shared.stderr));
    serde_json::from_slice(&std::fs::read(folder.join("hosts/org.readknit.library.json")).unwrap()).unwrap()
}

impl Host {
    /// Shares a new library and runs the program the manifest names, as a
    /// browser does: with the extension's origin as its argument.
    fn start() -> Host {
        let folder = TempDir::new().unwrap();
        let manifest = shared(folder.path());
        let mut host = Command::new(manifest["path"].as_str().unwrap())
            .arg(format!("chrome-extension://{}/", EXTENSION))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        Host {
            to_host: host.stdin.take().unwrap(),
            from_host: host.stdout.take().unwrap(),
            host,
            asked: 0,
            folder,
        }
    }

    /// Sends `head` with `images` attached, in frames of `frame` bytes, and
    /// returns the head and images of the response.
    fn ask(&mut self, head: Value, images: &[Vec<u8>], frame: usize) -> (Value, Vec<Vec<u8>>) {
        self.asked += 1;
        let mut payload = vec![];
        for part in std::iter::once(&head.to_string().into_bytes()).chain(images) {
            payload.extend((part.len() as u32).to_be_bytes());
            payload.extend(part);
        }
        let parts: Vec<&[u8]> = payload.chunks(frame).collect();
        for (part, at) in parts.iter().zip(1..) {
            let message =
                json!({ "id": self.asked, "data": BASE64.encode(part), "more": at < parts.len() }).to_string();
            self.to_host.write_all(&(message.len() as u32).to_ne_bytes()).unwrap();
            self.to_host.write_all(message.as_bytes()).unwrap();
        }
        self.to_host.flush().unwrap();

        let mut answer = vec![];
        loop {
            let mut length = [0; 4];
            self.from_host.read_exact(&mut length).unwrap();
            let mut message = vec![0; u32::from_ne_bytes(length) as usize];
            self.from_host.read_exact(&mut message).unwrap();
            assert!(
                message.len() <= 1024 * 1024,
                "a browser takes no message of {} bytes from a host",
                message.len()
            );
            let frame: Value = serde_json::from_slice(&message).unwrap();
            assert_eq!(frame["id"], self.asked);
            answer.extend(BASE64.decode(frame["data"].as_str().unwrap()).unwrap());
            if frame["more"] == false {
                break;
            }
        }
        let mut parts = vec![];
        let mut rest = answer.as_slice();
        while !rest.is_empty() {
            let (length, after) = rest.split_first_chunk::<4>().unwrap();
            let (part, after) = after.split_at(u32::from_be_bytes(*length) as usize);
            parts.push(part.to_vec());
            rest = after;
        }
        (serde_json::from_slice(&parts[0]).unwrap(), parts[1..].to_vec())
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.host.kill();
        let _ = self.host.wait();
    }
}

/// A one-page document that shows one image, as the extension reads one:
/// the document does not contain the image's bytes.
fn page_with_a_picture() -> Value {
    json!({
        "details": { "title": "", "author": "", "publisher": "", "description": "", "lang_code": "" },
        "identifier": "urn:uuid:1",
        "date": { "day": 12, "month": 12, "year": 2026 },
        "sections": [{
            "title": "A picture",
            "attribution": { "source": "https://site.example/picture", "author": "", "site": "", "published": "", "description": "", "language": "" },
            "blocks": [{ "type": "paragraph", "content": [
                { "type": "text", "text": "Here it is: " },
                { "type": "image", "source": { "type": "asset", "path": "Images/picture.png" }, "alt": "The picture" },
            ] }],
            "sections": [],
        }],
        "assets": [{ "path": "Images/picture.png", "mime_type": "PNG", "data": [] }],
        "missing": [],
    })
}

#[test]
fn share_names_the_extension_and_a_program_for_the_browser_to_run() {
    let folder = TempDir::new().unwrap();

    let manifest = shared(folder.path());

    assert_eq!(manifest["name"], "org.readknit.library");
    assert_eq!(manifest["type"], "stdio");
    assert_eq!(
        manifest["allowed_origins"],
        json!([format!("chrome-extension://{}/", EXTENSION)])
    );
    assert!(Path::new(manifest["path"].as_str().unwrap()).is_absolute());
}

#[test]
fn a_document_the_extension_stores_is_in_the_library_file_with_its_image() {
    let mut host = Host::start();
    // More than the megabyte a browser accepts from a host in one message.
    let picture: Vec<u8> = (0..3_000_000u32).map(|at| (at % 251) as u8).collect();

    let (stored, _) = host.ask(
        json!({ "method": "store", "document": page_with_a_picture(), "details": { "title": "Pictures", "author": "", "publisher": "", "description": "", "lang_code": "" }, "source": "null" }),
        &[picture.clone()],
        700_000,
    );
    let id = stored["result"].as_i64().unwrap();
    let (document, images) = host.ask(json!({ "method": "document", "id": id }), &[], 700_000);
    let (documents, _) = host.ask(json!({ "method": "documents" }), &[], 700_000);

    assert_eq!(document["result"]["sections"][0]["title"], "A picture");
    assert_eq!(images, [picture]);
    assert_eq!(documents["result"][0]["title"], "Pictures");
    // The file that the other clients open.
    assert!(host.folder.path().join("library.sqlite").exists());
}

#[test]
fn what_the_library_cannot_answer_is_answered_with_why() {
    let mut host = Host::start();

    let (answer, _) = host.ask(json!({ "method": "outline", "id": 7 }), &[], 700_000);

    assert_eq!(answer["error"]["code"], "unspecified");
    assert!(answer["error"]["message"].as_str().unwrap().contains('7'), "{}", answer);
}
