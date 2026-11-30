//! Showing a stored value: as text, JSON, a decoded pickle, decompressed,
//! MessagePack, base64 or a hex dump. `Auto` picks the first that fits:
//! pickle, then gzip/zlib, then UTF-8 (JSON pretty-printed), then hex.

use super::{msgpack, pickle};
use serde_json::Value as Json;
use std::io::Read;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Decoder {
    Auto,
    Text,
    Json,
    Pickle,
    Compressed,
    MsgPack,
    Base64,
    Hex,
}

impl Decoder {
    pub const ALL: [Self; 8] = [
        Self::Auto,
        Self::Text,
        Self::Json,
        Self::Pickle,
        Self::Compressed,
        Self::MsgPack,
        Self::Base64,
        Self::Hex,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Text => "Text",
            Self::Json => "JSON",
            Self::Pickle => "Pickle",
            Self::Compressed => "Gzip / Zlib",
            Self::MsgPack => "MessagePack",
            Self::Base64 => "Base64",
            Self::Hex => "Hex",
        }
    }
}

/// A value as it is shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decoded {
    pub text: String,
    /// What was found: "text", "JSON", "pickle", "gzip → JSON", "hex"…
    pub label: String,
    /// The text is JSON (pretty-printed).
    pub json: bool,
    /// The text is the stored bytes exactly, so editing it and saving
    /// writes back the same kind of value.
    pub editable: bool,
    /// Why the chosen decoder did not apply (the text is then a hex dump).
    pub error: Option<String>,
}

/// Decompressed values are capped: a small value can inflate to anything.
const MAX_INFLATED: u64 = 64 * 1024 * 1024;

pub fn decode(bytes: &[u8], decoder: Decoder) -> Decoded {
    match decoder {
        Decoder::Auto => auto(bytes, 0),
        Decoder::Text => Decoded {
            text: String::from_utf8_lossy(bytes).into_owned(),
            label: "text".into(),
            json: false,
            editable: std::str::from_utf8(bytes).is_ok(),
            error: None,
        },
        Decoder::Json => match std::str::from_utf8(bytes)
            .ok()
            .and_then(|t| serde_json::from_str::<Json>(t).ok())
        {
            Some(json) => Decoded {
                text: pretty(&json),
                label: "JSON".into(),
                json: true,
                editable: true,
                error: None,
            },
            None => failed(bytes, "The value is not JSON"),
        },
        Decoder::Pickle => {
            let body = pickle::payload(bytes).unwrap_or(bytes);
            match pickle::decode(body) {
                Ok(json) => from_json(json, "pickle"),
                Err(e) => failed(bytes, &e),
            }
        }
        Decoder::Compressed => match inflate_any(bytes) {
            Some((kind, inner)) => {
                let mut shown = auto(&inner, 1);
                shown.label = format!("{kind} → {}", shown.label);
                shown.editable = false;
                shown
            }
            None => failed(bytes, "The value is not gzip, zlib or deflate data"),
        },
        Decoder::MsgPack => match msgpack::decode(bytes) {
            Ok(json) => from_json(json, "MessagePack"),
            Err(e) => failed(bytes, &e),
        },
        Decoder::Base64 => match std::str::from_utf8(bytes).ok().and_then(base64) {
            Some(inner) => {
                let mut shown = auto(&inner, 1);
                shown.label = format!("base64 → {}", shown.label);
                shown.editable = false;
                shown
            }
            None => failed(bytes, "The value is not base64"),
        },
        Decoder::Hex => Decoded {
            text: hex_dump(bytes),
            label: "hex".into(),
            json: false,
            editable: false,
            error: None,
        },
    }
}

fn auto(bytes: &[u8], depth: usize) -> Decoded {
    if let Some(Ok(json)) = pickle::payload(bytes).map(pickle::decode) {
        return from_json(json, "pickle");
    }
    if let (0, Some((kind, inner))) = (depth, inflate(bytes)) {
        let mut shown = auto(&inner, depth + 1);
        shown.label = format!("{kind} → {}", shown.label);
        shown.editable = false;
        return shown;
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => {
            let trimmed = text.trim_start();
            let parsed = (trimmed.starts_with('{') || trimmed.starts_with('['))
                .then(|| serde_json::from_str::<Json>(text).ok())
                .flatten();
            if let Some(json) = parsed {
                return Decoded {
                    text: pretty(&json),
                    label: "JSON".into(),
                    json: true,
                    editable: true,
                    error: None,
                };
            }
            Decoded {
                text: text.to_owned(),
                label: "text".into(),
                json: false,
                editable: true,
                error: None,
            }
        }
        Err(_) => Decoded {
            text: hex_dump(bytes),
            label: "binary (hex)".into(),
            json: false,
            editable: false,
            error: None,
        },
    }
}

fn from_json(json: Json, label: &str) -> Decoded {
    Decoded {
        text: pretty(&json),
        label: label.into(),
        json: true,
        editable: false,
        error: None,
    }
}

fn failed(bytes: &[u8], why: &str) -> Decoded {
    Decoded {
        text: hex_dump(bytes),
        label: "hex".into(),
        json: false,
        editable: false,
        error: Some(why.to_owned()),
    }
}

