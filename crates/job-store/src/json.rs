use crate::{Error, MAX_JSON_BYTES};
use serde::Deserialize;
use serde::de::{MapAccess, SeqAccess, Visitor};
use serde_json::value::RawValue;
use std::collections::BTreeMap;
use std::fmt;

const MAX_NODES: usize = 100_000;

/// Sorted object keys, normalized strings/whitespace, exact numeric lexemes.
/// Duplicate keys at every nesting level are rejected, before creating a Value.
/// Numeric spelling is significant (`1.0` and `1` are distinct requests); no
/// binary floating point conversion participates in idempotency or auditing.
#[derive(Clone, Eq, PartialEq)]
pub struct CanonicalJson(String);

impl CanonicalJson {
    pub fn parse(input: &str) -> Result<Self, Error> {
        Self::parse_with_boundary(input, false)
    }
    /// Validate a raw protocol frame before an SDK creates serde_json::Value.
    /// With arbitrary_precision, an object containing this private key can be
    /// coerced into a number by Value's visitor. Reject the object key, while
    /// allowing ordinary strings which merely contain that spelling.
    pub fn parse_protocol(input: &str) -> Result<Self, Error> {
        Self::parse_with_boundary(input, true)
    }
    fn parse_with_boundary(input: &str, protocol: bool) -> Result<Self, Error> {
        if input.len() > MAX_JSON_BYTES {
            return Err(Error::Invalid("JSON byte budget"));
        }
        let raw: &RawValue = serde_json::from_str(input).map_err(|_| Error::Invalid("JSON"))?;
        let mut result = String::with_capacity(input.len());
        canonical(raw, 0, &mut 0, &mut result, protocol)?;
        if result.len() > MAX_JSON_BYTES {
            return Err(Error::Invalid("JSON byte budget"));
        }
        Ok(Self(result))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for CanonicalJson {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CanonicalJson")
            .field("bytes", &self.0.len())
            .finish_non_exhaustive()
    }
}

fn canonical(
    raw: &RawValue,
    depth: usize,
    nodes: &mut usize,
    output: &mut String,
    protocol: bool,
) -> Result<(), Error> {
    *nodes += 1;
    if depth > 64 || *nodes > MAX_NODES {
        return Err(Error::Invalid("JSON structure budget"));
    }
    let input = raw.get();
    match input.as_bytes()[0] {
        b'{' => {
            let entries: UniqueObject<'_> = serde_json::from_str(input)
                .map_err(|_| Error::Invalid("duplicate or invalid JSON object"))?;
            output.push('{');
            for (index, (key, value)) in entries.0.into_iter().enumerate() {
                if protocol && key == "$serde_json::private::Number" {
                    return Err(Error::Invalid("reserved JSON object key"));
                }
                if index > 0 {
                    output.push(',');
                }
                output.push_str(
                    &serde_json::to_string(&key).map_err(|_| Error::Invalid("JSON key"))?,
                );
                output.push(':');
                canonical(value, depth + 1, nodes, output, protocol)?;
            }
            output.push('}');
        }
        b'[' => {
            let entries: BoundedArray<'_> =
                serde_json::from_str(input).map_err(|_| Error::Invalid("JSON array budget"))?;
            output.push('[');
            for (index, value) in entries.0.into_iter().enumerate() {
                if index > 0 {
                    output.push(',');
                }
                canonical(value, depth + 1, nodes, output, protocol)?;
            }
            output.push(']');
        }
        b'"' => {
            let text: String =
                serde_json::from_str(input).map_err(|_| Error::Invalid("JSON string"))?;
            output.push_str(
                &serde_json::to_string(&text).map_err(|_| Error::Invalid("JSON string"))?,
            );
        }
        _ => output.push_str(input), // RawValue validated this exact scalar, not a spoofed number map.
    }
    Ok(())
}

struct UniqueObject<'a>(BTreeMap<String, &'a RawValue>);
impl<'de> Deserialize<'de> for UniqueObject<'de> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ObjectVisitor;
        impl<'de> Visitor<'de> for ObjectVisitor {
            type Value = UniqueObject<'de>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a bounded unique-key object")
            }
            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
                let mut entries = BTreeMap::new();
                while let Some((key, value)) = map.next_entry::<String, &'de RawValue>()? {
                    if entries.len() >= MAX_NODES || entries.insert(key, value).is_some() {
                        return Err(serde::de::Error::custom("duplicate key or node budget"));
                    }
                }
                Ok(UniqueObject(entries))
            }
        }
        deserializer.deserialize_map(ObjectVisitor)
    }
}

struct BoundedArray<'a>(Vec<&'a RawValue>);
impl<'de> Deserialize<'de> for BoundedArray<'de> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ArrayVisitor;
        impl<'de> Visitor<'de> for ArrayVisitor {
            type Value = BoundedArray<'de>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a bounded array")
            }
            fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<Self::Value, S::Error> {
                let mut entries = Vec::new();
                while let Some(value) = seq.next_element::<&'de RawValue>()? {
                    if entries.len() >= MAX_NODES {
                        return Err(serde::de::Error::custom("node budget"));
                    }
                    entries.push(value);
                }
                Ok(BoundedArray(entries))
            }
        }
        deserializer.deserialize_seq(ArrayVisitor)
    }
}
