//! Borrowed lexical value frames; never clone the whole supplied value graph.
use crate::{Error, Provenance, TemplateValue};
use std::collections::BTreeMap;

#[derive(Clone)]
pub(crate) struct Scope<'a> {
    frames: Vec<(&'a BTreeMap<String, TemplateValue>, Provenance)>,
    row_depth: usize,
    needs_split: bool,
}
impl<'a> Scope<'a> {
    pub(crate) fn new(
        values: &'a BTreeMap<String, TemplateValue>,
        defaults: &'a BTreeMap<String, TemplateValue>,
        llm: &'a BTreeMap<String, TemplateValue>,
    ) -> Self {
        Self {
            frames: vec![
                (llm, Provenance::Llm),
                (defaults, Provenance::Default),
                (values, Provenance::User),
            ],
            row_depth: 0,
            needs_split: needs_split(llm) || needs_split(defaults) || needs_split(values),
        }
    }
    pub(crate) fn resolve(&self, name: &str) -> Option<(&'a TemplateValue, Provenance)> {
        self.frames
            .iter()
            .rev()
            .find_map(|(frame, source)| (*frame).get(name).map(|v| (v, *source)))
    }
    pub(crate) fn row(
        &self,
        values: &'a BTreeMap<String, TemplateValue>,
        source: Provenance,
    ) -> Result<Self, Error> {
        if self.row_depth >= crate::blocks::MAX_DEPTH {
            return Err(Error::Value("row scope exceeds depth two".into()));
        }
        let mut child = self.clone();
        child.frames.push((values, source));
        child.row_depth += 1;
        child.needs_split |= needs_split(values);
        Ok(child)
    }
    pub(crate) fn needs_paragraph_split(&self) -> bool {
        self.needs_split
    }
}
fn needs_split(values: &BTreeMap<String, TemplateValue>) -> bool {
    values.values().any(|v| {
        matches!(v, TemplateValue::TextLines(lines) if lines.len()>1)
            || matches!(v, TemplateValue::List(_))
    })
}
