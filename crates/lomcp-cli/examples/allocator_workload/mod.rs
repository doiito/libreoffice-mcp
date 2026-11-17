//! Same real DOCX workload for both allocators. All inputs are project-owned.
use docx_template::{
    FillOptions, TemplateValue, analyze_template, document, document_create, fill_template_values,
    sha256,
};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Instant,
};

pub fn run(allocator: &str) {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [threads, jobs] = args.as_slice() else {
        panic!("expected THREADS JOBS_PER_THREAD")
    };
    let threads: usize = threads.parse().expect("thread count");
    let jobs: usize = jobs.parse().expect("jobs per thread");
    assert!((1..=16).contains(&threads) && (1..=256).contains(&jobs));
    let started = Instant::now();
    let mut body = Vec::new();
    for p in 0..120 {
        let tag = format!("field_{}", p % 24);
        body.push(json!({"kind":"paragraph","runs":[
            {"text":format!("业务段落{p}：")},
            {"text":"{{","format":{"bold":true}},
            {"text":tag},
            {"text":"}}；跨Run填充、中文与Unicode🙂。"}
        ]}));
    }
    let rows: Vec<_> = (0..8)
        .map(|r| {
            let cells: Vec<_> = (0..4)
                .map(|c| json!({"blocks":[{"kind":"paragraph","runs":[{"text":format!("项目{r}/{c}：{{{{field_{}}}}}", (r*4+c)%24)}]}]}))
                .collect();
            json!({"cells":cells})
        })
        .collect();
    body.push(json!({"kind":"table","column_widths":[2000,2000,2000,2000],"rows":rows}));
    let spec = serde_json::from_value(json!({
        "properties":{"title":"项目自编分配器文档负载"},"body":body,
        "header":[{"kind":"paragraph","runs":[{"text":"固定页眉 {{field_0}}"}]}],
        "footer":[{"kind":"paragraph","runs":[{"text":"固定页脚 {{field_1}}"}]}]
    }))
    .unwrap();
    let input = Arc::new(
        document_create::create(&spec, &Default::default())
            .unwrap()
            .bytes,
    );
    let input_sha256 = sha256(&input);
    let mut workers = Vec::new();
    for lane in 0..threads {
        let input = input.clone();
        workers.push(std::thread::spawn(move || {
            let options = FillOptions::default();
            let mut outputs = Vec::new();
            for job in 0..jobs {
                let analysis = analyze_template(&input, &options).unwrap();
                assert_eq!(analysis.tags.len(), 154);
                assert_eq!(
                    analysis
                        .tags
                        .iter()
                        .map(|tag| &tag.name)
                        .collect::<BTreeSet<_>>()
                        .len(),
                    24
                );
                let values: BTreeMap<_, _> = (0..24)
                    .map(|i| {
                        (
                            format!("field_{i}"),
                            TemplateValue::Text(format!(
                                "已确认业务值 {lane}/{job}/{i}，中文<&>🙂"
                            )),
                        )
                    })
                    .collect();
                let filled = fill_template_values(&input, &values, &options).unwrap();
                assert!(filled.report.unfilled.is_empty());
                let bytes = filled.bytes.unwrap();
                let info = document::info(&bytes, &options.limits).unwrap();
                assert!(info.paragraphs >= 150);
                let extracted = document::extract(&bytes, &options.limits).unwrap();
                assert!(!extracted.bytes.is_empty());
                outputs.push(bytes);
            }
            outputs
        }));
    }
    let mut digests = Vec::new();
    let mut total_output_bytes = 0usize;
    for worker in workers {
        // Outputs allocated in worker threads are consumed and freed here.
        for bytes in worker.join().unwrap() {
            total_output_bytes += bytes.len();
            digests.extend_from_slice(sha256(&bytes).as_bytes());
        }
    }
    assert_eq!(sha256(&input), input_sha256);
    println!(
        "{}",
        json!({"schema_version":1,"allocator":allocator,"threads":threads,"jobs_per_thread":jobs,
            "completed_documents":threads*jobs,"input_sha256":input_sha256,"output_digest":sha256(&digests),
            "total_output_bytes":total_output_bytes,"elapsed_nanos":started.elapsed().as_nanos(),
            "operations":["create","analyze","fill","info","extract_text"],"source_preserved":true})
    );
}
