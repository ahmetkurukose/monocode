//! MessagePack to JSON, for showing values. The whole input must be one
//! value; anything left over, truncated or nested too deep is refused.

use serde_json::{Map, Value as Json};

const MAX_DEPTH: usize = 200;

pub fn decode(bytes: &[u8]) -> Result<Json, String> {
    let mut reader = Reader { data: bytes, at: 0 };
    let value = reader.value(0)?;
    if reader.at != bytes.len() {
        return Err(format!(
            "{} bytes are left after the MessagePack value",
            bytes.len() - reader.at
        ));
    }
    Ok(value)
}

struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8], String> {
        let end = self
            .at
            .checked_add(n)
            .filter(|e| *e <= self.data.len())
            .ok_or("The MessagePack value ends early")?;
        let out = &self.data[self.at..end];
        self.at = end;
        Ok(out)
    }

    fn be(&mut self, n: usize) -> Result<u64, String> {
        Ok(self
            .take(n)?
            .iter()
            .fold(0u64, |acc, b| (acc << 8) | u64::from(*b)))
    }

    /// A length, checked against what is left so a bogus header cannot
    /// make a huge allocation.
    fn len(&mut self, n: usize, item_size: usize) -> Result<usize, String> {
        let len = usize::try_from(self.be(n)?).map_err(|_| "A length is too large")?;
        let left = self.data.len() - self.at;
        if len.saturating_mul(item_size) > left {
            return Err("A MessagePack length is longer than the value".into());
        }
        Ok(len)
    }

    fn text(&mut self, len: usize) -> Result<Json, String> {
        let bytes = self.take(len)?;
        Ok(Json::String(match std::str::from_utf8(bytes) {
            Ok(s) => s.to_owned(),
            Err(_) => super::parse::escape(bytes),
        }))
    }

    fn bin(&mut self, len: usize) -> Result<Json, String> {
        let bytes = self.take(len)?;
        Ok(Json::String(format!("0x{}", hex(bytes))))
    }

    fn ext(&mut self, len: usize) -> Result<Json, String> {
        let kind = self.take(1)?[0] as i8;
        let data = self.take(len)?;
        // Type -1 is the standard timestamp.
        if kind == -1 {
            let seconds = match data.len() {
                4 => Some(u32::from_be_bytes(data.try_into().unwrap()) as i64),
                8 => {
                    let n = u64::from_be_bytes(data.try_into().unwrap());
                    Some((n & 0x3_ffff_ffff) as i64)
                }
                12 => Some(i64::from_be_bytes(data[4..12].try_into().unwrap())),
                _ => None,
            };
            if let Some(t) = seconds.and_then(|s| chrono::DateTime::from_timestamp(s, 0)) {
                return Ok(Json::String(t.to_rfc3339()));
            }
        }
        let mut map = Map::new();
        map.insert("ext".into(), Json::from(kind));
        map.insert("data".into(), Json::String(format!("0x{}", hex(data))));
        Ok(Json::Object(map))
    }

    fn array(&mut self, len: usize, depth: usize) -> Result<Json, String> {
        let mut items = Vec::with_capacity(len);
        for _ in 0..len {
            items.push(self.value(depth + 1)?);
        }
        Ok(Json::Array(items))
    }

    fn map(&mut self, len: usize, depth: usize) -> Result<Json, String> {
        let mut map = Map::new();
        for _ in 0..len {
            let key = match self.value(depth + 1)? {
                Json::String(s) => s,
                other => other.to_string(),
            };
            let value = self.value(depth + 1)?;
            map.insert(key, value);
        }
        Ok(Json::Object(map))
    }

    fn value(&mut self, depth: usize) -> Result<Json, String> {
        if depth > MAX_DEPTH {
            return Err("The MessagePack value is nested too deep".into());
        }
        let b = self.take(1)?[0];
        Ok(match b {
            0x00..=0x7f => Json::from(b),
            0x80..=0x8f => self.map(usize::from(b & 0x0f), depth)?,
            0x90..=0x9f => self.array(usize::from(b & 0x0f), depth)?,
            0xa0..=0xbf => self.text(usize::from(b & 0x1f))?,
            0xc0 => Json::Null,
            0xc2 => Json::Bool(false),
            0xc3 => Json::Bool(true),
            0xc4 => {
                let n = self.len(1, 1)?;
                self.bin(n)?
            }
            0xc5 => {
                let n = self.len(2, 1)?;
                self.bin(n)?
            }
            0xc6 => {
                let n = self.len(4, 1)?;
                self.bin(n)?
            }
            0xc7 => {
                let n = self.len(1, 1)?;
                self.ext(n)?
            }
            0xc8 => {
                let n = self.len(2, 1)?;
                self.ext(n)?
            }
            0xc9 => {
                let n = self.len(4, 1)?;
                self.ext(n)?
            }
            0xca => {
                let bits = self.be(4)? as u32;
                float(f64::from(f32::from_bits(bits)))
            }
            0xcb => float(f64::from_bits(self.be(8)?)),
            0xcc => Json::from(self.be(1)?),
            0xcd => Json::from(self.be(2)?),
            0xce => Json::from(self.be(4)?),
            0xcf => Json::from(self.be(8)?),
            0xd0 => Json::from(self.be(1)? as u8 as i8),
            0xd1 => Json::from(self.be(2)? as u16 as i16),
            0xd2 => Json::from(self.be(4)? as u32 as i32),
            0xd3 => Json::from(self.be(8)? as i64),
            0xd4 => self.ext(1)?,
            0xd5 => self.ext(2)?,
            0xd6 => self.ext(4)?,
            0xd7 => self.ext(8)?,
            0xd8 => self.ext(16)?,
            0xd9 => {
                let n = self.len(1, 1)?;
                self.text(n)?
            }
            0xda => {
                let n = self.len(2, 1)?;
                self.text(n)?
            }
            0xdb => {
                let n = self.len(4, 1)?;
                self.text(n)?
            }
            0xdc => {
                let n = self.len(2, 1)?;
                self.array(n, depth)?
            }
            0xdd => {
                let n = self.len(4, 1)?;
                self.array(n, depth)?
            }
            0xde => {
                let n = self.len(2, 2)?;
                self.map(n, depth)?
            }
            0xdf => {
                let n = self.len(4, 2)?;
                self.map(n, depth)?
            }
            0xe0..=0xff => Json::from(b as i8),
            0xc1 => return Err("0xc1 is not used by MessagePack".into()),
        })
    }
}

