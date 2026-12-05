//! Per-cell time limits on a real kernel. Needs CELLWIRE_TEST_PYTHON; skipped otherwise.

use cellwire::exec::{CellStatus, ExecOptions, TimedOut};
use cellwire::kernel::{Kernel, Launcher};
use std::time::{Duration, Instant};

async fn kernel() -> Option<Kernel> {
    let Ok(py) = std::env::var("CELLWIRE_TEST_PYTHON") else {
        eprintln!("skipping: set CELLWIRE_TEST_PYTHON to a Python with ipykernel");
        return None;
    };
    Some(Kernel::start(Launcher::python(py)).await.expect("kernel should start"))
}

fn limit(secs: u64) -> ExecOptions {
    ExecOptions { timeout: Some(Duration::from_secs(secs)), interrupt_grace: Duration::from_secs(2) }
}

#[tokio::test]
async fn runaway_loop_is_interrupted_and_the_kernel_keeps_its_variables() {
    let Some(mut k) = kernel().await else { return };
    k.execute("survivor = 'still here'").await.unwrap();
    let pid_before = k.pid();

    let t = Instant::now();
    let r = k.execute_with("print('starting')\nx = 0\nwhile True:\n    x += 1", limit(2)).await.unwrap();
    let took = t.elapsed();
    eprintln!("runaway loop returned after {took:?}: {:?}", r.timed_out);

    // Windows: interrupt_request is a no-op in ipykernel, so the OS interrupt does it.
    // Unix: the message route already works.
    let expected = if cfg!(windows) { TimedOut::InterruptedBySignal } else { TimedOut::InterruptedByMessage };
    assert_eq!(r.timed_out, Some(expected));
    assert!(took < Duration::from_secs(8), "took {took:?}");
    assert!(matches!(&r.status, CellStatus::Error { ename, .. } if ename == "KeyboardInterrupt"), "{:?}", r.status);
    assert_eq!(r.stream("stdout"), "starting\n", "output from before the timeout is kept");
    assert!(r.outputs.iter().any(|o| o["output_type"] == "error"), "traceback is captured");

    // Same kernel, variables intact.
    let next = k.execute("print('still alive')\nprint(survivor)").await.unwrap();
    assert_eq!(next.stream("stdout"), "still alive\nstill here\n");
    assert_eq!(k.pid(), pid_before, "an interrupt must not restart the kernel");
    k.shutdown().await.unwrap();
}

#[tokio::test]
async fn sleep_60_with_a_2s_limit_never_hangs_and_the_next_cell_runs() {
    let Some(mut k) = kernel().await else { return };
    let t = Instant::now();
    let r = k.execute_with("import time\nprint('starting')\ntime.sleep(60)\nprint('never')", limit(2)).await.unwrap();
    let took = t.elapsed();
    eprintln!("sleep(60) returned after {took:?}: {:?}", r.timed_out);

    assert!(took < Duration::from_secs(20), "took {took:?}");
    assert!(matches!(r.status, CellStatus::Error { .. }));
    assert_eq!(r.stream("stdout"), "starting\n");
    if cfg!(windows) {
        // CPython on Windows can't wake time.sleep() for an interrupt (jupyter_client can't
        // either: measured 15 s+ with no effect), so cellwire escalates to a restart.
        assert_eq!(r.timed_out, Some(TimedOut::KernelRestarted));
    } else {
        assert!(matches!(r.timed_out, Some(TimedOut::InterruptedByMessage | TimedOut::InterruptedBySignal)));
    }
    let next = k.execute("print(\"still alive\")").await.unwrap();
    assert_eq!(next.status, CellStatus::Ok);
    assert_eq!(next.stream("stdout"), "still alive\n");
    k.shutdown().await.unwrap();
}

#[tokio::test]
async fn cell_that_swallows_interrupts_gets_a_fresh_kernel() {
    let Some(mut k) = kernel().await else { return };
    k.execute("lost = 1").await.unwrap();
    let pid_before = k.pid();

    let stubborn = "import time\nprint('stubborn')\nwhile True:\n    try:\n        time.sleep(0.05)\n    except KeyboardInterrupt:\n        pass";
    let t = Instant::now();
    let r = k.execute_with(stubborn, limit(2)).await.unwrap();
    let took = t.elapsed();
    eprintln!("stubborn cell returned after {took:?}: {:?}", r.timed_out);

    assert_eq!(r.timed_out, Some(TimedOut::KernelRestarted));
    assert!(matches!(&r.status, CellStatus::Error { ename, .. } if ename == "CellTimeoutError"));
    assert_eq!(r.stream("stdout"), "stubborn\n", "output from before the timeout is kept");
    // 2 s limit + 2 s message grace + 2 s signal grace + a kernel restart.
    assert!(took < Duration::from_secs(20), "took {took:?}");

    // Fresh kernel: it works, but the old variables are gone.
    assert_ne!(k.pid(), pid_before, "should be a new kernel process");
    let next = k.execute("print('still alive')").await.unwrap();
    assert_eq!(next.stream("stdout"), "still alive\n");
    let gone = k.execute("lost").await.unwrap();
    assert!(matches!(&gone.status, CellStatus::Error { ename, .. } if ename == "NameError"));
    k.shutdown().await.unwrap();
}

#[tokio::test]
async fn fast_cells_are_untouched_and_no_limit_means_no_limit() {
    let Some(mut k) = kernel().await else { return };
    let r = k.execute_with("print('quick')", limit(2)).await.unwrap();
    assert_eq!(r.timed_out, None);
    assert_eq!(r.status, CellStatus::Ok);
    let none = ExecOptions { timeout: None, ..ExecOptions::default() };
    let r = k.execute_with("import time; time.sleep(3); print('done')", none).await.unwrap();
    assert_eq!(r.timed_out, None);
    assert_eq!(r.stream("stdout"), "done\n");
    k.shutdown().await.unwrap();
}
