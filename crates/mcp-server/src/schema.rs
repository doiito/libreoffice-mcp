use rmcp::model::{Tool, ToolAnnotations};
use serde_json::{Value, json};

fn object(properties: Value, required: &[&str]) -> Value {
    json!({"type":"object","properties":properties,"required":required,"additionalProperties":false})
}
fn tagged(op: &str, mut properties: Value, required: &[&str]) -> Value {
    properties["op"] = json!({"const":op});
    let mut keys = vec!["op"];
    keys.extend_from_slice(required);
    object(properties, &keys)
}
fn str_schema() -> Value {
    json!({"type":"string","minLength":1,"maxLength":240})
}
fn nullable(schema: Value) -> Value {
    json!({"anyOf":[schema,{"type":"null"}]})
}
fn options() -> Value {
    object(
        json!({"dry_run":{"type":"boolean"},"locale":{"type":"string","maxLength":64},
        "open_delimiter":{"type":"string","minLength":1,"maxLength":64},
        "close_delimiter":{"type":"string","minLength":1,"maxLength":64},
        "default_values":{"type":"object","additionalProperties":rich_value()}}),
        &[],
    )
}
fn rich_value() -> Value {
    rich_value_at(0)
}
fn rich_value_at(depth: usize) -> Value {
    let mut branches = vec![json!({"type":"string"})];
    for (kind, value) in [
        ("text", json!({"type":"string"})),
        (
            "text_lines",
            json!({"type":"array","items":{"type":"string"},"maxItems":10000}),
        ),
        (
            "list",
            json!({"type":"array","items":{"type":"string"},"minItems":1,"maxItems":10000}),
        ),
        ("bool", json!({"type":"boolean"})),
        ("choice", json!({"type":"string"})),
        ("date", json!({"type":"string"})),
        (
            "number",
            json!({"anyOf":[{"type":"string"},{"type":"number"}]}),
        ),
    ] {
        let mut properties = json!({"type":{"const":kind},"value":value});
        if matches!(kind, "date" | "number") {
            properties["format"] = json!({"type":"string"});
            properties["locale"] = json!({"type":"string"});
        }
        branches.push(object(properties, &["type", "value"]));
    }
    if depth < 2 {
        branches.push(object(json!({"type":{"const":"rows"},"value":{"type":"array","maxItems":10000,"items":{"type":"object","maxProperties":100000,"additionalProperties":rich_value_at(depth+1)}}}), &["type","value"]));
    }
    branches.push(object(json!({"type":{"const":"image"},"value":{
        "type":"object","additionalProperties":false,"required":["data_base64","license_note"],
        "dependentRequired":{"width_emu":["height_emu"],"height_emu":["width_emu"]},
        "properties":{"data_base64":{"type":"string","minLength":4,"maxLength":5592408},"license_note":{"type":"string","minLength":1,"maxLength":2048},
            "width_emu":{"type":"integer","minimum":1,"maximum":100000000},"height_emu":{"type":"integer","minimum":1,"maximum":100000000},"fit":{"enum":["contain","cover"]}}
    }}), &["type","value"]));
    json!({"oneOf":branches})
}
fn blocks_schema(depth: u8) -> Value {
    let format = object(
        json!({"bold":{"type":"boolean"},"italic":{"type":"boolean"},"underline":{"type":"boolean"},"strike":{"type":"boolean"},
        "half_points":nullable(json!({"type":"integer","minimum":2,"maximum":400})),"font":nullable(json!({"type":"string","minLength":1,"maxLength":128})),
        "color":nullable(json!({"type":"string","pattern":"^[0-9a-fA-F]{6}$"})),"language":nullable(json!({"type":"string","pattern":"^[a-zA-Z0-9-]{1,32}$"}))}),
        &[],
    );
    let paragraph = object(
        json!({"kind":{"const":"paragraph"},"runs":{"type":"array","maxItems":50000,"items":object(json!({"text":{"type":"string"},"format":format}),&["text"])},
        "style":{"enum":["normal","title","heading1","heading2","heading3","heading4","heading5","heading6"]},"alignment":{"enum":["left","center","right","justify"]},"list":{"enum":["bullet","decimal",null]}}),
        &["kind"],
    );
    let mut branches = vec![paragraph];
    if depth < 2 {
        let cells = object(
            json!({"blocks":blocks_schema(depth+1),"grid_span":{"type":"integer","minimum":1,"maximum":63},"vertical_merge":{"enum":["restart","continue",null]}}),
            &[],
        );
        branches.push(object(json!({"kind":{"const":"table"},"column_widths":{"type":"array","minItems":1,"maxItems":63,"items":{"type":"integer","minimum":1,"maximum":31680}},
            "rows":{"type":"array","minItems":1,"maxItems":10000,"items":object(json!({"cells":{"type":"array","minItems":1,"maxItems":63,"items":cells},"header":{"type":"boolean"}}),&["cells"])}}),&["kind","column_widths","rows"]));
    }
    json!({"type":"array","maxItems":10000,"items":{"oneOf":branches}})
}
fn new_document_schema() -> Value {
    let mut properties = json!({});
    for name in ["title", "subject", "creator", "description", "keywords"] {
        properties[name] = json!({"type":"string","maxLength":4096});
    }
    let mut page =
        json!({"paper":{"enum":["a4","letter"]},"orientation":{"enum":["portrait","landscape"]}});
    for name in ["top", "right", "bottom", "left"] {
        page[name] = json!({"type":"integer","minimum":0,"maximum":31680});
    }
    object(
        json!({"body":blocks_schema(0),"header":{"anyOf":[blocks_schema(0),{"type":"null"}]},"footer":{"anyOf":[blocks_schema(0),{"type":"null"}]},"properties":object(properties,&[]),"page":object(page,&[])}),
        &[],
    )
}
pub(crate) fn tools() -> Vec<Tool> {
    let page = json!({"type":"integer","minimum":1,"maximum":100});
    let mut result = Vec::new();
    let template = json!({"oneOf":[
        tagged("list", json!({"cursor":str_schema(),"limit":page}), &[]),
        tagged("analyze", json!({"template":str_schema(),"options":options(),"mode":{"enum":["sync","auto","async"]},"idempotency_key":{"type":"string","minLength":1,"maxLength":128}}), &["template"]),
        tagged("validate", json!({"template":str_schema(),"options":options(),"mode":{"enum":["sync","auto","async"]},"idempotency_key":{"type":"string","minLength":1,"maxLength":128}}), &["template"])
    ]});
    result.push(tool("lo_template", "list: tenant template aliases; analyze/validate: native DOCX, durable job and version-bound analysis. Registered aliases are immutable until explicitly imported by the operator. No external I/O.", template, false));
    let fill = tagged(
        "fill",
        json!({"template":str_schema(),"values":{"type":"object","additionalProperties":rich_value()},"options":options(),
        "mode":{"enum":["sync","auto","async"]},"idempotency_key":{"type":"string","minLength":1,"maxLength":128}}),
        &["template", "values"],
    );
    let preview = tagged(
        "preview",
        json!({
            "template":str_schema(),
            "opt_in":{"const":true},
            "tags":{"type":"array","minItems":1,"maxItems":500,"uniqueItems":true,"items":{"type":"string","minLength":1,"maxLength":256,"not":{"const":"*"}}},
            "hints":{"type":"string","maxLength":65536},
            "priorities":{"type":"object","maxProperties":500,"propertyNames":{"type":"string","minLength":1,"maxLength":256},"additionalProperties":{"enum":["low","normal","high"]}},
            "options":options(),"mode":{"enum":["sync","auto","async"]},"idempotency_key":{"type":"string","minLength":1,"maxLength":128}
        }),
        &["template", "opt_in", "tags"],
    );
    let generate = tagged(
        "generate",
        json!({
            "template":str_schema(),
            "preview_job_id":{"type":"string","pattern":"^job_[0-7][0-9A-HJKMNP-TV-Z]{25}$"},
            "decision_mode":{"enum":["automatic","confirmed"]},
            "values":{"type":"object","minProperties":1,"maxProperties":500,"propertyNames":{"type":"string","minLength":1,"maxLength":256},"additionalProperties":{"type":"string","minLength":1,"maxLength":32768}},
            "options":options(),"mode":{"enum":["sync","auto","async"]},"idempotency_key":{"type":"string","minLength":1,"maxLength":128}
        }),
        &["template", "preview_job_id", "decision_mode", "values"],
    );
    result.push(tool("lo_fill", "fill: native fidelity-preserving DOCX with explicit rich values. preview: durable operator-configured LLM suggestions only after explicit opt_in=true and an exact tag whitelist; hints and model traffic are privately audited. generate: adopt values from a successful preview using automatic policy or explicit confirmation, then create a new artifact without changing the template. LLM operations return UNAVAILABLE_CAPABILITY when disabled. async returns durable job_id.", json!({"oneOf":[fill,generate,preview]}), false));
    result.push(tool("lo_convert", "Unavailable until the Firecracker/KVM/Linux document channel and cleanup acknowledgement pass acceptance; no host fallback.", object(json!({"input":str_schema(),"format":{"enum":["pdf","docx","xlsx","pptx"]},"mode":{"enum":["sync","auto","async"]},"idempotency_key":{"type":"string","maxLength":128}}), &["input","format"]), false));
    let mut documents:Vec<_>=["info","extract_text","bookmarks"].into_iter().map(|op|tagged(op,json!({"input":str_schema(),"mode":{"enum":["sync","auto","async"]},"idempotency_key":{"type":"string","minLength":1,"maxLength":128}}),&["input"])).collect();
    let sha = json!({"type":"string","pattern":"^[0-9a-f]{64}$"});
    let document_id = json!({"type":"string","pattern":"^doc_[0-7][0-9A-HJKMNP-TV-Z]{25}$"});
    documents.push(tagged("create",json!({"name":str_schema(),"document":new_document_schema(),"mode":{"enum":["sync","auto","async"]},"idempotency_key":{"type":"string","minLength":1,"maxLength":128}}),&["name","document"]));
    documents.push(tagged("save",json!({"input":str_schema(),"expected_input_sha256":sha,"document_id":document_id,"expected_revision":{"type":"integer","minimum":1,"maximum":i64::MAX-1},"mode":{"enum":["sync","auto","async"]},"idempotency_key":{"type":"string","minLength":1,"maxLength":128}}),&["input","expected_input_sha256","document_id","expected_revision"]));
    documents.push(tagged("save_as",json!({"input":str_schema(),"expected_input_sha256":sha,"name":str_schema(),"mode":{"enum":["sync","auto","async"]},"idempotency_key":{"type":"string","minLength":1,"maxLength":128}}),&["input","expected_input_sha256","name"]));
    documents.push(tagged(
        "open",
        json!({"document_id":document_id}),
        &["document_id"],
    ));
    documents.push(tagged("open", json!({"name":str_schema()}), &["name"]));
    documents.push(tagged(
        "list",
        json!({"cursor":document_id,"limit":{"type":"integer","minimum":1,"maximum":100}}),
        &[],
    ));
    let offset = json!({"type":"integer","minimum":0});
    let target = json!({"oneOf":[
        object(json!({"kind":{"const":"range"},"part":str_schema(),"paragraph":offset,"start_byte":offset,"end_byte":offset}), &["kind","part","paragraph","start_byte","end_byte"]),
        object(json!({"kind":{"const":"bookmark"},"part":str_schema(),"name":{"type":"string","minLength":1,"maxLength":256}}), &["kind","part","name"])
    ]});
    let mut inline_format = object(
        json!({"bold":{"type":"boolean"},"italic":{"type":"boolean"},"underline":{"type":"boolean"},"strike":{"type":"boolean"},
        "half_points":{"type":"integer","minimum":2,"maximum":400},"font":{"type":"string","minLength":1,"maxLength":128},
        "color":{"type":"string","pattern":"^[0-9a-fA-F]{6}$"},"language":{"type":"string","pattern":"^[a-zA-Z0-9-]{1,32}$"}}),
        &[],
    );
    inline_format["minProperties"] = json!(1);
    documents.push(tagged("edit",json!({"input":str_schema(),"expected_input_sha256":{"type":"string","pattern":"^[0-9a-f]{64}$"},
        "edits":{"type":"array","minItems":1,"maxItems":64,"items":object(json!({"target":target,"expected_text":{"type":"string"},"replacement":{"type":"string"},"format":inline_format}),&["target","expected_text","replacement"])},
        "mode":{"enum":["sync","auto","async"]},"idempotency_key":{"type":"string","minLength":1,"maxLength":128}}),&["input","expected_input_sha256","edits"]));
    documents.extend(
        ["merge", "diff"]
            .into_iter()
            .map(|op| tagged(op, json!({"input":str_schema()}), &["input"])),
    );
    let block_target = json!({"oneOf":[object(json!({"kind":{"const":"paragraph"},"part":str_schema(),"paragraph":{"type":"integer","minimum":0}}),&["kind","part","paragraph"]),object(json!({"kind":{"const":"table"},"part":str_schema(),"table":{"type":"integer","minimum":0}}),&["kind","part","table"]),object(json!({"kind":{"const":"bookmark"},"part":str_schema(),"name":{"type":"string","minLength":1,"maxLength":256}}),&["kind","part","name"])]});
    documents.push(tagged("edit_blocks",json!({"input":str_schema(),"expected_input_sha256":{"type":"string","pattern":"^[0-9a-f]{64}$"},
        "edits":{"type":"array","minItems":1,"maxItems":64,"items":object(json!({"target":block_target,"expected_text":{"type":"string"},"position":{"enum":["before","after","replace"]},"blocks":blocks_schema(0)}),&["target","expected_text","position","blocks"])},
        "mode":{"enum":["sync","auto","async"]},"idempotency_key":{"type":"string","minLength":1,"maxLength":128}}),&["input","expected_input_sha256","edits"]));
    result.push(tool("lo_document","create: typed DOCX body/styles/lists/tables/header/footer/page and persistent named file. open/list: saved files. edit: atomic ordinary-paragraph range or same-paragraph bookmark, with soft line breaks/tabs and optional nonempty format patch for replacement text only; omitted properties inherit the anchor run. Returns independent draft and preserves paragraph/table structure. save: explicit document_id and expected_revision, save_as: independent new name; both require source SHA. Input accepts authorized aliases/CAS/out_ artifacts/doc_ saved files; source is frozen at admission. Shared templates are read-only and fill never changes them. info/extract_text/bookmarks: logical content and immutable paged snapshots. edit_blocks: atomic original-coordinate paragraph/table insertion or replacement/deletion plus safe cross-paragraph bookmark replacement in body/header/footer/cells, using typed blocks and source SHA. Bookmark targets require nonempty replace blocks and preserve their markers; ambiguous/nested/complex ranges are rejected. Existing style/numbering references only. Complex control structure editing and merge/diff remain unavailable. Read content_uri with its cursor.",json!({"oneOf":documents}),false));
    for (name, ops) in [
        ("lo_spreadsheet", vec!["read", "write"]),
        ("lo_presentation", vec!["info", "fill"]),
        ("lo_pdf", vec!["merge", "split", "render_page", "watermark"]),
    ] {
        let branches: Vec<_> = ops
            .into_iter()
            .map(|op| tagged(op, json!({"input":str_schema()}), &["input"]))
            .collect();
        result.push(tool(name, "Reserved production capability; unavailable in this delivery stage. Discover lomcp://config before use.", json!({"oneOf":branches}), false));
    }
    let mut jobs: Vec<_> = ["status", "result", "cancel"]
        .into_iter()
        .map(|op| tagged(op, json!({"job_id":str_schema()}), &["job_id"]))
        .collect();
    jobs.push(tagged(
        "list",
        json!({"cursor":str_schema(),"limit":page}),
        &[],
    ));
    result.push(tool("lo_job", "status/result/list: tenant-scoped durable job views. cancel: idempotent terminal-state-safe cancellation. Actual processes retain capacity until cleanup finishes. Results expire independently of file retention.", json!({"oneOf":jobs}), true));
    result
}
fn tool(name: &'static str, description: &'static str, schema: Value, destructive: bool) -> Tool {
    let mut schema = schema.as_object().expect("static schema object").clone();
    schema.insert("type".into(), "object".into());
    Tool::new(name, description, schema).with_annotations(
        ToolAnnotations::new()
            .read_only(false)
            .destructive(destructive)
            .idempotent(false)
            .open_world(false),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn require_single_type(schema: &Value) {
        match schema {
            Value::Object(fields) => {
                if let Some(value) = fields.get("type") {
                    assert!(!value.is_array(), "MCP clients need a scalar schema type");
                }
                for value in fields.values() {
                    require_single_type(value);
                }
            }
            Value::Array(items) => {
                for value in items {
                    require_single_type(value);
                }
            }
            _ => {}
        }
    }

    #[test]
    fn advertised_tool_schemas_use_portable_union_branches() {
        let advertised = serde_json::to_value(tools()).unwrap();
        require_single_type(&advertised);
        let number = rich_value()["oneOf"]
            .as_array()
            .unwrap()
            .iter()
            .find(|branch| branch["properties"]["type"]["const"] == "number")
            .unwrap()["properties"]["value"]
            .clone();
        assert_eq!(
            number,
            json!({"anyOf":[{"type":"string"},{"type":"number"}]})
        );
    }
}
