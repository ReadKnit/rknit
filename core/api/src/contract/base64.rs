//! Base64 (RFC 4648, padded), used to encode and decode bytes as text:
//! encoding images as `data:` URIs in single-file HTML, and decoding the
//! tokens of a tiktoken vocabulary.

const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Encodes `bytes` as Base64.
pub fn encode_base64(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0];
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(b2 & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Decodes the Base64 `text` into bytes. Returns `None` if `text` is not
/// valid Base64, or has padding anywhere other than at its end.
pub fn decode_base64(text: &str) -> Option<Vec<u8>> {
    fn value(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let (chunks, []) = text.as_bytes().as_chunks::<4>() else {
        return None;
    };
    let last = chunks.len().saturating_sub(1);
    let mut out = Vec::with_capacity(chunks.len() * 3);
    for (at, &[a, b, c, d]) in chunks.iter().enumerate() {
        let (a, b) = (value(a)?, value(b)?);
        out.push((a << 2) | (b >> 4));
        match (c, d) {
            (b'=', b'=') if at == last => {}
            (c, b'=') if at == last => out.push((b << 4) | (value(c)? >> 2)),
            (c, d) => {
                let (c, d) = (value(c)?, value(d)?);
                out.push((b << 4) | (c >> 2));
                out.push((c << 6) | d);
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_come_back_from_their_base64() {
        for bytes in [&b""[..], b"f", b"fo", b"foo", b"foob", &[0, 255, 137, 80, 78, 71]] {
            assert_eq!(decode_base64(&encode_base64(bytes)).as_deref(), Some(bytes));
        }
        assert_eq!(encode_base64(b"foob"), "Zm9vYg==");
        for not_base64 in ["Zm9vY", "Zm9v YQ==", "Zg==Zm9v", "Z===", "Zm9v-_==", "=AAA"] {
            assert_eq!(decode_base64(not_base64), None, "{}", not_base64);
        }
    }
}
