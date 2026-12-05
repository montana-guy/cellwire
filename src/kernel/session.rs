//! A running kernel: start it, connect to its five channels, know when it's ready,
//! and always shut it down. Nothing here waits forever: every wait has a deadline
//! and also watches for the kernel process dying.

use super::interrupt::OsInterrupt;
use super::Launcher;
use anyhow::{bail, Context, Result};
use jupyter_protocol::{ConnectionInfo, InterruptRequest, JupyterMessage, JupyterMessageContent,
                       KernelInfoReply, KernelInfoRequest, ShutdownRequest, Transport};
use jupyter_zmq_client::{ClientControlConnection, ClientHeartbeatConnection, ClientIoPubConnection,
                         ClientShellConnection};
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::process::{Child, Command};
use tokio::time::timeout;

pub const DEFAULT_STARTUP_TIMEOUT: Duration = Duration::from_secs(60);
const CHILD_POLL: Duration = Duration::from_millis(100);

pub struct Kernel {
    pub launcher: Launcher,
    pub info: Box<KernelInfoReply>,
    pub(crate) shell: ClientShellConnection,
    pub(crate) iopub: ClientIoPubConnection,
    pub(crate) control: ClientControlConnection,
    heartbeat: ClientHeartbeatConnection,
    pub(crate) session_id: String,
    /// Set once we've seen iopub traffic for one of our requests (see exec::ensure_iopub).
    pub(crate) iopub_ready: bool,
    os_interrupt: OsInterrupt,
    startup_timeout: Duration,
    child: Child,
    connection_file: PathBuf,
    stderr_log: PathBuf,
    /// How long `start` took from spawning the process to the kernel answering.
    pub startup: Duration,
}

impl Kernel {
    pub async fn start(launcher: Launcher) -> Result<Kernel> {
        Self::start_with_timeout(launcher, DEFAULT_STARTUP_TIMEOUT).await
    }

