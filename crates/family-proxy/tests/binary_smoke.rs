//! Real-process smoke tests for the public `vantyr-proxy` binary. They only
//! use ephemeral loopback sockets and a temporary private config file.

mod support;

use std::io::{BufRead, BufReader};
use std::process::{Child, ChildStderr, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use support::*;

const BIN: &str = env!("CARGO_BIN_EXE_vantyr-proxy");

struct ChildGuard(Child);

impl std::ops::Deref for ChildGuard {
    type Target = Child;

    fn deref(&self) -> &Child {
        &self.0
    }
}

impl std::ops::DerefMut for ChildGuard {
    fn deref_mut(&mut self) -> &mut Child {
        &mut self.0
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        // Assertion failures must not leave a listener process behind.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn write_config(name: &str, json: &str, mode: u32) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!(
        "vantyr-proxy-smoke-{}-{name}.json",
        std::process::id()
    ));
    std::fs::write(&path, json).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
    }
    path
}

fn valid_json(bind_port: u16, origin_port: u16) -> String {
    serde_json::json!({
        "household_id": "11111111-2222-3333-4444-555555555555",
        "policy_revision": 1,
        "bind": { "address": "127.0.0.1", "port": bind_port },
        "profiles": { "restricted": [
            { "effect": "allow", "match": { "type": "suffix", "value": "origin.test" } }
        ]},
        "default_device_profile": "restricted",
        "devices": [{ "id": "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee", "default_profile": "restricted" }],
        "clients": [{
            "id": "22222222-3333-4444-5555-666666666666",
            "token": "vantyr-proxy-bootstrap-token-0001",
            "device_id": "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"
        }],
        "destinations": [{
            "host": "origin.test",
            "port": origin_port,
            "pin": format!("127.0.0.1:{origin_port}")
        }]
    })
    .to_string()
}

