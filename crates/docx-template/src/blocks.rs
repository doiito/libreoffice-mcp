//! Explicit block compilation, bounded lexical expansion and clone identity checks.
mod expand;
pub(crate) mod ids;
use crate::{Defect, DefectKind, Error, FillOptions, Package, PartClass, classify_part, scan, xml};
pub(crate) use expand::Context;
use roxmltree::{Node, NodeId};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    ops::Range,
};

pub const MAX_DEPTH: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockKind {
    Each,
    If,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockLayout {
    Paragraphs,
    Rows,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BlockDescriptor {
    pub part: String,
    pub kind: BlockKind,
    pub layout: BlockLayout,
    pub name: String,
    pub inverted: bool,
    pub start_paragraph_index: usize,
    pub end_paragraph_index: usize,
    pub original_range: (usize, usize),
    pub depth: usize,
}
#[derive(Serialize)]
pub struct BlockAnalysis {
    pub schema_version: u16,
    pub template_sha256: String,
    pub blocks: Vec<BlockDescriptor>,
    pub defects: Vec<Defect>,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockStatus {
    Applied,
    Empty,
    Skipped,
    Missing,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BlockFill {
    pub block: BlockDescriptor,
    pub path: Vec<usize>,
    pub status: BlockStatus,
    pub iterations: usize,
    pub provenance: Option<crate::Provenance>,
    pub value_sha256: Option<String>,
    pub removed_bookmarks: usize,
    pub reassigned_ids: usize,
}

#[derive(Clone, Debug)]
pub(crate) enum Marker {
    Start {
        kind: BlockKind,
        name: String,
        inverted: bool,
    },
    End(BlockKind),
}
impl Marker {
    fn kind(&self) -> BlockKind {
        match self {
            Self::Start { kind, .. } | Self::End(kind) => *kind,
        }
    }
}
pub(crate) fn marker(text: &str, options: &FillOptions) -> Option<Marker> {
    let body = text
        .trim()
        .strip_prefix(&options.open_delimiter)?
        .strip_suffix(&options.close_delimiter)?
        .trim();
    match body {
        "/each" => Some(Marker::End(BlockKind::Each)),
        "/if" => Some(Marker::End(BlockKind::If)),
        _ => {
            let mut words = body.split_whitespace();
            let kind = match words.next()? {
                "#each" => BlockKind::Each,
                "#if" => BlockKind::If,
                _ => return None,
            };
            let raw = words.next()?;
            if words.next().is_some() {
                return None;
            }
            let (name, inverted) = if kind == BlockKind::If {
                raw.strip_prefix('!').map_or((raw, false), |v| (v, true))
            } else {
                (raw, false)
            };
            (name.len() <= 256 && crate::tags::valid_name(name)).then(|| Marker::Start {
                kind,
                name: name.into(),
                inverted,
            })
        }
    }
}

#[derive(Debug)]
pub(crate) struct CompiledBlock {
    pub descriptor: BlockDescriptor,
    pub range: Range<usize>,
    pub body: Range<usize>,
    pub marker_paragraphs: [Range<usize>; 2],
    pub owner: Range<usize>,
    pub parent: Option<usize>,
}
pub(crate) struct Plan {
    pub blocks: Vec<CompiledBlock>,
    pub defects: Vec<Defect>,
}
struct Boundary<'a, 'i> {
    marker: Marker,
    p: Node<'a, 'i>,
    node: Node<'a, 'i>,
    owner: Node<'a, 'i>,
    paragraph: usize,
    layout: BlockLayout,
}
fn w(node: Node<'_, '_>, name: &str) -> bool {
    xml::is(node, xml::W, name)
}
fn child<'a, 'i>(node: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    node.children().find(|n| w(*n, name))
}
fn issue(part: &str, paragraph: usize, reason: impl Into<String>) -> Defect {
    scan::defect(part, paragraph, DefectKind::UnsupportedBlock, None, reason)
}
fn ordinary_boundary(p: Node<'_, '_>) -> bool {
    if p.ancestors().skip(1).any(|n| {
        n.is_element()
            && (n.tag_name().namespace() != Some(xml::W)
                || !matches!(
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
    }) {
        return false;
    }
    p.descendants().filter(|n| n.is_element()).all(|n| {
        if n.ancestors()
            .take_while(|a| *a != p)
            .any(|a| w(a, "pPr") || w(a, "rPr"))
        {
            return !["sectPr", "t", "r", "p"].iter().any(|name| w(n, name));
        }
        if n.tag_name().namespace() != Some(xml::W) {
            return false;
        }
        match n.tag_name().name() {
            "p" => n == p,
            "pPr" | "r" | "proofErr" => n.parent() == Some(p),
            "rPr" | "t" => n
                .parent()
                .is_some_and(|r| w(r, "r") && r.parent() == Some(p)),
            _ => false,
        }
    })
}
fn boundary<'a, 'i>(p: Node<'a, 'i>, marker: Marker, paragraph: usize) -> Option<Boundary<'a, 'i>> {
    if !ordinary_boundary(p) {
        return None;
    }
    let parent = p.parent()?;
    if marker.kind() == BlockKind::Each
        && w(parent, "tc")
        && parent
            .children()
            .filter(|n| n.is_element())
            .all(|n| n == p || w(n, "tcPr"))
        && parent.parent().is_some_and(|n| w(n, "tr"))
    {
        let row = parent.parent()?;
        let table = row.parent()?;
        if w(table, "tbl") {
            return Some(Boundary {
                marker,
                p,
                node: row,
                owner: table,
                paragraph,
                layout: BlockLayout::Rows,
            });
        }
    }
    if parent.tag_name().namespace() == Some(xml::W)
        && matches!(
            parent.tag_name().name(),
            "body" | "hdr" | "ftr" | "tc" | "footnote" | "endnote" | "comment"
        )
    {
        Some(Boundary {
            marker,
            p,
            node: p,
            owner: parent,
            paragraph,
            layout: BlockLayout::Paragraphs,
        })
    } else {
        None
    }
}

struct Grid {
    rows: Vec<Range<usize>>,
    cut_edges: BTreeSet<usize>,
}
fn number(node: Option<Node<'_, '_>>, fallback: usize) -> Result<usize, &'static str> {
    node.map_or(Ok(fallback), |n| {
        n.attribute((xml::W, "val"))
            .ok_or("missing table grid value")?
            .parse()
            .map_err(|_| "invalid table grid value")
    })
}
fn grid(table: Node<'_, '_>) -> Result<Grid, &'static str> {
    let unique = |node: Node<'_, '_>, names: &[&str]| {
        names
            .iter()
            .all(|name| node.children().filter(|n| w(*n, name)).count() <= 1)
    };
    if !unique(table, &["tblPr", "tblGrid"]) {
        return Err("ambiguous duplicate table properties");
    }
    let columns = child(table, "tblGrid")
        .ok_or("row blocks require a table grid")?
        .children()
        .filter(|n| w(*n, "gridCol"))
        .count();
    if columns == 0 {
        return Err("row blocks require nonempty table grid");
    }
    if table.children().filter(|n| n.is_element()).any(|n| {
        ![
            "tblPr",
            "tblGrid",
            "tr",
            "bookmarkStart",
            "bookmarkEnd",
            "proofErr",
        ]
        .iter()
        .any(|name| w(n, name))
    }) {
        return Err("unsupported table row wrapper in a cloned table");
    }
    let mut previous = BTreeSet::new();
    let mut result = Grid {
        rows: Vec::new(),
        cut_edges: BTreeSet::new(),
    };
    for (row_index, row) in table.children().filter(|n| w(*n, "tr")).enumerate() {
        if !unique(row, &["trPr"]) {
            return Err("ambiguous duplicate row properties");
        }
        let props = child(row, "trPr");
        if props.is_some_and(|p| !unique(p, &["gridBefore", "gridAfter"])) {
            return Err("ambiguous duplicate row grid values");
        }
        let mut column = number(props.and_then(|n| child(n, "gridBefore")), 0)?;
        let after = number(props.and_then(|n| child(n, "gridAfter")), 0)?;
        let mut active = BTreeSet::new();
        let mut cells = 0;
        for cell in row.children().filter(|n| n.is_element()) {
            if !w(cell, "tc") {
                if ["trPr", "bookmarkStart", "bookmarkEnd", "proofErr"]
                    .iter()
                    .any(|name| w(cell, name))
                {
                    continue;
                }
                return Err("unsupported cell wrapper in a cloned row");
            }
            cells += 1;
            if !unique(cell, &["tcPr"]) {
                return Err("ambiguous duplicate cell properties");
            }
            let props = child(cell, "tcPr");
            if props.is_some_and(|p| !unique(p, &["gridSpan", "vMerge"])) {
                return Err("ambiguous duplicate cell grid values");
            }
            let span = number(props.and_then(|n| child(n, "gridSpan")), 1)?;
            let end = column.checked_add(span).ok_or("table grid span overflow")?;
            if span == 0 || end > columns {
                return Err("cell gridSpan exceeds table grid");
            }
            if let Some(merge) = props.and_then(|n| child(n, "vMerge")) {
                match merge.attribute((xml::W, "val")).unwrap_or("continue") {
                    "restart" => (),
                    "continue" => {
                        if !previous.contains(&(column, end)) {
                            return Err("vMerge continuation does not match previous grid columns");
                        }
                        result.cut_edges.insert(row_index);
                    }
                    _ => return Err("invalid vertical merge state"),
                }
                active.insert((column, end));
            }
            column = end;
        }
        if cells == 0 || column.checked_add(after) != Some(columns) {
            return Err("cloned row does not cover its table grid");
        }
        previous = active;
        result.rows.push(row.range());
    }
    Ok(result)
}

pub(crate) fn plan(part: &str, bytes: &[u8], options: &FillOptions) -> Result<Plan, Error> {
    crate::tags::validate_options(options)?;
    let doc = xml::parse(part, bytes, &options.limits)?;
    let mut plan = Plan {
        blocks: Vec::new(),
        defects: Vec::new(),
    };
    let mut containers = HashMap::<NodeId, Vec<Boundary<'_, '_>>>::new();
    let mut count = 0usize;
    for (index, p) in doc.descendants().filter(|n| w(*n, "p")).enumerate() {
        let text = p
            .descendants()
            .filter(|n| w(*n, "t"))
            .filter_map(|n| n.text())
            .collect::<String>();
        let Some(marker) = marker(&text, options) else {
            if crate::tags::parse(&text, options)?
                .1
                .iter()
                .any(|d| d.kind == DefectKind::UnsupportedBlock)
            {
                count += 1;
                if count > options.limits.max_tag_occurrences {
                    return Err(crate::model::reject(
                        "TAG_LIMIT",
                        "block marker limit exceeded",
                    ));
                }
                plan.defects.push(issue(
                    part,
                    index + 1,
                    "unknown block syntax or marker does not exclusively occupy its paragraph",
                ));
            }
            continue;
        };
        count += 1;
        if count > options.limits.max_tag_occurrences {
            return Err(crate::model::reject(
                "TAG_LIMIT",
                "block marker limit exceeded",
            ));
        }
        let Some(mark) = boundary(p, marker, index + 1) else {
            plan.defects.push(issue(
                part,
                index + 1,
                "block marker must occupy an ordinary paragraph in a supported single container",
            ));
            continue;
        };
        containers.entry(mark.owner.id()).or_default().push(mark);
    }
    let mut grids = HashMap::new();
    for boundaries in containers.values_mut() {
        boundaries.sort_by_key(|b| b.p.range().start);
        let mut stack = Vec::<&Boundary<'_, '_>>::new();
        for mark in boundaries.iter() {
            match &mark.marker {
                Marker::Start { .. } => stack.push(mark),
                Marker::End(kind) => {
                    let Some(start) = stack.pop() else {
                        plan.defects.push(issue(
                            part,
                            mark.paragraph,
                            "block closing marker has no opener in its container",
                        ));
                        continue;
                    };
                    if start.marker.kind() != *kind
                        || start.layout != mark.layout
                        || start.node.range().end > mark.node.range().start
                    {
                        plan.defects.push(issue(
                            part,
                            mark.paragraph,
                            "block kind/layout/order does not match its opener",
                        ));
                        continue;
                    }
                    let Marker::Start {
                        kind,
                        name,
                        inverted,
                    } = &start.marker
                    else {
                        unreachable!()
                    };
                    let range = start.node.range().start..mark.node.range().end;
                    if start.layout == BlockLayout::Rows {
                        let checked = grids
                            .entry(start.owner.id())
                            .or_insert_with(|| grid(start.owner));
                        match checked {
                            Err(reason) => {
                                plan.defects.push(issue(part, start.paragraph, *reason));
                                continue;
                            }
                            Ok(grid) => {
                                let first = grid
                                    .rows
                                    .iter()
                                    .position(|r| *r == start.node.range())
                                    .expect("direct row indexed");
                                let last = grid
                                    .rows
                                    .iter()
                                    .position(|r| *r == mark.node.range())
                                    .expect("direct row indexed");
                                if grid.cut_edges.contains(&first)
                                    || grid.cut_edges.contains(&(last + 1))
                                {
                                    plan.defects.push(issue(
                                        part,
                                        start.paragraph,
                                        "row block cuts a vertical merge group",
                                    ));
                                    continue;
                                }
                            }
                        }
                    }
                    plan.blocks.push(CompiledBlock {
                        descriptor: BlockDescriptor {
                            part: part.into(),
                            kind: *kind,
                            layout: start.layout,
                            name: name.clone(),
                            inverted: *inverted,
                            start_paragraph_index: start.paragraph,
                            end_paragraph_index: mark.paragraph,
                            original_range: (range.start, range.end),
                            depth: 0,
                        },
                        body: if start.layout == BlockLayout::Rows {
                            range.clone()
                        } else {
                            start.node.range().end..mark.node.range().start
                        },
                        range,
                        marker_paragraphs: [start.p.range(), mark.p.range()],
                        owner: start.owner.range(),
                        parent: None,
                    });
                }
            }
        }
        for start in stack {
            plan.defects.push(issue(
                part,
                start.paragraph,
                "block opener has no closing marker in its container",
            ));
        }
    }
    plan.blocks
        .sort_by_key(|b| (b.range.start, std::cmp::Reverse(b.range.end)));
    let mut stack = Vec::<usize>::new();
    for i in 0..plan.blocks.len() {
        while stack
            .last()
            .is_some_and(|p| plan.blocks[*p].range.end <= plan.blocks[i].range.start)
        {
            stack.pop();
        }
        if let Some(parent) = stack.last().copied() {
            if plan.blocks[i].range.end > plan.blocks[parent].range.end
                || plan.blocks[i].range == plan.blocks[parent].range
            {
                plan.defects.push(issue(
                    part,
                    plan.blocks[i].descriptor.start_paragraph_index,
                    "block ranges overlap without strict containment",
                ));
            }
            plan.blocks[i].parent = Some(parent);
            if plan.blocks[parent]
                .marker_paragraphs
                .iter()
                .any(|p| plan.blocks[i].range.start <= p.start && p.end <= plan.blocks[i].range.end)
            {
                plan.defects.push(issue(
                    part,
                    plan.blocks[i].descriptor.start_paragraph_index,
                    "nested block consumes its parent's boundary paragraph",
                ));
            }
        }
        let depth = stack.len() + 1;
        plan.blocks[i].descriptor.depth = depth;
        if depth > MAX_DEPTH {
            plan.defects.push(issue(
                part,
                plan.blocks[i].descriptor.start_paragraph_index,
                "block nesting exceeds depth two",
            ));
        }
        stack.push(i);
    }
    if plan.defects.is_empty() {
        validate_contents(part, &doc, &mut plan);
    }
    plan.defects
        .sort_by(|a, b| (a.paragraph_index, &a.reason).cmp(&(b.paragraph_index, &b.reason)));
    Ok(plan)
}

fn validate_contents(part: &str, doc: &roxmltree::Document<'_>, plan: &mut Plan) {
    let mut bookmarks = BTreeMap::<&str, (Vec<Range<usize>>, Vec<Range<usize>>)>::new();
    for n in doc
        .descendants()
        .filter(|n| w(*n, "bookmarkStart") || w(*n, "bookmarkEnd"))
    {
        let entry = bookmarks
            .entry(n.attribute((xml::W, "id")).unwrap_or(""))
            .or_default();
        if w(n, "bookmarkStart") {
            entry.0.push(n.range());
        } else {
            entry.1.push(n.range());
        }
    }
    // Source preorder permits binary slicing. With valid nesting <=2, the
    // total node visits are at most twice the part's node count, rather than
    // rescanning the entire part once per block.
    let nodes: Vec<_> = doc.descendants().filter(|n| n.is_element()).collect();
    for block in &plan.blocks {
        let inside = |r: &Range<usize>| block.range.start <= r.start && r.end <= block.range.end;
        let first = nodes.partition_point(|n| n.range().start < block.range.start);
        let last = nodes.partition_point(|n| n.range().start < block.range.end);
        for n in nodes[first..last]
            .iter()
            .copied()
            .filter(|n| inside(&n.range()))
        {
            if block.descriptor.kind == BlockKind::Each && !ids::supported(n) {
                plan.defects.push(issue(
                    part,
                    block.descriptor.start_paragraph_index,
                    "cloned content has unsupported or malformed unique identifiers",
                ));
                break;
            }
            if block.descriptor.kind == BlockKind::Each
                && (w(n, "fldSimple")
                    || w(n, "instrText")
                    || (w(n, "hyperlink") && n.attribute((xml::W, "anchor")).is_some()))
            {
                plan.defects.push(issue(
                    part,
                    block.descriptor.start_paragraph_index,
                    "cloned fields or bookmark hyperlink references are unsupported",
                ));
                break;
            }
            if w(n, "bookmarkStart") || w(n, "bookmarkEnd") {
                let id = n.attribute((xml::W, "id")).unwrap_or("");
                let (starts, ends) = &bookmarks[id];
                if id.is_empty()
                    || starts.len() != 1
                    || ends.len() != 1
                    || !inside(&starts[0])
                    || !inside(&ends[0])
                    || starts[0].start >= ends[0].start
                    || n.children().any(|c| c.is_element())
                {
                    plan.defects.push(issue(
                        part,
                        block.descriptor.start_paragraph_index,
                        "bookmark is malformed or crosses a block boundary",
                    ));
                    break;
                }
            }
            if w(n, "sectPr") {
                plan.defects.push(issue(
                    part,
                    block.descriptor.start_paragraph_index,
                    "section properties cannot occur in a template block",
                ));
                break;
            }
            if w(n, "sdt") && !n.ancestors().skip(1).any(|a| w(a, "tc")) {
                plan.defects.push(issue(
                    part,
                    block.descriptor.start_paragraph_index,
                    "cloned SDT must be wholly inside a table cell",
                ));
                break;
            }
            if n.tag_name().namespace() == Some(xml::W)
                && matches!(
                    n.tag_name().name(),
                    "footnoteReference"
                        | "endnoteReference"
                        | "commentReference"
                        | "commentRangeStart"
                        | "commentRangeEnd"
                        | "permStart"
                        | "permEnd"
                        | "ins"
                        | "del"
                        | "moveFrom"
                        | "moveTo"
                )
            {
                plan.defects.push(issue(
                    part,
                    block.descriptor.start_paragraph_index,
                    "block contains a cross-part annotation, permission range or tracked revision",
                ));
                break;
            }
            if w(n, "tbl")
                && let Err(reason) = grid(n)
            {
                plan.defects
                    .push(issue(part, block.descriptor.start_paragraph_index, reason));
                break;
            }
        }
    }
}

/// Inspect structural boundaries without expanding any values.
pub fn analyze_template(input: &[u8], options: &FillOptions) -> Result<BlockAnalysis, Error> {
    let package = Package::read(input, &options.limits)?;
    let mut result = BlockAnalysis {
        schema_version: 1,
        template_sha256: package.input_sha256.clone(),
        blocks: Vec::new(),
        defects: Vec::new(),
    };
    for (part, bytes) in &package.parts {
        if classify_part(part) != PartClass::Core {
            continue;
        }
        let plan = plan(part, bytes, options)?;
        result
            .blocks
            .extend(plan.blocks.into_iter().map(|b| b.descriptor));
        result.defects.extend(plan.defects);
        if result.blocks.len().saturating_add(result.defects.len())
            > options.limits.max_tag_occurrences
        {
            return Err(crate::model::reject(
                "TAG_LIMIT",
                "block analysis record limit exceeded",
            ));
        }
    }
    if !result.blocks.is_empty()
        && package
            .warnings
            .iter()
            .any(|w| w.code == "TEMPLATE_OR_PROTECTION" && w.message == "documentProtection")
    {
        result.defects.push(issue(
            "word/settings.xml",
            0,
            "explicit blocks in a protected document are unsupported",
        ));
    }
    Ok(result)
}
