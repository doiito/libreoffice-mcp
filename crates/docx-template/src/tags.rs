//! Delimiter and tag parsing independent of XML. Spans use UTF-8 boundaries.
use crate::{DefectKind, Error, FillOptions};

#[derive(Debug, Clone)]
pub struct ParsedTag {
    pub name: String,
    pub format: Option<String>,
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, Clone)]
pub struct ParseDefect {
    pub kind: DefectKind,
    pub start: usize,
    pub reason: String,
}

pub(crate) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && !name.split('.').any(str::is_empty)
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '.')
}

pub fn validate_options(options: &FillOptions) -> Result<(), Error> {
    let a = &options.open_delimiter;
    let b = &options.close_delimiter;
    if a.is_empty()
        || b.is_empty()
        || a.starts_with(b)
        || b.starts_with(a)
        || a.len() > 64
        || b.len() > 64
    {
        return Err(Error::Config(
            "delimiters must be nonempty, <=64 bytes, distinct and not prefixes of each other"
                .into(),
        ));
    }
    Ok(())
}

pub fn parse(
    text: &str,
    options: &FillOptions,
) -> Result<(Vec<ParsedTag>, Vec<ParseDefect>), Error> {
    validate_options(options)?;
    let (open, close) = (&options.open_delimiter, &options.close_delimiter);
    let mut pos = 0;
    let mut tags = Vec::new();
    let mut defects = Vec::new();
    while pos < text.len() {
        if tags.len().saturating_add(defects.len()) > options.limits.max_tag_occurrences {
            return Err(crate::model::reject(
                "TAG_LIMIT",
                "template tag/defect count exceeds limit",
            ));
        }
        let next_open = text[pos..].find(open).map(|v| v + pos);
        let next_close = text[pos..].find(close).map(|v| v + pos);
        if let Some(close_pos) = next_close
            && next_open.is_none_or(|o| close_pos < o)
        {
            defects.push(ParseDefect {
                kind: DefectKind::InvalidTag,
                start: close_pos,
                reason: "closing delimiter without opening delimiter".into(),
            });
            pos = close_pos + close.len();
            continue;
        }
        let Some(start) = next_open else {
            break;
        };
        let body_start = start + open.len();
        let Some(relative_end) = text[body_start..].find(close) else {
            defects.push(ParseDefect {
                kind: DefectKind::UnclosedTag,
                start,
                reason: "tag is not closed within its paragraph".into(),
            });
            break;
        };
        let end = body_start + relative_end;
        let body = text[body_start..end].trim();
        pos = end + close.len();
        if body.starts_with(['#', '/']) {
            defects.push(ParseDefect {
                kind: DefectKind::UnsupportedBlock,
                start,
                reason: "loop/condition blocks require P1 explicit block support".into(),
            });
            continue;
        }
        let (name, format) = match body.split_once(":format=") {
            Some((name, format)) if !format.is_empty() => (name.trim(), Some(format.to_owned())),
            _ => (body, None),
        };
        if !valid_name(name) {
            defects.push(ParseDefect {
                kind: DefectKind::InvalidTag,
                start,
                reason:
                    "tag name must contain letters, numbers, underscore or dot-separated segments"
                        .into(),
            });
            continue;
        }
        tags.push(ParsedTag {
            name: name.to_owned(),
            format,
            start,
            end: pos,
        });
    }
    if tags.len().saturating_add(defects.len()) > options.limits.max_tag_occurrences {
        return Err(crate::model::reject(
            "TAG_LIMIT",
            "template tag/defect count exceeds limit",
        ));
    }
    Ok((tags, defects))
}
