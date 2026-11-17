//! Bounded OOXML template filling. No filesystem, LibreOffice or network calls.
pub mod blocks;
pub mod bookmarks;
pub mod document;
pub mod document_blocks;
pub mod document_create;
pub mod document_edit;
mod document_edit_output;
mod document_fragment;
pub mod images;
mod inject;
mod model;
pub mod package;
mod patch;
mod render;
mod run_format;
mod scan;
mod scope;
mod sdt;
pub mod tags;
mod values;
mod xml;

pub use model::*;
pub use package::{Limits, Package, PartClass, classify_part, sha256};
pub use values::{DecimalInput, TemplateValue, ValueKind, ValuesRequest, parse_values_json};

use std::collections::{BTreeMap, BTreeSet};

/// Validate a package and locate all supported text tags and structural defects.
pub fn analyze_template(input: &[u8], options: &FillOptions) -> Result<Analysis, Error> {
    let package = Package::read(input, &options.limits)?;
    scan::analyze(&package, options)
}

/// Fill text values. Build and verify the entire output before returning any bytes.
pub fn fill_template(
    input: &[u8],
    values: &BTreeMap<String, String>,
    options: &FillOptions,
) -> Result<FillOutput, Error> {
    let total = values
        .values()
        .try_fold(0usize, |total, value| total.checked_add(value.len()))
        .unwrap_or(usize::MAX);
    if total > options.limits.max_total_bytes
        || values
            .values()
            .any(|v| v.len() > options.limits.max_part_bytes)
    {
        return Err(Error::Value("value map exceeds input size budget".into()));
    }
    let values = values
        .iter()
        .map(|(k, v)| (k.clone(), TemplateValue::Text(v.clone())))
        .collect();
    fill_template_values(input, &values, options)
}

/// Fill a versioned rich-value map; the string API calls this same implementation.
pub fn fill_template_values(
    input: &[u8],
    values: &BTreeMap<String, TemplateValue>,
    options: &FillOptions,
) -> Result<FillOutput, Error> {
    fill_template_value_sources(input, values, &BTreeMap::new(), options)
}

/// Fill with a trusted LLM text frame. This function records provenance only;
/// callers still need an independent durable authorization before publishing.
/// User values and operator defaults override the LLM frame.
#[doc(hidden)]
pub fn fill_template_values_with_llm(
    input: &[u8],
    values: &BTreeMap<String, TemplateValue>,
    llm: &BTreeMap<String, TemplateValue>,
    options: &FillOptions,
) -> Result<FillOutput, Error> {
    if llm
        .values()
        .any(|value| !matches!(value, TemplateValue::Text(_)))
    {
        return Err(Error::Value("LLM values must be plain text".into()));
    }
    fill_template_value_sources(input, values, llm, options)
}

