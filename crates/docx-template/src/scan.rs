use crate::{
    Analysis, Defect, DefectKind, Error, FillOptions, Package, PartClass, TagKind, TagOccurrence,
    Warning, classify_part, patch, render, sdt, tags, xml,
};
use roxmltree::{Node, NodeId};
use std::collections::HashMap;
use std::ops::Range;

pub(crate) struct TextSpan {
    pub range: Range<usize>,
    pub text: String,
    pub joined_start: usize,
    pub scope: Vec<NodeId>,
    pub forbidden: Option<DefectKind>,
    pub space_value: Option<Range<usize>>,
    pub locale: Option<String>,
    pub split: Option<ParagraphSplit>,
    pub allow_soft_breaks: bool,
    pub allow_image: bool,
}

pub(crate) struct ParagraphSplit {
    pub paragraph_open: String,
    pub paragraph_close: String,
    pub paragraph_properties: String,
    pub run_open: String,
    pub run_close: String,
    pub run_properties: String,
}
impl ParagraphSplit {
    pub fn bytes(&self) -> usize {
        self.paragraph_open.len()
            + self.paragraph_close.len()
            + self.paragraph_properties.len()
            + self.run_open.len()
            + self.run_close.len()
            + self.run_properties.len()
    }
}

pub(crate) struct Paragraph {
    pub index: usize,
    pub range: Range<usize>,
    pub joined: String,
    pub texts: Vec<TextSpan>,
    pub markers: Vec<usize>,
}

pub(crate) struct PartIndex {
    pub paragraphs: Vec<Paragraph>,
    pub defects: Vec<Defect>,
    pub warnings: Vec<Warning>,
    pub native_tags: Vec<TagOccurrence>,
}

pub(crate) fn defect(
    part: &str,
    paragraph: usize,
    kind: DefectKind,
    tag: Option<String>,
    reason: impl Into<String>,
) -> Defect {
    let suggestion = match kind {
        DefectKind::UnacceptedRevision => "Accept all tracked changes before placing template tags",
        DefectKind::CrossContainer => {
            "Place the whole tag in one paragraph and one hyperlink/SDT container"
        }
        DefectKind::InterleavedMarker => {
            "Move bookmark/proofing/comment/field markers outside the tag"
        }
        DefectKind::StrictOoxml => "Save the template as Transitional DOCX before filling",
        DefectKind::UnsupportedSdt | DefectKind::NestedSdt | DefectKind::DataBinding => {
            "Use a supported non-nested, unbound single-run content control"
        }
        DefectKind::UnsupportedBlock => {
            "Use scalar variables for v1; use explicit loop/condition boundaries in P1"
        }
        DefectKind::Omml | DefectKind::AlternateContent => "Move the tag into ordinary Word text",
        DefectKind::UnsupportedFormat => {
            "Use a supported date or decimal format, or an explicit preformatted string"
        }
        DefectKind::ConflictingTags => {
            "Use either a native SDT name or a text placeholder inside this control"
        }
        _ => "Repair the indicated tag or use plain text in a single supported container",
    };
    Defect {
        kind,
        tag,
        part: part.into(),
        paragraph_index: paragraph,
        reason: reason.into(),
        suggestion: suggestion.into(),
    }
}

fn is_p(node: Node<'_, '_>) -> bool {
    xml::is(node, xml::W, "p") || xml::is(node, xml::STRICT_W, "p")
}

pub(crate) fn paragraph_index(node: Node<'_, '_>, indices: &HashMap<NodeId, usize>) -> usize {
    node.ancestors()
        .find_map(|n| indices.get(&n.id()).copied())
        .or_else(|| {
            node.descendants()
                .find_map(|n| indices.get(&n.id()).copied())
        })
        .unwrap_or(0)
}

