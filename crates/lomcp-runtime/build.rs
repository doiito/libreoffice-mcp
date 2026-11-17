use sha2::{Digest, Sha256};
use std::{fs, path::Path, process::Command};

fn hash_tree(path: &Path, hash: &mut Sha256) {
    println!("cargo:rerun-if-changed={}", path.display());
    let mut entries: Vec<_> = fs::read_dir(path)
        .expect("engine source directory")
        .map(|e| e.expect("source entry").path())
        .collect();
    entries.sort();
    for entry in entries {
        if entry.is_dir() {
            hash_tree(&entry, hash);
        } else {
            println!("cargo:rerun-if-changed={}", entry.display());
            let name = entry.strip_prefix("..").unwrap_or(&entry).to_string_lossy();
            hash.update((name.len() as u64).to_be_bytes());
            hash.update(name.as_bytes());
            let bytes = fs::read(&entry).expect("source bytes");
            hash.update((bytes.len() as u64).to_be_bytes());
            hash.update(bytes);
        }
    }
}
fn main() {
    let mut hash = Sha256::new();
    hash.update(b"lomcp-native-worker/v1\0");
    hash_tree(Path::new("../docx-template/src"), &mut hash);
    hash_tree(Path::new("src"), &mut hash);
    let compiler = std::env::var_os("RUSTC").expect("Cargo supplies the actual compiler");
    let version = Command::new(compiler)
        .arg("-vV")
        .output()
        .expect("compiler provenance");
    assert!(
        version.status.success(),
        "compiler provenance command failed"
    );
    hash.update((version.stdout.len() as u64).to_be_bytes());
    hash.update(version.stdout);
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
        hash.update((name.len() as u64).to_be_bytes());
        hash.update(name.as_bytes());
        hash.update((value.len() as u64).to_be_bytes());
        hash.update(value.as_bytes());
    }
    for path in [
        "../../Cargo.lock",
        "../../Cargo.toml",
        "../docx-template/Cargo.toml",
        "Cargo.toml",
        "build.rs",
    ] {
        println!("cargo:rerun-if-changed={path}");
        hash.update(fs::read(path).expect("locked build inputs"));
    }
    println!(
        "cargo:rustc-env=LOMCP_ENGINE_REVISION={:x}",
        hash.finalize()
    );
}
