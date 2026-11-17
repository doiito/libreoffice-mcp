use crate::{
    ChangeKind, Defect, DefectKind, Error, FillOptions, SdtChoice, SdtKind, SdtMeta, TagFill,
    TagKind, TagOccurrence, TemplateValue, UnfilledTag,
    inject::{self, Edit},
    patch::{self, Patch},
    render::{self, Rendered},
    scan, sha256, xml,
};
use roxmltree::{Document, Node, NodeId};
use std::collections::{HashMap, HashSet};

pub(crate) fn child<'a, 'i>(node: Node<'a, 'i>, ns: &str, local: &str) -> Option<Node<'a, 'i>> {
    node.children().find(|n| xml::is(*n, ns, local))
}
pub(crate) fn name(node: Node<'_, '_>) -> Option<String> {
    let pr = child(node, xml::W, "sdtPr")?;
    ["alias", "tag"].iter().find_map(|local| {
        child(pr, xml::W, local)
            .and_then(|n| n.attribute((xml::W, "val")))
            .filter(|v| !v.trim().is_empty())
            .map(str::to_owned)
    })
}
struct Control<'a, 'i> {
    node: Node<'a, 'i>,
    pr: Node<'a, 'i>,
    content: Node<'a, 'i>,
    run: Option<Node<'a, 'i>>,
    kind_node: Node<'a, 'i>,
    name: Option<String>,
    meta: SdtMeta,
    paragraph: usize,
    picture: Option<crate::images::Picture<'a, 'i>>,
}
pub(crate) struct Inspection<'a, 'i> {
    controls: Vec<Control<'a, 'i>>,
    pub tags: Vec<TagOccurrence>,
    pub defects: Vec<Defect>,
}

fn on_off(value: Option<&str>) -> Result<bool, Error> {
    match value {
        None | Some("1" | "true" | "on") => Ok(true),
        Some("0" | "false" | "off") => Ok(false),
        _ => Err(Error::Value("invalid OOXML on/off attribute".into())),
    }
}
fn control_error(
    part: &str,
    node: Node<'_, '_>,
    indices: &HashMap<NodeId, usize>,
    kind: DefectKind,
    reason: &str,
) -> Defect {
    scan::defect(
        part,
        scan::paragraph_index(node, indices),
        kind,
        name(node),
        reason,
    )
}

pub(crate) fn inspect<'a, 'i>(
    doc: &'a Document<'i>,
    part: &str,
    options: &FillOptions,
    indices: &HashMap<NodeId, usize>,
) -> Inspection<'a, 'i> {
    let mut result = Inspection {
        controls: Vec::new(),
        tags: Vec::new(),
        defects: Vec::new(),
    };
    for node in doc.descendants().filter(|n| xml::is(*n, xml::W, "sdt")) {
        // Untagged controls are immutable document content, including rich controls.
        let relevant = node.descendants().any(|n| {
            (xml::is(n, xml::W, "sdt") && name(n).is_some())
                || (xml::is(n, xml::W, "t")
                    && n.text()
                        .is_some_and(|v| v.contains(&options.open_delimiter)))
        });
        if !relevant {
            continue;
        }
        if result.controls.len().saturating_add(result.defects.len())
            >= options.limits.max_tag_occurrences
        {
            result.defects.push(control_error(
                part,
                node,
                indices,
                DefectKind::UnsupportedSdt,
                "content control count exceeds configured tag limit",
            ));
            break;
        }
        match inspect_one(node, part, options, indices) {
            Ok(control) => {
                if let Some(name) = &control.name {
                    let mut before = String::new();
                    let mut after = String::new();
                    if let Some(p) = node.ancestors().find(|n| xml::is(*n, xml::W, "p")) {
                        for t in p.descendants().filter(|n| xml::is(*n, xml::W, "t")) {
                            if t.range().end <= node.range().start {
                                before.push_str(t.text().unwrap_or(""));
                            }
                            if t.range().start >= node.range().end {
                                after.push_str(t.text().unwrap_or(""));
                            }
                        }
                    }
                    result.tags.push(TagOccurrence {
                        name: name.clone(),
                        format: control.meta.format.clone(),
                        part: part.into(),
                        paragraph_index: control.paragraph,
                        span: (
                            before.len(),
                            before.len()
                                + control
                                    .content
                                    .descendants()
                                    .filter(|n| xml::is(*n, xml::W, "t"))
                                    .filter_map(|n| n.text())
                                    .map(str::len)
                                    .sum::<usize>(),
                        ),
                        context_before: before
                            .chars()
                            .rev()
                            .take(120)
                            .collect::<Vec<_>>()
                            .into_iter()
                            .rev()
                            .collect(),
                        context_after: after.chars().take(120).collect(),
                        kind: TagKind::Sdt,
                        sdt: Some(control.meta.clone()),
                        block: None,
                        scopes: Vec::new(),
                    });
                }
                result.controls.push(control);
            }
            Err(error) => result.defects.push(error),
        }
    }
    result
}

