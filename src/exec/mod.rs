//! Run one cell on a kernel and collect everything it produces.
//!
//! The protocol: send `execute_request` on shell. The kernel then publishes on iopub
//! `status: busy` → outputs (stream, display_data, execute_result, error, …) → `status: idle`,
//! and answers on shell with `execute_reply`. A cell is finished only when BOTH the idle
//! status and the reply for THIS request have arrived; they travel on different sockets,
//! so either can come first. Messages for any other request are ignored.
//!
//! Timeouts escalate, and each step is judged by whether the cell actually stops
//! (ipykernel on Windows answers interrupt_request with "ok" while doing nothing):
//! 1. `interrupt_request` on control  2. OS interrupt (Win32 event / SIGINT)
//! 3. kill the kernel, start a fresh one, report the cell as timed out.

pub mod outputs;

use crate::kernel::Kernel;
use anyhow::{bail, Result};
use jupyter_protocol::{ExecuteRequest, ExecutionState, JupyterMessage, JupyterMessageContent,
                       KernelInfoRequest, ReplyStatus};
use outputs::Collector;
use serde_json::Value;
use std::time::{Duration, Instant};
use tokio::time::timeout;

pub use outputs::Image;

const TICK: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, PartialEq)]
pub enum CellStatus {
    Ok,
    /// The cell raised; outputs contain the full traceback.
    Error { ename: String, evalue: String },
    /// The kernel skipped it (an earlier cell in the same request failed).
    Aborted,
}

#[derive(Debug, Clone)]
pub struct CellResult {
    pub status: CellStatus,
    pub execution_count: Option<i64>,
    /// nbformat v4 output objects, ready for `Notebook::set_outputs`.
    pub outputs: Vec<Value>,
    /// Decoded images (PNG, JPEG, GIF) from display_data / execute_result, in order.
    pub images: Vec<Image>,
    pub duration: Duration,
    /// Set if the cell hit its time limit.
    pub timed_out: Option<TimedOut>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimedOut {
    /// Stopped by `interrupt_request`; the kernel and its variables survive.
    InterruptedByMessage,
    /// Stopped by the OS-level interrupt; the kernel and its variables survive.
    InterruptedBySignal,
    /// Ignored every interrupt: the kernel was killed and replaced. All variables are gone.
    KernelRestarted,
}

#[derive(Debug, Clone, Copy)]
pub struct ExecOptions {
    /// Per-cell time limit. `None` = no limit.
    pub timeout: Option<Duration>,
    /// How long each interrupt step gets to stop the cell before escalating.
    pub interrupt_grace: Duration,
}

impl Default for ExecOptions {
    fn default() -> Self {
        ExecOptions { timeout: Some(Duration::from_secs(30)), interrupt_grace: Duration::from_secs(2) }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Running,
    AskedByMessage,
    AskedBySignal,
}

impl CellResult {
    /// Everything the cell printed to `name` ("stdout" or "stderr").
    pub fn stream(&self, name: &str) -> String {
        self.outputs.iter()
            .filter(|o| o["output_type"] == "stream" && o["name"] == name)
            .map(|o| crate::nbformat::joined_text(&o["text"]))
            .collect()
    }
}

impl Kernel {
    /// Run `code` with the default options (30 s limit).
    pub async fn execute(&mut self, code: &str) -> Result<CellResult> {
        self.execute_with(code, ExecOptions::default()).await
    }

