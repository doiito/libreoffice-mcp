//! Bind the child worker's private edit audit to its admitted request.
use crate::Error;
use docx_template::document_edit::{EditReport, TextEdit, TextTarget};
use lomcp_workspace::Digest;

pub(crate) fn validate(report: &EditReport, edits: &[TextEdit]) -> Result<(), Error> {
    if !matches!(report.schema_version, 1 | 2) || report.edits.len() != edits.len() {
        return Err(Error::Protocol);
    }
    let mut extended = false;
    for (index, (applied, request)) in report.edits.iter().zip(edits).enumerate() {
        let rendered = request
            .replacement
            .replace("\r\n", "\n")
            .replace('\r', "\n");
        let format = request
            .format
            .as_ref()
            .map(|f| serde_json::to_vec(f).map(|v| Digest::of(&v).to_string()))
            .transpose()
            .map_err(|_| Error::Protocol)?;
        if applied.index != index
            || applied.part != request.target.part()
            || applied.expected_text_sha256 != Digest::of(request.expected_text.as_bytes()).as_str()
            || applied.replacement_sha256 != Digest::of(request.replacement.as_bytes()).as_str()
            || applied.format_sha256 != format
            || applied
                .rendered_sha256
                .as_deref()
                .is_some_and(|s| s != Digest::of(rendered.as_bytes()).as_str())
            || (report.schema_version == 1
                && (applied.rendered_sha256.is_some() || applied.format_sha256.is_some()))
            || ((request.format.is_some() || request.replacement.contains(['\n', '\r', '\t']))
                && (report.schema_version != 2 || applied.rendered_sha256.is_none()))
        {
            return Err(Error::Protocol);
        }
        extended |= applied.rendered_sha256.is_some();
        match &request.target {
            TextTarget::Range {
                paragraph,
                start_byte,
                end_byte,
                ..
            } if applied.paragraph != *paragraph
                || applied.start_byte != *start_byte
                || applied.end_byte != *end_byte
                || applied.bookmark.is_some() =>
            {
                return Err(Error::Protocol);
            }
            TextTarget::Bookmark { name, .. } if applied.bookmark.as_ref() != Some(name) => {
                return Err(Error::Protocol);
            }
            _ => (),
        }
    }
    if report.schema_version == 2 && !extended {
        return Err(Error::Protocol);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn worker_report_versions_and_every_edit_are_bound_to_the_admitted_intent() {
        let spec =
            serde_json::from_value(json!({"body":[{"kind":"paragraph","runs":[{"text":"abc"}]}]}))
                .unwrap();
        let input = docx_template::document_create::create(&spec, &Default::default())
            .unwrap()
            .bytes;
        for (replacement, format, version) in
            [("b", None, 1), ("b\r\n\tc", Some(json!({"bold":false})), 2)]
        {
            let mut raw = json!({"target":{"kind":"range","part":"word/document.xml","paragraph":0,"start_byte":1,"end_byte":2},"expected_text":"b","replacement":replacement});
            if let Some(format) = format {
                raw["format"] = format;
            }
            let request: TextEdit = serde_json::from_value(raw).unwrap();
            let output = docx_template::document_edit::edit(
                &input,
                &Digest::of(&input).to_string(),
                std::slice::from_ref(&request),
                &Default::default(),
            )
            .unwrap();
            assert_eq!(output.report.schema_version, version);
            validate(&output.report, std::slice::from_ref(&request)).unwrap();
            let report = serde_json::to_value(output.report).unwrap();
            for (path, value) in [
                ("index", json!(1)),
                ("part", json!("word/header1.xml")),
                ("paragraph", json!(1)),
                ("start_byte", json!(0)),
                ("end_byte", json!(3)),
                ("bookmark", json!("fake")),
                ("expected_text_sha256", json!("0".repeat(64))),
                ("replacement_sha256", json!("0".repeat(64))),
                ("format_sha256", json!("0".repeat(64))),
                ("rendered_sha256", json!("0".repeat(64))),
            ] {
                let mut bad = report.clone();
                bad["edits"][0][path] = value;
                let bad: EditReport = serde_json::from_value(bad).unwrap();
                assert!(
                    validate(&bad, std::slice::from_ref(&request)).is_err(),
                    "{path}"
                );
            }
            for invalid_version in [0, 3] {
                let mut bad = report.clone();
                bad["schema_version"] = json!(invalid_version);
                let bad = serde_json::from_value(bad).unwrap();
                assert!(validate(&bad, std::slice::from_ref(&request)).is_err());
            }
        }
    }
}