fn inspect_one<'a, 'i>(
    node: Node<'a, 'i>,
    part: &str,
    options: &FillOptions,
    indices: &HashMap<NodeId, usize>,
) -> Result<Control<'a, 'i>, Defect> {
    let fail = |kind, reason: &str| control_error(part, node, indices, kind, reason);
    if node.ancestors().skip(1).any(|n| xml::is(n, xml::W, "sdt")) {
        return Err(fail(DefectKind::NestedSdt, "nested SDT is outside v1"));
    }
    if node.ancestors().any(|n| {
        n.tag_name().namespace() == Some(xml::W)
            && matches!(n.tag_name().name(), "ins" | "del" | "moveFrom" | "moveTo")
    }) {
        return Err(fail(
            DefectKind::UnacceptedRevision,
            "content control inside tracked changes",
        ));
    }
    if node
        .ancestors()
        .any(|n| xml::is(n, xml::MC, "AlternateContent"))
    {
        return Err(fail(
            DefectKind::AlternateContent,
            "content control inside AlternateContent",
        ));
    }
    let properties: Vec<_> = node
        .children()
        .filter(|n| xml::is(*n, xml::W, "sdtPr"))
        .collect();
    let content: Vec<_> = node
        .children()
        .filter(|n| xml::is(*n, xml::W, "sdtContent"))
        .collect();
    if properties.len() != 1 || content.len() != 1 {
        return Err(fail(
            DefectKind::UnsupportedSdt,
            "SDT requires one properties and one content element",
        ));
    }
    let (pr, content) = (properties[0], content[0]);
    if pr.descendants().any(|n| xml::is(n, xml::W, "dataBinding")) {
        return Err(fail(
            DefectKind::DataBinding,
            "bound custom XML content controls require a separate binding implementation",
        ));
    }
    if content.descendants().any(|n| xml::is(n, xml::W, "sdt")) {
        return Err(fail(
            DefectKind::NestedSdt,
            "content control contains another SDT",
        ));
    }
    let known = [
        ("text", SdtKind::PlainText),
        ("date", SdtKind::Date),
        ("dropDownList", SdtKind::Dropdown),
        ("comboBox", SdtKind::Combobox),
        ("picture", SdtKind::Picture),
    ];
    let mut kinds = Vec::new();
    for n in pr.children().filter(|n| n.is_element()) {
        for (local, kind) in known {
            if xml::is(n, xml::W, local) {
                kinds.push((n, kind));
            }
        }
        if xml::is(n, xml::W14, "checkbox") {
            kinds.push((n, SdtKind::Checkbox));
        }
        if n.tag_name().namespace() == Some(xml::W)
            && matches!(
                n.tag_name().name(),
                "richText"
                    | "group"
                    | "citation"
                    | "docPartObj"
                    | "docPartList"
                    | "bibliography"
                    | "equation"
            )
        {
            return Err(fail(
                DefectKind::UnsupportedSdt,
                "unsupported content control type",
            ));
        }
    }
    if kinds.len() != 1 {
        return Err(fail(
            DefectKind::UnsupportedSdt,
            "SDT requires exactly one supported type",
        ));
    }
    let (kind_node, kind) = kinds[0];
    let name = name(node);
    if kind == SdtKind::Picture {
        if name.as_ref().is_some_and(|n| n.len() > 256) {
            return Err(fail(
                DefectKind::UnsupportedSdt,
                "picture control name exceeds 256 bytes",
            ));
        }
        let picture = crate::images::inspect_picture(node,content).map_err(|_|fail(DefectKind::UnsupportedSdt,"picture control requires one complete embedded inline/anchor picture with explicit geometry"))?;
        return Ok(Control {
            node,
            pr,
            content,
            run: Some(picture.run),
            kind_node,
            name,
            meta: SdtMeta {
                kind,
                format: None,
                locale: None,
                choices: Vec::new(),
                multiline: false,
                picture: Some(picture.meta.clone()),
            },
            paragraph: scan::paragraph_index(node, indices),
            picture: Some(picture),
        });
    }
    let allowed = ["p", "pPr", "r", "rPr", "t", "br", "tab", "cr", "tc", "tcPr"];
    for n in content.descendants().skip(1).filter(|n| n.is_element()) {
        if n.ancestors().take_while(|a| *a != content).any(|a| {
            xml::is(a, xml::W, "rPr") || xml::is(a, xml::W, "pPr") || xml::is(a, xml::W, "tcPr")
        }) {
            continue;
        }
        if n.tag_name().namespace() != Some(xml::W) || !allowed.contains(&n.tag_name().name()) {
            return Err(fail(
                DefectKind::UnsupportedSdt,
                "content control contains fields, revisions, drawings, markers or unsupported containers",
            ));
        }
    }
    let paragraphs = content
        .descendants()
        .filter(|n| xml::is(*n, xml::W, "p"))
        .count();
    let cells = content
        .descendants()
        .filter(|n| xml::is(*n, xml::W, "tc"))
        .count();
    let parent = node
        .parent()
        .ok_or_else(|| fail(DefectKind::UnsupportedSdt, "missing control parent"))?;
    let inline = node.ancestors().skip(1).any(|n| xml::is(n, xml::W, "p"));
    let has_run = content.descendants().any(|n| xml::is(n, xml::W, "r"));
    if xml::is(parent, xml::W, "r")
        || (inline && (paragraphs > 0 || cells > 0))
        || (cells > 0 && !xml::is(parent, xml::W, "tr"))
        || (xml::is(parent, xml::W, "tr") && (cells != 1 || paragraphs != 1))
        || (!inline && cells == 0 && has_run && paragraphs == 0)
    {
        return Err(fail(
            DefectKind::UnsupportedSdt,
            "control content does not match its inline/block/cell position",
        ));
    }
    let runs: Vec<_> = content
        .descendants()
        .filter(|n| xml::is(*n, xml::W, "r"))
        .collect();
    if runs.len() > 1
        || content
            .descendants()
            .filter(|n| xml::is(*n, xml::W, "p"))
            .count()
            > 1
        || content
            .descendants()
            .filter(|n| xml::is(*n, xml::W, "tc"))
            .count()
            > 1
    {
        return Err(fail(
            DefectKind::UnsupportedSdt,
            "this SDT type requires a single formatting run and at most one paragraph/cell",
        ));
    }
    if runs
        .first()
        .is_some_and(|r| r.children().filter(|n| xml::is(*n, xml::W, "rPr")).count() > 1)
    {
        return Err(fail(DefectKind::UnsupportedSdt, "duplicate run properties"));
    }
    let text: String = content
        .descendants()
        .filter(|n| xml::is(*n, xml::W, "t"))
        .filter_map(|n| n.text())
        .collect();
    if name.is_some() && text.contains(&options.open_delimiter) {
        return Err(fail(
            DefectKind::ConflictingTags,
            "named native control also contains a text placeholder",
        ));
    }
    if name.is_none() && kind != SdtKind::PlainText && text.contains(&options.open_delimiter) {
        return Err(fail(
            DefectKind::UnsupportedSdt,
            "use a native name to fill date/list/checkbox controls",
        ));
    }
    let multiline = if kind == SdtKind::PlainText {
        kind_node
            .attribute((xml::W, "multiLine"))
            .map(|v| on_off(Some(v)))
            .transpose()
            .map_err(|_| fail(DefectKind::UnsupportedSdt, "invalid multiLine value"))?
            .unwrap_or(false)
    } else {
        false
    };
    if !multiline
        && content
            .descendants()
            .any(|n| xml::is(n, xml::W, "br") || xml::is(n, xml::W, "cr"))
    {
        return Err(fail(
            DefectKind::UnsupportedSdt,
            "soft breaks require a multiline plain-text control",
        ));
    }
    let mut choices = Vec::new();
    let mut seen = HashSet::new();
    if matches!(kind, SdtKind::Dropdown | SdtKind::Combobox) {
        for item in kind_node
            .children()
            .filter(|n| xml::is(*n, xml::W, "listItem"))
        {
            let value = item
                .attribute((xml::W, "value"))
                .or_else(|| item.attribute((xml::W, "displayText")))
                .ok_or_else(|| {
                    fail(
                        DefectKind::UnsupportedSdt,
                        "list item has no value or displayText",
                    )
                })?;
            if !seen.insert(value.to_owned()) {
                return Err(fail(
                    DefectKind::UnsupportedSdt,
                    "duplicate internal list value",
                ));
            }
            if value.contains(['\n', '\r', '\t'])
                || item
                    .attribute((xml::W, "displayText"))
                    .is_some_and(|v| v.contains(['\n', '\r', '\t']))
            {
                return Err(fail(
                    DefectKind::UnsupportedSdt,
                    "list choices and labels must be single-line text",
                ));
            }
            choices.push(SdtChoice {
                value: value.into(),
                display: item
                    .attribute((xml::W, "displayText"))
                    .unwrap_or(value)
                    .into(),
            });
        }
        if kind == SdtKind::Dropdown && choices.is_empty() {
            return Err(fail(DefectKind::UnsupportedSdt, "dropdown has no choices"));
        }
    }
    let format = child(kind_node, xml::W, "dateFormat")
        .and_then(|n| n.attribute((xml::W, "val")))
        .map(str::to_owned);
    let locale = child(kind_node, xml::W, "lid")
        .and_then(|n| n.attribute((xml::W, "val")))
        .map(str::to_owned);
    if kind == SdtKind::Date {
        for local in ["dateFormat", "lid", "calendar", "storeMappedDataAs"] {
            let nodes: Vec<_> = kind_node
                .children()
                .filter(|n| xml::is(*n, xml::W, local))
                .collect();
            if nodes.len() > 1
                || nodes
                    .first()
                    .is_some_and(|n| n.attribute((xml::W, "val")).is_none())
            {
                return Err(fail(
                    DefectKind::UnsupportedSdt,
                    "invalid or duplicate date control property",
                ));
            }
        }
        if child(kind_node, xml::W, "calendar")
            .and_then(|n| n.attribute((xml::W, "val")))
            .is_some_and(|v| v != "gregorian")
        {
            return Err(fail(
                DefectKind::UnsupportedSdt,
                "only Gregorian date controls are supported",
            ));
        }
        if render::format_date(
            render::Date {
                year: 2026,
                month: 10,
                day: 29,
            },
            format.as_deref().unwrap_or("yyyy-MM-dd"),
            locale.as_deref().unwrap_or("en-US"),
        )
        .is_err()
        {
            return Err(fail(
                DefectKind::UnsupportedFormat,
                "unsupported date control format or locale",
            ));
        }
    }
    if kind == SdtKind::Checkbox {
        for state in [true, false] {
            symbol(kind_node, state)
                .map_err(|_| fail(DefectKind::UnsupportedSdt, "invalid checkbox state symbol"))?;
        }
        if let Some(checked) = child(kind_node, xml::W14, "checked") {
            on_off(checked.attribute((xml::W14, "val")))
                .map_err(|_| fail(DefectKind::UnsupportedSdt, "invalid checkbox checked state"))?;
        }
        if kind_node
            .children()
            .filter(|n| xml::is(*n, xml::W14, "checked"))
            .count()
            > 1
        {
            return Err(fail(DefectKind::UnsupportedSdt, "duplicate checkbox state"));
        }
    }
    Ok(Control {
        node,
        pr,
        content,
        run: runs.first().copied(),
        kind_node,
        name,
        meta: SdtMeta {
            kind,
            format,
            locale,
            choices,
            multiline,
            picture: None,
        },
        paragraph: scan::paragraph_index(node, indices),
        picture: None,
    })
}

