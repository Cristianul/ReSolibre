//! Native Windows child pipes. Only the demux thread reads the overlapped pipe.

use super::Source;
use crate::platform;
use std::io::{self, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOB_OBJECT_LIMIT_PROCESS_MEMORY, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectExtendedLimitInformation, SetInformationJobObject,
};

pub(super) struct Channel {
    child: Child,
    _job: OwnedHandle,
    startup: Option<JoinHandle<()>>,
    pub reader: Mutex<platform::PipeReader>,
    pub writer: Arc<ChildStdin>,
}

impl Channel {
    /// Launch the private embedded Python runtime beside the player, with no shell or PATH lookup.
    pub fn start(packet: Vec<u8>) -> io::Result<Self> {
        let (reader, output) = platform::output_pipe()?;
        let mut command = platform::helper(r"network\python");
        command.env_clear();
        for key in ["SystemRoot", "WINDIR"] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        // The combined adapters exceed the Windows command line limit. Send the
        // trusted program before the request on the same private binary pipe.
        let bootstrap = format!(
            "import sys; exec(sys.stdin.buffer.read({}))",
            super::READER.len()
        );
        let mut child = command
            .args(["-I", "-S", "-c", &bootstrap])
            .stdin(Stdio::piped())
            .stdout(output)
            .stderr(Stdio::null())
            .spawn()?;
        let job = match bound_process(&child) {
            Ok(job) => job,
            Err(error) => {
                Source::reap(&mut child);
                return Err(error);
            }
        };
        let Some(input) = child.stdin.take() else {
            Source::reap(&mut child);
            return Err(io::ErrorKind::BrokenPipe.into());
        };
        let writer = Arc::new(input);
        let initial = writer.clone();
        // A long Unicode path can exceed the stdin pipe buffer. Never wait for Python on transport.
        let startup = thread::Builder::new()
            .name("network-start".into())
            .spawn(move || {
                // A failed bootstrap is reported by the bounded header read.
                if initial.as_ref().write_all(super::READER.as_bytes()).is_ok() {
                    let _ = initial.as_ref().write_all(&packet);
                }
            });
        match startup {
            Ok(startup) => Ok(Self {
                child,
                _job: job,
                reader: Mutex::new(reader),
                writer,
                startup: Some(startup),
            }),
            Err(error) => {
                Source::reap(&mut child);
                Err(error)
            }
        }
    }

    /// Reap the child first to release a pending stdin write before joining the sender.
    pub fn stop(&mut self) {
        Source::reap(&mut self.child);
        if let Some(startup) = self.startup.take() {
            let _ = startup.join();
        }
    }
}

/// Limit native allocations before passing an address or password to the Windows process.
fn bound_process(child: &Child) -> io::Result<OwnedHandle> {
    // SAFETY: null name and attributes request a private, non-inheritable job.
    let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: this new handle is owned exclusively by the registration.
    let job = unsafe { OwnedHandle::from_raw_handle(handle) };
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
        ProcessMemoryLimit: 256 << 20,
        ..Default::default()
    };
    limits.BasicLimitInformation.LimitFlags =
        JOB_OBJECT_LIMIT_PROCESS_MEMORY | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: the initialized structure and both handles remain live throughout both calls.
    let assigned = unsafe {
        SetInformationJobObject(
            handle,
            JobObjectExtendedLimitInformation,
            std::ptr::from_ref(&limits).cast(),
            size_of_val(&limits) as u32,
        ) != 0
            && AssignProcessToJobObject(handle, child.as_raw_handle()) != 0
    };
    if !assigned {
        return Err(io::Error::last_os_error());
    }
    Ok(job)
}
