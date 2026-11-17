use docx_template::{
    Error, FillOptions, analyze_template, document, fill_template_values, parse_values_json,
};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{Read, Write},
    path::Path,
};

#[cfg(all(target_os = "linux", target_env = "musl"))]
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

const ALLOCATOR_NAME: &str = if cfg!(all(target_os = "linux", target_env = "musl")) {
    "mimalloc"
} else {
    "system"
};

fn read(path: &str, limit: usize) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err("file size exceeds limit".into());
    }
    Ok(bytes)
}

fn publish(output: &Path, bytes: &[u8]) -> Result<(), Box<dyn std::error::Error>> {
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(bytes)?;
    temporary.as_file().sync_all()?;
    temporary.persist_noclobber(output)?;
    #[cfg(unix)]
    File::open(parent)?.sync_all()?;
    Ok(())
}

fn run() -> Result<Value, Box<dyn std::error::Error>> {
    let mut args: Vec<_> = std::env::args().skip(1).collect();
    if args.as_slice() == ["--version"] {
        return Ok(
            json!({"name":"lomcp", "version":env!("CARGO_PKG_VERSION"), "interface":"local-cli", "allocator":ALLOCATOR_NAME, "metadata_schema_version":lomcp_job_store::METADATA_SCHEMA_VERSION}),
        );
    }
    if let [command, flag, path] = args.as_slice()
        && command == "inspect-metadata-schema"
        && flag == "--config"
    {
        let config = lomcp_config::Config::load(Path::new(path))?;
        let inspection =
            lomcp_job_store::inspect_metadata_schema(&config.database, &config.workspace.root)?;
        return Ok(json!({
            "name": "lomcp",
            "metadata_schema_version": lomcp_job_store::METADATA_SCHEMA_VERSION,
            "database_backend": inspection.backend,
            "database_schema_version": inspection.version,
            "database_state": if inspection.version.is_some() { "active" } else { "uninitialized" },
        }));
    }
    let mut options = FillOptions::default();
    if args.len() >= 2 && args[args.len() - 2] == "--options" {
        options = serde_json::from_slice(&read(&args[args.len() - 1], 64 * 1024)?)?;
        args.truncate(args.len() - 2);
    }
    match args.as_slice() {
        [command,input,output] if command=="bookmarks" => {
            let bytes=read(input,options.limits.max_zip_bytes)?;
            let inventory=docx_template::bookmarks::inventory(&bytes,&options.limits)?;
            if !options.dry_run {publish(Path::new(output),&inventory.bytes)?;}
            let mut report=serde_json::to_value(inventory.report)?;
            report["dry_run"]=options.dry_run.into();
            Ok(report)
        }
        [command,input,request,output] if command=="edit-blocks" => {
            let bytes=read(input,options.limits.max_zip_bytes)?;
            let request:document::Request=serde_json::from_slice(&read(request,4*1024*1024)?)?;
            let document::Request::EditBlocks {expected_input_sha256,edits}=request else {return Err("edit-blocks requires an op=edit_blocks request".into());};
            let edited=docx_template::document_blocks::edit(&bytes,&expected_input_sha256,&edits,&options.limits)?;
            if !options.dry_run {publish(Path::new(output),&edited.bytes)?;}
            let mut report=serde_json::to_value(edited.report)?;
            report["dry_run"]=options.dry_run.into();
            Ok(report)
        }
        [command,input,request,output] if command=="edit" => {
            let bytes=read(input,options.limits.max_zip_bytes)?;
            let request:document::Request=serde_json::from_slice(&read(request,512*1024)?)?;
            let document::Request::Edit {expected_input_sha256,edits}=request else {return Err("edit requires an op=edit request".into());};
            let edited=docx_template::document_edit::edit(&bytes,&expected_input_sha256,&edits,&options.limits)?;
            if !options.dry_run {publish(Path::new(output),&edited.bytes)?;}
            let mut report=serde_json::to_value(edited.report)?;
            report["dry_run"]=options.dry_run.into();
            Ok(report)
        }
        [command,input] if command=="info" => {
            let bytes=read(input,options.limits.max_zip_bytes)?;
            Ok(serde_json::to_value(document::info(&bytes,&options.limits)?)?)
        }
        [command,input,output] if command=="extract-text" => {
            let bytes=read(input,options.limits.max_zip_bytes)?;
            let extracted=document::extract(&bytes,&options.limits)?;
            if !options.dry_run {publish(Path::new(output),&extracted.bytes)?;}
            let mut report=serde_json::to_value(extracted.report)?;
            report["dry_run"]=options.dry_run.into();
            Ok(report)
        }
        [command, input] if command == "analyze" || command == "validate" => {
            let bytes = read(input, options.limits.max_zip_bytes)?;
            Ok(serde_json::to_value(analyze_template(&bytes, &options)?)?)
        }
        [command, input, values, output] if command == "fill" => {
            let bytes = read(input, options.limits.max_zip_bytes)?;
            let values = parse_values_json(&read(values, 8 * 1024 * 1024)?)?;
            let result = fill_template_values(&bytes, &values, &options)?;
            if let Some(bytes) = result.bytes {
                publish(Path::new(output),&bytes)?;
            }
            Ok(serde_json::to_value(result.report)?)
        }
        _ => Err("usage: lomcp analyze|validate|info INPUT.docx [--options FILE.json]\n       lomcp fill INPUT.docx VALUES.json OUTPUT.docx [--options FILE.json]\n       lomcp extract-text|bookmarks INPUT.docx OUTPUT.jsonl [--options FILE.json]\n       lomcp edit|edit-blocks INPUT.docx REQUEST.json OUTPUT.docx [--options FILE.json]\n       lomcp inspect-metadata-schema --config FILE.toml".into()),
    }
}