/// Spawn the binary and pump its stderr into a channel. Returns only once the
/// listener line is observed, with the receiver carrying later lines (such as
/// the orderly shutdown marker) for assertions.
fn spawn_and_wait_listening(path: &std::path::Path) -> (ChildGuard, mpsc::Receiver<String>) {
    let mut child = ChildGuard(
        Command::new(BIN)
            .arg("--config")
            .arg(path)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let stderr: ChildStderr = child.stderr.take().unwrap();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let mut listening = false;
    for _ in 0..50 {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(line) => {
                if line.contains("listening on") {
                    listening = true;
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    assert!(listening, "binary never reported a bound listener");
    (child, rx)
}

fn wait_for_line(rx: &mpsc::Receiver<String>, marker: &str) -> bool {
    for _ in 0..50 {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(line) => {
                if line.contains(marker) {
                    return true;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => return false,
        }
    }
    false
}

/// Wait for the child with a deadline so a regression fails the test instead
/// of hanging the suite.
fn wait_for_exit(child: &mut Child, label: &str) -> std::process::ExitStatus {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("binary did not exit after {label}");
        }
        thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn help_version_and_check_config_work_in_a_real_process() {
    let help = Command::new(BIN).arg("--help").output().unwrap();
    assert!(help.status.success());
    let out = String::from_utf8_lossy(&help.stdout);
    assert!(out.contains("Vantyr Proxy"));
    assert!(out.contains("vantyr-proxy --check-config"));
    assert!(out.contains("Optional TLS inspection is off by"));
    assert!(out.contains("HTTP/2 and WebSocket are unsupported"));

    let version = Command::new(BIN).arg("--version").output().unwrap();
    assert!(version.status.success());
    assert!(String::from_utf8_lossy(&version.stdout).contains("Vantyr Proxy 0.1.0"));

    let path = write_config("check", &valid_json(15354, 18443), 0o600);
    let checked = Command::new(BIN)
        .arg("--check-config")
        .arg(&path)
        .output()
        .unwrap();
    assert!(checked.status.success());
    assert!(String::from_utf8_lossy(&checked.stdout).contains("configuration valid"));

    let bad = write_config("bad", "{\"household_id\": 42}", 0o600);
    let rejected = Command::new(BIN)
        .arg("--check-config")
        .arg(&bad)
        .output()
        .unwrap();
    assert!(!rejected.status.success());

    let loose = write_config("loose", &valid_json(15354, 18443), 0o644);
    let rejected = Command::new(BIN)
        .arg("--check-config")
        .arg(&loose)
        .output()
        .unwrap();
    assert!(!rejected.status.success(), "0644 config must be refused");
    std::fs::remove_file(&path).unwrap();
    std::fs::remove_file(&bad).unwrap();
    std::fs::remove_file(&loose).unwrap();
}

#[test]
fn duplicate_config_arguments_are_rejected() {
    let first = write_config("dup-first", &valid_json(15354, 18443), 0o600);
    let second = write_config("dup-second", &valid_json(15355, 18443), 0o600);
    let cases = [
        vec![
            "--check-config".to_string(),
            "--config".to_string(),
            first.display().to_string(),
            "--config".to_string(),
            second.display().to_string(),
        ],
        vec![
            "--check-config".to_string(),
            first.display().to_string(),
            second.display().to_string(),
        ],
    ];
    for args in cases {
        let out = Command::new(BIN).args(&args).output().unwrap();
        assert!(
            !out.status.success(),
            "duplicate config must fail: {args:?}"
        );
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            err.contains("configuration file supplied more than once"),
            "unexpected error for {args:?}: {err}"
        );
    }
    std::fs::remove_file(&first).unwrap();
    std::fs::remove_file(&second).unwrap();
}

#[tokio::test]
async fn binary_forwards_a_real_request_then_stops() {
    let origin = HttpOrigin::start().await;
    let proxy_addr = free_addr();
    let path = write_config(
        "live",
        &valid_json(proxy_addr.port(), origin.addr.port()),
        0o600,
    );

    let (mut child, _rx) = spawn_and_wait_listening(&path);

    let mut client = connect(proxy_addr).await;
    send(
        &mut client,
        &format!(
            "GET http://origin.test:{}/ HTTP/1.1\r\nHost: origin.test:{}\r\nProxy-Authorization: {GOOD_AUTH}\r\nConnection: close\r\n\r\n",
            origin.addr.port(),
            origin.addr.port()
        ),
    )
    .await;
    let head = read_head(&mut client).await;
    assert_eq!(status_line(&head), 200, "binary forward: {head:?}");
    assert_eq!(origin.connections(), 1);

    child.kill().unwrap();
    let _ = child.wait();
    std::fs::remove_file(&path).unwrap();
}

#[cfg(unix)]
fn assert_signal_shutdown(name: &str, flag: &str) {
    let proxy_addr = free_addr();
    let path = write_config(name, &valid_json(proxy_addr.port(), 18443), 0o600);
    let (mut child, rx) = spawn_and_wait_listening(&path);

    // Deliver the signal the same way an operator or supervisor would. Using
    // `kill`(1) avoids adding a signal crate to the test dependencies.
    let sent = Command::new("kill")
        .args([flag, &child.id().to_string()])
        .status()
        .unwrap();
    assert!(sent.success(), "could not send {flag} to the binary");

    assert!(
        wait_for_line(&rx, "shutting down"),
        "{flag} did not reach the orderly shutdown path"
    );
    let status = wait_for_exit(&mut child, flag);
    assert!(
        status.success(),
        "{flag} must be handled and exit 0, got {status:?}"
    );
    std::fs::remove_file(&path).unwrap();
}

#[cfg(unix)]
#[test]
fn sigterm_triggers_orderly_shutdown() {
    assert_signal_shutdown("sigterm", "-TERM");
}

#[cfg(unix)]
#[test]
fn sigint_triggers_orderly_shutdown() {
    assert_signal_shutdown("sigint", "-INT");
}