pub(crate) fn index(part: &str, bytes: &[u8], options: &FillOptions) -> Result<PartIndex, Error> {
    let doc = xml::parse(part, bytes, &options.limits)?;
    let paragraph_nodes: Vec<_> = doc.descendants().filter(|n| is_p(*n)).collect();
    let paragraph_indices: HashMap<_, _> = paragraph_nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (n.id(), i + 1))
        .collect();
    let mut result = PartIndex {
        paragraphs: Vec::new(),
        defects: Vec::new(),
        warnings: Vec::new(),
        native_tags: Vec::new(),
    };
    if doc
        .descendants()
        .any(|n| n.is_element() && n.tag_name().namespace() == Some(xml::STRICT_W))
    {
        result.defects.push(defect(
            part,
            0,
            DefectKind::StrictOoxml,
            None,
            "Strict OOXML is outside the v1 supported subset",
        ));
    }
    let native = sdt::inspect(&doc, part, options, &paragraph_indices);
    result.defects.extend(native.defects);
    result.native_tags.extend(native.tags);
    for (paragraph_number, p) in paragraph_nodes.iter().copied().enumerate() {
        let mut paragraph = Paragraph {
            index: paragraph_number + 1,
            range: p.range(),
            joined: String::new(),
            texts: Vec::new(),
            markers: Vec::new(),
        };
        for node in p.descendants().skip(1).filter(|n| n.is_element()) {
            if is_p(node) {
                paragraph.markers.push(paragraph.joined.len());
                continue;
            }
            if node.ancestors().skip(1).find(|n| is_p(*n)) != Some(p) {
                continue;
            }
            if xml::is(node, xml::W, "instrText") || xml::is(node, xml::W, "delText") {
                paragraph.markers.push(paragraph.joined.len());
                result.warnings.push(Warning {
                    code: "FIELD_OR_DELETED_TEXT".into(),
                    part: part.into(),
                    message: "field/deleted text is preserved and never used as template text"
                        .into(),
                });
            }
            if node.tag_name().namespace() == Some(xml::W)
                && matches!(
                    node.tag_name().name(),
                    "proofErr"
                        | "bookmarkStart"
                        | "bookmarkEnd"
                        | "commentRangeStart"
                        | "commentRangeEnd"
                        | "br"
                        | "tab"
                        | "cr"
                        | "sym"
                        | "noBreakHyphen"
                        | "softHyphen"
                        | "object"
                        | "pict"
                        | "fldChar"
                        | "drawing"
                        | "txbxContent"
                        | "footnoteReference"
                        | "endnoteReference"
                )
                || node.tag_name().namespace() != Some(xml::W)
            {
                paragraph.markers.push(paragraph.joined.len());
            }
            if !xml::is(node, xml::W, "t") {
                continue;
            }
            let mut forbidden = None;
            let ancestors: Vec<_> = node.ancestors().skip(1).collect();
            if ancestors.iter().any(|n| {
                xml::is(*n, xml::W, "ins")
                    || xml::is(*n, xml::W, "del")
                    || xml::is(*n, xml::W, "moveFrom")
                    || xml::is(*n, xml::W, "moveTo")
            }) {
                forbidden = Some(DefectKind::UnacceptedRevision);
            } else if ancestors
                .iter()
                .any(|n| n.tag_name().namespace() == Some(xml::M))
            {
                forbidden = Some(DefectKind::Omml);
            } else if ancestors
                .iter()
                .any(|n| xml::is(*n, xml::MC, "AlternateContent"))
            {
                forbidden = Some(DefectKind::AlternateContent);
            } else if ancestors
                .iter()
                .any(|n| xml::is(*n, xml::W, "sdt") && sdt::name(*n).is_some())
            {
                forbidden = Some(DefectKind::ConflictingTags);
            }
            if node.children().any(|n| !n.is_text())
                || !node.parent().is_some_and(|n| xml::is(n, xml::W, "r"))
            {
                forbidden = Some(DefectKind::UnsupportedTextStructure);
            }
            let text: String = node
                .children()
                .filter(|n| n.is_text())
                .filter_map(|n| n.text())
                .collect();
            let joined_start = paragraph.joined.len();
            paragraph.joined.push_str(&text);
            let scope = ancestors
                .iter()
                .filter(|n| n.is_element() && !xml::is(**n, xml::W, "r") && !is_p(**n))
                .map(|n| n.id())
                .collect();
            let space_value = node
                .attribute_node(("http://www.w3.org/XML/1998/namespace", "space"))
                .map(|a| a.range_value());
            paragraph.texts.push(TextSpan {
                range: node.range(),
                text,
                joined_start,
                scope,
                forbidden,
                space_value,
                locale: node_locale(node),
                split: None,
                allow_soft_breaks: allows_soft_breaks(node),
                allow_image: allows_image(node),
            });
        }
        result.paragraphs.push(paragraph);
    }
    // OMML uses m:t instead of w:t; those labels must not be silently ignored.
    for equation in doc.descendants().filter(|n| xml::is(*n, xml::M, "oMath")) {
        let equation_text: String = equation
            .descendants()
            .filter(|n| xml::is(*n, xml::M, "t"))
            .filter_map(|n| n.text())
            .collect();
        if !equation_text.contains(&options.open_delimiter) {
            continue;
        }
        result.defects.push(defect(
            part,
            paragraph_index(equation, &paragraph_indices),
            DefectKind::Omml,
            None,
            "template-like text inside an OMML equation",
        ));
    }
    Ok(result)
}

