//! Versioned, strict rich values. Numbers retain their decimal input lexeme.
use crate::{Error, Limits, xml};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq)]
pub enum TemplateValue {
    Text(String),
    TextLines(Vec<String>),
    List(Vec<String>),
    Date {
        value: String,
        format: Option<String>,
        locale: Option<String>,
    },
    Bool(bool),
    Number {
        value: DecimalInput,
        format: Option<String>,
        locale: Option<String>,
    },
    Choice(String),
    Rows(Vec<BTreeMap<String, TemplateValue>>),
    Image(crate::images::ImageValue),
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum DecimalInput {
    String(String),
    Number(serde_json::Number),
}

impl<'de> Deserialize<'de> for DecimalInput {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Box::<serde_json::value::RawValue>::deserialize(deserializer)?;
        let text = raw.get();
        if text.starts_with('"') {
            serde_json::from_str(text)
                .map(Self::String)
                .map_err(serde::de::Error::custom)
        } else if text.starts_with('-') || text.as_bytes().first().is_some_and(u8::is_ascii_digit) {
            serde_json::from_str(text)
                .map(Self::Number)
                .map_err(serde::de::Error::custom)
        } else {
            Err(serde::de::Error::custom(
                "number value must be a JSON number token or decimal string",
            ))
        }
    }
}

impl DecimalInput {
    pub fn lexeme(&self) -> String {
        match self {
            Self::String(v) => v.clone(),
            Self::Number(v) => v.to_string(),
        }
    }
}

