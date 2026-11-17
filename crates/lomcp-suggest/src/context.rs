//! Analysis-derived occurrence data; later orchestration enriches verified style/section metadata.
use crate::{Error, Input, MAX_TAGS, Occurrence, TagContext};
use docx_template::{Analysis, TagKind};
use std::collections::{BTreeMap, BTreeSet};
fn text_eligible(tag: &docx_template::TagOccurrence) -> bool {
    tag.scopes.is_empty()
        && match tag.kind {
            TagKind::Variable => tag.format.is_none(),
            TagKind::Sdt => tag
                .sdt
                .as_ref()
                .is_some_and(|s| s.kind == docx_template::SdtKind::PlainText),
            _ => false,
        }
}
pub fn from_analysis(analysis: &Analysis, input: &Input) -> Result<Vec<TagContext>, Error> {
    if !analysis.defects.is_empty() {
        return Err(Error::Template);
    }
    if input.tag_whitelist.contains("*")
        || input.hints.len() > 64 * 1024
        || input.tag_whitelist.len() > MAX_TAGS
        || input.priorities.len() > MAX_TAGS
    {
        return Err(Error::InvalidInput);
    }
    let mut grouped = BTreeMap::<String, TagContext>::new();
    let mut siblings = BTreeMap::<(&str, usize), BTreeSet<String>>::new();
    for tag in &analysis.tags {
        siblings
            .entry((&tag.part, tag.paragraph_index))
            .or_default()
            .insert(tag.name.clone());
    }
    for tag in &analysis.tags {
        if tag.name.is_empty() || tag.name.len() > 256 || !crate::model::valid_text(&tag.name, 256)
        {
            return Err(Error::InvalidInput);
        }
        if !input.tag_whitelist.contains(&tag.name) && !input.tag_whitelist.contains("*") {
            continue;
        }
        let entry = grouped
            .entry(tag.name.clone())
            .or_insert_with(|| TagContext {
                tag: tag.name.clone(),
                priority: input.priorities.get(&tag.name).copied().unwrap_or_default(),
                title: None,
                occurrences: Vec::new(),
                automatic_text_eligible: text_eligible(tag),
            });
        entry.automatic_text_eligible &= text_eligible(tag);
        if entry.occurrences.len() >= 64 {
            return Err(Error::InvalidInput);
        }
        entry.occurrences.push(Occurrence {
            part: tag.part.clone(),
            paragraph_1based: tag.paragraph_index,
            before: tag
                .context_before
                .chars()
                .rev()
                .take(120)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect(),
            after: tag.context_after.chars().take(120).collect(),
            style: None,
            section: None,
            sibling_tags: siblings[&(tag.part.as_str(), tag.paragraph_index)]
                .iter()
                .filter(|s| *s != &tag.name)
                .take(32)
                .cloned()
                .collect(),
            sibling_tags_truncated: siblings[&(tag.part.as_str(), tag.paragraph_index)].len() > 33,
        });
        if grouped.len() > MAX_TAGS {
            return Err(Error::InvalidInput);
        }
    }
    Ok(grouped.into_values().collect())
}

