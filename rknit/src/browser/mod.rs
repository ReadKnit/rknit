//! ReadKnit for a browser extension, over native messaging. The extension
//! stores its library in the browser, where no other client can reach it,
//! unless the user shares this computer's library file with it. In that
//! case the browser runs `rknit browser-host`, and the extension sends it
//! the requests its own library would handle: list the documents, get a
//! document's outline or the whole document, search, and store what the
//! extension read. The extension still reads the pages itself, with the
//! user's sign-ins, and writes its exports with its own plugins. `rknit
//! share` installs the host for a browser (`install`). `CONTEXT.md`
//! describes the protocol, under *The browser's host*.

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
/// connection. Each request is answered before the next one is read. The
/// library is opened for each request, as the other clients open it for
/// each call. A request the library cannot fulfil gets an error response
/// with the cause. Only input that is not a protocol message ends the loop.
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