impl From<&str> for TemplateValue {
    fn from(v: &str) -> Self {
        Self::Text(v.into())
    }
}
impl From<String> for TemplateValue {
    fn from(v: String) -> Self {
        Self::Text(v)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValueKind {
    #[default]
    Text,
    TextLines,
    List,
    Date,
    Bool,
    Number,
    Choice,
    Rows,
    Image,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum TypedValue {
    TextLines {
        value: Vec<String>,
    },
    List {
        value: Vec<String>,
    },
    Date {
        value: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        format: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        locale: Option<String>,
    },
    Bool {
        value: bool,
    },
    Number {
        value: DecimalInput,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        format: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        locale: Option<String>,
    },
    Choice {
        value: String,
    },
}

impl<'de> Deserialize<'de> for TemplateValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Box::<serde_json::value::RawValue>::deserialize(deserializer)?;
        if raw.get().starts_with('"') {
            return serde_json::from_str(raw.get())
                .map(Self::Text)
                .map_err(serde::de::Error::custom);
        }
        let RawMap(mut fields): RawMap =
            serde_json::from_str(raw.get()).map_err(serde::de::Error::custom)?;
        let kind = fields
            .remove("type")
            .ok_or_else(|| serde::de::Error::custom("missing rich value type"))?;
        let kind: ValueKind = decode::<_, D::Error>(&kind)?;
        let value = fields
            .remove("value")
            .ok_or_else(|| serde::de::Error::custom("missing rich value"))?;
        let format = fields
            .remove("format")
            .map(|v| decode::<String, D::Error>(&v))
            .transpose()?;
        let locale = fields
            .remove("locale")
            .map(|v| decode::<String, D::Error>(&v))
            .transpose()?;
        if !fields.is_empty()
            || (!matches!(kind, ValueKind::Date | ValueKind::Number)
                && (format.is_some() || locale.is_some()))
        {
            return Err(serde::de::Error::custom(
                "unknown property for rich value type",
            ));
        }
        Ok(match kind {
            ValueKind::Text => Self::Text(decode::<_, D::Error>(&value)?),
            ValueKind::TextLines => Self::TextLines(decode::<_, D::Error>(&value)?),
            ValueKind::List => {
                if value.get().len() > Limits::default().max_part_bytes {
                    return Err(serde::de::Error::custom("list input exceeds byte budget"));
                }
                let ListWire(items) = decode::<_, D::Error>(&value)?;
                Self::List(items)
            }
            ValueKind::Date => Self::Date {
                value: decode::<_, D::Error>(&value)?,
                format,
                locale,
            },
            ValueKind::Number => Self::Number {
                value: decode::<_, D::Error>(&value)?,
                format,
                locale,
            },
            ValueKind::Bool => Self::Bool(decode::<_, D::Error>(&value)?),
            ValueKind::Choice => Self::Choice(decode::<_, D::Error>(&value)?),
            ValueKind::Image => Self::Image(decode::<_, D::Error>(&value)?),
            ValueKind::Rows => {
                bounded_row_json(value.get()).map_err(serde::de::Error::custom)?;
                let RowsWire(rows) = decode::<RowsWire, D::Error>(&value)?;
                let mut decoded = Vec::with_capacity(rows.len());
                for RawMap(row) in rows {
                    let mut fields = BTreeMap::new();
                    for (name, raw) in row {
                        fields.insert(
                            name,
                            serde_json::from_str(raw.get()).map_err(serde::de::Error::custom)?,
                        );
                    }
                    decoded.push(fields);
                }
                let value = Self::Rows(decoded);
                validate_rows(&value, &Limits::default(), 0, &mut RowBudget::default())
                    .map_err(serde::de::Error::custom)?;
                value
            }
        })
    }
}

impl Serialize for TemplateValue {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let typed = match self {
            Self::Text(v) => return v.serialize(serializer),
            Self::TextLines(v) => TypedValue::TextLines { value: v.clone() },
            Self::List(v) => TypedValue::List { value: v.clone() },
            Self::Date {
                value,
                format,
                locale,
            } => TypedValue::Date {
                value: value.clone(),
                format: format.clone(),
                locale: locale.clone(),
            },
            Self::Bool(v) => TypedValue::Bool { value: *v },
            Self::Number {
                value,
                format,
                locale,
            } => TypedValue::Number {
                value: value.clone(),
                format: format.clone(),
                locale: locale.clone(),
            },
            Self::Choice(v) => TypedValue::Choice { value: v.clone() },
            Self::Image(v) => {
                #[derive(Serialize)]
                struct ImageValue<'a> {
                    #[serde(rename = "type")]
                    kind: &'static str,
                    value: &'a crate::images::ImageValue,
                }
                return ImageValue {
                    kind: "image",
                    value: v,
                }
                .serialize(serializer);
            }
            Self::Rows(v) => {
                #[derive(Serialize)]
                struct RowsValue<'a> {
                    #[serde(rename = "type")]
                    kind: &'static str,
                    value: &'a Vec<BTreeMap<String, TemplateValue>>,
                }
                return RowsValue {
                    kind: "rows",
                    value: v,
                }
                .serialize(serializer);
            }
        };
        typed.serialize(serializer)
    }
}

impl TemplateValue {
    pub fn kind(&self) -> ValueKind {
        match self {
            Self::Text(_) => ValueKind::Text,
            Self::TextLines(_) => ValueKind::TextLines,
            Self::List(_) => ValueKind::List,
            Self::Date { .. } => ValueKind::Date,
            Self::Bool(_) => ValueKind::Bool,
            Self::Number { .. } => ValueKind::Number,
            Self::Choice(_) => ValueKind::Choice,
            Self::Rows(_) => ValueKind::Rows,
            Self::Image(_) => ValueKind::Image,
        }
    }

