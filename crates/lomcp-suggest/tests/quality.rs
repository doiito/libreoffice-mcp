use lomcp_suggest::{
    Grade, Input, Policy, context,
    plan::{Limits, Plan, PromptAsset},
    provider::{FakeProvider, Usage},
    run::{self, Budget, Cancellation},
};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    id: String,
    category: String,
    document: Value,
    tag: String,
    hints: String,
    response: Value,
    expected_grade: Grade,
    expected_auto: bool,
    expected_high_risk: bool,
    template_sha256: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fixture {
    schema_version: u16,
    license_note: String,
    prompt_version: String,
    prompt_sha256: String,
    cases: Vec<Case>,
}
#[tokio::test]
async fn fifty_reviewed_docx_templates_enforce_prompt_binding_risk_and_confirmation() {
    let source = include_bytes!("quality/cases.json");
    let fixture: Fixture = serde_json::from_slice(source).unwrap();
    let asset = PromptAsset::load(&fixture.prompt_version).unwrap();
    assert_eq!(fixture.schema_version, 1);
    assert_eq!(asset.sha256, fixture.prompt_sha256);
    assert!(!fixture.license_note.is_empty());
    assert_eq!(fixture.cases.len(), 50);
    let policy = Policy::new(&[], false).unwrap();
    let mut ids = BTreeSet::new();
    let mut hashes = BTreeSet::new();
    let mut assumed = 0;
    let mut high_risk = 0;
    let mut rows = Vec::new();
    for case in fixture.cases {
        assert!(ids.insert(case.id.clone()));
        assert!(!case.category.is_empty());
        let spec = serde_json::from_value(case.document).unwrap();
        let input = docx_template::document_create::create(&spec, &Default::default())
            .unwrap()
            .bytes;
        let sha = docx_template::sha256(&input);
        assert_eq!(sha, case.template_sha256, "{} fixture SHA drift", case.id);
        assert!(hashes.insert(sha.clone()));
        let options = Input {
            opt_in: true,
            tag_whitelist: BTreeSet::from([case.tag.clone()]),
            hints: case.hints,
            ..Default::default()
        };
        let (_, contexts) = context::from_template(&input, &Default::default(), &options).unwrap();
        let plan = Plan::prepare(&contexts, &options, Limits::default(), asset.clone()).unwrap();
        assert_eq!(
            plan.batches.len(),
            1,
            "{} must exercise one actual recorded completion",
            case.id
        );
        let provider = FakeProvider::new(vec![Ok((
            case.response.to_string(),
            Usage {
                input_tokens: 100,
                output_tokens: 20,
            },
        ))])
        .unwrap();
        let mut budget = Budget::new(8192).unwrap();
        let result = run::preview(
            &plan,
            &policy,
            &provider,
            &mut budget,
            &Cancellation::default(),
            Duration::from_secs(2),
        )
        .await
        .unwrap();
        assert_eq!(result.suggestions.len(), 1, "{}", case.id);
        let suggestion = &result.suggestions[0];
        assert_eq!(suggestion.grade, case.expected_grade, "{}", case.id);
        assert_eq!(
            suggestion.automatic_eligible, case.expected_auto,
            "{}",
            case.id
        );
        assert_eq!(suggestion.high_risk, case.expected_high_risk, "{}", case.id);
        assert_eq!(provider.calls(), 1);
        assert_eq!(budget.spent(), 120);
        if suggestion.high_risk {
            high_risk += 1;
            assert!(!suggestion.automatic_eligible && suggestion.confirmation_required)
        }
        if suggestion.grade == Grade::Assumed {
            assumed += 1;
            assert!(!suggestion.automatic_eligible)
        }
        // Explicitly confirmed values still use the real deterministic fill API.
        if let Some(value) = &suggestion.value {
            let values = BTreeMap::from([(
                case.tag.clone(),
                docx_template::TemplateValue::Text(value.clone()),
            )]);
            let filled =
                docx_template::fill_template_values(&input, &values, &Default::default()).unwrap();
            assert!(filled.report.unfilled.is_empty());
            assert!(
                filled
                    .report
                    .filled
                    .iter()
                    .all(|f| f.provenance == docx_template::Provenance::User)
            );
        }
        assert_eq!(docx_template::sha256(&input), sha);
        rows.push(serde_json::json!({"id":case.id,"template_sha256":sha,"grade":suggestion.grade,"automatic":suggestion.automatic_eligible,"high_risk":suggestion.high_risk}));
    }
    assert_eq!(hashes.len(), 50);
    assert_eq!(high_risk, 20);
    assert!(
        assumed * 100 <= 50 * 30,
        "assumed ratio exceeds mandatory review threshold"
    );
    let output = serde_json::json!({"schema_version":1,"status":"passed","compiled_source_sha256":lomcp_suggest::COMPONENT_SOURCE_SHA256,"compiled_build_sha256":lomcp_suggest::COMPONENT_BUILD_SHA256,"compiled_compiler_sha256":lomcp_suggest::COMPONENT_COMPILER_SHA256,"compiled_target":lomcp_suggest::COMPONENT_TARGET,"compiled_profile":lomcp_suggest::COMPONENT_PROFILE,"compiled_flags_sha256":lomcp_suggest::COMPONENT_FLAGS_SHA256,"compiled_features_sha256":lomcp_suggest::COMPONENT_FEATURES_SHA256,"scope":"owned synthetic DOCX and recorded FakeProvider policy regression; not live model quality or MCP integration","prompt_version":asset.version,"prompt_sha256":asset.sha256,"fixture_sha256":docx_template::sha256(source),"templates":50,"high_risk_templates":high_risk,"high_risk_automatic":0,"assumed":assumed,"cloud_calls":0,"rows":rows});
    let dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test-results/llm-suggestions");
    std::fs::create_dir_all(&dir).unwrap();
    let dir = dir.canonicalize().unwrap();
    let destination = std::env::var_os("LOMCP_LLM_QUALITY_REPORT")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| dir.join("offline-quality.json"));
    assert!(destination.starts_with(&dir));
    let temporary = destination.with_extension(format!("{}.part", std::process::id()));
    std::fs::write(
        &temporary,
        serde_json::to_string_pretty(&output).unwrap() + "\n",
    )
    .unwrap();
    std::fs::rename(temporary, destination).unwrap();
}