pub(crate) fn paragraph_tags(
    part: &str,
    p: &Paragraph,
    options: &FillOptions,
) -> Result<(Vec<tags::ParsedTag>, Vec<Defect>), Error> {
    if crate::blocks::marker(&p.joined, options).is_some() {
        return Ok((Vec::new(), Vec::new()));
    }
    let (tags, parse_defects) = tags::parse(&p.joined, options)?;
    let mut defects: Vec<_> = parse_defects
        .into_iter()
        .map(|d| {
            defect(
                part,
                p.index,
                d.kind,
                None,
                format!("{} at decoded byte {}", d.reason, d.start),
            )
        })
        .collect();
    for tag in &tags {
        let touched: Vec<_> = p
            .texts
            .iter()
            .filter(|n| n.joined_start < tag.end && n.joined_start + n.text.len() > tag.start)
            .collect();
        if let Some(first) = touched.first() {
            if touched.iter().any(|n| n.scope != first.scope) {
                defects.push(defect(
                    part,
                    p.index,
                    DefectKind::CrossContainer,
                    Some(tag.name.clone()),
                    "tag spans distinct XML containers",
                ));
            }
            for n in &touched {
                if let Some(kind) = &n.forbidden {
                    defects.push(defect(
                        part,
                        p.index,
                        kind.clone(),
                        Some(tag.name.clone()),
                        "tag occurs in an unsupported structure",
                    ));
                    break;
                }
            }
        }
        if p.markers.iter().any(|m| tag.start < *m && *m < tag.end) {
            defects.push(defect(
                part,
                p.index,
                DefectKind::InterleavedMarker,
                Some(tag.name.clone()),
                "non-text marker interrupts the placeholder",
            ));
        }
        if tag
            .format
            .as_deref()
            .is_some_and(|f| !render::valid_hint(f))
        {
            defects.push(defect(
                part,
                p.index,
                DefectKind::UnsupportedFormat,
                Some(tag.name.clone()),
                "format is outside the supported date/decimal subset",
            ));
        }
    }
    Ok((tags, defects))
}

