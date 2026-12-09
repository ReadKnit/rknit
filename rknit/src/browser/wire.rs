//! The wire format between the extension and the host. A browser carries
//! JSON messages, at most 1 MB each from a host. A request or a response is
//! a payload of any size, so it is sent as frames. Each frame is a message
//! `{id, data, more}`: `data` is the next bytes of the payload in base64,
//! and `more` is false in the last frame. A payload is a JSON head followed
//! by the bytes that JSON carries poorly, the images of a document. Its
//! layout is the head's length, the head, then each image's length and
//! bytes. Every length is four bytes, big-endian.

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use rknit_core::contract::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::{ErrorKind, Read, Write};

/// The number of payload bytes a frame carries. Encoded in base64 and
/// wrapped in its message, a frame stays under the megabyte a browser
/// accepts from a host.
pub const FRAME_BYTES: usize = 512 * 1024;

/// One native messaging message: a part of the payload that `id` identifies.
#[derive(Serialize, Deserialize)]
pub struct Frame {
    pub id: u64,
    data: String,
    pub more: bool,
}

impl Frame {
    /// Returns the payload bytes the frame carries.
    pub fn bytes(&self) -> Result<Vec<u8>> {
        BASE64.decode(&self.data).map_err(|problem| not_the_protocol(&problem))
    }
}

fn not_the_protocol(problem: &dyn std::fmt::Display) -> Error {
    Error::new(format!(
        "The browser sent what is no message of ReadKnit's: {}",
        problem
    ))
}

/// Reads the next message from `input`, in the form a browser writes it: its
/// length as four bytes in native byte order, then its JSON. Returns `None`
/// once the browser has closed the connection.
pub fn read_frame(input: &mut dyn Read) -> Result<Option<Frame>> {
    let mut length = [0; 4];
    match input.read_exact(&mut length) {
        Err(ended) if ended.kind() == ErrorKind::UnexpectedEof => return Ok(None),
        read => read?,
    }
    let mut message = vec![0; u32::from_ne_bytes(length) as usize];
    input.read_exact(&mut message)?;
    serde_json::from_slice(&message)
        .map(Some)
        .map_err(|problem| not_the_protocol(&problem))
}

/// Writes `payload` to `output` as the frames of `id`, each as a message in
/// the form a browser reads.
pub fn write_frames(output: &mut dyn Write, id: u64, payload: &[u8]) -> Result<()> {
    let mut parts = payload.chunks(FRAME_BYTES).peekable();
    // A payload is never empty: it starts with its head's length.
    while let Some(part) = parts.next() {
        let frame = Frame {
            id,
            data: BASE64.encode(part),
            more: parts.peek().is_some(),
        };
        let message = serde_json::to_vec(&frame).map_err(|problem| Error::new(problem.to_string()))?;
        output.write_all(&(message.len() as u32).to_ne_bytes())?;
        output.write_all(&message)?;
    }
    output.flush()?;
    Ok(())
}

/// A request or a response: its JSON, and the images of the document it
/// carries. The images are in the order of the document's assets, whose
/// `data` the JSON leaves empty.
pub struct Payload {
    pub head: Value,
    pub images: Vec<Vec<u8>>,
}

impl Payload {
    pub fn encode(&self) -> Vec<u8> {
        let head = self.head.to_string().into_bytes();
        let mut bytes = vec![];
        for part in std::iter::once(&head).chain(&self.images) {
            bytes.extend((part.len() as u32).to_be_bytes());
            bytes.extend(part);
        }
        bytes
    }

    pub fn decode(bytes: &[u8]) -> Result<Payload> {
        let cut_short = || not_the_protocol(&"a payload that ends before its parts do");
        let (head, mut rest) = part_of(bytes).ok_or_else(cut_short)?;
        let head = serde_json::from_slice(head).map_err(|problem| not_the_protocol(&problem))?;
        let mut images = vec![];
        while !rest.is_empty() {
            let (image, after) = part_of(rest).ok_or_else(cut_short)?;
            images.push(image.to_vec());
            rest = after;
        }
        Ok(Payload { head, images })
    }
}

/// Splits `bytes` into its first length-prefixed part (without the length)
/// and the rest. Returns `None` when `bytes` ends before the part does.
fn part_of(bytes: &[u8]) -> Option<(&[u8], &[u8])> {
    let (length, after) = bytes.split_first_chunk::<4>()?;
    after.split_at_checked(u32::from_be_bytes(*length) as usize)
}
