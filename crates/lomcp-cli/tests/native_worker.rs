#[path = "../../docx-template/tests/common/mod.rs"]
mod common;
use common::*;
use docx_template::FillOptions;
use lomcp_job_store::Operation;
use lomcp_runtime::{Cancellation, NativeSupervisor, WorkerRequest};
use std::{path::PathBuf, time::Duration};

fn request(operation: Operation) -> WorkerRequest {
    WorkerRequest::new(
        operation,
        FillOptions::default(),
        r#"{"name":"并行<&>","amount":{"type":"number","value":9007199254740993.005}}"#.into(),
        doc("<w:p><w:r><w:t>合同{{name}}金额{{amount:format=#,##0.00}}</w:t></w:r></w:p>"),
    )
}
#[tokio::test]
async fn actual_native_child_analyzes_fills_and_rejects_without_exposing_values() {
    let supervisor = NativeSupervisor::new(PathBuf::from(env!("CARGO_BIN_EXE_lomcp")), 2).unwrap();
    let analysis = supervisor
        .execute(
            request(Operation::Analyze),
            Duration::from_secs(10),
            Cancellation::default(),
        )
        .await
        .unwrap();
    assert!(analysis.bytes.is_empty());
    assert_eq!(analysis.report["tags"].as_array().unwrap().len(), 2);
    let result = supervisor
        .execute(
            request(Operation::Fill),
            Duration::from_secs(10),
            Cancellation::default(),
        )
        .await
        .unwrap();
    let parts = unzip(&result.bytes);
    assert_eq!(
        visible(&parts["word/document.xml"]),
        "合同并行<&>金额9,007,199,254,740,993.01"
    );
    let invalid = WorkerRequest::new(
        Operation::Fill,
        FillOptions::default(),
        r#"{"name":"secret","name":"never log"}"#.into(),
        doc("<w:p><w:r><w:t>{{name}}</w:t></w:r></w:p>"),
    );
    let error = supervisor
        .execute(invalid, Duration::from_secs(10), Cancellation::default())
        .await
        .err()
        .unwrap();
    assert_eq!(
        error.to_string(),
        "native engine rejected input [INVALID_VALUE]"
    );
    assert_eq!(supervisor.available_slots(), 2);
}

#[tokio::test]
async fn actual_native_worker_exits_on_parent_lifeline_eof_while_output_is_blocked() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut parts = parts("<w:p><w:r><w:t>{{name}}</w:t></w:r></w:p>");
    parts.insert("word/media/large.bin".into(), vec![17; 1024 * 1024]);
    let input = archive(&parts);
    let meta = serde_json::to_vec(
        &serde_json::json!({"engine_revision":lomcp_runtime::ENGINE_REVISION,
        "operation":"fill","options":FillOptions::default(),"values":{"name":"lifeline"}}),
    )
    .unwrap();
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_lomcp"))
        .arg("__native-worker-v1")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    stdin.write_all(b"LOMCPW01").await.unwrap();
    stdin
        .write_all(&(meta.len() as u64).to_be_bytes())
        .await
        .unwrap();
    stdin
        .write_all(&(input.len() as u64).to_be_bytes())
        .await
        .unwrap();
    stdin.write_all(&meta).await.unwrap();
    stdin.write_all(&input).await.unwrap();
    let mut header = [0; 24];
    tokio::time::timeout(Duration::from_secs(10), stdout.read_exact(&mut header))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&header[..8], b"LOMCPW01");
    assert!(u64::from_be_bytes(header[16..].try_into().unwrap()) > 1024 * 1024);
    // The >1MiB response cannot fit an unread pipe. The actual native process
    // is still alive and its lifeline watcher must interrupt the blocked write.
    assert!(child.try_wait().unwrap().is_none());
    drop(stdin);
    let status = tokio::time::timeout(Duration::from_secs(5), child.wait())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status.code(), Some(74));
}

