//! Native messaging host that shares a local SQLite library with the ReadKnit
//! browser extension. By default the extension keeps its own library inside
//! the browser, inaccessible to other clients. When library sharing is enabled,
//! the browser runs `rknit browser-host` and the extension forwards library
//! operations (listing, outlines, full documents, search, and storage) to it
//! while continuing to fetch pages with the user's browser session and export
//! via its own plugins. `rknit share` installs the host manifest (`install`);
//! `wire` implements the framed native messaging protocol.

mod calls;
mod install;
mod wire;

pub use install::{hosts_folder, install};

use rknit_core::contract::Result;
use std::collections::HashMap;
use std::io::{Read, Write};
use wire::Payload;

/// Serves the library at `library` to the extension connected through
/// `input` and `output`, the browser's pipes, until the browser closes the
/// connection. Once a request's final frame arrives, it is answered before
/// the next frame is read. The library is opened for each request, as the
/// other clients open it for each call. A request the library cannot fulfill
/// gets an error response with the cause and code. A malformed payload also
/// gets an error response; only closing the connection, an I/O error, or an
/// invalid frame (bad JSON or base64) ends the loop.
pub fn serve(library: &str, input: &mut dyn Read, output: &mut dyn Write) -> Result<()> {
    // The bytes received so far for each request in progress, by its id.
    let mut asked: HashMap<u64, Vec<u8>> = HashMap::new();
    while let Some(frame) = wire::read_frame(input)? {
        asked.entry(frame.id).or_default().extend(frame.bytes()?);
        if frame.more {
            continue;
        }
        let question = asked.remove(&frame.id).unwrap_or_default();
        let answer = Payload::decode(&question)
            .and_then(|question| calls::answer(library, question))
            .unwrap_or_else(calls::failure);
        wire::write_frames(output, frame.id, &answer.encode())?;
    }
    Ok(())
}
