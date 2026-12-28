//! Stopping one process, because the interface is allowed to ask for it.
//!
//! A file cleaner that can list what is running can also be asked to stop what
//! is running, and the ask is honest: a hung app is the reason people open a
//! dashboard at all. The two halves of the job are not equally interesting.
//!
//! The *how* is boring and short. Unix sends `SIGKILL`; Windows opens the
//! process for `PROCESS_TERMINATE` and calls `TerminateProcess`. Both are the
//! same promise — this process stops now and saves nothing — which is why the
//! interface calls it a forced stop on every platform instead of a polite quit
//! it did not perform.
//!
//! The *whether* is where the damage is, so it is answered twice. First here,
//! by rule: squid never stops itself, never stops the first process of the
//! machine, and on Windows never stops the handful of processes a boot rests
//! on. Those rules exist because the OS does not enforce all of them. An
//! unelevated process on macOS cannot reach `WindowServer` anyway, but an
//! elevated `squid` on Windows *can* open `csrss.exe` for termination, and the
//! reward for one misplaced Enter is a machine that reboots without asking. A
//! guard that costs six names is cheaper than that conversation.
//!
//! Then by the operating system, whose answer is the only one that carries any
//! authority about this user, this token, this moment. The reason it says no is
//! kept: `EPERM` and `ERROR_ACCESS_DENIED` mean "you are not that user", which
//! tells the reader to reach for an elevated terminal, while `ESRCH` means the
//! process already left on its own, which asks for nothing at all. Guessing one
//! message for both is how a tool teaches people to distrust its errors.
//!
//! Note that this module answers for a pid and nothing else. Whether the pid in
//! front of the user is still the process they read the name of is a question
//! about the sample that produced it, and it is asked where the samples live
//! (`squid_stats::Sampler::stop`).

use std::fmt;

/// The rule that stands between squid and a process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OffLimits {
    /// The process is this squid. Stopping it would end the answer along with
    /// the question.
    Itself,
    /// The first process of the machine: the kernel and `init`/`launchd` on
    /// unix, the System Idle Process and `System` on Windows.
    First,
    /// A Windows process the session or the boot depends on, named here so the
    /// message can say which.
    Boot(&'static str),
}

impl OffLimits {
    /// The rule in English, for logs and for the command line. The interface
    /// translates the *rule*, not this sentence, so that one rule cannot drift
    /// into two wordings.
    pub fn reason(self) -> &'static str {
        match self {
            OffLimits::Itself => "this is squid itself",
            OffLimits::First => "the first process of the machine",
            OffLimits::Boot(name) => name,
        }
    }
}

/// Why a process was not stopped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StopError {
    /// It was already gone: either it exited between the list being drawn and
    /// the key being pressed, or the pid now belongs to something else.
    Gone { pid: u32 },
    /// A rule in this module declined, before anything was attempted.
    Refused(OffLimits),
    /// The operating system refused, in its own words.
    Denied { reason: String },
}

impl fmt::Display for StopError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StopError::Gone { pid } => write!(f, "process {pid} is no longer running"),
            StopError::Refused(rule) => write!(f, "refused: {}", rule.reason()),
            StopError::Denied { reason } => f.write_str(reason),
        }
    }
}

impl std::error::Error for StopError {}

/// The processes a Windows session cannot afford to lose, without their
/// extension. `svchost` is deliberately absent: it hosts services a user may
/// genuinely need to restart, and the machine survives it.
#[cfg(windows)]
const CRITICAL: [&str; 6] = ["csrss", "smss", "wininit", "services", "lsass", "winlogon"];

/// The half of the rule a pid answers on its own, before anything is read
/// about it.
///
/// Split from [`refusal`] because the two halves get asked at different moments:
/// this one is asked of the number the interface is holding, where the name
/// rule needs the process that is really behind the number. A process that is
/// off limits should be refused as that, rather than reported as missing merely
/// because no listing happened to describe it.
pub fn pid_refusal(pid: u32) -> Option<OffLimits> {
    if pid == std::process::id() {
        return Some(OffLimits::Itself);
    }
    // Unix: 0 is the kernel, 1 is init. Windows: 0 is the System Idle Process
    // and 4 is the System process, and both show up in a memory-sorted list.
    if pid <= 1 || (cfg!(windows) && pid == 4) {
        return Some(OffLimits::First);
    }
    None
}

