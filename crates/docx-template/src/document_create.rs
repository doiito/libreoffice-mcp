//! Typed bounded DOCX creation. No arbitrary XML, filesystem or external assets.
use crate::{Error, Limits, Package, document, inject, model::reject, sha256, xml};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NewDocument {
    pub body: Vec<Block>,
    pub header: Option<Vec<Block>>,
    pub footer: Option<Vec<Block>>,
    pub properties: Properties,
    pub page: Page,
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Properties {
    pub title: String,
    pub subject: String,
    pub creator: String,
    pub description: String,
    pub keywords: String,
}
#[derive(Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Paper {
    #[default]
    A4,
    Letter,
}
#[derive(Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Orientation {
    #[default]
    Portrait,
    Landscape,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Page {
    pub paper: Paper,
    pub orientation: Orientation,
    pub top: u32,
    pub right: u32,
    pub bottom: u32,
    pub left: u32,
}
impl Default for Page {
    fn default() -> Self {
        Self {
            paper: Paper::A4,
            orientation: Orientation::Portrait,
            top: 1440,
            right: 1440,
            bottom: 1440,
            left: 1440,
        }
    }
}
impl Page {
    fn dimensions(&self) -> Result<(u32, u32), Error> {
        let (mut width, mut height) = match self.paper {
            Paper::A4 => (11906, 16838),
            Paper::Letter => (12240, 15840),
        };
        if matches!(self.orientation, Orientation::Landscape) {
            std::mem::swap(&mut width, &mut height);
        }
        if self.left.checked_add(self.right).is_none_or(|v| v >= width)
            || self
                .top
                .checked_add(self.bottom)
                .is_none_or(|v| v >= height)
        {
            return Err(Error::Value("page margins leave no content area".into()));
        }
        Ok((width, height))
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Block {
    Paragraph(Paragraph),
    Table(Table),
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Paragraph {
    pub runs: Vec<Run>,
    pub style: ParagraphStyle,
    pub alignment: Alignment,
    pub list: Option<ListKind>,
}
#[derive(Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParagraphStyle {
    #[default]
    Normal,
    Title,
    Heading1,
    Heading2,
    Heading3,
    Heading4,
    Heading5,
    Heading6,
}
impl ParagraphStyle {
    fn id(self) -> &'static str {
        match self {
            Self::Normal => "Normal",
            Self::Title => "Title",
            Self::Heading1 => "Heading1",
            Self::Heading2 => "Heading2",
            Self::Heading3 => "Heading3",
            Self::Heading4 => "Heading4",
            Self::Heading5 => "Heading5",
            Self::Heading6 => "Heading6",
        }
    }
}
#[derive(Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Alignment {
    #[default]
    Left,
    Center,
    Right,
    Justify,
}
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListKind {
    Bullet,
    Decimal,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Run {
    pub text: String,
    #[serde(default)]
    pub format: RunFormat,
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RunFormat {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub half_points: Option<u16>,
    pub font: Option<String>,
    pub color: Option<String>,
    pub language: Option<String>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Table {
    pub column_widths: Vec<u32>,
    pub rows: Vec<Row>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Row {
    pub cells: Vec<Cell>,
    #[serde(default)]
    pub header: bool,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cell {
    #[serde(default)]
    pub blocks: Vec<Block>,
    #[serde(default = "one")]
    pub grid_span: u32,
    #[serde(default)]
    pub vertical_merge: Option<VerticalMerge>,
}
fn one() -> u32 {
    1
}
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerticalMerge {
    Restart,
    Continue,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WriteReport {
    pub schema_version: u16,
    pub input_sha256: Option<String>,
    pub output_sha256: String,
    pub size_bytes: usize,
    pub paragraphs: usize,
    pub tables: usize,
}
pub struct Created {
    pub report: WriteReport,
    pub bytes: Vec<u8>,
}

#[derive(Default)]
struct Budget {
    blocks: usize,
    runs: usize,
    cells: usize,
    text: usize,
    lists: bool,
}
impl Budget {
    fn text(&mut self, text: &str) -> Result<(), Error> {
        xml::validate_value(text)?;
        self.text = self.text.saturating_add(text.len());
        if self.text > 8 * 1024 * 1024 {
            return Err(Error::Value("document text exceeds 8MiB".into()));
        }
        Ok(())
    }
    fn blocks(&mut self, blocks: &[Block], level: usize) -> Result<(), Error> {
        for block in blocks {
            self.blocks += 1;
            if self.blocks > 10_000 {
                return Err(Error::Value("too many document blocks".into()));
            }
            match block {
                Block::Paragraph(p) => {
                    self.lists |= p.list.is_some();
                    self.runs = self.runs.saturating_add(p.runs.len());
                    if self.runs > 50_000 {
                        return Err(Error::Value("too many text runs".into()));
                    }
                    for run in &p.runs {
                        self.text(&run.text)?;
                        let f = &run.format;
                        if f.half_points.is_some_and(|n| !(2..=400).contains(&n)) {
                            return Err(Error::Value("font size outside 1..200 points".into()));
                        }
                        if let Some(font) = &f.font {
                            if font.is_empty()
                                || font.len() > 128
                                || font.chars().any(char::is_control)
                            {
                                return Err(Error::Value("invalid font name".into()));
                            }
                            self.text(font)?;
                        }
                        if f.color.as_ref().is_some_and(|c| {
                            c.len() != 6 || !c.bytes().all(|b| b.is_ascii_hexdigit())
                        }) {
                            return Err(Error::Value(
                                "color must have six hexadecimal digits".into(),
                            ));
                        }
                        if f.language.as_ref().is_some_and(|v| {
                            v.is_empty()
                                || v.len() > 32
                                || !v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                        }) {
                            return Err(Error::Value("invalid language tag".into()));
                        }
                    }
                }
                Block::Table(t) => {
                    if level >= 2
                        || t.column_widths.is_empty()
                        || t.column_widths.len() > 63
                        || t.rows.is_empty()
                        || t.rows.len() > 10_000
                        || t.column_widths.iter().any(|w| *w == 0 || *w > 31680)
                        || t.column_widths.iter().map(|v| u64::from(*v)).sum::<u64>() > 31680
                    {
                        return Err(Error::Value(
                            "table depth, grid, row count or width exceeds policy".into(),
                        ));
                    }
                    let mut active = BTreeMap::new();
                    for row in &t.rows {
                        let mut column = 0usize;
                        let mut next = BTreeMap::new();
                        self.cells = self.cells.saturating_add(row.cells.len());
                        if self.cells > 100_000 {
                            return Err(Error::Value("too many table cells".into()));
                        }
                        for cell in &row.cells {
                            if cell.grid_span == 0
                                || cell.grid_span as usize
                                    > t.column_widths.len().saturating_sub(column)
                            {
                                return Err(Error::Value("cell span exceeds table grid".into()));
                            }
                            if let Some(merge) = cell.vertical_merge {
                                if matches!(merge, VerticalMerge::Continue) && (active.get(&column)!=Some(&cell.grid_span) || cell.blocks.iter().any(|b|!matches!(b,Block::Paragraph(p) if p.runs.iter().all(|r|r.text.is_empty())))) {
                                    return Err(Error::Value("invalid vertical merge continuation".into()));
                                }
                                next.insert(column, cell.grid_span);
                            }
                            self.blocks(&cell.blocks, level + 1)?;
                            column += cell.grid_span as usize;
                        }
                        if column != t.column_widths.len() {
                            return Err(Error::Value(
                                "row cells do not cover the complete table grid".into(),
                            ));
                        }
                        active = next;
                    }
                }
            }
        }
        Ok(())
    }
}
pub fn validate(document: &NewDocument) -> Result<(), Error> {
    document.page.dimensions()?;
    let mut budget = Budget::default();
    for value in [
        &document.properties.title,
        &document.properties.subject,
        &document.properties.creator,
        &document.properties.description,
        &document.properties.keywords,
    ] {
        if value.len() > 4096 {
            return Err(Error::Value("core property exceeds 4096 UTF8 bytes".into()));
        }
        budget.text(value)?;
    }
    budget.blocks(&document.body, 0)?;
    if let Some(header) = &document.header {
        budget.blocks(header, 0)?;
    }
    if let Some(footer) = &document.footer {
        budget.blocks(footer, 0)?;
    }
    Ok(())
}
pub(crate) fn validate_fragment(blocks: &[Block], depth: usize) -> Result<(), Error> {
    Budget::default().blocks(blocks, depth)
}
pub(crate) fn validate_fragments<'a>(
    groups: impl Iterator<Item = &'a [Block]>,
) -> Result<(), Error> {
    let mut budget = Budget::default();
    for blocks in groups {
        budget.blocks(blocks, 0)?;
    }
    Ok(())
}
pub(crate) fn blocks_xml(blocks: &[Block], cell: bool) -> String {
    let mut xml = String::new();
    for block in blocks {
        match block {
            Block::Paragraph(p) => {
                xml.push_str(&format!(
                    "<w:p><w:pPr><w:pStyle w:val=\"{}\"/>",
                    p.style.id()
                ));
                if let Some(kind) = p.list {
                    xml.push_str(&format!(
                        "<w:numPr><w:ilvl w:val=\"0\"/><w:numId w:val=\"{}\"/></w:numPr>",
                        if matches!(kind, ListKind::Bullet) {
                            1
                        } else {
                            2
                        }
                    ));
                }
                xml.push_str(&format!(
                    "<w:jc w:val=\"{}\"/></w:pPr>",
                    match p.alignment {
                        Alignment::Left => "left",
                        Alignment::Center => "center",
                        Alignment::Right => "right",
                        Alignment::Justify => "both",
                    }
                ));
                for run in &p.runs {
                    xml.push_str("<w:r><w:rPr>");
                    let f = &run.format;
                    if let Some(font) = &f.font {
                        xml.push_str(&format!(
                            "<w:rFonts w:ascii=\"{0}\" w:hAnsi=\"{0}\" w:eastAsia=\"{0}\"/>",
                            xml::escape(font)
                        ));
                    }
                    if f.bold {
                        xml.push_str("<w:b/><w:bCs/>");
                    }
                    if f.italic {
                        xml.push_str("<w:i/><w:iCs/>");
                    }
                    if f.strike {
                        xml.push_str("<w:strike/>");
                    }
                    if let Some(color) = &f.color {
                        xml.push_str(&format!(
                            "<w:color w:val=\"{}\"/>",
                            color.to_ascii_uppercase()
                        ));
                    }
                    if let Some(size) = f.half_points {
                        xml.push_str(&format!(
                            "<w:sz w:val=\"{size}\"/><w:szCs w:val=\"{size}\"/>"
                        ));
                    }
                    if f.underline {
                        xml.push_str("<w:u w:val=\"single\"/>");
                    }
                    if let Some(language) = &f.language {
                        xml.push_str(&format!("<w:lang w:val=\"{}\"/>", xml::escape(language)));
                    }
                    xml.push_str("</w:rPr>");
                    xml.push_str(&inject::new_text(&run.text));
                    xml.push_str("</w:r>");
                }
                xml.push_str("</w:p>");
            }
            Block::Table(t) => {
                let total: u32 = t.column_widths.iter().sum();
                xml.push_str(&format!("<w:tbl><w:tblPr><w:tblW w:w=\"{total}\" w:type=\"dxa\"/><w:tblLayout w:type=\"fixed\"/></w:tblPr><w:tblGrid>"));
                for width in &t.column_widths {
                    xml.push_str(&format!("<w:gridCol w:w=\"{width}\"/>"));
                }
                xml.push_str("</w:tblGrid>");
                for row in &t.rows {
                    xml.push_str("<w:tr>");
                    if row.header {
                        xml.push_str("<w:trPr><w:tblHeader/></w:trPr>");
                    }
                    let mut column = 0usize;
                    for cell in &row.cells {
                        let width: u32 = t.column_widths[column..column + cell.grid_span as usize]
                            .iter()
                            .sum();
                        xml.push_str(&format!(
                            "<w:tc><w:tcPr><w:tcW w:w=\"{width}\" w:type=\"dxa\"/>"
                        ));
                        if cell.grid_span > 1 {
                            xml.push_str(&format!("<w:gridSpan w:val=\"{}\"/>", cell.grid_span));
                        }
                        if let Some(merge) = cell.vertical_merge {
                            xml.push_str(&format!(
                                "<w:vMerge w:val=\"{}\"/>",
                                if matches!(merge, VerticalMerge::Restart) {
                                    "restart"
                                } else {
                                    "continue"
                                }
                            ));
                        }
                        xml.push_str("</w:tcPr>");
                        xml.push_str(&blocks_xml(&cell.blocks, true));
                        xml.push_str("</w:tc>");
                        column += cell.grid_span as usize;
                    }
                    xml.push_str("</w:tr>");
                }
                xml.push_str("</w:tbl>");
            }
        }
    }
    if blocks.is_empty() || cell && matches!(blocks.last(), Some(Block::Table(_))) {
        xml.push_str("<w:p/>");
    }
    xml
}
const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
fn styles() -> String {
    let mut out = format!(
        "<w:styles xmlns:w=\"{}\"><w:docDefaults><w:rPrDefault><w:rPr><w:sz w:val=\"22\"/><w:szCs w:val=\"22\"/></w:rPr></w:rPrDefault></w:docDefaults><w:style w:type=\"paragraph\" w:default=\"1\" w:styleId=\"Normal\"><w:name w:val=\"Normal\"/><w:qFormat/></w:style><w:style w:type=\"paragraph\" w:styleId=\"Title\"><w:name w:val=\"Title\"/><w:basedOn w:val=\"Normal\"/><w:next w:val=\"Normal\"/><w:qFormat/><w:rPr><w:sz w:val=\"52\"/></w:rPr></w:style>",
        xml::W
    );
    for level in 1..=6 {
        out.push_str(&format!("<w:style w:type=\"paragraph\" w:styleId=\"Heading{level}\"><w:name w:val=\"heading {level}\"/><w:basedOn w:val=\"Normal\"/><w:next w:val=\"Normal\"/><w:qFormat/><w:pPr><w:keepNext/><w:outlineLvl w:val=\"{}\"/></w:pPr><w:rPr><w:b/><w:sz w:val=\"{}\"/></w:rPr></w:style>",level-1,34-level*2));
    }
    out.push_str("</w:styles>");
    out
}
fn numbering() -> String {
    let mut out = format!("<w:numbering xmlns:w=\"{}\">", xml::W);
    for (id, format, text) in [(0, "bullet", "•"), (1, "decimal", "%1.")] {
        out.push_str(&format!("<w:abstractNum w:abstractNumId=\"{id}\"><w:multiLevelType w:val=\"singleLevel\"/><w:lvl w:ilvl=\"0\"><w:start w:val=\"1\"/><w:numFmt w:val=\"{format}\"/><w:lvlText w:val=\"{text}\"/><w:lvlJc w:val=\"left\"/><w:pPr><w:tabs><w:tab w:val=\"num\" w:pos=\"720\"/></w:tabs><w:ind w:left=\"720\" w:hanging=\"360\"/></w:pPr></w:lvl></w:abstractNum>"));
    }
    out.push_str("<w:num w:numId=\"1\"><w:abstractNumId w:val=\"0\"/></w:num><w:num w:numId=\"2\"><w:abstractNumId w:val=\"1\"/></w:num></w:numbering>");
    out
}
pub fn create(spec: &NewDocument, limits: &Limits) -> Result<Created, Error> {
    validate(spec)?;
    let mut parts = BTreeMap::<String, Vec<u8>>::new();
    let mut types = format!(
        "<Types xmlns=\"{}\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/>",
        xml::CT
    );
    for (part, content_type) in [
        (
            "word/document.xml",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml",
        ),
        (
            "word/styles.xml",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml",
        ),
        (
            "word/numbering.xml",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml",
        ),
        (
            "docProps/core.xml",
            "application/vnd.openxmlformats-package.core-properties+xml",
        ),
    ] {
        types.push_str(&format!(
            "<Override PartName=\"/{part}\" ContentType=\"{content_type}\"/>"
        ));
    }
    let mut rels = format!(
        "<Relationships xmlns=\"{}\"><Relationship Id=\"rIdStyles\" Type=\"{R}/styles\" Target=\"styles.xml\"/><Relationship Id=\"rIdNumbering\" Type=\"{R}/numbering\" Target=\"numbering.xml\"/>",
        xml::REL
    );
    let mut sect = String::from("<w:sectPr>");
    for (name, blocks, root, content) in [
        ("header", &spec.header, "hdr", "header"),
        ("footer", &spec.footer, "ftr", "footer"),
    ] {
        if let Some(blocks) = blocks {
            types.push_str(&format!("<Override PartName=\"/word/{name}1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.{content}+xml\"/>"));
            rels.push_str(&format!(
                "<Relationship Id=\"rId{name}\" Type=\"{R}/{name}\" Target=\"{name}1.xml\"/>"
            ));
            sect.push_str(&format!(
                "<w:{name}Reference w:type=\"default\" r:id=\"rId{name}\"/>"
            ));
            parts.insert(
                format!("word/{name}1.xml"),
                format!(
                    "<w:{root} xmlns:w=\"{}\">{}</w:{root}>",
                    xml::W,
                    blocks_xml(blocks, false)
                )
                .into_bytes(),
            );
        }
    }
    let (width, height) = spec.page.dimensions()?;
    sect.push_str(&format!("<w:pgSz w:w=\"{width}\" w:h=\"{height}\" w:orient=\"{}\"/><w:pgMar w:top=\"{}\" w:right=\"{}\" w:bottom=\"{}\" w:left=\"{}\" w:header=\"720\" w:footer=\"720\" w:gutter=\"0\"/></w:sectPr>",if matches!(spec.page.orientation,Orientation::Landscape){"landscape"}else{"portrait"},spec.page.top,spec.page.right,spec.page.bottom,spec.page.left));
    parts.insert(
        "word/document.xml".into(),
        format!(
            "<w:document xmlns:w=\"{}\" xmlns:r=\"{R}\"><w:body>{}{sect}</w:body></w:document>",
            xml::W,
            blocks_xml(&spec.body, false)
        )
        .into_bytes(),
    );
    types.push_str("</Types>");
    rels.push_str("</Relationships>");
    parts.insert("[Content_Types].xml".into(), types.into_bytes());
    parts.insert("word/_rels/document.xml.rels".into(), rels.into_bytes());
    parts.insert("_rels/.rels".into(),format!("<Relationships xmlns=\"{}\"><Relationship Id=\"rIdDocument\" Type=\"{R}/officeDocument\" Target=\"word/document.xml\"/><Relationship Id=\"rIdCore\" Type=\"http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties\" Target=\"docProps/core.xml\"/></Relationships>",xml::REL).into_bytes());
    parts.insert("word/styles.xml".into(), styles().into_bytes());
    parts.insert("word/numbering.xml".into(), numbering().into_bytes());
    let p = &spec.properties;
    parts.insert("docProps/core.xml".into(),format!("<cp:coreProperties xmlns:cp=\"http://schemas.openxmlformats.org/package/2006/metadata/core-properties\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\"><dc:title>{}</dc:title><dc:subject>{}</dc:subject><dc:creator>{}</dc:creator><dc:description>{}</dc:description><cp:keywords>{}</cp:keywords></cp:coreProperties>",xml::escape(&p.title),xml::escape(&p.subject),xml::escape(&p.creator),xml::escape(&p.description),xml::escape(&p.keywords)).into_bytes());
    let package = Package {
        parts,
        warnings: Vec::new(),
        input_sha256: String::new(),
    };
    let bytes = package.write()?;
    if bytes.len() > limits.max_zip_bytes {
        return Err(reject(
            "OUTPUT_SIZE",
            "created DOCX exceeds reopenable upload limit",
        ));
    }
    let verified = Package::read(&bytes, limits)?;
    if verified.parts != package.parts {
        return Err(Error::Invariant("created DOCX round trip differs".into()));
    }
    let info = document::info(&bytes, limits)?;
    Ok(Created {
        report: WriteReport {
            schema_version: 1,
            input_sha256: None,
            output_sha256: sha256(&bytes),
            size_bytes: bytes.len(),
            paragraphs: info.paragraphs,
            tables: info.tables,
        },
        bytes,
    })
}
/// Save an exact immutable DOCX snapshot: validate it without rewriting parts or ZIP bytes.
pub fn snapshot(input: &[u8], expected_sha256: &str, limits: &Limits) -> Result<Created, Error> {
    if sha256(input) != expected_sha256 {
        return Err(reject(
            "DOCUMENT_CONFLICT",
            "snapshot SHA256 precondition failed",
        ));
    }
    let info = document::info(input, limits)?;
    Ok(Created {
        report: WriteReport {
            schema_version: 1,
            input_sha256: Some(expected_sha256.into()),
            output_sha256: expected_sha256.into(),
            size_bytes: input.len(),
            paragraphs: info.paragraphs,
            tables: info.tables,
        },
        bytes: input.to_vec(),
    })
}