    pub(crate) fn validate(&self, limits: &Limits) -> Result<(), Error> {
        let mut bytes = 0usize;
        let mut text = |v: &str| -> Result<(), Error> {
            bytes = bytes.saturating_add(v.len());
            if bytes > limits.max_part_bytes {
                return Err(Error::Value("value exceeds part size budget".into()));
            }
            xml::validate_value(v)
        };
        match self {
            Self::Text(v) | Self::Choice(v) => text(v)?,
            Self::TextLines(lines) | Self::List(lines) => {
                if matches!(self, Self::List(_)) && lines.is_empty() {
                    return Err(Error::Value(
                        "list requires at least one item; use if/each for zero items".into(),
                    ));
                }
                if lines.len() > 10_000 {
                    return Err(Error::Value("paragraph value exceeds 10000 items".into()));
                }
                for line in lines {
                    text(line)?;
                }
            }
            Self::Date {
                value,
                format,
                locale,
            } => {
                text(value)?;
                let date = crate::render::Date::parse(value)?;
                crate::render::format_date(
                    date,
                    format.as_deref().unwrap_or("yyyy-MM-dd"),
                    locale.as_deref().unwrap_or("en-US"),
                )?;
            }
            Self::Number {
                value,
                format,
                locale,
            } => {
                text(&value.lexeme())?;
                crate::render::format_number(
                    &value.lexeme(),
                    format.as_deref(),
                    locale.as_deref().unwrap_or("en-US"),
                )?;
            }
            Self::Bool(_) => (),
            Self::Image(image) => {
                if image.bytes_len() > limits.max_part_bytes {
                    return Err(Error::Value(
                        "image exceeds configured value byte limit".into(),
                    ));
                }
            } // Immutable constructor has checked headers; global inventory precedes pixel allocation.
            Self::Rows(_) => {
                validate_rows(self, limits, 0, &mut RowBudget::default())?;
            }
        }
        Ok(())
    }

    pub(crate) fn digest(&self) -> String {
        if let Self::Image(image) = self {
            return image.digest();
        }
        if let Self::Text(text) = self {
            crate::sha256(text.as_bytes())
        } else {
            crate::sha256(&serde_json::to_vec(self).expect("validated rich value serializes"))
        }
    }
}

pub(crate) const MAX_ROWS: usize = 10_000;
pub(crate) const MAX_ROW_FIELDS: usize = 100_000;
#[derive(Default)]
struct RowBudget {
    rows: usize,
    fields: usize,
    bytes: usize,
    images: usize,
    image_bytes: usize,
    image_pixels: u64,
    image_decoded_bytes: u64,
}
fn validate_rows(
    value: &TemplateValue,
    limits: &Limits,
    depth: usize,
    budget: &mut RowBudget,
) -> Result<(), Error> {
    if let TemplateValue::Rows(rows) = value {
        if depth >= crate::blocks::MAX_DEPTH {
            return Err(Error::Value("rows value nesting exceeds depth two".into()));
        }
        budget.rows = budget.rows.saturating_add(rows.len());
        if budget.rows > MAX_ROWS {
            return Err(Error::Value("rows values exceed total row budget".into()));
        }
        for row in rows {
            budget.fields = budget.fields.saturating_add(row.len());
            if budget.fields > MAX_ROW_FIELDS {
                return Err(Error::Value("rows values exceed field budget".into()));
            }
            for (name, field) in row {
                if !crate::tags::valid_name(name) {
                    return Err(Error::Value("invalid row field name".into()));
                }
                budget.bytes = budget.bytes.saturating_add(name.len());
                validate_rows(field, limits, depth + 1, budget)?;
            }
        }
    } else {
        value.validate(limits)?;
        let bytes = match value {
            TemplateValue::Text(v) | TemplateValue::Choice(v) => v.len(),
            TemplateValue::TextLines(v) | TemplateValue::List(v) => v
                .iter()
                .map(String::len)
                .fold(0usize, usize::saturating_add),
            TemplateValue::Date {
                value,
                format,
                locale,
            } => value
                .len()
                .saturating_add(format.as_ref().map_or(0, String::len))
                .saturating_add(locale.as_ref().map_or(0, String::len)),
            TemplateValue::Number {
                value,
                format,
                locale,
            } => value
                .lexeme()
                .len()
                .saturating_add(format.as_ref().map_or(0, String::len))
                .saturating_add(locale.as_ref().map_or(0, String::len)),
            TemplateValue::Bool(_) => 1,
            TemplateValue::Image(image) => {
                budget.images = budget.images.saturating_add(1);
                budget.image_bytes = budget.image_bytes.saturating_add(image.bytes_len());
                budget.image_pixels = budget.image_pixels.saturating_add(image.pixel_count());
                budget.image_decoded_bytes = budget
                    .image_decoded_bytes
                    .saturating_add(image.decoded_bytes());
                if budget.images > crate::images::MAX_IMAGE_VALUES
                    || budget.image_bytes > crate::images::MAX_REQUEST_IMAGE_BYTES
                    || budget.image_pixels > crate::images::MAX_REQUEST_IMAGE_PIXELS
                    || budget.image_decoded_bytes > 128 * 1024 * 1024
                {
                    return Err(Error::Value(
                        "image values exceed aggregate byte, pixel or count budget".into(),
                    ));
                }
                image.bytes_len().saturating_add(image.license_note().len())
            }
            TemplateValue::Rows(_) => unreachable!(),
        };
        budget.bytes = budget.bytes.saturating_add(bytes);
    }
    if budget.bytes > limits.max_total_bytes {
        return Err(Error::Value("values exceed total text budget".into()));
    }
    Ok(())
}
pub(crate) fn validate_all<'a>(
    values: impl Iterator<Item = &'a TemplateValue>,
    limits: &Limits,
) -> Result<(), Error> {
    let mut budget = RowBudget::default();
    let mut provided = Vec::new();
    for value in values {
        validate_rows(value, limits, 0, &mut budget)?;
        provided.push(value);
    }
    // No decoder runs until the complete values/defaults graph fits the budget.
    for value in provided {
        decode_images(value)?;
    }
    Ok(())
}
fn decode_images(value: &TemplateValue) -> Result<(), Error> {
    match value {
        TemplateValue::Image(image) => {
            image.verify_pixels()?;
        }
        TemplateValue::Rows(rows) => {
            for row in rows {
                for value in row.values() {
                    decode_images(value)?;
                }
            }
        }
        _ => (),
    }
    Ok(())
}
pub(crate) fn has_images(value: &TemplateValue) -> bool {
    match value {
        TemplateValue::Image(_) => true,
        TemplateValue::Rows(rows) => rows.iter().any(|r| r.values().any(has_images)),
        _ => false,
    }
}