/// Which rule declines this process, if one does.
///
/// `name` is what the process calls itself, which is the only thing the user
/// read. The comparison is on the extensionless stem because a listing may or
/// may not carry `.exe` depending on where it was taken from.
pub fn refusal(pid: u32, name: &str) -> Option<OffLimits> {
    if let Some(rule) = pid_refusal(pid) {
        return Some(rule);
    }
    // The name decides anything only on Windows, where a process is named as
    // firmly as it is numbered. Taking it anyway keeps one question — "may this
    // pid be stopped" — answerable from one place on every platform.
    let _ = &name;
    #[cfg(windows)]
    {
        let stem = name
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or(name)
            .to_lowercase();
        let stem = stem.strip_suffix(".exe").unwrap_or(&stem);
        if let Some(found) = CRITICAL.iter().copied().find(|critical| *critical == stem) {
            return Some(OffLimits::Boot(found));
        }
    }
    None
}

/// Force a process to stop, now.
///
/// Only the pid is passed, so a caller that knows the name it displayed has to
/// check the name itself — which is the point: `refusal` and a fresh read of the
/// pid are the caller's job, and this function makes no promises about *which*
/// process the pid belongs to today.
pub fn force_stop(pid: u32) -> Result<(), StopError> {
    // `cfg` rather than `cfg!`, because the halves of this function are not two
    // branches of one program: on Windows there is no `unix` module to name, and
    // on macOS there is no `windows` one. An `if` would ask both to exist.
    #[cfg(unix)]
    {
        unix::force_stop(pid)
    }
    #[cfg(windows)]
    {
        windows::force_stop(pid)
    }
    #[cfg(not(any(unix, windows)))]
    {
        Err(StopError::Denied {
            reason: "stopping processes is not implemented for this platform".into(),
        })
    }
}

#[cfg(unix)]
mod unix {
    use super::StopError;

    pub fn force_stop(pid: u32) -> Result<(), StopError> {
        let rc = unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
        if rc == 0 {
            return Ok(());
        }
        let error = std::io::Error::last_os_error();
        // ESRCH: nothing answers to this pid any more. The user asked to stop a
        // process and there is no process; that is a report, not a failure to
        // explain away.
        if error.raw_os_error() == Some(libc::ESRCH) {
            return Err(StopError::Gone { pid });
        }
        Err(StopError::Denied {
            reason: error.to_string(),
        })
    }
}

