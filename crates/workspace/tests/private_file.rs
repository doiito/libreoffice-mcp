#![cfg(unix)]

use lomcp_workspace::{Error, read_private_file, read_readonly_file};
use std::os::unix::fs::{PermissionsExt, symlink};

fn private(path: &std::path::Path, bytes: &[u8]) {
    std::fs::write(path, bytes).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
}

#[test]
fn private_file_is_bounded_and_read_without_following_links() {
    let temporary = tempfile::tempdir().unwrap();
    let credential = temporary.path().join("database.json");
    private(
        &credential,
        br#"{"username":"service","password":"private"}"#,
    );

    let value = read_private_file(&credential, 1024).unwrap();
    assert_eq!(value.as_slice(), std::fs::read(&credential).unwrap());
    assert!(matches!(
        read_private_file(&credential, 8),
        Err(Error::StorageConfig)
    ));

    std::fs::set_permissions(&credential, std::fs::Permissions::from_mode(0o640)).unwrap();
    assert!(matches!(
        read_private_file(&credential, 1024),
        Err(Error::Permissions)
    ));
    assert!(read_readonly_file(&credential, 1024).is_ok());
    std::fs::set_permissions(&credential, std::fs::Permissions::from_mode(0o664)).unwrap();
    assert!(matches!(
        read_readonly_file(&credential, 1024),
        Err(Error::Permissions)
    ));
    std::fs::set_permissions(&credential, std::fs::Permissions::from_mode(0o600)).unwrap();

    let symbolic = temporary.path().join("symbolic.json");
    symlink(&credential, &symbolic).unwrap();
    assert!(read_private_file(&symbolic, 1024).is_err());

    let hard = temporary.path().join("hard.json");
    std::fs::hard_link(&credential, &hard).unwrap();
    assert!(matches!(
        read_private_file(&credential, 1024),
        Err(Error::Permissions)
    ));
}

#[test]
fn private_file_refuses_relative_empty_and_special_paths() {
    let temporary = tempfile::tempdir().unwrap();
    let empty = temporary.path().join("empty");
    private(&empty, b"");
    assert!(matches!(
        read_private_file(&empty, 1024),
        Err(Error::StorageConfig)
    ));
    assert!(matches!(
        read_private_file(std::path::Path::new("relative"), 1024),
        Err(Error::StorageConfig)
    ));
    assert!(matches!(
        read_private_file(&empty, 0),
        Err(Error::StorageConfig)
    ));
}