/// A values-only envelope; the MCP request supplies template/output routing separately.
#[derive(Debug, Clone, Serialize)]
pub struct ValuesRequest {
    pub schema_version: u16,
    pub values: BTreeMap<String, TemplateValue>,
}

struct RawMap(BTreeMap<String, Box<serde_json::value::RawValue>>);
struct RowsWire(Vec<RawMap>);
struct ListWire(Vec<String>);
impl<'de> Deserialize<'de> for ListWire {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct BoundedList;
        impl<'de> serde::de::Visitor<'de> for BoundedList {
            type Value = ListWire;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("one to 10000 list strings")
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                if seq.size_hint().is_some_and(|n| n > 10_000) {
                    return Err(serde::de::Error::custom("list exceeds 10000 items"));
                }
                let mut items = Vec::new();
                while let Some(item) = seq.next_element::<String>()? {
                    if items.len() == 10_000 {
                        return Err(serde::de::Error::custom("list exceeds 10000 items"));
                    }
                    items.push(item);
                }
                if items.is_empty() {
                    return Err(serde::de::Error::custom("list requires at least one item"));
                }
                Ok(ListWire(items))
            }
        }
        deserializer.deserialize_seq(BoundedList)
    }
}
impl<'de> Deserialize<'de> for RowsWire {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct BoundedRows;
        impl<'de> serde::de::Visitor<'de> for BoundedRows {
            type Value = RowsWire;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a bounded array of unique-field rows")
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut sequence: A,
            ) -> Result<RowsWire, A::Error> {
                let mut rows = Vec::new();
                while let Some(row) = sequence.next_element::<RawMap>()? {
                    if rows.len() >= MAX_ROWS {
                        return Err(serde::de::Error::custom("rows array exceeds row budget"));
                    }
                    rows.push(row);
                }
                Ok(RowsWire(rows))
            }
        }
        deserializer.deserialize_seq(BoundedRows)
    }
}
fn bounded_row_json(raw: &str) -> Result<(), &'static str> {
    // RawValue decoding below starts fresh serde calls for child values.
    // Bound total raw nesting before recursing, including hostile rows that
    // would otherwise reset serde's normal recursion counter at every item.
    let (mut depth, mut quoted, mut escaped) = (0usize, false, false);
    for byte in raw.bytes() {
        if escaped {
            escaped = false;
            continue;
        }
        if quoted && byte == b'\\' {
            escaped = true;
            continue;
        }
        if byte == b'"' {
            quoted = !quoted;
            continue;
        }
        if !quoted {
            if matches!(byte, b'[' | b'{') {
                depth += 1;
                if depth > 8 {
                    return Err("rows JSON exceeds nesting budget");
                }
            } else if matches!(byte, b']' | b'}') {
                depth = depth.saturating_sub(1);
            }
        }
    }
    Ok(())
}
impl<'de> Deserialize<'de> for RawMap {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct UniqueMap;
        impl<'de> serde::de::Visitor<'de> for UniqueMap {
            type Value = RawMap;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an object with unique keys")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<RawMap, A::Error> {
                let mut out = BTreeMap::new();
                while let Some(key) = map.next_key::<String>()? {
                    let value = map.next_value::<Box<serde_json::value::RawValue>>()?;
                    if out.len() >= MAX_ROW_FIELDS {
                        return Err(serde::de::Error::custom(
                            "values object exceeds field budget",
                        ));
                    }
                    if out.insert(key, value).is_some() {
                        return Err(serde::de::Error::custom("duplicate key in values object"));
                    }
                }
                Ok(RawMap(out))
            }
        }
        deserializer.deserialize_map(UniqueMap)
    }
}

