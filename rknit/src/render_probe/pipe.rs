//! Chrome sends all tabs' events and command replies over one pipe. Route
//! replies by command ID, and navigation events by the attached session ID.
//! Only writing a message needs exclusive access, never the wait for a page.

use rknit_core::contract::{Error, ErrorCode, Result};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub(super) const TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Default)]
struct Routes {
    id: u64,
    calls: HashMap<u64, Sender<Value>>,
    tabs: HashMap<String, Sender<Value>>,
    closed: bool,
}

impl Routes {
    fn dispatch(&mut self, message: Value) {
        if let Some(id) = message["id"].as_u64() {
            if let Some(reply) = self.calls.remove(&id) {
                let _ = reply.send(message);
            }
            return;
        }
        if message["method"] == "Target.detachedFromTarget" {
            if let Some(session) = message["params"]["sessionId"].as_str() {
                self.tabs.remove(session);
            }
            return;
        }
        match message["method"].as_str() {
            Some("Network.responseReceived") if message["params"]["type"] == "Document" => {}
            Some("Page.loadEventFired") => {}
            _ => return,
        }
        if let Some(tab) = message["sessionId"].as_str().and_then(|id| self.tabs.get(id)) {
            let _ = tab.send(message);
        }
    }
}

pub(super) struct Pipe {
    writer: Mutex<UnixStream>,
    routes: Arc<Mutex<Routes>>,
}

fn closed() -> Error {
    Error::new("Chrome closed the DevTools pipe")
}

/// A lost tab can be retried by the engine in a fresh tab. A server
/// refusal or a verification challenge follows the HTTP policy instead.
pub(super) fn lost_tab() -> Error {
    Error::with_details(
        "Chrome closed the tab while loading the page".into(),
        ErrorCode::Transient,
    )
}

impl Pipe {
    pub(super) fn new(stream: UnixStream) -> Result<Self> {
        let reader = BufReader::new(stream.try_clone()?);
        stream.set_write_timeout(Some(TIMEOUT))?;
        let routes = Arc::new(Mutex::new(Routes::default()));
        let incoming = routes.clone();
        std::thread::Builder::new()
            .name("chrome-replies".into())
            .spawn(move || {
                for bytes in reader.split(0) {
                    let Ok(bytes) = bytes else { break };
                    let Ok(message) = serde_json::from_slice(&bytes) else {
                        break;
                    };
                    incoming.lock().unwrap().dispatch(message);
                }
                // Dropping every sender wakes all outstanding calls and tabs.
                *incoming.lock().unwrap() = Routes {
                    closed: true,
                    ..Routes::default()
                };
            })?;
        Ok(Self {
            writer: Mutex::new(stream),
            routes,
        })
    }

    pub(super) fn call(&self, session: Option<&str>, method: &str, params: Value) -> Result<Value> {
        let (tx, rx) = channel();
        let id = {
            let mut routes = self.routes.lock().unwrap();
            if routes.closed {
                return Err(closed());
            }
            routes.id += 1;
            let id = routes.id;
            routes.calls.insert(id, tx);
            id
        };
        let mut msg = json!({"id":id, "method":method, "params":params});
        if let Some(session) = session {
            msg["sessionId"] = json!(session);
        }
        let bytes = format!("{msg}\0");
        let sent = self.writer.lock().unwrap().write_all(bytes.as_bytes());
        if let Err(err) = sent {
            self.routes.lock().unwrap().calls.remove(&id);
            return Err(err.into());
        }
        let mut answer = rx.recv_timeout(TIMEOUT).map_err(|error| {
            self.routes.lock().unwrap().calls.remove(&id);
            match error {
                RecvTimeoutError::Timeout => Error::new(format!("Chrome timed out during {method}")),
                RecvTimeoutError::Disconnected => closed(),
            }
        })?;
        if let Some(error) = answer.get("error") {
            if session.is_some() && error["code"] == -32001 {
                return Err(lost_tab());
            }
            return Err(Error::new(format!("{method}: {error}")));
        }
        Ok(answer["result"].take())
    }

    /// Subscribe before navigating. Events may arrive before the navigate reply.
    pub(super) fn watch<T>(&self, session: &str, read: impl FnOnce(Receiver<Value>) -> Result<T>) -> Result<T> {
        let (tx, rx) = channel();
        {
            let mut routes = self.routes.lock().unwrap();
            if routes.closed {
                return Err(closed());
            }
            routes.tabs.insert(session.to_owned(), tx);
        }
        let result = read(rx);
        self.routes.lock().unwrap().tabs.remove(session);
        result
    }

    pub(super) fn close_browser(&self) {
        let _ = self
            .writer
            .lock()
            .unwrap()
            .write_all(b"{\"id\":0,\"method\":\"Browser.close\"}\0");
    }
}

impl Drop for Pipe {
    fn drop(&mut self) {
        let _ = self.writer.get_mut().unwrap().shutdown(Shutdown::Both);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_tabs_receive_their_own_events_and_out_of_order_replies() {
        let (local, mut chrome) = UnixStream::pair().unwrap();
        chrome.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let pipe = Pipe::new(local).unwrap();
        std::thread::scope(|threads| {
            let navigate = |session: &'static str| {
                pipe.watch(session, |events| {
                    let reply = pipe.call(Some(session), "Page.navigate", json!({}))?;
                    assert_eq!(reply["frameId"], session);
                    let event = events.recv_timeout(Duration::from_secs(1)).unwrap();
                    assert_eq!(event["sessionId"], session);
                    Ok(())
                })
                .unwrap()
            };
            threads.spawn(move || navigate("first"));
            threads.spawn(move || navigate("second"));
            let calls: Vec<Value> = BufReader::new(chrome.try_clone().unwrap())
                .split(0)
                .take(2)
                .map(|bytes| serde_json::from_slice(&bytes.unwrap()).unwrap())
                .collect();
            assert_eq!(calls.len(), 2);
            for call in calls.iter().rev() {
                let tab = &call["sessionId"];
                let event = json!({"sessionId":tab,"method":"Page.loadEventFired"});
                let reply = json!({"id":call["id"],"result":{"frameId":tab}});
                write!(chrome, "{event}\0{reply}\0").unwrap();
            }
        });
    }

    #[test]
    fn detaching_one_tab_leaves_the_other_tab_running() {
        let mut routes = Routes::default();
        let (first, lost) = channel();
        let (second, active) = channel();
        routes.tabs.insert("first".into(), first);
        routes.tabs.insert("second".into(), second);
        routes.dispatch(json!({"method":"Target.detachedFromTarget","params":{"sessionId":"first"}}));
        assert!(matches!(
            lost.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Disconnected)
        ));
        assert!(matches!(active.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)));
        assert!(lost_tab().is_transient());
    }
}