fn symbol(node: Node<'_, '_>, checked: bool) -> Result<(String, String), Error> {
    let state = child(
        node,
        xml::W14,
        if checked {
            "checkedState"
        } else {
            "uncheckedState"
        },
    );
    let value = state
        .and_then(|n| n.attribute((xml::W14, "val")))
        .unwrap_or(if checked { "2612" } else { "2610" });
    if value.len() != 4 {
        return Err(Error::Value(
            "checkbox symbol must be four hexadecimal digits".into(),
        ));
    }
    let character = u32::from_str_radix(value, 16)
        .ok()
        .and_then(char::from_u32)
        .ok_or_else(|| Error::Value("invalid checkbox Unicode symbol".into()))?;
    xml::validate_value(&character.to_string())?;
    let font = state
        .and_then(|n| n.attribute((xml::W14, "font")))
        .unwrap_or("MS Gothic");
    if font.is_empty() {
        return Err(Error::Value("empty checkbox font".into()));
    }
    Ok((character.to_string(), font.into()))
}

pub(crate) struct NativeFill {
    pub patches: Vec<Patch>,
    pub filled: Vec<TagFill>,
    pub unfilled: Vec<UnfilledTag>,
}
pub(crate) fn fill(
    part: &str,
    source: &str,
    values: &crate::scope::Scope<'_>,
    options: &FillOptions,
    document_locale: &str,
    mut images: Option<&mut crate::images::Context>,
) -> Result<NativeFill, Error> {
    let doc = xml::parse(part, source.as_bytes(), &options.limits)?;
    let indices = doc
        .descendants()
        .filter(|n| xml::is(*n, xml::W, "p"))
        .enumerate()
        .map(|(i, n)| (n.id(), i + 1))
        .collect();
    let inspected = inspect(&doc, part, options, &indices);
    if !inspected.defects.is_empty() {
        return Err(Error::Defects(inspected.defects));
    }
    let mut out = NativeFill {
        patches: Vec::new(),
        filled: Vec::new(),
        unfilled: Vec::new(),
    };
    let mut budget = source.len();
    for control in inspected.controls {
        let Some(name) = &control.name else {
            continue;
        };
        let Some((value, provenance)) = inject::resolve(name, values) else {
            out.unfilled.push(UnfilledTag {
                tag: name.clone(),
                part: part.into(),
                paragraph_index: control.paragraph,
                reason: "missing_value".into(),
                block_path: Vec::new(),
            });
            continue;
        };
        if let Some(picture) = &control.picture {
            let TemplateValue::Image(image) = value else {
                return Err(Error::Value(
                    "picture content control requires an image value".into(),
                ));
            };
            let context = images
                .as_deref_mut()
                .ok_or_else(|| Error::Invariant("picture package context missing".into()))?;
            let binding = context.bind(part, image, picture.frame())?;
            out.patches.extend(picture.patches(source, &binding)?);
            for n in control
                .pr
                .children()
                .filter(|n| xml::is(*n, xml::W, "showingPlcHdr"))
            {
                out.patches
                    .push(Patch::new(n.range(), "", ChangeKind::SdtState));
            }
            out.filled.push(TagFill {
                tag: name.clone(),
                part: part.into(),
                paragraph_index: control.paragraph,
                provenance,
                value_sha256: value.digest(),
                kind: TagKind::Sdt,
                value_kind: value.kind(),
                rendered_sha256: binding.audit.normalized_sha256.clone(),
                block_path: Vec::new(),
                image: Some(binding.audit),
            });
            continue;
        }
        let explicit_locale = match value {
            TemplateValue::Date { locale, .. } | TemplateValue::Number { locale, .. } => {
                locale.as_deref()
            }
            _ => None,
        };
        let control_locale = if control.meta.kind == SdtKind::Date {
            control.meta.locale.as_deref()
        } else {
            None
        };
        let locale = control_locale
            .or(explicit_locale)
            .or(options.locale.as_deref())
            .or(control.meta.locale.as_deref())
            .or_else(|| {
                control
                    .run
                    .and_then(|r| r.descendants().find(|n| xml::is(*n, xml::W, "lang")))
                    .and_then(|n| n.attribute((xml::W, "val")))
            })
            .unwrap_or(document_locale);
        let mut font = None;
        let rendered = match control.meta.kind {
            SdtKind::Picture => {
                return Err(Error::Invariant("picture control lost its geometry".into()));
            }
            SdtKind::PlainText => {
                if matches!(value, TemplateValue::TextLines(_) | TemplateValue::List(_)) {
                    return Err(Error::Value(
                        "paragraph values cannot generate paragraphs inside plain SDT; use multiline text"
                            .into(),
                    ));
                }
                let rendered = render::render(value, None, locale)?;
                if !control.meta.multiline && rendered.visible().contains(['\n', '\r']) {
                    return Err(Error::Value(
                        "SDT soft breaks require multiLine=true".into(),
                    ));
                }
                rendered
            }
            SdtKind::Date => {
                let raw = match value {
                    TemplateValue::Date { value, .. } | TemplateValue::Text(value) => value,
                    _ => {
                        return Err(Error::Value(
                            "date control requires a date or ISO date string".into(),
                        ));
                    }
                };
                let date = render::Date::parse(raw)?;
                let explicit = if let TemplateValue::Date { format, .. } = value {
                    format.as_deref()
                } else {
                    None
                };
                let format = control
                    .meta
                    .format
                    .as_deref()
                    .or(explicit)
                    .unwrap_or("yyyy-MM-dd");
                let rendered = render::render(
                    &TemplateValue::Date {
                        value: date.iso(),
                        format: Some(format.into()),
                        locale: None,
                    },
                    None,
                    locale,
                )?;
                let missing_lid = control.meta.locale.is_none();
                let lid_node = if missing_lid {
                    format!(
                        "<lomcpw:lid xmlns:lomcpw=\"{}\" lomcpw:val=\"{}\"/>",
                        xml::W,
                        xml::escape(locale)
                    )
                } else {
                    String::new()
                };
                out.patches.push(patch::attributes(
                    control.kind_node,
                    source,
                    &[(xml::W, "fullDate", &format!("{}T00:00:00Z", date.iso()))],
                    ChangeKind::SdtState,
                ));
                if control.meta.format.is_none() {
                    let node = format!(
                        "<lomcpw:dateFormat xmlns:lomcpw=\"{}\" lomcpw:val=\"{}\"/>",
                        xml::W,
                        xml::escape(format)
                    );
                    // If the date node is self-closing, combine attribute and child updates once.
                    let attribute_patch = out.patches.pop().expect("date attribute patch");
                    let mut date_open = attribute_patch.replacement;
                    let end = date_open.len() - if date_open.ends_with("/>") { 2 } else { 1 };
                    date_open.truncate(end);
                    date_open.push('>');
                    let original_close = if source[control.kind_node.range()].ends_with("/>") {
                        format!("</{}>", patch::qname(control.kind_node, source))
                    } else {
                        let raw = &source[control.kind_node.range()];
                        raw[raw.rfind("</").expect("date closing")..].into()
                    };
                    let old_inner = if source[control.kind_node.range()].ends_with("/>") {
                        ""
                    } else {
                        let start = patch::opening_end(control.kind_node, source);
                        let end = control.kind_node.range().start
                            + source[control.kind_node.range()]
                                .rfind("</")
                                .expect("date closing");
                        &source[start..end]
                    };
                    out.patches.push(Patch::new(
                        control.kind_node.range(),
                        format!("{date_open}{node}{lid_node}{old_inner}{original_close}"),
                        ChangeKind::SdtState,
                    ));
                } else if missing_lid {
                    let format_node = child(control.kind_node, xml::W, "dateFormat")
                        .ok_or_else(|| Error::Invariant("date format source missing".into()))?;
                    let position = format_node.range().end;
                    out.patches.push(Patch::new(
                        position..position,
                        lid_node,
                        ChangeKind::SdtState,
                    ));
                }
                rendered
            }
            SdtKind::Dropdown | SdtKind::Combobox => {
                let raw = match value {
                    TemplateValue::Text(v) | TemplateValue::Choice(v) => v,
                    _ => {
                        return Err(Error::Value(
                            "list control requires a string or choice".into(),
                        ));
                    }
                };
                if raw.contains(['\n', '\r', '\t']) {
                    return Err(Error::Value("list choices must be single-line text".into()));
                }
                let choice = control.meta.choices.iter().find(|c| c.value == *raw);
                if choice.is_none() && control.meta.kind == SdtKind::Dropdown {
                    return Err(Error::Value(
                        "choice does not match a dropdown internal value".into(),
                    ));
                }
                out.patches.push(patch::attributes(
                    control.kind_node,
                    source,
                    &[(xml::W, "lastValue", raw)],
                    ChangeKind::SdtState,
                ));
                Rendered::text(choice.map(|c| c.display.as_str()).unwrap_or(raw))
            }
            SdtKind::Checkbox => {
                let TemplateValue::Bool(checked) = value else {
                    return Err(Error::Value("checkbox requires a typed bool".into()));
                };
                let (glyph, selected_font) = symbol(control.kind_node, *checked)?;
                font = Some(selected_font);
                if let Some(state) = child(control.kind_node, xml::W14, "checked") {
                    out.patches.push(patch::attributes(
                        state,
                        source,
                        &[(xml::W14, "val", if *checked { "1" } else { "0" })],
                        ChangeKind::SdtState,
                    ));
                } else {
                    let checked = format!(
                        "<lomcp14:checked xmlns:lomcp14=\"{}\" lomcp14:val=\"{}\"/>",
                        xml::W14,
                        if *checked { "1" } else { "0" }
                    );
                    if source[control.kind_node.range()].ends_with("/>") {
                        out.patches.push(patch::inner(
                            control.kind_node,
                            source,
                            checked,
                            ChangeKind::SdtState,
                        ));
                    } else {
                        let pos = patch::opening_end(control.kind_node, source);
                        out.patches
                            .push(Patch::new(pos..pos, checked, ChangeKind::SdtState));
                    }
                }
                Rendered::text(glyph)
            }
        };
        if rendered.paragraphs.len() != 1 {
            return Err(Error::Value(
                "SDT value cannot contain multiple paragraphs".into(),
            ));
        }
        for n in control
            .pr
            .children()
            .filter(|n| xml::is(*n, xml::W, "showingPlcHdr"))
        {
            out.patches
                .push(Patch::new(n.range(), "", ChangeKind::SdtState));
        }
        fill_content(
            &control,
            source,
            &rendered,
            font.as_deref(),
            &mut out.patches,
            &mut budget,
            options,
        )?;
        out.filled.push(TagFill {
            tag: name.clone(),
            part: part.into(),
            paragraph_index: control.paragraph,
            provenance,
            value_sha256: value.digest(),
            kind: TagKind::Sdt,
            value_kind: value.kind(),
            rendered_sha256: sha256(rendered.visible().as_bytes()),
            block_path: Vec::new(),
            image: None,
        });
    }
    Ok(out)
}

