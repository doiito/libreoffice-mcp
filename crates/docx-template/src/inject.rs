use crate::{
    Change, ChangeKind, Error, FillOptions, Provenance, TagFill, TagKind, TemplateValue,
    UnfilledTag,
    patch::{self, Patch},
    render::{self, Rendered},
    scan, sdt, sha256, xml,
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    ops::Range,
};
pub(crate) struct Edit {
    pub range: Range<usize>,
    pub value: Rendered,
}
pub(crate) struct PartFill {
    pub bytes: Vec<u8>,
    pub filled: Vec<TagFill>,
    pub unfilled: Vec<UnfilledTag>,
    pub changes: Vec<Change>,
}
pub(crate) fn resolve<'a>(
    name: &str,
    values: &crate::scope::Scope<'a>,
) -> Option<(&'a TemplateValue, Provenance)> {
    values.resolve(name)
}
pub(crate) fn fill_part(
    part: &str,
    bytes: &[u8],
    values: &BTreeMap<String, TemplateValue>,
    llm: &BTreeMap<String, TemplateValue>,
    options: &FillOptions,
    document_locale: &str,
) -> Result<PartFill, Error> {
    fill_part_scoped(
        part,
        bytes,
        &crate::scope::Scope::new(values, &options.default_values, llm),
        options,
        document_locale,
        None,
    )
}
pub(crate) fn fill_part_scoped(
    part: &str,
    bytes: &[u8],
    values: &crate::scope::Scope<'_>,
    options: &FillOptions,
    document_locale: &str,
    mut images: Option<&mut crate::images::Context>,
) -> Result<PartFill, Error> {
    let source = std::str::from_utf8(bytes).map_err(|e| Error::Xml {
        part: part.into(),
        message: e.to_string(),
    })?;
    let index = scan::index(part, bytes, options)?;
    let mut result = PartFill {
        bytes: Vec::new(),
        filled: Vec::new(),
        unfilled: Vec::new(),
        changes: Vec::new(),
    };
    let mut patches = Vec::new();
    let mut expansion_budget = source.len();
    let needs_split = values.needs_paragraph_split();
    let split_doc = if needs_split {
        Some(xml::parse(part, bytes, &options.limits)?)
    } else {
        None
    };
    let split_nodes: HashMap<_, _> = split_doc
        .as_ref()
        .map(|doc| {
            doc.descendants()
                .filter(|n| xml::is(*n, xml::W, "t"))
                .map(|n| (n.range().start, n))
                .collect()
        })
        .unwrap_or_default();
    let mut split_cache = HashMap::new();
    for mut p in index.paragraphs {
        let (tags, defects) = scan::paragraph_tags(part, &p, options)?;
        if !defects.is_empty() {
            return Err(Error::Defects(defects));
        }
        let mut node_edits: BTreeMap<usize, Vec<Edit>> = BTreeMap::new();
        let exclusive = tags.len() == 1 && tags[0].start == 0 && tags[0].end == p.joined.len();
        for tag in tags {
            let Some((value, provenance)) = resolve(&tag.name, values) else {
                result.unfilled.push(UnfilledTag {
                    tag: tag.name,
                    part: part.into(),
                    paragraph_index: p.index,
                    reason: "missing_value".into(),
                    block_path: Vec::new(),
                });
                continue;
            };
            let anchor_index = p
                .texts
                .iter()
                .position(|n| n.joined_start < tag.end && n.joined_start + n.text.len() > tag.start)
                .ok_or_else(|| Error::Invariant("missing tag anchor".into()))?;
            if matches!(value, TemplateValue::List(_)) {
                let split = split_nodes
                    .get(&p.texts[anchor_index].range.start)
                    .and_then(|n| scan::list_context(*n, source, &mut split_cache));
                if !exclusive || split.is_none() {
                    return Err(Error::Defects(vec![scan::defect(
                        part,
                        p.index,
                        crate::DefectKind::UnsupportedTextStructure,
                        Some(tag.name.clone()),
                        "list requires one exclusive tag in an ordinary paragraph without fields, drawings, bookmarks, SDT, run controls or section properties",
                    )]));
                }
                p.texts[anchor_index].split = split;
            }
            let locale = options
                .locale
                .as_deref()
                .or(p.texts[anchor_index].locale.as_deref())
                .unwrap_or(document_locale);
            let (rendered, image) = if let TemplateValue::Image(image) = value {
                if !p.texts[anchor_index].allow_image {
                    return Err(Error::Value("image text tags require ordinary runs outside text content controls and fields".into()));
                }
                if tag.format.is_some() {
                    return Err(Error::Value("image cannot use a text format hint".into()));
                }
                let extent = image.extent().ok_or_else(|| {
                    Error::Value(
                        "text image placeholders require explicit width_emu and height_emu".into(),
                    )
                })?;
                let context = images
                    .as_deref_mut()
                    .ok_or_else(|| Error::Invariant("image package context missing".into()))?;
                let binding = context.bind(
                    part,
                    image,
                    crate::images::Frame {
                        extent,
                        picture_extent: extent,
                        crop_reset: false,
                    },
                )?;
                let drawing = crate::images::inline(&binding);
                (
                    Rendered {
                        paragraphs: vec![String::new()],
                        drawing: Some(drawing),
                        inline: None,
                    },
                    Some(binding.audit),
                )
            } else {
                (render::render(value, tag.format.as_deref(), locale)?, None)
            };
            if rendered.paragraphs.len() > 1 && p.texts[anchor_index].split.is_none() {
                let node = split_nodes
                    .get(&p.texts[anchor_index].range.start)
                    .ok_or_else(|| Error::Invariant("missing split source node".into()))?;
                p.texts[anchor_index].split = scan::split_context(*node, source, &mut split_cache);
            }
            let anchor = &p.texts[anchor_index];
            if rendered.paragraphs.len() > 1 && anchor.split.is_none() {
                return Err(Error::Defects(vec![scan::defect(
                    part,
                    p.index,
                    crate::DefectKind::UnsupportedTextStructure,
                    Some(tag.name.clone()),
                    "TextLines requires an ordinary paragraph without fields, drawings, bookmarks, SDT or section properties",
                )]));
            }
            budget(&mut expansion_budget, anchor, &rendered, options)?;
            let mut first = true;
            for (i, node) in p.texts.iter().enumerate() {
                let start = tag.start.max(node.joined_start);
                let end = tag.end.min(node.joined_start + node.text.len());
                if start < end {
                    node_edits.entry(i).or_default().push(Edit {
                        range: (start - node.joined_start)..(end - node.joined_start),
                        value: if first {
                            rendered.clone()
                        } else {
                            Rendered::text("")
                        },
                    });
                    first = false;
                }
            }
            result.filled.push(TagFill {
                tag: tag.name,
                part: part.into(),
                paragraph_index: p.index,
                provenance,
                value_sha256: value.digest(),
                kind: TagKind::Variable,
                value_kind: value.kind(),
                rendered_sha256: image
                    .as_ref()
                    .map(|i| i.normalized_sha256.clone())
                    .unwrap_or_else(|| sha256(rendered.visible().as_bytes())),
                block_path: Vec::new(),
                image,
            });
        }
        for (i, edits) in node_edits {
            let node = &p.texts[i];
            let structural = edits.iter().any(|e| e.value.paragraphs.len() > 1);
            patches.push(Patch::new(
                node.range.clone(),
                render_node(source, node, &edits)?,
                if structural {
                    ChangeKind::ParagraphSplit
                } else if edits.iter().any(|e| e.value.drawing.is_some()) {
                    ChangeKind::Image
                } else {
                    ChangeKind::Text
                },
            ));
        }
    }
    let native = sdt::fill(part, source, values, options, document_locale, images)?;
    patches.extend(native.patches);
    result.filled.extend(native.filled);
    result.unfilled.extend(native.unfilled);
    (result.bytes, result.changes) = patch::apply(part, source, patches, &options.limits)?;
    Ok(result)
}
pub(crate) fn budget(
    total: &mut usize,
    node: &scan::TextSpan,
    value: &Rendered,
    options: &FillOptions,
) -> Result<(), Error> {
    let breaks = value
        .paragraphs
        .iter()
        .flat_map(|s| s.chars())
        .filter(|c| matches!(c, '\n' | '\r' | '\t'))
        .count();
    let soft_overhead = node.range.len().saturating_add(128);
    let paragraph_overhead = node
        .split
        .as_ref()
        .map(|s| s.bytes())
        .unwrap_or(0)
        .saturating_add(soft_overhead);
    *total = total
        .saturating_add(value.bytes().saturating_mul(6))
        .saturating_add(breaks.saturating_mul(soft_overhead))
        .saturating_add(
            value
                .paragraphs
                .len()
                .saturating_sub(1)
                .saturating_mul(paragraph_overhead),
        );
    if *total > options.limits.max_part_bytes {
        return Err(crate::model::reject(
            "OUTPUT_SIZE",
            "filled part exceeds bounded expansion budget",
        ));
    }
    Ok(())
}
pub(crate) fn render_node(
    source: &str,
    node: &scan::TextSpan,
    edits: &[Edit],
) -> Result<String, Error> {
    if !node.allow_soft_breaks
        && edits
            .iter()
            .any(|e| e.value.paragraphs.iter().any(|v| v.contains(['\n', '\r'])))
    {
        return Err(Error::Value(
            "soft breaks require a multiline plain-text SDT".into(),
        ));
    }
    let raw = &source[node.range.clone()];
    let open_end =
        xml::opening_end(raw).ok_or_else(|| Error::Invariant("missing start tag end".into()))?;
    let name = raw[1..]
        .split(|c: char| c.is_whitespace() || c == '>' || c == '/')
        .next()
        .unwrap_or("");
    let prefix = name
        .strip_suffix('t')
        .ok_or_else(|| Error::Invariant("text QName".into()))?;
    let self_closed = raw[..open_end].ends_with("/>");
    let close_start = if self_closed {
        open_end
    } else {
        raw.rfind("</")
            .ok_or_else(|| Error::Invariant("t closing tag".into()))?
    };
    let raw_text = &raw[open_end..close_start];
    let endpoints: BTreeSet<_> = edits
        .iter()
        .flat_map(|e| [e.range.start, e.range.end])
        .collect();
    let mapping = TextMap::parse(raw_text, &node.text, &endpoints)?;
    if edits.iter().all(|e| {
        e.range.is_empty()
            && e.value.drawing.is_none()
            && e.value.inline.is_none()
            && e.value.paragraphs.len() == 1
            && e.value.paragraphs[0].is_empty()
    }) {
        return Ok(raw.into());
    }
    let closing = if self_closed {
        format!("</{name}>")
    } else {
        raw[close_start..].into()
    };
    let mut decoded = String::new();
    let mut cursor = 0;
    for e in edits {
        decoded.push_str(&node.text[cursor..e.range.start]);
        decoded.push_str(&e.value.visible());
        cursor = e.range.end;
    }
    decoded.push_str(&node.text[cursor..]);
    let preserve = decoded.starts_with(char::is_whitespace)
        || decoded.ends_with(char::is_whitespace)
        || edits.iter().any(|e| {
            e.value.paragraphs.iter().any(|s| {
                s.split(['\r', '\n', '\t'])
                    .any(|s| s.starts_with(char::is_whitespace) || s.ends_with(char::is_whitespace))
            })
        });
    let mut opening = if self_closed {
        format!("{}>", &raw[..open_end - 2])
    } else {
        raw[..open_end].into()
    };
    if preserve {
        if let Some(range) = &node.space_value {
            opening.replace_range(
                range.start - node.range.start..range.end - node.range.start,
                "preserve",
            );
        } else {
            opening.insert_str(opening.len() - 1, " xml:space=\"preserve\"");
        }
    }
    let namespace = if prefix.is_empty() {
        format!(" xmlns=\"{}\"", xml::W)
    } else {
        format!(" xmlns:{}=\"{}\"", prefix.trim_end_matches(':'), xml::W)
    };
    let mut output = opening.clone();
    let mut raw_cursor = 0;
    for edit in edits {
        let start = mapping.start(edit.range.start);
        let end = if edit.range.is_empty() {
            start
        } else {
            mapping.end(edit.range.end)
        };
        let (start, end) = (
            start.ok_or_else(|| Error::Invariant("text start boundary".into()))?,
            end.ok_or_else(|| Error::Invariant("text end boundary".into()))?,
        );
        if start.raw < raw_cursor || end.raw < start.raw {
            return Err(Error::Invariant("non-monotonic text mapping".into()));
        }
        output.push_str(&raw_text[raw_cursor..start.raw]);
        if start.cdata {
            output.push_str("]]>");
        }
        if let Some(drawing) = &edit.value.drawing {
            output.push_str(&closing);
            output.push_str(drawing);
            output.push_str(&opening);
        }
        if let Some(inline) = &edit.value.inline {
            output.push_str(&closing);
            output.push_str(&inline.content(&edit.value.visible()));
            output.push_str(&opening);
        }
        for (i, paragraph) in edit
            .value
            .paragraphs
            .iter()
            .enumerate()
            .filter(|_| edit.value.inline.is_none())
        {
            if i > 0 {
                let split = node
                    .split
                    .as_ref()
                    .ok_or_else(|| Error::Value("TextLines cannot split this container".into()))?;
                output.push_str(&closing);
                output.push_str(&split.run_close);
                output.push_str(&split.paragraph_close);
                output.push_str(&split.paragraph_open);
                output.push_str(&split.paragraph_properties);
                output.push_str(&split.run_open);
                output.push_str(&split.run_properties);
                output.push_str(&opening);
            }
            let normalized = paragraph.replace("\r\n", "\n").replace('\r', "\n");
            let mut begin = 0;
            for (pos, c) in normalized.char_indices() {
                if matches!(c, '\n' | '\t') {
                    output.push_str(&xml::escape(&normalized[begin..pos]));
                    output.push_str(&closing);
                    output.push_str(&format!(
                        "<{prefix}{}{namespace}/>",
                        if c == '\n' { "br" } else { "tab" }
                    ));
                    output.push_str(&opening);
                    begin = pos + c.len_utf8();
                }
            }
            output.push_str(&xml::escape(&normalized[begin..]));
        }
        if end.cdata {
            output.push_str("<![CDATA[");
        }
        raw_cursor = end.raw;
    }
    output.push_str(&raw_text[raw_cursor..]);
    output.push_str(&closing);
    Ok(output)
}
#[derive(Clone, Copy)]
struct Boundary {
    raw: usize,
    cdata: bool,
}
struct TextMap {
    starts: BTreeMap<usize, Boundary>,
    ends: BTreeMap<usize, Boundary>,
    len: usize,
}
impl TextMap {
    fn parse(raw: &str, expected: &str, endpoints: &BTreeSet<usize>) -> Result<Self, Error> {
        let mut map = Self {
            starts: BTreeMap::new(),
            ends: BTreeMap::new(),
            len: 0,
        };
        let mut decoded_pos = 0usize;
        let mut i = 0;
        let mut cdata = false;
        while i < raw.len() {
            if !cdata && raw[i..].starts_with("<![CDATA[") {
                cdata = true;
                i += 9;
                continue;
            }
            if cdata && raw[i..].starts_with("]]>") {
                cdata = false;
                i += 3;
                continue;
            }
            let start = i;
            let c = if !cdata && raw[i..].starts_with('&') {
                let end = raw[i..]
                    .find(';')
                    .ok_or_else(|| Error::Invariant("entity semicolon".into()))?
                    + i;
                let entity = &raw[i + 1..end];
                i = end + 1;
                match entity {
                    "amp" => '&',
                    "lt" => '<',
                    "gt" => '>',
                    "quot" => '"',
                    "apos" => '\'',
                    n if n.starts_with("#x") => u32::from_str_radix(&n[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                        .ok_or_else(|| Error::Invariant("hex entity".into()))?,
                    n if n.starts_with('#') => n[1..]
                        .parse::<u32>()
                        .ok()
                        .and_then(char::from_u32)
                        .ok_or_else(|| Error::Invariant("numeric entity".into()))?,
                    _ => return Err(Error::Invariant("XML entity".into())),
                }
            } else if raw[i..].starts_with('\r') {
                i += if raw[i..].starts_with("\r\n") { 2 } else { 1 };
                '\n'
            } else {
                let c = raw[i..]
                    .chars()
                    .next()
                    .ok_or_else(|| Error::Invariant("text UTF8".into()))?;
                i += c.len_utf8();
                c
            };
            if !expected
                .get(decoded_pos..)
                .is_some_and(|s| s.starts_with(c))
            {
                return Err(Error::Invariant(
                    "XML decoded text differs from source mapping".into(),
                ));
            }
            if endpoints.contains(&decoded_pos) {
                map.starts
                    .insert(decoded_pos, Boundary { raw: start, cdata });
            }
            decoded_pos += c.len_utf8();
            if endpoints.contains(&decoded_pos) {
                map.ends.insert(decoded_pos, Boundary { raw: i, cdata });
            }
        }
        if cdata || decoded_pos != expected.len() {
            return Err(Error::Invariant(
                "XML decoded text/source mapping differs".into(),
            ));
        }
        map.len = decoded_pos;
        Ok(map)
    }
    fn start(&self, pos: usize) -> Option<Boundary> {
        self.starts.get(&pos).copied().or_else(|| {
            if self.len == 0 && pos == 0 {
                Some(Boundary {
                    raw: 0,
                    cdata: false,
                })
            } else if pos == self.len {
                self.ends.get(&pos).copied()
            } else {
                None
            }
        })
    }
    fn end(&self, pos: usize) -> Option<Boundary> {
        self.ends
            .get(&pos)
            .copied()
            .or_else(|| if pos == 0 { self.start(0) } else { None })
    }
}
pub(crate) fn new_text(value: &str) -> String {
    let opening = format!(
        "<lomcpw:t xmlns:lomcpw=\"{}\" xml:space=\"preserve\">",
        xml::W
    );
    let closing = "</lomcpw:t>";
    let mut output = opening.clone();
    let normalized = value.replace("\r\n", "\n").replace('\r', "\n");
    let mut begin = 0;
    for (i, c) in normalized.char_indices() {
        if matches!(c, '\n' | '\t') {
            output.push_str(&xml::escape(&normalized[begin..i]));
            output.push_str(closing);
            output.push_str(&format!(
                "<lomcpw:{} xmlns:lomcpw=\"{}\"/>",
                if c == '\n' { "br" } else { "tab" },
                xml::W
            ));
            output.push_str(&opening);
            begin = i + c.len_utf8();
        }
    }
    output.push_str(&xml::escape(&normalized[begin..]));
    output.push_str(closing);
    output
}