/// Extract context from the same immutable, security-checked DOCX snapshot.
/// `paragraph_1based` is the template-analysis index, not an editing coordinate.
pub fn from_template(
    bytes: &[u8],
    options: &docx_template::FillOptions,
    input: &Input,
) -> Result<(Analysis, Vec<TagContext>), Error> {
    let analysis = docx_template::analyze_template(bytes, options).map_err(|_| Error::Template)?;
    let mut contexts = from_analysis(&analysis, input)?;
    let package =
        docx_template::Package::read(bytes, &options.limits).map_err(|_| Error::Template)?;
    const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
    const REL: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
    fn parse(data: &[u8]) -> Result<roxmltree::Document<'_>, Error> {
        roxmltree::Document::parse(std::str::from_utf8(data).map_err(|_| Error::Template)?)
            .map_err(|_| Error::Template)
    }
    let title = if let Some(core) = package.part("docProps/core.xml") {
        let doc = parse(core)?;
        doc.descendants()
            .find(|n| n.has_tag_name(("http://purl.org/dc/elements/1.1/", "title")))
            .and_then(|n| n.text())
            .filter(|s| s.len() <= 4096)
            .map(String::from)
    } else {
        None
    };
    // Resolve the actual styles relationship; do not assume a fixed part path.
    let mut style_part = None;
    if let Some(rels) = package.part("word/_rels/document.xml.rels") {
        let doc = parse(rels)?;
        let links:Vec<_>=doc.root_element().children().filter(|n|n.has_tag_name((REL,"Relationship")) && n.attribute("Type")==Some("http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles")).collect();
        if links.len() == 1
            && links[0]
                .attribute("TargetMode")
                .is_none_or(|m| m == "Internal")
        {
            style_part = links[0].attribute("Target").and_then(|target| {
                docx_template::package::resolve_part_uri("word/document.xml", target).ok()
            });
        }
    }
    let mut styles = BTreeMap::<String, (Option<String>, Option<u8>)>::new();
    if let Some(data) = style_part.as_deref().and_then(|name| package.part(name)) {
        let doc = parse(data)?;
        let mut seen = BTreeSet::new();
        for style in doc.root_element().children().filter(|n| {
            n.has_tag_name((W, "style")) && n.attribute((W, "type")) == Some("paragraph")
        }) {
            let Some(id) = style.attribute((W, "styleId")).filter(|s| s.len() <= 256) else {
                continue;
            };
            if !seen.insert(id) {
                styles.remove(id);
                continue;
            }
            let name = style
                .children()
                .find(|n| n.has_tag_name((W, "name")))
                .and_then(|n| n.attribute((W, "val")))
                .filter(|s| s.len() <= 4096)
                .map(String::from);
            let level = style
                .children()
                .find(|n| n.has_tag_name((W, "pPr")))
                .and_then(|p| p.children().find(|n| n.has_tag_name((W, "outlineLvl"))))
                .and_then(|n| n.attribute((W, "val")))
                .and_then(|v| v.parse::<u8>().ok())
                .filter(|n| *n <= 5);
            styles.insert(id.into(), (name, level));
        }
    }
    let mut metadata = BTreeMap::new();
    let parts: BTreeSet<_> = contexts
        .iter()
        .flat_map(|c| c.occurrences.iter().map(|o| o.part.as_str()))
        .collect();
    for part in parts {
        let doc = parse(package.part(part).ok_or(Error::Template)?)?;
        let mut headings = Vec::<(u8, String)>::new();
        for (index, p) in doc
            .descendants()
            .filter(|n| n.has_tag_name((W, "p")))
            .enumerate()
        {
            let props = p.children().find(|n| n.has_tag_name((W, "pPr")));
            let style = props
                .and_then(|n| n.children().find(|n| n.has_tag_name((W, "pStyle"))))
                .and_then(|n| n.attribute((W, "val")))
                .filter(|s| s.len() <= 256);
            let level = props
                .and_then(|n| n.children().find(|n| n.has_tag_name((W, "outlineLvl"))))
                .and_then(|n| n.attribute((W, "val")))
                .and_then(|v| v.parse::<u8>().ok())
                .filter(|n| *n <= 5)
                .or_else(|| style.and_then(|id| styles.get(id).and_then(|(_, level)| *level)));
            if let Some(level) = level {
                while headings.last().is_some_and(|(old, _)| *old >= level) {
                    headings.pop();
                }
                let text: String = p
                    .descendants()
                    .filter(|n| {
                        n.has_tag_name((W, "t"))
                            && n.ancestors().find(|a| a.has_tag_name((W, "p"))) == Some(p)
                            && !n.ancestors().any(|a| {
                                a.has_tag_name((W, "del")) || a.has_tag_name((W, "moveFrom"))
                            })
                    })
                    .filter_map(|n| n.text())
                    .collect();
                if !text.is_empty() && text.len() <= 4096 {
                    headings.push((level, text));
                }
            }
            let name = style.map(|id| {
                styles
                    .get(id)
                    .and_then(|(name, _)| name.clone())
                    .unwrap_or_else(|| id.into())
            });
            metadata.insert(
                (part.to_owned(), index + 1),
                (name, headings.last().map(|(_, s)| s.clone())),
            );
        }
    }
    for context in &mut contexts {
        context.title = title.clone();
        for occurrence in &mut context.occurrences {
            if let Some((style, section)) =
                metadata.get(&(occurrence.part.clone(), occurrence.paragraph_1based))
            {
                occurrence.style = style.clone();
                occurrence.section = section.clone();
            }
        }
    }
    Ok((analysis, contexts))
}