pub(crate) fn analyze(package: &Package, options: &FillOptions) -> Result<Analysis, Error> {
    tags::validate_options(options)?;
    let mut analysis = Analysis {
        schema_version: 2,
        template_sha256: package.input_sha256.clone(),
        tags: Vec::new(),
        defects: Vec::new(),
        warnings: package.warnings.clone(),
        unknown_parts: Vec::new(),
    };
    for (name, bytes) in &package.parts {
        if analysis.tags.len().saturating_add(analysis.defects.len())
            > options.limits.max_tag_occurrences
        {
            return Err(crate::model::reject(
                "TAG_LIMIT",
                "template tag/defect count exceeds limit",
            ));
        }
        if classify_part(name) != PartClass::Core {
            if !known_readonly(name) {
                analysis.unknown_parts.push(name.clone());
            }
            continue;
        }
        let index = index(name, bytes, options)?;
        if index.native_tags.iter().any(|t| {
            t.sdt
                .as_ref()
                .is_some_and(|s| s.kind == crate::SdtKind::Picture)
        }) {
            analysis.schema_version = 4;
        }
        let mut plan = crate::blocks::plan(name, bytes, options)?;
        let valid_blocks = plan.defects.is_empty();
        let first_tag = analysis.tags.len();
        if !plan.blocks.is_empty() {
            analysis.schema_version = analysis.schema_version.max(3);
        }
        analysis.defects.append(&mut plan.defects);
        analysis.defects.extend(index.defects);
        analysis.warnings.extend(index.warnings);
        analysis.tags.extend(index.native_tags);
        let paragraphs = index.paragraphs;
        for p in &paragraphs {
            let (tags, defects) = paragraph_tags(name, p, options)?;
            if analysis
                .tags
                .len()
                .saturating_add(analysis.defects.len())
                .saturating_add(tags.len())
                .saturating_add(defects.len())
                > options.limits.max_tag_occurrences
            {
                return Err(crate::model::reject(
                    "TAG_LIMIT",
                    "template tag/defect count exceeds limit",
                ));
            }
            analysis.defects.extend(defects);
            for tag in tags {
                analysis.tags.push(TagOccurrence {
                    kind: TagKind::Variable,
                    sdt: None,
                    block: None,
                    scopes: Vec::new(),
                    name: tag.name,
                    format: tag.format,
                    part: name.clone(),
                    paragraph_index: p.index,
                    span: (tag.start, tag.end),
                    context_before: p.joined[..tag.start]
                        .chars()
                        .rev()
                        .take(120)
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .collect(),
                    context_after: p.joined[tag.end..].chars().take(120).collect(),
                });
            }
        }
        if !valid_blocks {
            continue;
        }
        for tag in &mut analysis.tags[first_tag..] {
            if let Some(p) = paragraphs.get(tag.paragraph_index.saturating_sub(1)) {
                tag.scopes = block_scopes(&plan, p.range.start);
            }
        }
        for block in &plan.blocks {
            let d = block.descriptor.clone();
            let scopes = block
                .parent
                .map(|p| block_scopes(&plan, plan.blocks[p].range.start))
                .unwrap_or_default();
            analysis.tags.push(TagOccurrence {
                kind: if d.kind == crate::blocks::BlockKind::Each {
                    TagKind::EachBlock
                } else {
                    TagKind::IfBlock
                },
                name: d.name.clone(),
                part: name.clone(),
                paragraph_index: d.start_paragraph_index,
                format: None,
                span: (0, 0),
                context_before: String::new(),
                context_after: String::new(),
                sdt: None,
                block: Some(d),
                scopes,
            });
        }
    }
    if analysis.tags.iter().any(|t| t.block.is_some())
        && package
            .warnings
            .iter()
            .any(|w| w.code == "TEMPLATE_OR_PROTECTION" && w.message == "documentProtection")
    {
        analysis.defects.push(defect(
            "word/settings.xml",
            0,
            DefectKind::UnsupportedBlock,
            None,
            "explicit blocks in a protected document are unsupported",
        ));
    }
    if analysis.schema_version >= 3 && analysis.defects.is_empty() {
        incoming_bookmarks(package, options, &mut analysis)?;
    }
    if analysis.schema_version >= 4 {
        analysis.defects.extend(crate::images::validate_targets(
            package,
            &analysis.tags,
            options,
        )?);
    }
    if analysis.tags.len().saturating_add(analysis.defects.len())
        > options.limits.max_tag_occurrences
    {
        return Err(crate::model::reject(
            "TAG_LIMIT",
            "template tag/defect count exceeds limit",
        ));
    }
    Ok(analysis)
}

/// Removing clone bookmarks must not leave an incoming link or field broken.
/// Field instructions can be split across runs; until a field parser exists,
/// documents with fields and clone bookmarks are explicitly unsupported.
fn incoming_bookmarks(
    package: &Package,
    options: &FillOptions,
    analysis: &mut Analysis,
) -> Result<(), Error> {
    let mut ranges = std::collections::BTreeMap::<&str, Vec<(Range<usize>, usize)>>::new();
    for tag in &analysis.tags {
        if let Some(b) = &tag.block
            && b.kind == crate::blocks::BlockKind::Each
        {
            ranges.entry(&b.part).or_default().push((
                b.original_range.0..b.original_range.1,
                b.start_paragraph_index,
            ));
        }
    }
    for list in ranges.values_mut() {
        list.sort_by_key(|(r, _)| (r.start, std::cmp::Reverse(r.end)));
        let mut disjoint: Vec<(Range<usize>, usize)> = Vec::new();
        for (r, p) in list.drain(..) {
            if let Some((last, _)) = disjoint.last_mut()
                && r.start < last.end
            {
                last.end = last.end.max(r.end);
            } else {
                disjoint.push((r, p));
            }
        }
        *list = disjoint;
    }
    if ranges.is_empty() {
        return Ok(());
    }
    let mut anchors = std::collections::BTreeSet::new();
    let mut fields = false;
    let mut bookmarks = Vec::new();
    for (part, bytes) in &package.parts {
        if classify_part(part) != PartClass::Core {
            continue;
        }
        let doc = xml::parse(part, bytes, &options.limits)?;
        for n in doc.descendants().filter(|n| n.is_element()) {
            if xml::is(n, xml::W, "hyperlink")
                && let Some(name) = n.attribute((xml::W, "anchor"))
            {
                anchors.insert(name.to_owned());
            }
            fields |= xml::is(n, xml::W, "instrText") || xml::is(n, xml::W, "fldSimple");
            if xml::is(n, xml::W, "bookmarkStart")
                && let Some(list) = ranges.get(part.as_str())
            {
                let i = list.partition_point(|(r, _)| r.end <= n.range().start);
                if let Some((r, p)) = list.get(i)
                    && r.start <= n.range().start
                    && n.range().end <= r.end
                {
                    bookmarks.push((
                        part.clone(),
                        *p,
                        n.attribute((xml::W, "name")).unwrap_or("").to_owned(),
                    ));
                }
            }
        }
    }
    let mut rejected = std::collections::BTreeSet::new();
    for (part, p, name) in bookmarks {
        if (fields || anchors.contains(&name)) && rejected.insert((part.clone(), p)) {
            analysis.defects.push(defect(
                &part,
                p,
                DefectKind::UnsupportedBlock,
                None,
                "clone bookmarks have incoming links or potentially dependent fields",
            ));
        }
    }
    Ok(())
}

