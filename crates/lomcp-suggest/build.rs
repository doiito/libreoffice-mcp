use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};
fn collect(path: &Path, paths: &mut Vec<PathBuf>) {
    println!("cargo:rerun-if-changed={}", path.display());
    if path.is_dir() {
        for item in fs::read_dir(path).expect("suggestion input directory") {
            collect(&item.expect("source entry").path(), paths)
        }
    } else if path.file_name().is_some_and(|n| n == "Cargo.toml")
        || path
            .extension()
            .is_some_and(|n| matches!(n.to_str(), Some("rs" | "json" | "txt")))
    {
        paths.push(path.to_owned());
    }
}
fn main() {
    let root = Path::new("../..");
    let mut paths = Vec::new();
    for folder in ["src", "tests", "examples"] {
        collect(Path::new(folder), &mut paths)
    }
    collect(Path::new("../docx-template/src"), &mut paths);
    collect(Path::new("../docx-template/tests/common"), &mut paths);
    collect(&root.join("prompts"), &mut paths);
    for name in [
        "Cargo.toml",
        "build.rs",
        "../docx-template/Cargo.toml",
        "../../Cargo.toml",
        "../../Cargo.lock",
        "../../rust-toolchain.toml",
    ] {
        paths.push(name.into());
    }
    let base = root.canonicalize().expect("workspace path");
    let mut pairs: Vec<_> = paths
        .into_iter()
        .map(|p| {
            let real = p.canonicalize().expect("input path");
            let name = real
                .strip_prefix(&base)
                .expect("workspace input")
                .to_str()
                .expect("UTF8 path")
                .replace('\\', "/");
            (name, p)
        })
        .collect();
    pairs.sort_by(|a, b| a.0.cmp(&b.0));
    pairs.dedup_by(|a, b| a.0 == b.0);
    let mut source = Sha256::new();
    for (name, path) in pairs {
        println!("cargo:rerun-if-changed={}", path.display());
        source.update(name.as_bytes());
        source.update([0]);
        source.update(Sha256::digest(fs::read(path).expect("source bytes")));
    }
    let source = source.finalize();
    println!("cargo:rustc-env=LOMCP_SUGGEST_SOURCE_SHA256={source:x}");
    let output = Command::new(std::env::var_os("RUSTC").expect("Cargo compiler"))
        .arg("-vV")
        .output()
        .expect("compiler provenance");
    assert!(output.status.success());
    let compiler = Sha256::digest(output.stdout);
    println!("cargo:rustc-env=LOMCP_SUGGEST_COMPILER_SHA256={compiler:x}");
    let mut build = Sha256::new();
    build.update(source);
    build.update(compiler);
    for name in [
        "TARGET",
        "PROFILE",
        "CARGO_CFG_TARGET_FEATURE",
        "CARGO_ENCODED_RUSTFLAGS",
        "OPT_LEVEL",
        "DEBUG",
    ] {
        println!("cargo:rerun-if-env-changed={name}");
        let value = std::env::var(name).unwrap_or_default();
        build.update(name.as_bytes());
        build.update([0]);
        build.update(value.as_bytes());
        if name == "CARGO_ENCODED_RUSTFLAGS" {
            println!(
                "cargo:rustc-env=LOMCP_SUGGEST_FLAGS_SHA256={:x}",
                Sha256::digest(value.as_bytes())
            );
        }
        if name == "CARGO_CFG_TARGET_FEATURE" {
            println!(
                "cargo:rustc-env=LOMCP_SUGGEST_FEATURES_SHA256={:x}",
                Sha256::digest(value.as_bytes())
            );
        }
        build.update([0]);
        if name == "TARGET" {
            println!("cargo:rustc-env=LOMCP_SUGGEST_TARGET={value}")
        }
        if name == "PROFILE" {
            println!("cargo:rustc-env=LOMCP_SUGGEST_PROFILE={value}")
        }
    }
    println!(
        "cargo:rustc-env=LOMCP_SUGGEST_BUILD_SHA256={:x}",
        build.finalize()
    );
}
