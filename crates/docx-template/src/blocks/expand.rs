//! Bounded, lexical expansion over immutable source ranges. Only compiler-owned
//! XML comment slots may change structure; scalar edits retain their guard.
use super::{BlockFill, BlockKind, BlockLayout, BlockStatus, Plan};
use crate::{
    Change, ChangeKind, Error, FillOptions, Package, TemplateValue, UnfilledTag,
    inject::{self, PartFill},
    patch::{self, Patch},
    scope::Scope,
    sha256, xml,
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    ops::Range,
    sync::Arc,
};

pub(crate) struct Context {
    pub(crate) images: crate::images::Context,
    pub(crate) blocks: Vec<BlockFill>,
    records: usize,
    audit_bytes: usize,
    work: usize,
    iterations: usize,
    serial: usize,
    digests: HashMap<usize, String>,
}
impl Context {
    pub(crate) fn new(package: &Package, options: &FillOptions) -> Result<Self, Error> {
        Ok(Self {
            images: crate::images::Context::new(package, options)?,
            blocks: Vec::new(),
            records: 0,
            audit_bytes: 0,
            work: 0,
            iterations: 0,
            serial: 0,
            digests: HashMap::new(),
        })
    }
    fn record<T: serde::Serialize>(
        &mut self,
        value: &T,
        options: &FillOptions,
    ) -> Result<(), Error> {
        self.records = self.records.saturating_add(1);
        self.audit_bytes = self.audit_bytes.saturating_add(
            serde_json::to_vec(value)
                .map_err(|_| Error::Invariant("audit serialization failed".into()))?
                .len(),
        );
        if self.records > options.limits.max_tag_occurrences || self.audit_bytes > 4 * 1024 * 1024 {
            return Err(crate::model::reject(
                "TAG_LIMIT",
                "expanded audit record budget exceeded",
            ));
        }
        Ok(())
    }
    fn digest(&mut self, value: &TemplateValue) -> String {
        self.digests
            .entry(std::ptr::from_ref(value) as usize)
            .or_insert_with(|| value.digest())
            .clone()
    }
    pub(crate) fn fill(
        &mut self,
        part: &str,
        bytes: &[u8],
        values: &BTreeMap<String, TemplateValue>,
        llm: &BTreeMap<String, TemplateValue>,
        options: &FillOptions,
        locale: &str,
    ) -> Result<PartFill, Error> {
        let source = std::str::from_utf8(bytes)
            .map_err(|_| Error::Invariant("validated XML encoding changed".into()))?;
        let plan = super::plan(part, bytes, options)?;
        if !plan.defects.is_empty() {
            return Err(Error::Defects(plan.defects));
        }
        if plan.blocks.is_empty() {
            let result = inject::fill_part_scoped(
                part,
                bytes,
                &Scope::new(values, &options.default_values, llm),
                options,
                locale,
                Some(&mut self.images),
            )?;
            for tag in &result.filled {
                self.record(tag, options)?;
            }
            for tag in &result.unfilled {
                self.record(tag, options)?;
            }
            return Ok(result);
        }
        let doc = xml::parse(part, bytes, &options.limits)?;
        let paragraphs = doc
            .descendants()
            .filter(|n| xml::is(*n, xml::W, "p"))
            .map(|n| n.range())
            .collect();
        let mut contexts = HashMap::new();
        let owners = plan
            .blocks
            .iter()
            .map(|b| b.owner.start)
            .collect::<BTreeSet<_>>();
        let mut interned = HashMap::<String, Arc<str>>::new();
        let mut context_bytes = 0usize;
        for node in doc
            .descendants()
            .filter(|n| n.is_element() && owners.contains(&n.range().start))
        {
            let bindings = patch::bindings(node);
            if !interned.contains_key(&bindings) {
                context_bytes += bindings.len();
            }
            if bindings.len() > 65_536 || context_bytes > 524_288 {
                return Err(crate::model::reject(
                    "XML_NODE_LIMIT",
                    "block namespace context budget exceeded",
                ));
            }
            let shared = interned
                .entry(bindings.clone())
                .or_insert_with(|| Arc::from(bindings))
                .clone();
            contexts.insert(node.range().start, shared);
        }
        let mut children = vec![Vec::new(); plan.blocks.len() + 1];
        for (i, b) in plan.blocks.iter().enumerate() {
            children[b.parent.map_or(0, |p| p + 1)].push(i);
        }
        let reserved = doc
            .descendants()
            .filter(|n| n.is_comment())
            .filter_map(|n| n.text().map(str::to_owned))
            .collect();
        let mut renderer = Renderer {
            part,
            source,
            plan: &plan,
            contexts,
            paragraphs,
            children,
            reserved,
            options,
            locale,
            ctx: self,
        };
        renderer.scope(
            0..source.len(),
            0,
            &Scope::new(values, &options.default_values, llm),
            &[],
            None,
        )
    }
}
struct Hole {
    original: Range<usize>,
    masked: Range<usize>,
    label: String,
    block: usize,
}
struct Renderer<'a, 'b> {
    part: &'a str,
    source: &'a str,
    plan: &'a Plan,
    contexts: HashMap<usize, Arc<str>>,
    paragraphs: Vec<Range<usize>>,
    children: Vec<Vec<usize>>,
    reserved: BTreeSet<String>,
    options: &'a FillOptions,
    locale: &'a str,
    ctx: &'b mut Context,
}
impl Renderer<'_, '_> {
    fn scope(
        &mut self,
        range: Range<usize>,
        owner: usize,
        values: &Scope<'_>,
        path: &[usize],
        block: Option<usize>,
    ) -> Result<PartFill, Error> {
        let open = block
            .map(|i| {
                format!(
                    "<_lomcp_scope{}>",
                    self.contexts[&self.plan.blocks[i].owner.start]
                )
            })
            .unwrap_or_default();
        let close = if block.is_some() {
            "</_lomcp_scope>"
        } else {
            ""
        };
        self.ctx.work = self
            .ctx
            .work
            .saturating_add(range.len())
            .saturating_add(open.len())
            .saturating_add(close.len());
        if self.ctx.work > self.options.limits.max_total_bytes {
            return Err(crate::model::reject(
                "OUTPUT_SIZE",
                "block rendering work budget exceeded",
            ));
        }
        let mut masked = open.clone();
        let mut holes = Vec::new();
        let mut cursor = range.start;
        for &i in &self.children[owner] {
            let b = &self.plan.blocks[i];
            if b.range.start < range.start || b.range.end > range.end {
                return Err(Error::Invariant("child outside compiled body".into()));
            }
            masked.push_str(&self.source[cursor..b.range.start]);
            let label = loop {
                self.ctx.serial += 1;
                let label = format!("_lomcp_block_{}", self.ctx.serial);
                if self.reserved.insert(label.clone()) {
                    break label;
                }
            };
            let start = masked.len();
            masked.push_str(&format!("<!--{label}-->"));
            holes.push(Hole {
                original: b.range.clone(),
                masked: start..masked.len(),
                label,
                block: i,
            });
            cursor = b.range.end;
        }
        masked.push_str(&self.source[cursor..range.end]);
        masked.push_str(close);
        // Paragraph identity is based on the original source, before TextLines
        // adds paragraphs. Child slots contain no paragraphs of their own.
        let start = self.paragraphs.partition_point(|p| p.start < range.start);
        let end = self.paragraphs.partition_point(|p| p.start < range.end);
        let mut hole_index = 0;
        let mut positions = Vec::new();
        for (i, p) in self.paragraphs[start..end].iter().enumerate() {
            while holes
                .get(hole_index)
                .is_some_and(|h| h.original.end <= p.start)
            {
                hole_index += 1;
            }
            if holes
                .get(hole_index)
                .is_none_or(|h| p.start < h.original.start)
            {
                positions.push(start + i + 1);
            }
        }
        if let Some(i) =
            block.filter(|i| self.plan.blocks[*i].descriptor.layout == BlockLayout::Rows)
        {
            let indices = [
                self.plan.blocks[i].descriptor.start_paragraph_index,
                self.plan.blocks[i].descriptor.end_paragraph_index,
            ];
            let doc = xml::parse(self.part, masked.as_bytes(), &self.options.limits)?;
            let mut edits = Vec::new();
            for (pindex, p) in doc
                .descendants()
                .filter(|n| xml::is(*n, xml::W, "p"))
                .enumerate()
            {
                if indices.contains(&positions[pindex]) {
                    for text in p.descendants().filter(|n| xml::is(*n, xml::W, "t")) {
                        edits.push(patch::inner(text, &masked, String::new(), ChangeKind::Text));
                    }
                }
            }
            masked =
                String::from_utf8(patch::apply(self.part, &masked, edits, &self.options.limits)?.0)
                    .map_err(|_| Error::Invariant("XML encoding changed".into()))?;
        }
        let mut result = inject::fill_part_scoped(
            self.part,
            masked.as_bytes(),
            values,
            self.options,
            self.locale,
            Some(&mut self.ctx.images),
        )?;
        for tag in &mut result.filled {
            tag.paragraph_index = *positions
                .get(tag.paragraph_index.saturating_sub(1))
                .ok_or_else(|| Error::Invariant("filled paragraph lost source position".into()))?;
            tag.block_path = path.to_vec();
            self.ctx.record(tag, self.options)?;
        }
        for tag in &mut result.unfilled {
            tag.paragraph_index = *positions
                .get(tag.paragraph_index.saturating_sub(1))
                .ok_or_else(|| {
                    Error::Invariant("unfilled paragraph lost source position".into())
                })?;
            tag.block_path = path.to_vec();
            self.ctx.record(tag, self.options)?;
        }
        if block.is_none() {
            for change in &mut result.changes {
                change.original_range = (
                    original_offset(change.original_range.0, &holes)?,
                    original_offset(change.original_range.1, &holes)?,
                );
            }
        } else {
            result.changes.clear();
        }
        let mut replacements = BTreeMap::new();
        let mut replacement_bytes = result.bytes.len();
        let originals: BTreeMap<_, _> = holes
            .iter()
            .map(|h| (h.label.as_str(), h.original.clone()))
            .collect();
        for hole in &holes {
            let child = self.expand(hole.block, values, path)?;
            replacement_bytes = replacement_bytes
                .saturating_sub(hole.masked.len())
                .saturating_add(child.bytes.len());
            if replacement_bytes > self.options.limits.max_part_bytes {
                return Err(crate::model::reject(
                    "OUTPUT_SIZE",
                    "combined block replacements exceed part limit",
                ));
            }
            replacements.insert(
                hole.label.clone(),
                String::from_utf8(child.bytes)
                    .map_err(|_| Error::Invariant("child XML encoding changed".into()))?,
            );
            result.filled.extend(child.filled);
            result.unfilled.extend(child.unfilled);
        }
        let source = std::str::from_utf8(&result.bytes)
            .map_err(|_| Error::Invariant("scalar XML encoding changed".into()))?;
        let doc = xml::parse(self.part, source.as_bytes(), &self.options.limits)?;
        repair_cells(&doc, &mut replacements, self.part, &self.options.limits)?;
        let mut patches = Vec::new();
        for n in doc.descendants().filter(|n| n.is_comment()) {
            if let Some(replacement) = n.text().and_then(|t| replacements.remove(t)) {
                if block.is_none() {
                    let original_range = originals
                        .get(n.text().unwrap_or(""))
                        .ok_or_else(|| Error::Invariant("unknown block slot".into()))?;
                    let original = &self.source[original_range.clone()];
                    if original != replacement {
                        result.changes.push(Change {
                            part: self.part.into(),
                            original_range: (original_range.start, original_range.end),
                            before_sha256: sha256(original.as_bytes()),
                            after_sha256: sha256(replacement.as_bytes()),
                            replacement_bytes: replacement.len(),
                            kind: ChangeKind::BlockExpansion,
                        });
                    }
                }
                patches.push(Patch::new(
                    n.range(),
                    replacement,
                    ChangeKind::BlockExpansion,
                ));
            }
        }
        if !replacements.is_empty() {
            return Err(Error::Invariant(
                "block slot lost during scalar fill".into(),
            ));
        }
        result.bytes =
            patch::apply_block_slots(self.part, source, patches, &self.options.limits)?.0;
        if block.is_some() {
            let len = result.bytes.len();
            if !result.bytes.starts_with(open.as_bytes())
                || !result.bytes.ends_with(close.as_bytes())
            {
                return Err(Error::Invariant("scope wrapper changed".into()));
            }
            // Keep the wrapper until clone identifiers have been rewritten.
            if len < open.len() + close.len() {
                return Err(Error::Invariant("invalid scope wrapper".into()));
            }
        }
        Ok(result)
    }
    fn expand(
        &mut self,
        index: usize,
        values: &Scope<'_>,
        path: &[usize],
    ) -> Result<PartFill, Error> {
        let b = &self.plan.blocks[index];
        let d = b.descriptor.clone();
        let resolved = values.resolve(&d.name);
        let mut report = BlockFill {
            block: d.clone(),
            path: path.to_vec(),
            status: BlockStatus::Missing,
            iterations: 0,
            provenance: resolved.map(|(_, p)| p),
            value_sha256: resolved.map(|(v, _)| self.ctx.digest(v)),
            removed_bookmarks: 0,
            reassigned_ids: 0,
        };
        let mut output = PartFill {
            bytes: Vec::new(),
            filled: Vec::new(),
            unfilled: Vec::new(),
            changes: Vec::new(),
        };
        let Some((value, source)) = resolved else {
            output.bytes = self.source[b.range.clone()].as_bytes().to_vec();
            let missing = UnfilledTag {
                tag: d.name,
                part: self.part.into(),
                paragraph_index: d.start_paragraph_index,
                reason: "missing_block_value".into(),
                block_path: path.to_vec(),
            };
            self.ctx.record(&missing, self.options)?;
            output.unfilled.push(missing);
            self.ctx.record(&report, self.options)?;
            self.ctx.blocks.push(report);
            return Ok(output);
        };
        let rows = match (d.kind, value) {
            (BlockKind::Each, TemplateValue::Rows(rows)) => Some(rows),
            (BlockKind::If, TemplateValue::Bool(_)) => None,
            _ => {
                return Err(Error::Value(format!(
                    "block '{}' requires {}",
                    d.name,
                    if d.kind == BlockKind::Each {
                        "Rows"
                    } else {
                        "Bool"
                    }
                )));
            }
        };
        let count = rows.map_or_else(
            || {
                if let TemplateValue::Bool(flag) = value {
                    usize::from(*flag != d.inverted)
                } else {
                    0
                }
            },
            Vec::len,
        );
        report.status = if count > 0 {
            BlockStatus::Applied
        } else if d.kind == BlockKind::Each {
            BlockStatus::Empty
        } else {
            BlockStatus::Skipped
        };
        report.iterations = count;
        for iteration in 0..count {
            self.ctx.iterations += 1;
            if self.ctx.iterations > 10_000 {
                return Err(crate::model::reject(
                    "OUTPUT_SIZE",
                    "expanded block iteration budget exceeded",
                ));
            }
            let scope = if let Some(rows) = rows {
                values.row(&rows[iteration], source)?
            } else {
                values.clone()
            };
            let mut child_path = path.to_vec();
            if rows.is_some() {
                child_path.push(iteration);
            }
            let mut rendered =
                self.scope(b.body.clone(), index + 1, &scope, &child_path, Some(index))?;
            if rows.is_some() {
                let text = std::str::from_utf8(&rendered.bytes)
                    .map_err(|_| Error::Invariant("clone XML encoding changed".into()))?;
                let (bytes, bookmarks, ids) =
                    self.ctx
                        .images
                        .ids
                        .rewrite(self.part, text, &self.options.limits)?;
                rendered.bytes = bytes;
                report.removed_bookmarks += bookmarks;
                report.reassigned_ids += ids;
            }
            let text = std::str::from_utf8(&rendered.bytes)
                .map_err(|_| Error::Invariant("scope XML encoding changed".into()))?;
            let doc = xml::parse(self.part, text.as_bytes(), &self.options.limits)?;
            let root = doc.root_element();
            let start = patch::opening_end(root, text);
            let end = text
                .rfind("</_lomcp_scope>")
                .ok_or_else(|| Error::Invariant("scope closing wrapper lost".into()))?;
            let fragment = &text[start..end];
            if output.bytes.len().saturating_add(fragment.len())
                > self.options.limits.max_part_bytes
            {
                return Err(crate::model::reject(
                    "OUTPUT_SIZE",
                    "block output exceeds part limit",
                ));
            }
            output.bytes.extend_from_slice(fragment.as_bytes());
            output.filled.extend(rendered.filled);
            output.unfilled.extend(rendered.unfilled);
        }
        self.ctx.record(&report, self.options)?;
        self.ctx.blocks.push(report);
        Ok(output)
    }
}
fn original_offset(offset: usize, holes: &[Hole]) -> Result<usize, Error> {
    let completed = holes.partition_point(|h| h.masked.end <= offset);
    if holes
        .get(completed)
        .is_some_and(|h| h.masked.start < offset && offset < h.masked.end)
    {
        return Err(Error::Invariant("scalar edit entered a block slot".into()));
    }
    completed.checked_sub(1).map_or(Ok(offset), |i| {
        offset
            .checked_add(holes[i].original.end)
            .and_then(|n| n.checked_sub(holes[i].masked.end))
            .ok_or_else(|| Error::Invariant("source coordinate overflow".into()))
    })
}
/// A removed paragraph block must leave a legal empty cell, and a cell whose
/// final remaining block is a table must retain a trailing paragraph.
fn repair_cells(
    doc: &roxmltree::Document<'_>,
    replacements: &mut BTreeMap<String, String>,
    part: &str,
    limits: &crate::Limits,
) -> Result<(), Error> {
    for cell in doc.descendants().filter(|n| xml::is(*n, xml::W, "tc")) {
        let mut last_slot = None;
        let mut has_block = false;
        let mut ends_table = false;
        for n in cell.children() {
            if let Some(label) = n.text().filter(|_| n.is_comment())
                && let Some(fragment) = replacements.get(label)
            {
                last_slot = Some(label.to_owned());
                let wrapped = format!(
                    "<_lomcp_scope{}>{fragment}</_lomcp_scope>",
                    patch::bindings(cell)
                );
                let fragment_doc = xml::parse(part, wrapped.as_bytes(), limits)?;
                if let Some(last) = fragment_doc
                    .root_element()
                    .children()
                    .rfind(|n| n.is_element())
                {
                    has_block = true;
                    ends_table = xml::is(last, xml::W, "tbl");
                }
            } else if n.is_element() && !xml::is(n, xml::W, "tcPr") {
                has_block = true;
                ends_table = xml::is(n, xml::W, "tbl");
                last_slot = None;
            }
        }
        if (!has_block || ends_table)
            && let Some(label) = last_slot
            && let Some(fragment) = replacements.get_mut(&label)
        {
            fragment.push_str(&format!("<lomcpw:p xmlns:lomcpw=\"{}\"/>", xml::W));
        }
    }
    Ok(())
}