#[cfg(windows)]
mod windows {
    use super::StopError;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};

    /// The exit status a forced stop reports. `1` is what Task Manager's
    /// "End task" leaves behind, and nothing reads it: the process is simply
    /// not running afterwards.
    const FORCED: u32 = 1;

    pub fn force_stop(pid: u32) -> Result<(), StopError> {
        let handle = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) };
        if handle.is_null() {
            return Err(denied(pid));
        }
        let ok = unsafe { TerminateProcess(handle, FORCED) };
        unsafe { CloseHandle(handle) };
        if ok == 0 {
            return Err(denied(pid));
        }
        Ok(())
    }

    /// The message the system gave, in the words it gives the user: "Access is
    /// denied." for a process owned by another account, "The parameter is
    /// incorrect." once the pid has stopped existing.
    fn denied(pid: u32) -> StopError {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error().is_some_and(|code| code == 87) {
            // ERROR_INVALID_PARAMETER: no such process.
            return StopError::Gone { pid };
        }
        StopError::Denied {
            reason: error.to_string(),
        }
    }

    /// Squid's process group as a pid list: one Toolhelp32 snapshot builds the
    /// pid-to-parent edge table, then the closure from our own pid collects every
    /// descendant. Every pid in a snapshot has exactly one parent, so a round that
    /// adds anything adds a distinct member and the walk must terminate.
    pub fn self_group_pids() -> Vec<u32> {
        #[repr(C)]
        struct ProcessEntry32W {
            dw_size: u32,
            cnt_usage: u32,
            th32_process_id: u32,
            th32_default_heap_id: usize,
            th32_module_id: u32,
            cnt_threads: u32,
            th32_parent_process_id: u32,
            pc_pri_class_base: i32,
            dw_flags: u32,
            sz_exe_file: [u16; 260],
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> *mut core::ffi::c_void;
            fn Process32FirstW(snap: *mut core::ffi::c_void, entry: *mut ProcessEntry32W) -> i32;
            fn Process32NextW(snap: *mut core::ffi::c_void, entry: *mut ProcessEntry32W) -> i32;
        }
        const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;

        let mut tree: Vec<(u32, u32)> = Vec::new();
        // SAFETY: the snapshot handle is only used after the validity check and is
        // closed at the end; `entry` stays alive across both calls.
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if !snap.is_null() && snap != -1isize as *mut core::ffi::c_void {
                let mut entry = std::mem::zeroed::<ProcessEntry32W>();
                entry.dw_size = std::mem::size_of::<ProcessEntry32W>() as u32;
                if Process32FirstW(snap, &mut entry) == 1 {
                    loop {
                        tree.push((entry.th32_process_id, entry.th32_parent_process_id));
                        if Process32NextW(snap, &mut entry) != 1 {
                            break;
                        }
                    }
                }
                CloseHandle(snap);
            }
        }
        let mut group: Vec<u32> = vec![std::process::id()];
        loop {
            let mut grew = false;
            for (pid, ppid) in &tree {
                if !group.contains(pid) && group.contains(ppid) {
                    group.push(*pid);
                    grew = true;
                }
            }
            if !grew {
                break;
            }
        }
        group
    }

    /// The group's private working set, read one member at a time.
    pub fn self_group_memory() -> u64 {
        #[repr(C)]
        struct ProcessMemoryCountersEx2 {
            cb: u32,
            page_fault_count: u32,
            peak_working_set: usize,
            working_set: usize,
            quota_peak_paged: usize,
            quota_paged: usize,
            quota_peak_nonpaged: usize,
            quota_nonpaged: usize,
            pagefile_usage: usize,
            peak_pagefile_usage: usize,
            // The EX fields add private commit, the page-file accounting.
            private_usage: usize,
            // The EX2 field adds the private working set: resident, shared pages
            // excluded. This is Task Manager's "Memory (active private working
            // set)" column, which is why the group row and this agree.
            //
            // Field order follows the local PSAPI.h. The padding the published
            // documentation draws between the EX and EX2 additions is not in the
            // header, so writing it as documented reads one field too far.
            private_working_set: usize,
            shared_usage: u64,
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut core::ffi::c_void;
            // K32GetProcessMemoryInfo is GetProcessMemoryInfo's entity in kernel32.
            #[link_name = "K32GetProcessMemoryInfo"]
            fn get_process_memory_info(
                process: *mut core::ffi::c_void,
                counters: *mut ProcessMemoryCountersEx2,
                cb: u32,
            ) -> i32;
        }
        // GetProcessMemoryInfo accepts QUERY_INFORMATION/QUERY_LIMITED_INFORMATION
        // plus VM_READ; every pid here is our own.
        const ACCESS: u32 = 0x0400 | 0x1000 | 0x0100 | 0x0010;

        let mut total = 0u64;
        for pid in self_group_pids() {
            // SAFETY: one handle per member, opened and closed here; `counters.cb`
            // is set to the structure's own size before the call.
            unsafe {
                let handle = OpenProcess(ACCESS, 0, pid);
                if !handle.is_null() {
                    let mut counters = std::mem::zeroed::<ProcessMemoryCountersEx2>();
                    counters.cb = std::mem::size_of::<ProcessMemoryCountersEx2>() as u32;
                    if get_process_memory_info(handle, &mut counters, counters.cb) != 0 {
                        total += counters.private_working_set as u64;
                    }
                    CloseHandle(handle);
                }
            }
        }
        total
    }
}

