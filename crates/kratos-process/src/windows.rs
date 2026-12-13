use std::io;
use std::mem::size_of;
use std::process::ExitStatus;
use std::sync::Mutex;

use tokio::process::{Child, Command};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_SUSPENDED, GetCurrentProcess, OpenThread, ResumeThread,
    THREAD_SUSPEND_RESUME,
};

const ENDED_BY_OWNER: u32 = 1;

static CONTAINED: Mutex<bool> = Mutex::new(false);

#[allow(
    unsafe_code,
    reason = "AssignProcessToJobObject has no safe wrapper in std"
)]
pub fn contain_current_process() -> io::Result<()> {
    let mut contained = CONTAINED
        .lock()
        .map_err(|_| io::Error::other("the process containment lock is poisoned"))?;
    if *contained {
        return Ok(());
    }
    let job = new_job()?;
    if unsafe { AssignProcessToJobObject(job.0, GetCurrentProcess()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    keep_open_until_this_process_exits(job);
    *contained = true;
    Ok(())
}

fn keep_open_until_this_process_exits(job: OwnedHandle) {
    std::mem::forget(job);
}

#[derive(Debug)]
pub(crate) struct Tree {
    job: OwnedHandle,
}

impl Tree {
    pub(crate) fn spawn(command: &mut Command) -> io::Result<(Tree, Child)> {
        if !*CONTAINED
            .lock()
            .map_err(|_| io::Error::other("the process containment lock is poisoned"))?
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "call contain_current_process before spawning an owned child",
            ));
        }
        let job = new_job()?;
        command.creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW);
        let mut child = command.spawn()?;
        if let Err(error) = join_and_resume(&job, &child) {
            let _ = child.start_kill();
            return Err(error);
        }
        Ok((Tree { job }, child))
    }

    #[allow(unsafe_code, reason = "TerminateJobObject has no safe wrapper in std")]
    pub(crate) fn end(&mut self) -> io::Result<()> {
        if unsafe { TerminateJobObject(self.job.0, ENDED_BY_OWNER) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub(crate) async fn wait(&mut self, child: &mut Child) -> io::Result<ExitStatus> {
        child.wait().await
    }
}

#[allow(
    unsafe_code,
    reason = "CreateJobObjectW and SetInformationJobObject have no safe wrappers in std"
)]
fn new_job() -> io::Result<OwnedHandle> {
    let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if job.is_null() {
        return Err(io::Error::last_os_error());
    }
    let job = OwnedHandle(job);
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    let set = unsafe {
        SetInformationJobObject(
            job.0,
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    };
    if set == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(job)
}

#[allow(
    unsafe_code,
    reason = "AssignProcessToJobObject has no safe wrapper in std"
)]
fn join_and_resume(job: &OwnedHandle, child: &Child) -> io::Result<()> {
    let process = child
        .raw_handle()
        .ok_or_else(|| io::Error::other("the child exited before it joined its job"))?;
    if unsafe { AssignProcessToJobObject(job.0, process.cast()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let id = child
        .id()
        .ok_or_else(|| io::Error::other("the child exited before it started"))?;
    resume_threads(id)
}

#[allow(
    unsafe_code,
    reason = "ToolHelp thread snapshot APIs have no safe wrapper in std"
)]
fn resume_threads(process_id: u32) -> io::Result<()> {
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let snapshot = OwnedHandle(snapshot);
    let mut entry = THREADENTRY32 {
        dwSize: size_of::<THREADENTRY32>() as u32,
        cntUsage: 0,
        th32ThreadID: 0,
        th32OwnerProcessID: 0,
        tpBasePri: 0,
        tpDeltaPri: 0,
        dwFlags: 0,
    };
    let mut resumed = 0;
    let mut found = unsafe { Thread32First(snapshot.0, &raw mut entry) } != 0;
    while found {
        if entry.th32OwnerProcessID == process_id {
            resume_thread(entry.th32ThreadID)?;
            resumed += 1;
        }
        found = unsafe { Thread32Next(snapshot.0, &raw mut entry) } != 0;
    }
    if resumed == 0 {
        return Err(io::Error::other(format!(
            "found no thread of process {process_id} to resume"
        )));
    }
    Ok(())
}

#[allow(
    unsafe_code,
    reason = "OpenThread and ResumeThread have no safe wrappers in std"
)]
fn resume_thread(thread_id: u32) -> io::Result<()> {
    let thread = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, thread_id) };
    if thread.is_null() {
        return Err(io::Error::last_os_error());
    }
    let thread = OwnedHandle(thread);
    if unsafe { ResumeThread(thread.0) } == u32::MAX {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[derive(Debug)]
struct OwnedHandle(HANDLE);

#[allow(
    unsafe_code,
    reason = "Win32 job and snapshot HANDLEs are safe to send across threads until closed"
)]
unsafe impl Send for OwnedHandle {}
#[allow(
    unsafe_code,
    reason = "Win32 job and snapshot HANDLEs have no unsynchronized interior mutation"
)]
unsafe impl Sync for OwnedHandle {}

impl Drop for OwnedHandle {
    #[allow(unsafe_code, reason = "CloseHandle has no safe wrapper in std")]
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}
