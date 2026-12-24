use crate::mcp::Query;
use rknit_core::contract::{Error, Result};
use serde_json::{json, Value};
use std::fs::{self, DirBuilder};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(30);
const MAX_QUERY: usize = 512 * 1024;
const OFFLINE: &str = "Open Chrome and enable ReadKnit in Settings → MCP for this profile.";

fn socket(profile: Option<&str>) -> Result<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME").ok_or_else(|| Error::new("HOME is unset"))?);
    let dir = home.join(".readknit-mcp");
    match DirBuilder::new().mode(0o700).create(&dir) {
        Err(e) if e.kind() != ErrorKind::AlreadyExists => return Err(e.into()),
        _ => {}
    }
    let meta = dir.symlink_metadata()?;
    if !meta.is_dir() || meta.mode() & 0o077 != 0 || meta.uid() != home.metadata()?.uid() {
        return Err(Error::new("The MCP socket directory must be private to your account"));
    }
    let saved;
    let profile = match profile {
        Some(id) => id,
        None => {
            saved = fs::read_link(dir.join("default")).map_err(|_| Error::new(OFFLINE))?;
            saved.to_str().unwrap_or_default()
        }
    };
    if profile.len() != 32 || !profile.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Error::new("Invalid Chrome profile ID"));
    }
    Ok(dir.join(profile))
}

fn invalid(e: impl std::fmt::Display) -> Error {
    Error::new(format!("Invalid MCP bridge message: {e}"))
}

fn read(input: &mut dyn Read, max: usize) -> Result<Value> {
    let mut size = [0; 4];
    input.read_exact(&mut size)?;
    let length = u32::from_ne_bytes(size) as usize;
    if length > max {
        return Err(invalid("message too large"));
    }
    let mut data = vec![0; length];
    input.read_exact(&mut data)?;
    serde_json::from_slice(&data).map_err(invalid)
}

fn write(out: &mut dyn Write, message: &Value) -> Result<()> {
    let bytes = message.to_string();
    let mut frame = Vec::with_capacity(4 + bytes.len());
    frame.extend_from_slice(&(bytes.len() as u32).to_ne_bytes());
    frame.extend_from_slice(bytes.as_bytes());
    out.write_all(&frame)?;
    out.flush()?;
    Ok(())
}

pub fn request(profile: Option<&str>, query: &Query) -> Result<Value> {
    let mut client = UnixStream::connect(socket(profile)?).map_err(|_| Error::new(OFFLINE))?;
    client.set_read_timeout(Some(TIMEOUT))?;
    client.set_write_timeout(Some(TIMEOUT))?;
    let query = json!(query);
    if query.to_string().len() > MAX_QUERY {
        return Err(invalid("query too large"));
    }
    write(&mut client, &query)?;
    let answer = read(&mut client, 64 * 1024 * 1024)?;
    if let Some(message) = answer["error"].as_str() {
        return Err(Error::new(message));
    }
    // Older extensions echoed "collection" even on unfiltered document lists.
    let confirmation = if query["method"] == "list_documents" {
        "listedCollection"
    } else {
        "collection"
    };
    if query["collection"] != answer[confirmation] {
        return Err(Error::new(
            "Update the Chrome extension and restart sharing for collection filtering",
        ));
    }
    answer.get("result").cloned().ok_or_else(|| invalid("missing result"))
}

// The host serves one client at a time. Give each request its own reply channel
// so a late or duplicate reply can neither block Chrome nor extend the timeout.
type Pending = Mutex<Option<(u64, mpsc::Sender<Value>)>>;

fn relay(mut client: UnixStream, id: u64, pending: &Pending) -> Result<()> {
    client.set_read_timeout(Some(TIMEOUT))?;
    client.set_write_timeout(Some(TIMEOUT))?;
    let query: Query = serde_json::from_value(read(&mut client, MAX_QUERY)?).map_err(invalid)?;
    let (send, replies) = mpsc::channel();
    *pending.lock().map_err(invalid)? = Some((id, send));
    let response = write(&mut std::io::stdout(), &json!({ "id": id, "query": query }))
        .and_then(|()| replies.recv_timeout(TIMEOUT).map_err(invalid));
    pending.lock().map_err(invalid)?.take();
    write(&mut client, &response?)
}

pub fn serve() -> Result<()> {
    let mut input = std::io::stdin().lock();
    let hello = read(&mut input, 1024)?;
    let profile = hello["profile"].as_str().unwrap_or_default();
    let path = socket(Some(profile))?;
    if path.symlink_metadata().is_ok_and(|meta| meta.file_type().is_socket())
        && matches!(UnixStream::connect(&path), Err(e) if e.kind() == ErrorKind::ConnectionRefused)
    {
        fs::remove_file(&path)?;
    }
    let listener = UnixListener::bind(&path)?;
    let mut ready = json!({ "ready": true });
    if hello["protocol"] == 1 {
        ready["protocol"] = json!(1);
        ready["capabilities"] = json!(["collections"]);
    }
    // Only an actual sharing session can claim the default. Never redirect
    // existing clients when another profile starts or the first goes offline.
    if hello["remember"] == true {
        let default = path.with_file_name("default");
        ready["defaultProfile"] = json!(
            std::os::unix::fs::symlink(profile, &default).is_ok()
                || fs::read_link(default).is_ok_and(|target| target.to_str() == Some(profile))
        );
    }
    write(&mut std::io::stdout(), &ready)?;
    let pending = Arc::new(Pending::default());
    let requests = Arc::clone(&pending);
    std::thread::spawn(move || {
        for (index, client) in listener.incoming().enumerate() {
            let Ok(client) = client else { break };
            if let Err(error) = relay(client, index as u64 + 1, &requests) {
                eprintln!("{}", error.cause);
            }
        }
    });
    while let Ok(response) = read(&mut input, 64 * 1024 * 1024) {
        let mut active = pending.lock().map_err(invalid)?;
        if active.as_ref().is_some_and(|(id, _)| response["id"] == *id) {
            if let Some((_, send)) = active.take() {
                let _ = send.send(response);
            }
        }
    }
    fs::remove_file(path)?;
    Ok(())
}
