//! Squid's own memory: measurement, and handing resident pages back.
//!
//! A webview app's pages are cached rather than freed. When the user closes the
//! window the process stays in the tray and keeps every page it had touched, so
//! Task Manager shows the peak of the session rather than what Squid is using.
//! Nothing is leaked and nothing is wrong; the number is simply not what it looks
//! like. What follows is the mechanism that makes the number honest again.
//!
//! Everything here acts on Squid's own process group only — see
//! [`squid_platform::process::self_group_pids`] for why a match by image name is
//! not good enough. A trim asks the kernel to move idle pages out of the working
//! set and into the standby list; they come back on a fault when they are touched
//! again, which costs a minor fault rather than a disk read.

#[cfg(target_os = "windows")]
use tauri::Manager;

#[cfg(target_os = "windows")]
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

#[cfg(target_os = "windows")]
static MAIN_OPENING: AtomicBool = AtomicBool::new(false);
#[cfg(target_os = "windows")]
static TRIM_GENERATION: AtomicU64 = AtomicU64::new(0);

/// Held while the main window is being shown or rebuilt. Opening bumps the
/// generation so a trim already waiting on its timer exits without touching the
/// WebView pages that are about to be initialised.
pub struct MainWindowOpenGuard {
    #[cfg(target_os = "windows")]
    _private: (),
}

#[cfg(target_os = "windows")]
impl Drop for MainWindowOpenGuard {
    fn drop(&mut self) {
        MAIN_OPENING.store(false, Ordering::SeqCst);
    }
}

pub fn begin_main_window_open() -> MainWindowOpenGuard {
    #[cfg(target_os = "windows")]
    {
        MAIN_OPENING.store(true, Ordering::SeqCst);
        TRIM_GENERATION.fetch_add(1, Ordering::SeqCst);
    }
    MainWindowOpenGuard {
        #[cfg(target_os = "windows")]
        _private: (),
    }
}

/// Hand Squid's own resident pages back to the system. Returns how many processes
/// in the group answered, so a caller can tell "nothing to do" from "worked".
///
/// `SetProcessWorkingSetSize` with both arguments as -1 is the documented way to
/// trim without changing the process's minimum or maximum: it is a request to
/// evict, not a reconfiguration. Processes the caller cannot open are skipped
/// rather than reported — a process that closed between the snapshot and the open
/// is not an error.
#[cfg(target_os = "windows")]
pub fn trim_working_sets() -> usize {
    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut core::ffi::c_void;
        fn CloseHandle(handle: *mut core::ffi::c_void) -> i32;
        fn SetProcessWorkingSetSize(
            process: *mut core::ffi::c_void,
            minimum: usize,
            maximum: usize,
        ) -> i32;
    }
    // SetProcessWorkingSetSize requires QUERY_INFORMATION and SET_QUOTA;
    // QUERY_LIMITED_INFORMATION and VM_READ keep the call valid on older systems.
    const ACCESS: u32 = 0x0400 | 0x1000 | 0x0100 | 0x0010;

    let mut trimmed = 0usize;
    for pid in squid_platform::process::self_group_pids() {
        // SAFETY: one handle per pid, opened and closed here. The trim call passes
        // the process pseudo-handle's own documented sentinel, which the kernel
        // treats as "no lower bound, no upper bound".
        unsafe {
            let handle = OpenProcess(ACCESS, 0, pid);
            if !handle.is_null() {
                if SetProcessWorkingSetSize(handle, usize::MAX, usize::MAX) == 1 {
                    trimmed += 1;
                }
                CloseHandle(handle);
            }
        }
    }
    trimmed
}

#[cfg(target_os = "windows")]
fn main_window_active(app: &tauri::AppHandle) -> bool {
    if MAIN_OPENING.load(Ordering::SeqCst) {
        return true;
    }
    app.get_webview_window("main")
        .is_some_and(|window| window.is_visible().unwrap_or(true))
}

/// A visible floating toolbar is a live WebView even when the main window is
/// closed. Trimming the whole process group would evict its pages mid-update.
#[cfg(target_os = "windows")]
fn floating_toolbar_active(app: &tauri::AppHandle) -> bool {
    app.get_webview_window("widget")
        .is_some_and(|window| window.is_visible().unwrap_or(true))
}

/// Trims are for an idle tray app. An open main window is about to touch its
/// pages again, and an active scan/delete would pay minor faults for no benefit.
#[cfg(target_os = "windows")]
fn idle_enough_to_trim(app: &tauri::AppHandle) -> bool {
    if main_window_active(app) || floating_toolbar_active(app) {
        return false;
    }
    if app
        .try_state::<crate::app::AppState>()
        .is_some_and(|state| state.is_busy())
    {
        return false;
    }
    !crate::security::scanning(app)
}

/// Hand the working set back after a delay, but only if nothing has changed its
/// mind in the meantime.
///
/// The generation counter is the whole point: closing the window twice in a row
/// schedules two trims, and the first one to fire must not then trim a window the
/// user has just reopened. A trim while the main window is on screen would evict
/// the pages that window is about to read, so a visible window is a veto rather
/// than a hint.
pub fn schedule_trim(app: &tauri::AppHandle, delay: std::time::Duration) {
    // `cfg` rather than `cfg!`: elsewhere there is no resident-set accounting to
    // act on, and no thread to wait for, so the whole body is that one platform's.
    #[cfg(target_os = "windows")]
    {
        let generation = TRIM_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
        let app = app.clone();
        std::thread::spawn(move || {
            std::thread::sleep(delay);
            if TRIM_GENERATION.load(Ordering::SeqCst) != generation {
                return;
            }
            if idle_enough_to_trim(&app) {
                let _ = trim_working_sets();
            }
            // Pages can warm back from background work. One quiet follow-up at
            // t+60s settles the tray baseline without polling.
            let retrim_after = std::time::Duration::from_secs(60).saturating_sub(delay);
            std::thread::sleep(retrim_after);
            if TRIM_GENERATION.load(Ordering::SeqCst) == generation && idle_enough_to_trim(&app) {
                let _ = trim_working_sets();
            }
        });
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (app, delay);
    }
}

/// Startup leaves runtime, font and WebView caches resident even when the user
/// never opens the main window. Five low-frequency passes mirror the dev
/// branch's cold-start strategy; each pass is skipped while the app is visible
/// or doing real work.
pub fn spawn_idle_trims(app: &tauri::AppHandle) {
    #[cfg(target_os = "windows")]
    {
        let app = app.clone();
        std::thread::spawn(move || {
            for seconds in [45u64, 60, 60, 60, 60] {
                std::thread::sleep(std::time::Duration::from_secs(seconds));
                if idle_enough_to_trim(&app) {
                    let _ = trim_working_sets();
                }
            }
        });
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = app;
    }
}

// Both cases reach a function that only exists on Windows, so the module does too.
#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::*;

    #[test]
    fn a_trim_answers_once_per_process_it_reached() {
        // Our own process is the head of the group, so at least one handle opens
        // and the count cannot come back zero.
        let trimmed = trim_working_sets();
        assert!(trimmed >= 1, "nothing answered the trim");
    }

    #[test]
    fn a_trim_is_safe_to_repeat() {
        // The window can be closed twice in one session, and the counter can
        // schedule two trims for it. A second trim of a set already handed back is
        // a no-op, not a failure.
        assert!(trim_working_sets() >= 1);
        assert!(trim_working_sets() >= 1);
    }
}