#[cfg(unix)]
mod fault_tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    // Deliberately faulty executables test supervision only. Successful document
    // output above always comes from the actual native worker.
    fn fixture(directory: &std::path::Path, script: &str) -> PathBuf {
        let path = directory.join("worker");
        fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        path
    }
    #[tokio::test]
    async fn hanging_child_timeout_cancel_and_abandoned_caller_are_reaped() {
        let directory = tempfile::tempdir().unwrap();
        let pid_path = directory.path().join("pid");
        let script = format!("echo $$ > '{}'\nexec /bin/sleep 120", pid_path.display());
        let binary = fixture(directory.path(), &script);
        let supervisor = NativeSupervisor::new(binary, 1).unwrap();
        for action in 0..3 {
            let _ = fs::remove_file(&pid_path);
            let cancel = Cancellation::default();
            let run_supervisor = supervisor.clone();
            let worker_cancel = cancel.clone();
            let task = tokio::spawn(async move {
                run_supervisor
                    .execute(
                        request(Operation::Analyze),
                        if action == 0 {
                            Duration::from_millis(500)
                        } else {
                            Duration::from_secs(10)
                        },
                        worker_cancel,
                    )
                    .await
            });
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            while !pid_path.exists() {
                assert!(tokio::time::Instant::now() < deadline);
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            assert_eq!(supervisor.available_slots(), 0);
            assert!(matches!(
                supervisor
                    .execute(
                        request(Operation::Analyze),
                        Duration::from_secs(1),
                        Cancellation::default()
                    )
                    .await,
                Err(lomcp_runtime::Error::Capacity)
            ));
            let pid: u32 = fs::read_to_string(&pid_path)
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            let pid = rustix::process::Pid::from_raw(pid as i32).unwrap();
            assert!(rustix::process::test_kill_process(pid).is_ok());
            if action == 1 {
                cancel.cancel();
            }
            if action == 2 {
                task.abort();
                let _ = task.await;
            } else {
                let error = task.await.unwrap().err().unwrap();
                assert!(matches!(
                    (action, error),
                    (0, lomcp_runtime::Error::Timeout) | (1, lomcp_runtime::Error::Cancelled)
                ));
            }
            while supervisor.available_slots() != 1 {
                assert!(tokio::time::Instant::now() < deadline);
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            assert_eq!(
                rustix::process::test_kill_process(pid),
                Err(rustix::io::Errno::SRCH),
                "child must be reaped before releasing capacity"
            );
        }
    }
    #[tokio::test]
    async fn worker_crash_and_malformed_response_do_not_leak_capacity() {
        let directory = tempfile::tempdir().unwrap();
        let binary = fixture(directory.path(), "exit 7");
        let supervisor = NativeSupervisor::new(binary, 1).unwrap();
        assert!(
            supervisor
                .execute(
                    request(Operation::Analyze),
                    Duration::from_secs(2),
                    Cancellation::default()
                )
                .await
                .is_err()
        );
        assert_eq!(supervisor.available_slots(), 1);
        fixture(directory.path(), "printf 'invalid frame'");
        assert!(
            supervisor
                .execute(
                    request(Operation::Analyze),
                    Duration::from_secs(2),
                    Cancellation::default()
                )
                .await
                .is_err()
        );
        assert_eq!(supervisor.available_slots(), 1);
    }
}

#[cfg(target_os = "linux")]
mod parent_crash {
    use super::*;
    use std::{
        fs,
        io::Write,
        process::{Command, Stdio},
    };

    #[test]
    #[ignore = "explicitly started and SIGKILLed by native_parent_sigkill_stops_actual_worker"]
    fn native_parent_process_helper() {
        let directory = PathBuf::from(std::env::var_os("LOMCP_TEST_PARENT_DIRECTORY").unwrap());
        let mut parts = parts("<w:p><w:r><w:t>{{name}}</w:t></w:r></w:p>");
        parts.insert("word/media/large.bin".into(), vec![19; 1024 * 1024]);
        let input = archive(&parts);
        let meta = serde_json::to_vec(
            &serde_json::json!({"engine_revision":lomcp_runtime::ENGINE_REVISION,
            "operation":"fill","options":FillOptions::default(),"values":{"name":"crash"}}),
        )
        .unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_lomcp"))
            .arg("__native-worker-v1")
            .stdin(Stdio::piped())
            .stdout(Stdio::inherit())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.as_mut().unwrap();
        stdin.write_all(b"LOMCPW01").unwrap();
        stdin.write_all(&(meta.len() as u64).to_be_bytes()).unwrap();
        stdin
            .write_all(&(input.len() as u64).to_be_bytes())
            .unwrap();
        stdin.write_all(&meta).unwrap();
        stdin.write_all(&input).unwrap();
        assert!(child.try_wait().unwrap().is_none());
        fs::write(directory.join("ready"), child.id().to_string()).unwrap();
        loop {
            std::thread::park();
        }
    }

    #[tokio::test]
    async fn native_parent_sigkill_stops_actual_worker() {
        use rustix::event::{PollFd, PollFlags, Timespec, poll};
        use tokio::io::AsyncReadExt;
        let directory = tempfile::tempdir().unwrap();
        let mut parent = tokio::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "parent_crash::native_parent_process_helper",
                "--nocapture",
            ])
            .env("LOMCP_TEST_PARENT_DIRECTORY", directory.path())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let ready = directory.path().join("ready");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !ready.exists() {
            assert!(
                parent.try_wait().unwrap().is_none(),
                "helper exited before native output handshake"
            );
            assert!(tokio::time::Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let mut stdout = parent.stdout.take().unwrap();
        // libtest prints a short banner, then the actual worker inherits this
        // pipe. Stop immediately after its frame header so its >1MiB output
        // remains blocked. No /proc PID assumptions cross a PID namespace.
        let mut prefix = Vec::new();
        loop {
            prefix.push(
                tokio::time::timeout(Duration::from_secs(5), stdout.read_u8())
                    .await
                    .unwrap()
                    .unwrap(),
            );
            assert!(prefix.len() < 4096);
            if prefix.ends_with(b"LOMCPW01") {
                break;
            }
        }
        let mut lengths = [0; 16];
        stdout.read_exact(&mut lengths).await.unwrap();
        assert!(u64::from_be_bytes(lengths[8..].try_into().unwrap()) > 1024 * 1024);
        let mut fds = [PollFd::new(&stdout, PollFlags::empty())];
        poll(
            &mut fds,
            Some(&Timespec {
                tv_sec: 0,
                tv_nsec: 0,
            }),
        )
        .unwrap();
        assert!(!fds[0].revents().contains(PollFlags::HUP));
        parent.kill().await.unwrap();
        parent.wait().await.unwrap();
        loop {
            poll(
                &mut fds,
                Some(&Timespec {
                    tv_sec: 0,
                    tv_nsec: 0,
                }),
            )
            .unwrap();
            // HUP is independent of unread pipe data: every writer has closed.
            // The worker cannot finish its blocked large write while we keep
            // that data unread, so this proves lifeline-triggered termination.
            if fds[0].revents().contains(PollFlags::HUP) {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "native worker survived parent SIGKILL"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}
