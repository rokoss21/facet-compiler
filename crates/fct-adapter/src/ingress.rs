//! Bounded decoding for raw recordings, runtime input and embedded arguments.
//! A serde_json::Value supplied by a caller can no longer reveal duplicate keys.

use crate::{AdapterError, AdapterResult};
use serde::de::{DeserializeSeed, Error, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value};
use std::fmt;

pub const MAX_JSON_BYTES: usize = 1 << 20;
const MAX_DEPTH: usize = 32;
const MAX_ITEMS: usize = 4096;
const MAX_VALUES: usize = 65536;

/// Reject ambiguous input before any map can discard the first occurrence.
/// Do not forward serde diagnostics: they may contain untrusted keys or values.
pub fn decode_json(raw: &[u8]) -> AdapterResult<Value> {
    if raw.len() > MAX_JSON_BYTES {
        return Err(AdapterError::MalformedResponse(
            "JSON byte limit exceeded".into(),
        ));
    }
    let mut decoder = serde_json::Deserializer::from_slice(raw);
    let mut remaining = MAX_VALUES;
    let value = Node {
        depth: 0,
        remaining: &mut remaining,
    }
    .deserialize(&mut decoder)
    .and_then(|v| decoder.end().map(|()| v))
    .map_err(|_| AdapterError::MalformedResponse("invalid, duplicate or excessive JSON".into()))?;
    reject_underflow(raw)?;
    Ok(value)
}

// After syntax validation, inspect number tokens outside strings. The serde
// visitor cannot distinguish a nonzero mantissa rounded to zero from real zero.
fn reject_underflow(raw: &[u8]) -> AdapterResult<()> {
    let mut bytes = raw.iter().copied().enumerate().peekable();
    while let Some((start, byte)) = bytes.next() {
        if byte == b'"' {
            while let Some((_, c)) = bytes.next() {
                match c {
                    b'"' => break,
                    b'\\' => {
                        bytes.next();
                    }
                    _ => {}
                }
            }
        } else if byte.is_ascii_digit() {
            while bytes
                .next_if(|(_, c)| matches!(c, b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-'))
                .is_some()
            {}
            let end = bytes.peek().map_or(raw.len(), |(i, _)| *i);
            let token = &raw[start..end];
            if token.contains(&b'e') || token.contains(&b'E') || token.len() > 308 {
                let nonzero = token
                    .iter()
                    .take_while(|&&c| !matches!(c, b'e' | b'E'))
                    .any(|c| matches!(c, b'1'..=b'9'));
                if nonzero
                    && std::str::from_utf8(token)
                        .ok()
                        .and_then(|s| s.parse::<f64>().ok())
                        == Some(0.0)
                {
                    return Err(AdapterError::MalformedResponse("number underflow".into()));
                }
            }
        }
    }
    Ok(())
}

struct Node<'a> {
    depth: usize,
    remaining: &'a mut usize,
}

impl Node<'_> {
    fn child(&mut self) -> Node<'_> {
        Node {
            depth: self.depth + 1,
            remaining: self.remaining,
        }
    }
}

impl<'de> DeserializeSeed<'de> for Node<'_> {
    type Value = Value;

    fn deserialize<D: serde::Deserializer<'de>>(self, decoder: D) -> Result<Value, D::Error> {
        *self.remaining = self
            .remaining
            .checked_sub(1)
            .ok_or_else(|| D::Error::custom("value limit"))?;
        decoder.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Node<'_> {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a bounded JSON value")
    }

    fn visit_unit<E: Error>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }
    fn visit_bool<E: Error>(self, value: bool) -> Result<Value, E> {
        Ok(value.into())
    }
    fn visit_str<E: Error>(self, value: &str) -> Result<Value, E> {
        Ok(value.into())
    }

    // Keep exactly represented signed integers for the FTS range check so the
    // caller can still identify the invalid argument by its declared path.
    fn visit_i64<E: Error>(self, value: i64) -> Result<Value, E> {
        Ok(value.into())
    }
    fn visit_u64<E: Error>(self, value: u64) -> Result<Value, E> {
        i64::try_from(value)
            .map(Value::from)
            .map_err(|_| E::custom("integer overflow"))
    }
    fn visit_f64<E: Error>(self, value: f64) -> Result<Value, E> {
        if !value.is_finite() || value.abs() > 9_007_199_254_740_991.0 {
            return Err(E::custom("number outside the recorded domain"));
        }
        Ok(value.into())
    }

    fn visit_seq<A: SeqAccess<'de>>(mut self, mut items: A) -> Result<Value, A::Error> {
        if self.depth >= MAX_DEPTH {
            return Err(A::Error::custom("array depth"));
        }
        let mut values = Vec::new();
        while let Some(item) = items.next_element_seed(self.child())? {
            if values.len() == MAX_ITEMS {
                return Err(A::Error::custom("array length"));
            }
            values.push(item);
        }
        Ok(Value::Array(values))
    }

    fn visit_map<A: MapAccess<'de>>(mut self, mut entries: A) -> Result<Value, A::Error> {
        if self.depth >= MAX_DEPTH {
            return Err(A::Error::custom("object depth"));
        }
        let mut values = Map::new();
        while let Some(key) = entries.next_key::<String>()? {
            if values.len() == MAX_ITEMS || values.contains_key(&key) {
                return Err(A::Error::custom("duplicate key or object length"));
            }
            values.insert(key, entries.next_value_seed(self.child())?);
        }
        Ok(Value::Object(values))
    }
}
