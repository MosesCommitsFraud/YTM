//! Start-up guards around the WebView2 profile.
//!
//! WebView2 lets only one browser process use a profile. A second app instance,
//! or a restart while the old browser process is still shutting down, would
//! block inside WebView2 creation and leave the window frozen.

use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// Where the WebView2 profile (and with it the Google sign-in) lives.
pub fn profile_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("YTM")
        .join("webview")
}

/// Keeps the single-instance lock for the life of the process.
pub struct InstanceGuard {
    #[cfg(target_os = "windows")]
    _mutex: windows::Win32::Foundation::HANDLE,
}

/// Passed to the new version after an update: it waits for the old one to quit
/// instead of handing over to it.
pub const AFTER_UPDATE_ARG: &str = "--after-update";

/// Returns `None` when another instance already runs; that instance is brought to the front.
/// With `wait`, it keeps trying for a while instead, for a restart after an update.
pub fn acquire(wait: bool) -> Option<InstanceGuard> {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError};
        use windows::Win32::System::Threading::CreateMutexW;
        use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, SW_RESTORE, SetForegroundWindow, ShowWindow};
        use windows::core::w;

        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let mutex = unsafe { CreateMutexW(None, true, w!("Local\\YTM-single-instance")) }.ok()?;
            if unsafe { GetLastError() } != ERROR_ALREADY_EXISTS {
                return Some(InstanceGuard { _mutex: mutex });
            }
            unsafe {
                let _ = CloseHandle(mutex);
            }
            if wait && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(250));
                continue;
            }
            if let Ok(window) = unsafe { FindWindowW(None, w!("YTM")) } {
                unsafe {
                    let _ = ShowWindow(window, SW_RESTORE);
                    let _ = SetForegroundWindow(window);
                }
            }
            return None;
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = wait;
        Some(InstanceGuard {})
    }
}

/// Waits until a WebView2 browser process from a previous run has released the profile.
pub fn wait_for_profile(dir: &Path, timeout: Duration) {
    // Chromium keeps this file open (delete-on-close) while a browser process uses the profile.
    let lockfile = dir.join("EBWebView").join("lockfile");
    let start = Instant::now();
    let mut logged = false;
    while lockfile.exists() && start.elapsed() < timeout {
        if !logged {
            log::info!("waiting for the previous WebView2 process to release the profile");
            logged = true;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    if lockfile.exists() {
        log::warn!("the WebView2 profile is still in use; starting anyway");
    }
}
