//! Real-kernel tests. They need a Python with ipykernel:
//!   CELLWIRE_TEST_PYTHON=path/to/python cargo test --test kernel
//! Without it they print a note and pass, so `cargo test` works anywhere.

use cellwire::kernel::{Kernel, Launcher};
use std::time::{Duration, Instant};

fn test_python() -> Option<String> {
    let p = std::env::var("CELLWIRE_TEST_PYTHON").ok();
    if p.is_none() {
        eprintln!("skipping: set CELLWIRE_TEST_PYTHON to a Python with ipykernel to run real-kernel tests");
    }
    p
}

#[tokio::test]
async fn starts_answers_and_shuts_down_cleanly() {
    let Some(py) = test_python() else { return };
    let mut k = Kernel::start(Launcher::python(&py)).await.expect("kernel should start");
    assert_eq!(k.info.language_info.name, "python");
    assert!(k.is_alive().await, "heartbeat should answer");
    let conn = k.connection_file().to_path_buf();
    assert!(conn.exists());
    let pid = k.pid().expect("running kernel has a pid");
    eprintln!("kernel ready in {:?} ({} {})", k.startup, k.info.implementation, k.info.language_info.version);

    k.shutdown().await.unwrap();
    assert!(!conn.exists(), "connection file should be removed");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!process_running(pid), "kernel process {pid} should be gone");
}

#[tokio::test]
async fn dropping_a_kernel_kills_it() {
    let Some(py) = test_python() else { return };
    let k = Kernel::start(Launcher::python(&py)).await.unwrap();
    let pid = k.pid().unwrap();
    drop(k);
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert!(!process_running(pid), "kernel process {pid} should be killed on drop");
}

#[tokio::test]
async fn missing_python_fails_fast_with_a_clear_message() {
    let t = Instant::now();
    let err = Kernel::start(Launcher::python("C:/definitely/not/python.exe")).await.expect_err("must fail");
    assert!(t.elapsed() < Duration::from_secs(5));
    assert!(format!("{err:#}").contains("could not start the kernel"), "{err:#}");
}

#[tokio::test]
async fn kernel_that_dies_is_reported_quickly_not_after_the_timeout() {
    let Some(py) = test_python() else { return };
    // A "kernel" that prints an error and exits: we must notice in well under 60 s.
    let mut l = Launcher::python(&py);
    l.argv = vec![py.clone(), "-c".into(), "import sys; sys.stderr.write('boom: no ipykernel here\\n'); sys.exit(3)".into()];
    let t = Instant::now();
    let err = Kernel::start(l).await.expect_err("must fail");
    let msg = format!("{err:#}");
    assert!(t.elapsed() < Duration::from_secs(10), "took {:?}", t.elapsed());
    assert!(msg.contains("exited before it was ready"), "{msg}");
    assert!(msg.contains("boom: no ipykernel here"), "kernel stderr should be shown: {msg}");
}

#[tokio::test]
async fn unresponsive_kernel_hits_the_timeout() {
    let Some(py) = test_python() else { return };
    // Alive but never speaks the protocol.
    let mut l = Launcher::python(&py);
    l.argv = vec![py.clone(), "-c".into(), "import time; time.sleep(30)".into()];
    let t = Instant::now();
    let err = Kernel::start_with_timeout(l, Duration::from_secs(2)).await.expect_err("must time out");
    assert!(t.elapsed() < Duration::from_secs(8), "took {:?}", t.elapsed());
    assert!(format!("{err:#}").contains("didn't answer within 2s"));
}

#[tokio::test]
async fn unknown_kernelspec_explains_how_to_fix_it() {
    let err = Launcher::from_kernelspec("no-such-kernel-xyz").await.expect_err("must fail");
    let msg = format!("{err:#}");
    assert!(msg.contains("pip install ipykernel") && msg.contains("--python"), "{msg}");
}

fn process_running(pid: u32) -> bool {
    let out = std::process::Command::new("tasklist").args(["/FI", &format!("PID eq {pid}"), "/NH"]).output();
    match out {
        Ok(o) => String::from_utf8_lossy(&o.stdout).contains(&pid.to_string()),
        Err(_) => std::process::Command::new("kill").args(["-0", &pid.to_string()]).status().is_ok_and(|s| s.success()),
    }
}
