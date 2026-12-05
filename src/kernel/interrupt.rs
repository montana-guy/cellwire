//! OS-level interrupts, done the way jupyter_client does them.
//!
//! Windows: ipykernel ignores `interrupt_request` (it logs "Interrupt message not supported
//! on Windows" and still replies "ok"). Instead the parent creates an inheritable Win32 event,
//! passes it as JPY_INTERRUPT_EVENT, and signals it; a thread in the kernel then raises
//! KeyboardInterrupt in the running code. CTRL_C_EVENT is not used: it hits every process on
//! the console, cellwire included.
//!
//! Unix: SIGINT to the kernel's pid.
//!
//! Both: JPY_PARENT_PID lets the kernel notice if cellwire dies and exit too (no orphans).

use anyhow::Result;

pub(crate) struct OsInterrupt {
    #[cfg(windows)]
    event: usize,
    #[cfg(windows)]
    parent: usize,
}

#[cfg(windows)]
mod win {
    pub use windows_sys::Win32::Foundation::{CloseHandle, DuplicateHandle, DUPLICATE_SAME_ACCESS, HANDLE};
    pub use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    pub use windows_sys::Win32::System::Threading::{CreateEventW, GetCurrentProcess, SetEvent};
}

impl OsInterrupt {
    #[cfg(windows)]
    pub fn new() -> Result<Self> {
        use win::*;
        // SAFETY: plain Win32 calls with valid arguments; handles are closed in Drop.
        unsafe {
            let sa = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: std::ptr::null_mut(),
                bInheritHandle: 1,
            };
            let event = CreateEventW(&sa, 0, 0, std::ptr::null());
            anyhow::ensure!(!event.is_null(), "could not create the kernel interrupt event");
            let me = GetCurrentProcess();
            let mut parent: HANDLE = std::ptr::null_mut();
            let ok = DuplicateHandle(me, me, me, &mut parent, 0, 1, DUPLICATE_SAME_ACCESS);
            if ok == 0 {
                CloseHandle(event);
                anyhow::bail!("could not create the kernel's parent handle");
            }
            Ok(OsInterrupt { event: event as usize, parent: parent as usize })
        }
    }

    #[cfg(not(windows))]
    pub fn new() -> Result<Self> {
        Ok(OsInterrupt {})
    }

    /// Environment variables the kernel reads at startup.
    pub fn env(&self) -> Vec<(String, String)> {
        #[cfg(windows)]
        {
            vec![
                ("JPY_INTERRUPT_EVENT".into(), self.event.to_string()),
                ("IPY_INTERRUPT_EVENT".into(), self.event.to_string()), // older ipykernel name
                ("JPY_PARENT_PID".into(), self.parent.to_string()),
            ]
        }
        #[cfg(not(windows))]
        {
            vec![("JPY_PARENT_PID".into(), std::process::id().to_string())]
        }
    }

    /// Ask the kernel's OS to interrupt whatever it's running.
    pub fn signal(&self, pid: Option<u32>) -> Result<()> {
        #[cfg(windows)]
        {
            let _ = pid;
            // SAFETY: `event` is a live handle we created and own.
            let ok = unsafe { win::SetEvent(self.event as win::HANDLE) };
            anyhow::ensure!(ok != 0, "could not signal the kernel's interrupt event");
            Ok(())
        }
        #[cfg(unix)]
        {
            let pid = pid.ok_or_else(|| anyhow::anyhow!("the kernel has already exited"))?;
            // SAFETY: sending a signal to a pid we spawned.
            let rc = unsafe { libc::kill(pid as libc::pid_t, libc::SIGINT) };
            anyhow::ensure!(rc == 0, "could not send SIGINT to the kernel: {}", std::io::Error::last_os_error());
            Ok(())
        }
        #[cfg(not(any(windows, unix)))]
        {
            let _ = pid;
            anyhow::bail!("interrupting kernels isn't supported on this OS")
        }
    }
}

#[cfg(windows)]
impl Drop for OsInterrupt {
    fn drop(&mut self) {
        // SAFETY: both handles were created by us and are closed exactly once.
        unsafe {
            win::CloseHandle(self.event as win::HANDLE);
            win::CloseHandle(self.parent as win::HANDLE);
        }
    }
}