fn pretty(json: &Json) -> String {
    serde_json::to_string_pretty(json).unwrap_or_else(|_| json.to_string())
}

/// Gzip (`1f 8b`), zlib (`78 ..` with a valid header check) or, failing
/// those, raw deflate.
pub fn inflate(bytes: &[u8]) -> Option<(&'static str, Vec<u8>)> {
    let read = |mut reader: Box<dyn Read + '_>| -> Option<Vec<u8>> {
        let mut out = Vec::new();
        (&mut reader)
            .take(MAX_INFLATED)
            .read_to_end(&mut out)
            .ok()?;
        Some(out)
    };
    if bytes.starts_with(&[0x1f, 0x8b]) {
        return read(Box::new(flate2::read::GzDecoder::new(bytes))).map(|b| ("gzip", b));
    }
    if bytes.len() >= 2
        && bytes[0] & 0x0f == 8
        && (u16::from(bytes[0]) << 8 | u16::from(bytes[1])).is_multiple_of(31)
    {
        return read(Box::new(flate2::read::ZlibDecoder::new(bytes))).map(|b| ("zlib", b));
    }
    None
}

/// Inflates raw deflate too, for the explicit decoder.
fn inflate_any(bytes: &[u8]) -> Option<(&'static str, Vec<u8>)> {
    inflate(bytes).or_else(|| {
        let mut out = Vec::new();
        flate2::read::DeflateDecoder::new(bytes)
            .take(MAX_INFLATED)
            .read_to_end(&mut out)
            .ok()
            .filter(|_| !out.is_empty())
            .map(|_| ("deflate", out))
    })
}

/// Standard or URL-safe base64, padding optional, whitespace ignored.
pub fn base64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let mut buffer = 0u32;
    let mut bits = 0;
    let mut seen = 0;
    for c in text.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            c if c.is_ascii_whitespace() => continue,
            _ => return None,
        };
        seen += 1;
        buffer = (buffer << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
        }
    }
    (seen > 0 && seen % 4 != 1).then_some(out)
}

/// `00000010  68 65 6c 6c 6f …  |hello…|`, at most 64 KB of it.
pub fn hex_dump(bytes: &[u8]) -> String {
    const SHOWN: usize = 64 * 1024;
    let mut out = String::new();
    for (row, chunk) in bytes[..bytes.len().min(SHOWN)].chunks(16).enumerate() {
        out.push_str(&format!("{:08x}  ", row * 16));
        for i in 0..16 {
            match chunk.get(i) {
                Some(b) => out.push_str(&format!("{b:02x} ")),
                None => out.push_str("   "),
            }
            if i == 7 {
                out.push(' ');
            }
        }
        out.push_str(" |");
        out.extend(chunk.iter().map(|b| {
            if b.is_ascii_graphic() || *b == b' ' {
                *b as char
            } else {
                '.'
            }
        }));
        out.push_str("|\n");
    }
    if bytes.len() > SHOWN {
        out.push_str(&format!("… {} more bytes\n", bytes.len() - SHOWN));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn gzip(data: &[u8]) -> Vec<u8> {
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(data).unwrap();
        e.finish().unwrap()
    }

    #[test]
    fn auto_finds_json_text_pickle_gzip_and_binary() {
        let d = decode(br#"{"a":1}"#, Decoder::Auto);
        assert!(d.json && d.editable);
        assert_eq!(d.text, "{\n  \"a\": 1\n}");
        let d = decode(b"plain", Decoder::Auto);
        assert_eq!((d.label.as_str(), d.editable), ("text", true));
        let d = decode(&gzip(br#"[1,2]"#), Decoder::Auto);
        assert_eq!(d.label, "gzip → JSON");
        assert!(!d.editable);
        let mut pickled = b"!".to_vec();
        pickled.extend([0x80, 4, b']', b'.']);
        assert_eq!(decode(&pickled, Decoder::Auto).label, "pickle");
        let d = decode(&[0xff, 0x00, 0x41], Decoder::Auto);
        assert!(d.text.starts_with("00000000  ff 00 41"));
        assert!(d.text.contains("|..A|"));
    }

    #[test]
    fn explicit_decoders_say_when_they_do_not_apply() {
        let d = decode(b"not json", Decoder::Json);
        assert!(d.error.is_some());
        assert_eq!(decode(b"aGVsbG8=", Decoder::Base64).text, "hello");
        assert_eq!(decode(b"aGVsbG8", Decoder::Base64).text, "hello");
        assert!(decode(b"%%%", Decoder::Base64).error.is_some());
        assert_eq!(
            decode(&[0x81, 0xa1, b'k', 0x07], Decoder::MsgPack).text,
            "{\n  \"k\": 7\n}"
        );
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all(b"zipped").unwrap();
        assert_eq!(
            decode(&z.finish().unwrap(), Decoder::Compressed).label,
            "zlib → text"
        );
        let mut raw =
            flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        raw.write_all(b"raw").unwrap();
        assert_eq!(inflate_any(&raw.finish().unwrap()).unwrap().1, b"raw");
    }
}