fn main() -> std::process::ExitCode {
    #[cfg(all(target_os = "linux", target_env = "musl"))]
    lomcp_allocator_policy::configure();
    if std::env::args().nth(1).as_deref() == Some("__native-worker-v1") {
        return if lomcp_runtime::worker_main().is_ok() {
            std::process::ExitCode::SUCCESS
        } else {
            std::process::ExitCode::FAILURE
        };
    }
    if std::env::args().nth(1).as_deref() == Some("serve") {
        let args: Vec<_> = std::env::args().skip(2).collect();
        let service = (|| {
            let [flag, path] = args.as_slice() else {
                return Err(
                    json!({"code":"SERVICE_FAILURE","message":"usage: lomcp serve --config FILE.toml"}),
                );
            };
            if flag != "--config" {
                return Err(
                    json!({"code":"SERVICE_FAILURE","message":"usage: lomcp serve --config FILE.toml"}),
                );
            }
            let config = lomcp_config::Config::load(Path::new(path))
                .map_err(|e| json!({"code":"SERVICE_FAILURE","message":e.to_string()}))?
                .with_overrides(std::env::vars().filter(|(key, _)| key.starts_with("LOMCP_")))
                .map_err(|e| json!({"code":"SERVICE_FAILURE","message":e.to_string()}))?;
            let binary = std::env::current_exe()
                .map_err(|_| json!({"code":"SERVICE_FAILURE","message":"BINARY_UNAVAILABLE"}))?;
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .max_blocking_threads(16)
                .enable_all()
                .build()
                .map_err(|_| json!({"code":"SERVICE_FAILURE","message":"RUNTIME_UNAVAILABLE"}))?;
            let result = runtime
                .block_on(lomcp_server::serve_stdio(config, binary))
                .map_err(|error| json!({"code":"SERVICE_FAILURE", "message":error.code(), "lifecycle":error.diagnostic()}));
            // Runtime::close already drained under the configured deadline.
            // Tokio's Drop must not add an unbounded blocking-pool wait after
            // reporting a shutdown failure. OS process exit releases the lock.
            runtime.shutdown_timeout(std::time::Duration::ZERO);
            result
        })();
        return match service {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(message) => {
                eprintln!("{message}");
                std::process::ExitCode::FAILURE
            }
        };
    }
    match run() {
        Ok(value) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&value).expect("JSON value serializes")
            );
            std::process::ExitCode::SUCCESS
        }
        Err(error) => {
            let value = match error.downcast_ref::<Error>() {
                Some(Error::Security { code, message }) => json!({"code":code,"message":message}),
                Some(Error::Defects(defects)) => {
                    json!({"code":"UNSUPPORTED_TEMPLATE", "defects":defects})
                }
                Some(Error::Value(message)) => json!({"code":"INVALID_VALUE","message":message}),
                Some(Error::Config(message)) => json!({"code":"INVALID_CONFIG","message":message}),
                Some(Error::Xml { part, message }) => {
                    json!({"code":"INVALID_XML","part":part,"message":message})
                }
                _ => json!({"code":"ERROR", "message":error.to_string()}),
            };
            eprintln!("{value}");
            // Returning drops PersistError/NamedTempFile; process::exit would leak it.
            std::process::ExitCode::FAILURE
        }
    }
}