fn font_properties(font: &str) -> String {
    format!(
        "<lomcpw:rFonts xmlns:lomcpw=\"{}\" lomcpw:ascii=\"{}\" lomcpw:hAnsi=\"{}\" lomcpw:eastAsia=\"{}\" lomcpw:cs=\"{}\"/>",
        xml::W,
        xml::escape(font),
        xml::escape(font),
        xml::escape(font),
        xml::escape(font)
    )
}
fn fill_content(
    control: &Control<'_, '_>,
    source: &str,
    value: &Rendered,
    font: Option<&str>,
    patches: &mut Vec<Patch>,
    total: &mut usize,
    options: &FillOptions,
) -> Result<(), Error> {
    if let Some(font) = font {
        *total = total.saturating_add(font.len().saturating_mul(32));
        if *total > options.limits.max_part_bytes {
            return Err(crate::model::reject(
                "OUTPUT_SIZE",
                "checkbox font expansion exceeds budget",
            ));
        }
    }
    if let Some(run) = control.run {
        let texts: Vec<_> = run
            .children()
            .filter(|n| xml::is(*n, xml::W, "t"))
            .collect();
        let mut first = true;
        for node in texts {
            let span = scan::text_span(node);
            let rendered = if first {
                value.clone()
            } else {
                Rendered::text("")
            };
            inject::budget(total, &span, &rendered, options)?;
            patches.push(Patch::new(
                node.range(),
                inject::render_node(
                    source,
                    &span,
                    &[Edit {
                        range: 0..span.text.len(),
                        value: rendered,
                    }],
                )?,
                ChangeKind::SdtText,
            ));
            first = false;
        }
        for n in run.children().filter(|n| {
            xml::is(*n, xml::W, "br") || xml::is(*n, xml::W, "tab") || xml::is(*n, xml::W, "cr")
        }) {
            patches.push(Patch::new(n.range(), "", ChangeKind::SdtText));
        }
        let rpr = child(run, xml::W, "rPr");
        let new_fonts = font.map(font_properties);
        if let (Some(rpr), Some(font)) = (rpr, font) {
            if let Some(fonts) = child(rpr, xml::W, "rFonts") {
                patches.push(patch::attributes(
                    fonts,
                    source,
                    &[
                        (xml::W, "ascii", font),
                        (xml::W, "hAnsi", font),
                        (xml::W, "eastAsia", font),
                        (xml::W, "cs", font),
                    ],
                    ChangeKind::CheckboxFont,
                ));
            } else if source[rpr.range()].ends_with("/>") {
                patches.push(patch::inner(
                    rpr,
                    source,
                    new_fonts.clone().unwrap_or_default(),
                    ChangeKind::CheckboxFont,
                ));
            } else {
                let pos = child(rpr, xml::W, "rStyle")
                    .map(|n| n.range().end)
                    .unwrap_or_else(|| patch::opening_end(rpr, source));
                patches.push(Patch::new(
                    pos..pos,
                    new_fonts.clone().unwrap_or_default(),
                    ChangeKind::CheckboxFont,
                ));
            }
        }
        let mut insertion = String::new();
        if rpr.is_none()
            && let Some(fonts) = new_fonts
        {
            insertion.push_str(&format!(
                "<lomcpw:rPr xmlns:lomcpw=\"{}\">{fonts}</lomcpw:rPr>",
                xml::W
            ));
        }
        if first {
            insertion.push_str(&inject::new_text(&value.visible()));
        }
        if !insertion.is_empty() {
            *total = total.saturating_add(insertion.len());
            if *total > options.limits.max_part_bytes {
                return Err(crate::model::reject("OUTPUT_SIZE", "SDT expanded size"));
            }
            if source[run.range()].ends_with("/>") {
                patches.push(patch::inner(run, source, insertion, ChangeKind::SdtText));
            } else {
                let pos = if rpr.is_none() {
                    patch::opening_end(run, source)
                } else {
                    rpr.map(|n| n.range().end)
                        .unwrap_or_else(|| patch::opening_end(run, source))
                };
                patches.push(Patch::new(pos..pos, insertion, ChangeKind::SdtText));
            }
        }
    } else {
        let properties = if let Some(font) = font {
            format!(
                "<lomcpw:rPr xmlns:lomcpw=\"{}\">{}</lomcpw:rPr>",
                xml::W,
                font_properties(font)
            )
        } else {
            child(control.pr, xml::W, "rPr")
                .map(|n| source[n.range()].to_owned())
                .unwrap_or_default()
        };
        let mut prefix = "lomcpNew".to_owned();
        while control.pr.lookup_namespace_uri(Some(&prefix)).is_some() {
            prefix.push('x');
        }
        let run = format!(
            "<{prefix}:r xmlns:{prefix}=\"{}\"{}>{properties}{}</{prefix}:r>",
            xml::W,
            patch::bindings(control.pr),
            inject::new_text(&value.visible())
        );
        let target = control
            .content
            .descendants()
            .find(|n| xml::is(*n, xml::W, "p"));
        let (target, insertion) = if let Some(p) = target {
            (p, run)
        } else if control.node.ancestors().any(|n| xml::is(n, xml::W, "p")) {
            (control.content, run)
        } else {
            (
                control.content,
                format!("<lomcpw:p xmlns:lomcpw=\"{}\">{run}</lomcpw:p>", xml::W),
            )
        };
        *total = total.saturating_add(insertion.len());
        if *total > options.limits.max_part_bytes {
            return Err(crate::model::reject("OUTPUT_SIZE", "SDT expanded size"));
        }
        if source[target.range()].ends_with("/>") {
            patches.push(patch::inner(target, source, insertion, ChangeKind::SdtText));
        } else {
            let pos =
                target.range().start + source[target.range()].rfind("</").expect("content closing");
            patches.push(Patch::new(pos..pos, insertion, ChangeKind::SdtText));
        }
    }
    Ok(())
}
