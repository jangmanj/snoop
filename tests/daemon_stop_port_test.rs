//! Capture owns the lifetime of the daemon it starts, not other daemons.
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::time::{Duration, Instant};

#[path = "support/capture_process.rs"]
mod capture_process;
#[path = "support/port.rs"]
mod port;
use capture_process::{CaptureProcess, snoop};

fn listening(port: u16) -> bool {
    TcpStream::connect(("127.0.0.1", port)).is_ok()
}

#[test]
fn closing_one_capture_leaves_another_port_and_its_state_alone() {
    let home = tempfile::tempdir().unwrap();
    let (a, _a) = port::reserve();
    let (b, _b) = port::reserve();
    let first = CaptureProcess::start(home.path(), a, &home.path().join("logs-a"));
    let second = CaptureProcess::start(home.path(), b, &home.path().join("logs-b"));
    let state_file = home.path().join(".snoop/daemon-state.json");
    let state_b = std::fs::read(&state_file).unwrap();

    assert!(first.finish().success());
    assert!(!listening(a));
    assert!(listening(b));
    assert_eq!(std::fs::read(&state_file).unwrap(), state_b);
    assert!(second.finish().success());
    assert!(!listening(b));
    assert!(!state_file.exists());
}

#[test]
fn capture_refuses_a_port_held_by_something_other_than_snoop() {
    let home = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let out = snoop(home.path(), port, &home.path().join("logs"))
        .args(["capture", "--", "/bin/echo", "child should not run"])
        .output()
        .unwrap();

    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("choose an unused SNOOP_PORT"));
    assert!(listening(port));
}

#[test]
fn capture_leaves_a_reused_proxy_running_and_rejects_a_profile_mismatch() {
    let home = tempfile::tempdir().unwrap();
    let logs = home.path().join("logs");
    let (port, _reservation) = port::reserve();
    let owner = CaptureProcess::start(home.path(), port, &logs);
    let matching = snoop(home.path(), port, &logs)
        .args(["capture", "--targets", "full", "--", "/bin/true"])
        .output()
        .unwrap();
    assert!(
        matching.status.success(),
        "{}",
        String::from_utf8_lossy(&matching.stderr)
    );
    assert!(
        listening(port),
        "a reused daemon is not owned by the second capture"
    );

    let mismatch = snoop(home.path(), port, &logs)
        .args([
            "capture",
            "--targets",
            "shape",
            "--",
            "/bin/echo",
            "child should not run",
        ])
        .output()
        .unwrap();
    assert!(!mismatch.status.success());
    assert!(mismatch.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&mismatch.stderr).contains("proxy is recording full"),
        "{}",
        String::from_utf8_lossy(&mismatch.stderr)
    );
    assert!(listening(port));
    assert!(owner.finish().success());
    assert!(!listening(port));
}

/// The port a capture was given, read from `<logs>/<port>/<run id>/`.
fn capture_port(logs: &Path) -> u16 {
    let is_run = |e: std::fs::DirEntry| e.file_name().to_string_lossy().starts_with("run_");
    std::fs::read_dir(logs)
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter(|entry| entry.path().is_dir())
        .find(|entry| {
            std::fs::read_dir(entry.path())
                .unwrap()
                .any(|e| is_run(e.unwrap()))
        })
        .and_then(|entry| entry.file_name().to_str()?.parse().ok())
        .expect("the capture's own log root holds its run")
}

#[test]
fn overlapping_captures_share_no_proxy_log_root_or_profile() {
    let home = tempfile::tempdir().unwrap();
    let start = |name: &str, targets: &str| {
        let logs = home.path().join(name);
        let mut cmd = snoop(home.path(), 0, &logs);
        cmd.env_remove("SNOOP_PORT");
        let process = CaptureProcess::spawn(cmd, targets);
        (process, capture_port(&logs))
    };
    let (first, a) = start("a", "full");
    let (second, b) = start("b", "shape");
    let (mut third, c) = start("c", "full");

    // The one that started first ends first; the others keep their proxies.
    assert!(first.finish().success());
    assert!(!listening(a));
    assert!(listening(b) && listening(c));

    // A killed capture runs no cleanup, and its proxy stops anyway.
    third.0.kill().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while listening(c) {
        assert!(Instant::now() < deadline, "the proxy outlived its capture");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(listening(b));
    assert!(second.finish().success());
    assert!(!listening(b));
    assert!(!home.path().join(".snoop/daemon-state.json").exists());
}
