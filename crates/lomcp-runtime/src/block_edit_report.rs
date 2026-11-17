//! Bind the worker's block-edit audit to the original admitted intent.
use crate::Error;
use docx_template::{
    document_blocks::{BlockEdit, BlockEditReport, Target},
    sha256,
};
pub(crate) fn validate(report: &BlockEditReport, edits: &[BlockEdit]) -> Result<(), Error> {
    let expected_schema = if edits
        .iter()
        .any(|edit| matches!(&edit.target, Target::Bookmark { .. }))
    {
        2
    } else {
        1
    };
    if report.schema_version != expected_schema || report.edits.len() != edits.len() {
        return Err(Error::Protocol);
    }
    for (index, (applied, request)) in report.edits.iter().zip(edits).enumerate() {
        if applied.index != index
            || applied.target != request.target
            || applied.position != request.position
            || applied.expected_text_sha256 != sha256(request.expected_text.as_bytes())
            || applied.blocks_sha256
                != sha256(&serde_json::to_vec(&request.blocks).map_err(|_| Error::Protocol)?)
            || applied.inserted_blocks != request.blocks.len()
            || lomcp_workspace::Digest::parse(&applied.source_block_sha256).is_err()
        {
            return Err(Error::Protocol);
        }
    }
    for (part, digest) in &report.changed_parts {
        if !edits.iter().any(|e| e.target.part() == part)
            || lomcp_workspace::Digest::parse(&digest.before).is_err()
            || lomcp_workspace::Digest::parse(&digest.after).is_err()
            || digest.before == digest.after
        {
            return Err(Error::Protocol);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn block_audit_rejects_intent_substitution_before_publication() {
        let spec =
            serde_json::from_value(json!({"body":[{"kind":"paragraph","runs":[{"text":"A"}]}]}))
                .unwrap();
        let input = docx_template::document_create::create(&spec, &Default::default())
            .unwrap()
            .bytes;
        let edits:Vec<BlockEdit>=serde_json::from_value(json!([{"target":{"kind":"paragraph","part":"word/document.xml","paragraph":0},"expected_text":"A","position":"after","blocks":[{"kind":"paragraph","runs":[{"text":"B"}]}]}])).unwrap();
        let report = docx_template::document_blocks::edit(
            &input,
            &sha256(&input),
            &edits,
            &Default::default(),
        )
        .unwrap()
        .report;
        validate(&report, &edits).unwrap();
        for (pointer, value) in [
            ("/schema_version", json!(2)),
            ("/edits/0/index", json!(1)),
            ("/edits/0/target/paragraph", json!(1)),
            ("/edits/0/position", json!("before")),
            ("/edits/0/expected_text_sha256", json!("0".repeat(64))),
            ("/edits/0/blocks_sha256", json!("0".repeat(64))),
            ("/edits/0/source_block_sha256", json!("invalid")),
            ("/edits/0/inserted_blocks", json!(0)),
            (
                "/changed_parts",
                json!({"word/styles.xml":{"before":"1".repeat(64),"after":"2".repeat(64)}}),
            ),
        ] {
            let mut mutated = serde_json::to_value(&report).unwrap();
            *mutated.pointer_mut(pointer).unwrap() = value;
            assert!(
                validate(&serde_json::from_value(mutated).unwrap(), &edits).is_err(),
                "{pointer}"
            );
        }
    }
}