    pub async fn start_with_timeout(launcher: Launcher, startup_timeout: Duration) -> Result<Kernel> {
        let began = Instant::now();
        let localhost = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let ports = jupyter_zmq_client::peek_ports(localhost, 5).await.context("no free local ports")?;
        let info = ConnectionInfo {
            ip: localhost.to_string(),
            transport: Transport::TCP,
            shell_port: ports[0],
            iopub_port: ports[1],
            stdin_port: ports[2],
            control_port: ports[3],
            hb_port: ports[4],
            key: uuid::Uuid::new_v4().to_string(),
            signature_scheme: "hmac-sha256".into(),
            kernel_name: Some(launcher.name.clone()),
        };
        let id = uuid::Uuid::new_v4();
        let dir = std::env::temp_dir();
        let connection_file = dir.join(format!("cellwire-kernel-{id}.json"));
        let stderr_log = dir.join(format!("cellwire-kernel-{id}.log"));
        std::fs::write(&connection_file, serde_json::to_string(&info)?)?;

        let mut cmd = Command::new(&launcher.argv[0]);
        for arg in &launcher.argv[1..] {
            if arg == "{connection_file}" { cmd.arg(&connection_file); } else { cmd.arg(arg); }
        }
        // Created before spawning so the kernel inherits the Windows interrupt/parent handles.
        let os_interrupt = OsInterrupt::new()?;
        cmd.envs(launcher.env.iter().map(|(k, v)| (k, v)))
            .envs(os_interrupt.env())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&stderr_log)?)
            .kill_on_drop(true);
        let child = cmd.spawn().with_context(|| {
            format!("could not start the kernel `{}`: is that Python installed?", launcher.argv[0])
        });
        let mut child = match child {
            Ok(c) => c,
            Err(e) => {
                let _ = std::fs::remove_file(&connection_file);
                let _ = std::fs::remove_file(&stderr_log);
                return Err(e);
            }
        };
        let deadline = began + startup_timeout;

        // Connecting also blocks until the kernel listens (ZeroMQ retries for ~30 s),
        // so race it against the kernel dying and against our deadline.
        let session_id = uuid::Uuid::new_v4().to_string();
        let connect = connect_all(&info, &session_id);
        tokio::pin!(connect);
        let connected = loop {
            tokio::select! {
                r = &mut connect => break r,
                _ = tokio::time::sleep(CHILD_POLL) => {
                    let problem = match child.try_wait() {
                        Ok(Some(status)) => Some(format!("the kernel exited before it was ready ({status})")),
                        _ if Instant::now() >= deadline => Some(format!("the kernel didn't answer within {}s", startup_timeout.as_secs())),
                        _ => None,
                    };
                    if let Some(p) = problem {
                        break Err(anyhow::anyhow!(p));
                    }
                }
            }
        };
        let (shell, iopub, control, heartbeat) = match connected {
            Ok(c) => c,
            Err(e) => {
                let tail = read_tail(&stderr_log);
                let _ = child.kill().await;
                let _ = std::fs::remove_file(&connection_file);
                let _ = std::fs::remove_file(&stderr_log);
                return Err(if tail.is_empty() { e } else { e.context(format!("kernel output:\n{tail}")) });
            }
        };

        let mut kernel = Kernel {
            launcher,
            info: Box::new(placeholder_info()),
            shell,
            iopub,
            control,
            heartbeat,
            session_id: session_id.clone(),
            iopub_ready: false,
            os_interrupt,
            startup_timeout,
            child,
            connection_file,
            stderr_log,
            startup: Duration::ZERO,
        };
        // Ready = the kernel answers kernel_info. ZeroMQ queues our request until the
        // kernel binds its socket, so one request is enough; we just keep watching the process.
        match kernel.wait_ready(deadline, startup_timeout).await {
            Ok(info) => {
                kernel.info = info;
                kernel.startup = began.elapsed();
                Ok(kernel)
            }
            Err(e) => {
                let tail = kernel.stderr_tail();
                kernel.kill().await;
                Err(if tail.is_empty() { e } else { e.context(format!("kernel output:\n{tail}")) })
            }
        }
    }

    async fn wait_ready(&mut self, deadline: Instant, limit: Duration) -> Result<Box<KernelInfoReply>> {
        let request: JupyterMessage = KernelInfoRequest {}.into();
        let request_id = request.header.msg_id.clone();
        // Sending blocks until the kernel has bound its socket (up to ~30 s inside ZeroMQ),
        // so send in short slices and check for a dead process or the deadline in between.
        loop {
            if let Some(status) = self.child.try_wait()? {
                bail!("the kernel exited before it was ready ({status})");
            }
            if Instant::now() >= deadline {
                bail!("the kernel didn't answer within {}s", limit.as_secs());
            }
            match timeout(CHILD_POLL, self.shell.send(request.clone())).await {
                Ok(Ok(())) => break,
                Ok(Err(e)) => return Err(e.into()),
                Err(_) => continue,
            }
        }
        loop {
            if let Some(status) = self.child.try_wait()? {
                bail!("the kernel exited before it was ready ({status})");
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                bail!("the kernel didn't answer within {}s", limit.as_secs());
            }
            match timeout(CHILD_POLL.min(left), self.shell.read()).await {
                Err(_) => continue, // no message yet: check the process again
                Ok(Err(e)) => return Err(e.into()),
                Ok(Ok(msg)) => {
                    let ours = msg.parent_header.as_ref().is_some_and(|h| h.msg_id == request_id);
                    if let (true, JupyterMessageContent::KernelInfoReply(info)) = (ours, msg.content) {
                        return Ok(info);
                    }
                }
            }
        }
    }

    /// Is the kernel process running and answering its heartbeat?
    pub async fn is_alive(&mut self) -> bool {
        if !matches!(self.child.try_wait(), Ok(None)) {
            return false;
        }
        matches!(timeout(Duration::from_secs(3), self.heartbeat.single_heartbeat()).await, Ok(Ok(())))
    }

    pub fn pid(&self) -> Option<u32> {
        self.child.id()
    }

    /// Ask nicely, then insist: shutdown_request on the control channel, wait up to 5s
    /// for the process to exit, then kill it. Always cleans up our temp files.
    pub async fn shutdown(mut self) -> Result<()> {
        let req: JupyterMessage = ShutdownRequest { restart: false }.into();
        if timeout(Duration::from_secs(2), self.control.send(req)).await.is_ok() {
            if timeout(Duration::from_secs(5), self.child.wait()).await.is_err() {
                self.kill().await;
            }
        } else {
            self.kill().await;
        }
        self.cleanup();
        Ok(())
    }

    /// Polite interrupt: `interrupt_request` on the control channel. Works on Unix
    /// (the kernel SIGINTs itself); ipykernel on Windows replies "ok" but does nothing,
    /// so callers must judge success by the cell actually stopping.
    pub async fn interrupt_by_message(&mut self) {
        let mut m = JupyterMessage::new(InterruptRequest {}, None);
        m.header.session = self.session_id.clone();
        let _ = timeout(Duration::from_secs(1), self.control.send(m)).await;
    }

    /// OS-level interrupt: the Win32 interrupt event on Windows, SIGINT on Unix.
    pub fn interrupt_by_signal(&self) -> Result<()> {
        self.os_interrupt.signal(self.child.id())
    }

    /// Kill this kernel and start a fresh one with the same launcher. All state is lost.
    pub async fn restart(&mut self) -> Result<()> {
        self.kill().await;
        let fresh = Kernel::start_with_timeout(self.launcher.clone(), self.startup_timeout).await?;
        *self = fresh; // the old (already dead) kernel is dropped here
        Ok(())
    }

    async fn kill(&mut self) {
        let _ = self.child.kill().await;
        let _ = timeout(Duration::from_secs(5), self.child.wait()).await;
        self.cleanup();
    }

    fn cleanup(&self) {
        let _ = std::fs::remove_file(&self.connection_file);
        let _ = std::fs::remove_file(&self.stderr_log);
    }

    /// Last lines the kernel printed to stderr, for error messages.
    pub fn stderr_tail(&self) -> String {
        read_tail(&self.stderr_log)
    }

    pub fn connection_file(&self) -> &std::path::Path {
        &self.connection_file
    }

    /// Give the waiting loop in `exec` a way to sleep without hiding a dead kernel.
    pub(crate) fn child_exited(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }
}

