//! Minimal base64 decoder (standard and URL-safe alphabets).
//!
//! The crate deliberately avoids an extra dependency for the single place
//! base64 appears (JSON-lines TTS audio payloads).

use crate::error::SpeechError;

pub(crate) fn decode_base64(input: &str) -> Result<Vec<u8>, SpeechError> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buffer: u32 = 0;
    let mut bits: u32 = 0;
    let mut seen_padding = false;

    for c in input.chars() {
        if c.is_ascii_whitespace() {
            continue;
        }
        if c == '=' {
            seen_padding = true;
            continue;
        }
        if seen_padding {
            return Err(SpeechError::Audio(
                "invalid base64: data after padding".into(),
            ));
        }
        let value = match c {
            'A'..='Z' => c as u32 - 'A' as u32,
            'a'..='z' => c as u32 - 'a' as u32 + 26,
            '0'..='9' => c as u32 - '0' as u32 + 52,
            '+' | '-' => 62,
            '/' | '_' => 63,
            _ => {
                return Err(SpeechError::Audio(format!(
                    "invalid base64 character: {c:?}"
                )))
            }
        };
        buffer = (buffer << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buffer >> bits) & 0xFF) as u8);
        }
    }
    if bits == 6 {
        return Err(SpeechError::Audio("invalid base64 length".into()));
    }
    Ok(out)
}

#[cfg(test)]
pub(crate) fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 63) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 63) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_standard_and_url_safe() {
        assert_eq!(decode_base64("SGVsbG8=").unwrap(), b"Hello");
        assert_eq!(decode_base64("SGVsbG8").unwrap(), b"Hello");
        assert_eq!(decode_base64("").unwrap(), Vec::<u8>::new());
        assert_eq!(decode_base64(" _-8= ").unwrap(), vec![0xFF, 0xEF]);
    }

    #[test]
    fn round_trips_arbitrary_bytes() {
        for len in 0..40 {
            let data: Vec<u8> = (0..len).map(|i| (i as u8).wrapping_mul(37)).collect();
            let encoded = encode_base64(&data);
            assert_eq!(decode_base64(&encoded).unwrap(), data, "len={len}");
        }
    }

    #[test]
    fn rejects_bad_input() {
        assert!(decode_base64("!!!!").is_err());
        assert!(decode_base64("A").is_err());
        assert!(decode_base64("AA=A").is_err());
    }
}