fn fill_template_value_sources(
    input: &[u8],
    values: &BTreeMap<String, TemplateValue>,
    llm: &BTreeMap<String, TemplateValue>,
    options: &FillOptions,
) -> Result<FillOutput, Error> {
    let started = std::time::Instant::now();
    let package = Package::read(input, &options.limits)?;
    let analysis = scan::analyze(&package, options)?;
    if !analysis.defects.is_empty() {
        return Err(Error::Defects(analysis.defects));
    }
    // Validate all supplied values even if their tag is absent.
    values::validate_all(
        values
            .values()
            .chain(options.default_values.values())
            .chain(llm.values()),
        &options.limits,
    )?;
    let mut modified = package.clone();
    let mut filled = Vec::new();
    let mut unfilled = Vec::new();
    let mut changes = Vec::new();
    let mut total_output: usize = package.parts.values().map(Vec::len).sum();
    let locale = document_locale(&package, options);
    let has_images = values
        .values()
        .chain(options.default_values.values())
        .chain(llm.values())
        .any(values::has_images);
    let mut block_context = if analysis.schema_version >= 3 || has_images {
        Some(blocks::Context::new(&package, options)?)
    } else {
        None
    };
    for (name, bytes) in &package.parts {
        if classify_part(name) != PartClass::Core {
            continue;
        }
        let result = if let Some(context) = &mut block_context {
            context.fill(name, bytes, values, llm, options, &locale)?
        } else {
            inject::fill_part(name, bytes, values, llm, options, &locale)?
        };
        total_output = total_output - bytes.len() + result.bytes.len();
        if total_output > options.limits.max_total_bytes {
            return Err(model::reject(
                "OUTPUT_SIZE",
                "filled package exceeds expanded size limit",
            ));
        }
        if result.bytes != *bytes {
            modified.parts.insert(name.clone(), result.bytes);
        }
        filled.extend(result.filled);
        unfilled.extend(result.unfilled);
        changes.extend(result.changes);
    }
    let mut block_reports = Vec::new();
    let image_package_changes = if let Some(context) = block_context {
        block_reports = context.blocks;
        context.images.finish(&package, &mut modified, options)?
    } else {
        Vec::new()
    };
    let changed_image_parts: BTreeSet<_> = image_package_changes
        .iter()
        .map(|p| p.part.as_str())
        .collect();
    // Compare bytes, not just the engine's declared masks or digests.
    let mut readonly_parts_digest = BTreeMap::new();
    for (name, original) in &package.parts {
        if classify_part(name) != PartClass::Core {
            if changed_image_parts.contains(name.as_str()) {
                continue;
            }
            if modified.parts.get(name) != Some(original) {
                return Err(Error::Invariant(format!("readonly part changed: {name}")));
            }
            readonly_parts_digest.insert(name.clone(), sha256(original));
        }
    }
    if modified.parts.keys().any(|name| {
        !package.parts.contains_key(name) && !changed_image_parts.contains(name.as_str())
    }) {
        return Err(Error::Invariant(
            "unregistered image package addition".into(),
        ));
    }
    let output_bytes = modified.write()?;
    // Reopen the actual ZIP output; compression metadata must not invalidate its limits.
    let mut output_limits = options.limits.clone();
    // Upload size is an input policy. Stored output may be larger than its compressed input.
    output_limits.max_zip_bytes = output_limits
        .max_total_bytes
        .saturating_add(output_limits.max_parts.saturating_mul(4096));
    let verified = Package::read(&output_bytes, &output_limits)?;
    if verified.parts != modified.parts {
        return Err(Error::Invariant("output ZIP round trip differs".into()));
    }
    images::validate_output(&verified, &filled, options)?;
    let mut provenance_summary = BTreeMap::new();
    for tag in &filled {
        *provenance_summary.entry(tag.provenance).or_insert(0) += 1;
    }
    let changed_parts: BTreeSet<_> = changes.iter().map(|p| p.part.clone()).collect();
    let parts_digest = changed_parts
        .into_iter()
        .map(|name| {
            let before = sha256(&package.parts[&name]);
            let after = sha256(&verified.parts[&name]);
            (name, PartDigest { before, after })
        })
        .collect();
    Ok(FillOutput {
        bytes: if options.dry_run {
            None
        } else {
            Some(output_bytes)
        },
        report: FillReport {
            schema_version: if filled.iter().any(|t| t.image.is_some()) {
                4
            } else {
                analysis.schema_version
            },
            template_sha256: sha256(input),
            dry_run: options.dry_run,
            filled,
            unfilled,
            defects: Vec::new(),
            warnings: analysis.warnings,
            readonly_parts_digest,
            parts_digest,
            conditional_parts_changed: image_package_changes
                .iter()
                .filter(|p| p.kind != images::ImagePartKind::Media)
                .map(|p| p.part.clone())
                .collect(),
            changes,
            provenance_summary,
            prompt_version: None,
            job_id: None,
            elapsed_ms: started.elapsed().as_millis(),
            blocks: block_reports,
            image_package_changes,
        },
    })
}

fn document_locale(package: &Package, options: &FillOptions) -> String {
    if let Some(locale) = &options.locale {
        return locale.clone();
    }
    if let Some(styles) = package.part("word/styles.xml")
        && let Ok(doc) = xml::parse("word/styles.xml", styles, &options.limits)
        && let Some(lang) = doc.descendants().find(|n| {
            xml::is(*n, xml::W, "lang") && n.ancestors().any(|a| xml::is(a, xml::W, "docDefaults"))
        })
        && let Some(value) = lang
            .attribute((xml::W, "val"))
            .or_else(|| lang.attribute((xml::W, "eastAsia")))
    {
        return value.into();
    }
    "en-US".into()
}