impl std::fmt::Debug for Kernel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Kernel")
            .field("name", &self.launcher.name)
            .field("pid", &self.child.id())
            .field("implementation", &self.info.implementation)
            .field("startup", &self.startup)
            .finish_non_exhaustive()
    }
}

impl Drop for Kernel {
    fn drop(&mut self) {
        // kill_on_drop stops the process; make sure our temp files go too.
        let _ = self.child.start_kill();
        self.cleanup();
    }
}

type Channels = (ClientShellConnection, ClientIoPubConnection, ClientControlConnection, ClientHeartbeatConnection);

async fn connect_all(info: &ConnectionInfo, session_id: &str) -> Result<Channels> {
    let identity = jupyter_zmq_client::peer_identity_for_session(session_id)?;
    Ok((
        jupyter_zmq_client::create_client_shell_connection_with_identity(info, session_id, identity).await?,
        jupyter_zmq_client::create_client_iopub_connection(info, "", session_id).await?,
        jupyter_zmq_client::create_client_control_connection(info, session_id).await?,
        jupyter_zmq_client::create_client_heartbeat_connection(info).await?,
    ))
}

fn read_tail(path: &std::path::Path) -> String {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let lines: Vec<&str> = text.lines().filter(|l| !l.contains("running over TCP without encryption")).collect();
    lines[lines.len().saturating_sub(15)..].join("\n")
}

fn placeholder_info() -> KernelInfoReply {
    serde_json::from_value(serde_json::json!({
        "status": "ok", "protocol_version": "5.3", "implementation": "", "implementation_version": "",
        "language_info": {"name": "", "version": "", "mimetype": "", "file_extension": "",
                          "pygments_lexer": "", "codemirror_mode": "", "nbconvert_exporter": ""},
        "banner": "", "help_links": [], "debugger": false
    })).expect("valid placeholder kernel_info")
}
