//! Bound a local MCP program and its descendants to the supervisor lifetime.
use std::{
    io,
    process::{Child, Command},
};

#[cfg(windows)]
pub(super) fn prepare(cmd: &mut Command) -> io::Result<()> {
    use std::os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    };
    use windows_sys::Win32::System::{
        JobObjects::*,
        Threading::{CREATE_NO_WINDOW, GetCurrentProcess},
    };
    cmd.creation_flags(CREATE_NO_WINDOW);
    // Assign this dedicated helper before spawning so even a fast child
    // cannot create an unmanaged descendant before the job is installed.
    // SAFETY: null attributes create an unnamed, non-inheritable job handle.
    let raw = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: sole owner of the newly allocated handle.
    let job = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: job is live and limits has the declared native layout and size.
    let assigned = unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            std::ptr::from_ref(&limits).cast(),
            std::mem::size_of_val(&limits) as u32,
        ) != 0
            && AssignProcessToJobObject(job.as_raw_handle(), GetCurrentProcess()) != 0
    };
    if !assigned {
        return Err(io::Error::last_os_error());
    }
    // The OS closes this handle on supervisor exit, including forced exit.
    // Dropping it earlier would also terminate the supervisor itself.
    std::mem::forget(job);
    Ok(())
}

#[cfg(unix)]
static STOP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(unix)]
extern "C" fn terminate(_: libc::c_int) {
    STOP.store(true, std::sync::atomic::Ordering::Relaxed);
}

pub(super) fn interrupted() -> bool {
    #[cfg(unix)]
    {
        STOP.load(std::sync::atomic::Ordering::Relaxed)
    }
    #[cfg(windows)]
    {
        false
    }
}

#[cfg(unix)]
pub(super) fn prepare(cmd: &mut Command) -> io::Result<()> {
    use std::os::unix::process::CommandExt;
    // Keep the supervisor alive long enough to stop its group even when a
    // blocked write prevents the forwarding thread from seeing pipe EOF.
    // SAFETY: this dedicated helper installs a static signal handler before
    // spawning any threads. The handler only performs an atomic store.
    if unsafe { libc::signal(libc::SIGTERM, terminate as *const () as libc::sighandler_t) }
        == libc::SIG_ERR
    {
        return Err(io::Error::last_os_error());
    }
    cmd.process_group(0);
    Ok(())
}

pub(super) fn stop(child: &mut Child) {
    #[cfg(unix)]
    if let Ok(pid) = i32::try_from(child.id()) {
        // SAFETY: prepare created a separate group with this child as leader.
        if pid > 1 {
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}