/// Squid's own process group: this process plus every descendant.
///
/// The question this answers is "what does Squid itself occupy", which is not the
/// same as "what is every `msedgewebview2.exe` doing on this machine". A match by
/// image name reaches processes that merely share an executable with us — the
/// Start menu's `SearchHost` runs the same webview runtime — and a working-set
/// trim aimed at our own pages would then evict somebody else's.
///
/// Always returns something on Windows and nothing elsewhere: only Windows has a
/// process tree to walk this way, and a caller trimming its own resident pages has
/// nothing to do without one.
pub fn self_group_pids() -> Vec<u32> {
    #[cfg(windows)]
    {
        windows::self_group_pids()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// The sum of Squid's own **private** working set, in bytes.
///
/// Private rather than the full working set: a webview app and every other
/// Chromium process on the machine map the same large set of DLLs, so summing
/// complete working sets counts those shared pages once per member and reports
/// several times the truth. Private resident pages are also exactly what a
/// working-set trim acts on, so this is the number that falls after one.
///
/// Zero off Windows, where this accounting does not exist.
pub fn self_group_memory() -> u64 {
    #[cfg(windows)]
    {
        windows::self_group_memory()
    }
    #[cfg(not(windows))]
    {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Child, Command, Stdio};

    #[cfg(windows)]
    #[test]
    fn the_group_always_contains_the_process_doing_the_counting() {
        // The closure starts from us, so a group that does not contain our own pid
        // is a broken walk rather than an empty answer.
        let group = self_group_pids();
        assert!(
            group.contains(&std::process::id()),
            "group did not contain us: {group:?}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn the_group_is_ours_and_not_every_webview_on_the_machine() {
        // Start menu SearchHost runs the same msedgewebview2.exe. A name-based
        // match would report it as ours; the tree closure must not.
        let group = self_group_pids();
        assert!(group.len() < 64, "group implausibly large: {}", group.len());
        assert_eq!(
            group.len(),
            group.iter().collect::<std::collections::HashSet<_>>().len()
        );
    }

    #[cfg(windows)]
    #[test]
    fn self_group_memory_counts_this_process() {
        // The test process is the head of its own group, so the figure must be
        // positive and in a plausible range.
        let bytes = self_group_memory();
        assert!(bytes > 1_000_000, "self working set was {bytes} bytes");
        assert!(bytes < 2_000_000_000, "self working set was {bytes} bytes");
    }

    #[test]
    fn squid_never_stops_itself() {
        let here = std::process::id();
        assert_eq!(refusal(here, "squid"), Some(OffLimits::Itself));
    }

    #[test]
    fn the_first_processes_are_off_limits_everywhere() {
        assert_eq!(pid_refusal(0), Some(OffLimits::First));
        assert_eq!(pid_refusal(1), Some(OffLimits::First));
        assert_eq!(refusal(0, "kernel_task"), Some(OffLimits::First));
        assert_eq!(refusal(1, "launchd"), Some(OffLimits::First));
        // A normal process, on any platform, is fair game.
        assert_eq!(refusal(4_242, "TextEdit"), None);
    }

    #[cfg(windows)]
    #[test]
    fn the_processes_a_boot_rests_on_are_named_not_guessed() {
        assert_eq!(refusal(4, "System"), Some(OffLimits::First));
        assert_eq!(
            refusal(520, "C:\\Windows\\System32\\csrss.exe"),
            Some(OffLimits::Boot("csrss"))
        );
        // Extensionless, upper case, and the folder it was read from must not
        // change the answer.
        assert_eq!(refusal(640, "LSASS"), Some(OffLimits::Boot("lsass")));
        // `svchost` hosts services a user may need to restart, and the machine
        // survives losing one, so the guard stays out of the way.
        assert_eq!(refusal(1234, "svchost.exe"), None);
    }

    /// The whole point of the feature: a process that is running stops.
    ///
    /// `ping` against the loopback is used because it exists on every platform
    /// this runs on, takes a minute, and losing it hurts nothing. The test
    /// waits for the exit rather than trusting the return code of the kill: on
    /// Windows the kill is synchronous but the handle we spawned through is
    /// not, and a zombie that has stopped running is still a stopped process.
    #[test]
    fn a_running_process_stops_when_it_is_asked() {
        let mut child = sleeper();
        let pid = child.id();
        assert!(
            child.try_wait().expect("child is running").is_none(),
            "the child died before being asked"
        );
        let outcome = force_stop(pid);
        if outcome.is_err() {
            let _ = child.kill();
        }
        outcome.expect("stopping a child of this test must be allowed");
        let status = child.wait().expect("the child is reaped");
        assert!(
            !status.success(),
            "a killed process reported success: {status:?}"
        );
    }

    fn sleeper() -> Child {
        let mut command = if cfg!(windows) {
            let mut command = Command::new("ping");
            command.args(["-n", "60", "127.0.0.1"]);
            command
        } else {
            let mut command = Command::new("sleep");
            command.arg("60");
            command
        };
        command
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("a loopback ping / sleep should start")
    }

    /// `ESRCH` and `EPERM` ask for opposite things from the reader — one says
    /// "nothing to do", the other says "become a more privileged user" — so the
    /// two must not arrive as the same message. A pid nobody owns is the
    /// reproducible half of that pair.
    #[cfg(unix)]
    #[test]
    fn a_pid_that_is_not_there_reports_itself_as_gone() {
        let vacant = first_vacant_pid();
        assert!(refusal(vacant, "Nothing").is_none());
        let error = force_stop(vacant).expect_err("nothing owns this pid");
        assert!(
            matches!(error, StopError::Gone { pid } if pid == vacant),
            "expected Gone({vacant}), got {error:?}"
        );
    }

    /// PIDs are handed out upwards and then wrap, so just below the ceiling the
    /// range is empty. The ceiling itself is not usable: `pid_t` is an `i32` on
    /// macOS, and `kill` answers `EINVAL` rather than `ESRCH` outside its range.
    #[cfg(unix)]
    fn first_vacant_pid() -> u32 {
        let top = if cfg!(target_os = "macos") {
            999_999
        } else {
            4_194_304
        };
        (top - 64..top)
            .filter(|pid| *pid != std::process::id())
            .find(|pid| unsafe { libc::getpgid(*pid as libc::pid_t) } != 0)
            .expect("a vacant pid near the top of the range")
    }
}