impl<'de> Deserialize<'de> for ValuesRequest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            schema_version: u16,
            values: RawMap,
        }
        let wire = Wire::deserialize(deserializer)?;
        if !matches!(wire.schema_version, 1 | 2) {
            return Err(serde::de::Error::custom(
                "unsupported values schema version",
            ));
        }
        let mut values = BTreeMap::new();
        for (name, value) in wire.values.0 {
            if wire.schema_version == 1 && !value.get().starts_with('"') {
                return Err(serde::de::Error::custom(
                    "schema v1 accepts only JSON strings",
                ));
            }
            values.insert(
                name,
                serde_json::from_str(value.get()).map_err(serde::de::Error::custom)?,
            );
        }
        Ok(Self {
            schema_version: wire.schema_version,
            values,
        })
    }
}

impl ValuesRequest {
    pub fn validate_version(&self) -> Result<(), Error> {
        match self.schema_version {
            1 if self
                .values
                .values()
                .any(|v| !matches!(v, TemplateValue::Text(_))) =>
            {
                Err(Error::Value("schema v1 accepts only strings".into()))
            }
            1 | 2 => Ok(()),
            _ => Err(Error::Value("unsupported values schema version".into())),
        }
    }
}

pub fn parse_values_json(bytes: &[u8]) -> Result<BTreeMap<String, TemplateValue>, Error> {
    let object: RawMap = serde_json::from_slice(bytes).map_err(|e| Error::Value(e.to_string()))?;
    if object.0.get("schema_version").is_some_and(|v| {
        v.get()
            .as_bytes()
            .first()
            .is_some_and(|c| c.is_ascii_digit() || *c == b'-')
    }) {
        let request: ValuesRequest =
            serde_json::from_slice(bytes).map_err(|e| Error::Value(e.to_string()))?;
        request.validate_version()?;
        Ok(request.values)
    } else {
        object
            .0
            .into_iter()
            .map(|(k, v)| {
                serde_json::from_str(v.get())
                    .map(|v| (k, v))
                    .map_err(|e| Error::Value(e.to_string()))
            })
            .collect()
    }
}

fn decode<T: serde::de::DeserializeOwned, E: serde::de::Error>(
    raw: &serde_json::value::RawValue,
) -> Result<T, E> {
    serde_json::from_str(raw.get()).map_err(E::custom)
}