fn block_scopes(plan: &crate::blocks::Plan, offset: usize) -> Vec<String> {
    let mut current = plan
        .blocks
        .partition_point(|b| b.range.start <= offset)
        .checked_sub(1);
    let mut result = Vec::new();
    while let Some(i) = current {
        let b = &plan.blocks[i];
        if offset < b.range.end && b.descriptor.kind == crate::blocks::BlockKind::Each {
            result.push(b.descriptor.name.clone());
        }
        current = b.parent;
    }
    result.reverse();
    result
}

fn known_readonly(name: &str) -> bool {
    name.ends_with('/')
        || matches!(
            name,
            "[Content_Types].xml"
                | "_rels/.rels"
                | "word/styles.xml"
                | "word/numbering.xml"
                | "word/settings.xml"
                | "word/fontTable.xml"
                | "word/webSettings.xml"
        )
        || name.starts_with("word/theme/")
        || name.starts_with("word/media/")
        || name.starts_with("docProps/")
        || name.ends_with(".rels")
}

pub(crate) fn node_locale(node: Node<'_, '_>) -> Option<String> {
    let run = node.ancestors().find(|n| xml::is(*n, xml::W, "r"))?;
    run.children()
        .find(|n| xml::is(*n, xml::W, "rPr"))?
        .children()
        .find(|n| xml::is(*n, xml::W, "lang"))
        .and_then(|n| {
            n.attribute((xml::W, "val"))
                .or_else(|| n.attribute((xml::W, "eastAsia")))
        })
        .map(str::to_owned)
}

pub(crate) fn text_span(node: Node<'_, '_>) -> TextSpan {
    TextSpan {
        range: node.range(),
        text: node
            .children()
            .filter(|n| n.is_text())
            .filter_map(|n| n.text())
            .collect(),
        joined_start: 0,
        scope: Vec::new(),
        forbidden: None,
        space_value: node
            .attribute_node(("http://www.w3.org/XML/1998/namespace", "space"))
            .map(|a| a.range_value()),
        locale: node_locale(node),
        split: None,
        allow_soft_breaks: allows_soft_breaks(node),
        allow_image: allows_image(node),
    }
}

fn allows_soft_breaks(node: Node<'_, '_>) -> bool {
    let Some(control) = node.ancestors().find(|n| xml::is(*n, xml::W, "sdt")) else {
        return true;
    };
    child_plain_multiline(control)
}
fn allows_image(node: Node<'_, '_>) -> bool {
    if node.ancestors().any(|n| xml::is(n, xml::W, "sdt")) {
        return false;
    }
    if node
        .ancestors()
        .find(|n| xml::is(*n, xml::W, "p"))
        .is_some_and(|p| {
            p.descendants()
                .any(|n| xml::is(n, xml::W, "fldChar") || xml::is(n, xml::W, "instrText"))
        })
    {
        return false;
    }
    node.parent()
        .filter(|n| xml::is(*n, xml::W, "r"))
        .and_then(|n| n.parent())
        .is_some_and(|n| {
            xml::is(n, xml::W, "p")
                || (xml::is(n, xml::W, "hyperlink")
                    && n.parent().is_some_and(|p| xml::is(p, xml::W, "p")))
        })
}