    /// Run `code` and wait until the kernel is completely done with it, or until the
    /// time limit forces it to stop (see the module docs for the escalation).
    pub async fn execute_with(&mut self, code: &str, opts: ExecOptions) -> Result<CellResult> {
        self.ensure_iopub().await?;
        let started = Instant::now();
        let mut req = ExecuteRequest::new(code.to_string());
        // No typed input: `input()` raises StdinNotImplementedError instead of waiting forever.
        req.allow_stdin = false;
        let msg = self.request(req.into());
        let msg_id = msg.header.msg_id.clone();
        self.send_shell(msg).await?;

        let mut collect = Collector::default();
        let mut idle = false;
        let mut reply: Option<(ReplyStatus, Option<i64>)> = None;
        let mut phase = Phase::Running;
        let mut deadline = opts.timeout.map(|t| started + t);

        while !(idle && reply.is_some()) {
            if self.child_exited() {
                bail!("the kernel died while running this cell{}", tail(self));
            }
            if deadline.is_some_and(|d| Instant::now() >= d) {
                match phase {
                    Phase::Running => {
                        self.interrupt_by_message().await;
                        phase = Phase::AskedByMessage;
                    }
                    Phase::AskedByMessage => {
                        self.interrupt_by_signal()?;
                        phase = Phase::AskedBySignal;
                    }
                    Phase::AskedBySignal => {
                        return self.give_up(collect, started, opts).await;
                    }
                }
                deadline = Some(Instant::now() + opts.interrupt_grace);
            }
            tokio::select! {
                m = self.iopub.read() => {
                    let m = m?;
                    if !is_child_of(&m, &msg_id) { continue; }
                    match m.content {
                        JupyterMessageContent::Status(s) => {
                            if s.execution_state == ExecutionState::Idle { idle = true; }
                        }
                        other => collect.push(other),
                    }
                }
                m = self.shell.read() => {
                    let m = m?;
                    if !is_child_of(&m, &msg_id) { continue; }
                    if let JupyterMessageContent::ExecuteReply(r) = m.content {
                        reply = Some((r.status, Some(r.execution_count.value() as i64)));
                    }
                }
                _ = tokio::time::sleep(TICK) => {} // re-check the kernel is alive
            }
        }

        let (status, count) = reply.expect("loop exits only with a reply");
        let (outputs, images, error) = collect.finish();
        let status = match status {
            ReplyStatus::Ok => CellStatus::Ok,
            ReplyStatus::Error => {
                let (ename, evalue) = error.unwrap_or_default();
                CellStatus::Error { ename, evalue }
            }
            _ => CellStatus::Aborted,
        };
        let timed_out = match phase {
            Phase::Running => None,
            Phase::AskedByMessage => Some(TimedOut::InterruptedByMessage),
            Phase::AskedBySignal => Some(TimedOut::InterruptedBySignal),
        };
        Ok(CellResult { status, execution_count: count, outputs, images, duration: started.elapsed(), timed_out })
    }

    /// The cell ignored every interrupt: replace the kernel and report a timeout error,
    /// keeping whatever the cell printed before it got stuck.
    async fn give_up(&mut self, mut collect: Collector, started: Instant, opts: ExecOptions) -> Result<CellResult> {
        let limit = opts.timeout.map(|t| t.as_secs_f64()).unwrap_or_default();
        let evalue = format!("the cell ran longer than {limit}s and ignored interrupts, \
                              so the kernel was restarted; all variables were lost");
        collect.push_error("CellTimeoutError", &evalue, vec![format!("CellTimeoutError: {evalue}")]);
        self.restart().await?;
        let (outputs, images, _) = collect.finish();
        Ok(CellResult {
            status: CellStatus::Error { ename: "CellTimeoutError".into(), evalue },
            execution_count: None,
            outputs,
            images,
            duration: started.elapsed(),
            timed_out: Some(TimedOut::KernelRestarted),
        })
    }

    /// ZeroMQ PUB/SUB "slow joiner": a fresh iopub subscription can silently miss the first
    /// messages. Before the first cell, ping the kernel until we actually see its iopub traffic.
    async fn ensure_iopub(&mut self) -> Result<()> {
        if self.iopub_ready {
            return Ok(());
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            let ping = self.request(KernelInfoRequest {}.into());
            let id = ping.header.msg_id.clone();
            self.send_shell(ping).await?;
            let round = Instant::now() + Duration::from_millis(500);
            while Instant::now() < round {
                match timeout(TICK, self.iopub.read()).await {
                    Ok(Ok(m)) if is_child_of(&m, &id) => {
                        self.iopub_ready = true;
                        self.drain_shell().await;
                        return Ok(());
                    }
                    Ok(Err(e)) => return Err(e.into()),
                    _ => {}
                }
            }
            if self.child_exited() {
                bail!("the kernel died{}", tail(self));
            }
        }
        bail!("the kernel's output channel never connected (no messages within 10 s)")
    }

    /// Discard replies to our iopub pings so they don't sit in the shell queue.
    async fn drain_shell(&mut self) {
        while let Ok(Ok(_)) = timeout(Duration::from_millis(50), self.shell.read()).await {}
    }

    /// New message tagged with this client's session id.
    fn request(&self, content: JupyterMessageContent) -> JupyterMessage {
        let mut m = JupyterMessage::new(content, None);
        m.header.session = self.session_id.clone();
        m
    }

    /// Send on shell without ever blocking forever.
    async fn send_shell(&mut self, msg: JupyterMessage) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match timeout(TICK, self.shell.send(msg.clone())).await {
                Ok(r) => return Ok(r?),
                Err(_) if self.child_exited() => bail!("the kernel died{}", tail(self)),
                Err(_) if Instant::now() >= deadline => bail!("the kernel stopped accepting requests"),
                Err(_) => continue,
            }
        }
    }
}

fn is_child_of(m: &JupyterMessage, msg_id: &str) -> bool {
    m.parent_header.as_ref().is_some_and(|h| h.msg_id == msg_id)
}

fn tail(k: &Kernel) -> String {
    let t = k.stderr_tail();
    if t.is_empty() { String::new() } else { format!(". Kernel output:\n{t}") }
}