fn float(f: f64) -> Json {
    serde_json::Number::from_f64(f)
        .map(Json::Number)
        .unwrap_or_else(|| Json::String(f.to_string()))
}

pub(super) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn decodes_maps_arrays_numbers_and_strings() {
        // {"a": 1, "b": [true, null, -2, 1.5], "c": "çay"}
        let mut m = vec![
            0x83, 0xa1, b'a', 0x01, 0xa1, b'b', 0x94, 0xc3, 0xc0, 0xfe, 0xcb,
        ];
        m.extend(1.5f64.to_be_bytes());
        m.extend([0xa1, b'c', 0xa4]);
        m.extend("çay".as_bytes());
        assert_eq!(
            decode(&m).unwrap(),
            json!({"a": 1, "b": [true, null, -2, 1.5], "c": "çay"})
        );
        assert_eq!(decode(&[0xcd, 0x01, 0x00]).unwrap(), json!(256));
        assert_eq!(decode(&[0xd0, 0x80]).unwrap(), json!(-128));
        assert_eq!(decode(&[0xc4, 2, 0xde, 0xad]).unwrap(), json!("0xdead"));
    }

    #[test]
    fn refuses_what_is_not_one_whole_value() {
        assert!(decode(b"hello").is_err());
        assert!(decode(&[0x92, 0x01]).is_err());
        assert!(decode(&[0xdd, 0xff, 0xff, 0xff, 0xff]).is_err());
        assert!(decode(&[0xc1]).is_err());
        assert!(decode(&[]).is_err());
    }
}
