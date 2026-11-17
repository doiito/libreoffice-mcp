//! Reject duplicate properties at every depth before typed JSON deserialization.
use crate::{Error, MAX_RESPONSE_BYTES, MAX_VALUE_BYTES, ModelOutput};
use serde::{
    Deserialize, Deserializer,
    de::{self, MapAccess, SeqAccess, Visitor},
};
use serde_json::Value;
use std::{collections::BTreeSet, fmt};
struct Unique(Value);
impl<'de> Deserialize<'de> for Unique {
    fn deserialize<D: Deserializer<'de>>(decoder: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Unique;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("bounded JSON with unique properties")
            }
            fn visit_bool<E: de::Error>(self, v: bool) -> Result<Unique, E> {
                Ok(Unique(v.into()))
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Unique, E> {
                Ok(Unique(v.into()))
            }
            fn visit_string<E: de::Error>(self, v: String) -> Result<Unique, E> {
                Ok(Unique(v.into()))
            }
            fn visit_unit<E: de::Error>(self) -> Result<Unique, E> {
                Ok(Unique(Value::Null))
            }
            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Unique, E> {
                Ok(Unique(v.into()))
            }
            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Unique, E> {
                Ok(Unique(v.into()))
            }
            fn visit_f64<E: de::Error>(self, v: f64) -> Result<Unique, E> {
                serde_json::Number::from_f64(v)
                    .map(|n| Unique(Value::Number(n)))
                    .ok_or_else(|| E::custom("invalid number"))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Unique, A::Error> {
                let mut out = Vec::new();
                while let Some(v) = seq.next_element::<Unique>()? {
                    out.push(v.0)
                }
                Ok(Unique(out.into()))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Unique, A::Error> {
                let mut out = serde_json::Map::new();
                while let Some(key) = map.next_key::<String>()? {
                    if out.contains_key(&key) {
                        return Err(de::Error::custom("duplicate property"));
                    }
                    out.insert(key, map.next_value::<Unique>()?.0);
                }
                Ok(Unique(Value::Object(out)))
            }
        }
        decoder.deserialize_any(V)
    }
}
pub(crate) fn value(bytes: &[u8], max: usize) -> Result<Value, Error> {
    if bytes.len() > max {
        return Err(Error::ModelOutput);
    }
    serde_json::from_slice::<Unique>(bytes)
        .map(|v| v.0)
        .map_err(|_| Error::ModelOutput)
}
pub fn parse(bytes: &[u8], requested: &BTreeSet<String>) -> Result<ModelOutput, Error> {
    if requested.is_empty() || requested.len() > crate::MAX_TAGS {
        return Err(Error::InvalidInput);
    }
    let out: ModelOutput = serde_json::from_value(value(bytes, MAX_RESPONSE_BYTES)?)
        .map_err(|_| Error::ModelOutput)?;
    let mut uncertain = BTreeSet::new();
    if out.values.len() > requested.len()
        || out.evidence.len() > requested.len()
        || out.uncertain.len() > requested.len()
    {
        return Err(Error::ModelOutput);
    }
    for (key, value) in out.values.iter().chain(out.evidence.iter()) {
        if !requested.contains(key) || !crate::model::valid_text(value, MAX_VALUE_BYTES) {
            return Err(Error::ModelOutput);
        }
    }
    for tag in &out.uncertain {
        if !requested.contains(tag)
            || !uncertain.insert(tag)
            || out.values.get(tag).is_some_and(|v| !v.is_empty())
            || out.evidence.get(tag).is_some_and(|v| !v.is_empty())
        {
            return Err(Error::ModelOutput);
        }
    }
    if out
        .evidence
        .iter()
        .any(|(k, v)| !v.is_empty() && out.values.get(k).is_none_or(|v| v.is_empty()))
    {
        return Err(Error::ModelOutput);
    }
    Ok(out)
}