fn child_plain_multiline(control: Node<'_, '_>) -> bool {
    sdt::child(control, xml::W, "sdtPr")
        .and_then(|p| sdt::child(p, xml::W, "text"))
        .and_then(|t| t.attribute((xml::W, "multiLine")))
        .is_some_and(|v| matches!(v, "1" | "true" | "on"))
}

pub(crate) fn list_context(
    node: Node<'_, '_>,
    source: &str,
    cache: &mut HashMap<NodeId, bool>,
) -> Option<ParagraphSplit> {
    let p = node
        .parent()?
        .parent()
        .filter(|n| xml::is(*n, xml::W, "p"))?;
    // List cloning must not duplicate unrecognized identities or invisible
    // original run controls. Numbering tab stops inside pPr remain valid.
    if p.descendants().filter(|n| n.is_element()).any(|n| {
        !crate::blocks::ids::supported(n)
            || (n.parent().is_some_and(|r| xml::is(r, xml::W, "r"))
                && ["br", "tab", "cr"]
                    .iter()
                    .any(|name| xml::is(n, xml::W, name)))
    }) || p.children().filter(|n| xml::is(*n, xml::W, "pPr")).count() > 1
        || p.children()
            .filter(|n| xml::is(*n, xml::W, "r"))
            .any(|r| r.children().filter(|n| xml::is(*n, xml::W, "rPr")).count() > 1)
        || p.ancestors().skip(1).any(|n| {
            n.is_element()
                && !((n.tag_name().namespace() == Some(xml::W)
                    && matches!(
                        n.tag_name().name(),
                        "document"
                            | "body"
                            | "hdr"
                            | "ftr"
                            | "footnotes"
                            | "footnote"
                            | "endnotes"
                            | "endnote"
                            | "comments"
                            | "comment"
                            | "tbl"
                            | "tr"
                            | "tc"
                    ))
                    || (n.tag_name().namespace().is_none()
                        && n.tag_name().name() == "_lomcp_scope"))
        })
    {
        return None;
    }
    split_context(node, source, cache)
}

pub(crate) fn split_context(
    node: Node<'_, '_>,
    source: &str,
    cache: &mut HashMap<NodeId, bool>,
) -> Option<ParagraphSplit> {
    let run = node.parent().filter(|n| xml::is(*n, xml::W, "r"))?;
    let p = run.parent().filter(|n| xml::is(*n, xml::W, "p"))?;
    let allowed = *cache.entry(p.id()).or_insert_with(|| {
        if p.ancestors().any(|n| xml::is(n, xml::W, "sdt"))
            || p.descendants().any(|n| xml::is(n, xml::W, "sectPr"))
        {
            return false;
        }
        if p.children()
            .filter(|n| n.is_element())
            .any(|n| !xml::is(n, xml::W, "pPr") && !xml::is(n, xml::W, "r"))
        {
            return false;
        }
        for r in p.children().filter(|n| xml::is(*n, xml::W, "r")) {
            if r.children().filter(|n| n.is_element()).any(|n| {
                !["rPr", "t", "br", "tab", "cr"]
                    .iter()
                    .any(|v| xml::is(n, xml::W, v))
            }) {
                return false;
            }
        }
        true
    });
    if !allowed {
        return None;
    }
    let mut opening = source[p.range().start..patch::opening_end(p, source)].to_owned();
    let mut identities: Vec<_> = p
        .attributes()
        .filter(|a| a.namespace() == Some(xml::W14) && matches!(a.name(), "paraId" | "textId"))
        .map(|a| a.range())
        .collect();
    identities.sort_by_key(|r| r.start);
    for r in identities.into_iter().rev() {
        opening.replace_range(r.start - p.range().start..r.end - p.range().start, "");
    }
    let ppr = p
        .children()
        .find(|n| xml::is(*n, xml::W, "pPr"))
        .map(|n| source[n.range()].to_owned())
        .unwrap_or_default();
    let rpr = run
        .children()
        .find(|n| xml::is(*n, xml::W, "rPr"))
        .map(|n| source[n.range()].to_owned())
        .unwrap_or_default();
    Some(ParagraphSplit {
        paragraph_open: opening,
        paragraph_close: format!("</{}>", patch::qname(p, source)),
        paragraph_properties: ppr,
        run_open: source[run.range().start..patch::opening_end(run, source)].into(),
        run_close: format!("</{}>", patch::qname(run, source)),
        run_properties: rpr,
    })
}
