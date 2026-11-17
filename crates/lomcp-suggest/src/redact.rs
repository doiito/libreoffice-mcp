use crate::{Error, model::valid_text};
use regex::{Regex, RegexBuilder};

pub struct Redactor {
    patterns: Vec<Regex>,
}
impl Redactor {
    pub fn new() -> Result<Self, Error> {
        // Over-redaction is preferable to sending ambiguous identifiers.
        let patterns = [
            r"(?i)[^\s<>@]+@[\p{L}\p{N}.-]+\.[\p{L}\p{N}-]+",
            r"[0-9]{17}[0-9xX]",
            r"(?:\+?86[ -]?)?1[3-9][0-9](?:[ -]?[0-9]){8}",
            r"\+[1-9][0-9]{0,2}[ -]?(?:[0-9][ ()-]?){7,13}[0-9]",
            r"0[1-9][0-9]{1,2}[ -]?[0-9]{7,8}",
        ];
        Ok(Self {
            patterns: patterns
                .into_iter()
                .map(|s| {
                    RegexBuilder::new(s)
                        .size_limit(1024 * 1024)
                        .build()
                        .map_err(|_| Error::InvalidPolicy)
                })
                .collect::<Result<_, _>>()?,
        })
    }
    pub fn redact(&self, input: &str) -> Result<String, Error> {
        if !valid_text(input, 128 * 1024) {
            return Err(Error::InvalidInput);
        }
        let mut output = input.to_owned();
        for pattern in &self.patterns {
            output = pattern
                .replace_all(&output, "[LOMCP_REDACTED]")
                .into_owned();
        }
        Ok(output)
    }
    pub fn contains_marker(input: &str) -> bool {
        input.contains("[LOMCP_REDACTED]")
    }
}
