//! The music plays in a WebView2 process, so Windows lists the sound under
//! "msedgewebview2.exe". Apps that list audio by app (the volume mixer, audio
//! routers, recorders) then show that name. This names the WebView2's audio
//! sessions "YTM", with the app's icon.
//!
//! A session only exists while a process makes sound, and a new one starts on
//! another output device, so a background thread looks every few seconds.

/// Starts the thread that names the app's audio sessions. Windows only.
pub fn start() {
    #[cfg(target_os = "windows")]
    if let Err(err) = std::thread::Builder::new().name("audio-session".into()).spawn(imp::run) {
        log::warn!("could not start naming the audio session: {err}");
    }
}

#[cfg(target_os = "windows")]
mod imp {
    use std::collections::{HashMap, HashSet};
    use std::time::Duration;

    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::Media::Audio::{
        DEVICE_STATE_ACTIVE, IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator, MMDeviceEnumerator,
        eRender,
    };
    use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree};
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
    };
    use windows::core::{HSTRING, Interface as _};

    const NAME: &str = "YTM";
    const EVERY: Duration = Duration::from_secs(3);

    pub fn run() {
        if let Err(err) = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok() {
            log::warn!("audio session: COM unavailable: {err}");
            return;
        }
        let name = HSTRING::from(NAME);
        // The first icon in the exe, as "path,index".
        let icon = std::env::current_exe()
            .map(|exe| HSTRING::from(format!("{},0", exe.display())))
            .unwrap_or_default();
        let mut reported = false;
        loop {
            if let Err(err) = unsafe { name_sessions(&name, &icon) } {
                // Logged once: without an audio device this fails on every pass.
                if !reported {
                    log::debug!("audio session: {err}");
                    reported = true;
                }
            }
            std::thread::sleep(EVERY);
        }
    }

    /// Gives every audio session of a process this one started the app's name and icon.
    unsafe fn name_sessions(name: &HSTRING, icon: &HSTRING) -> windows::core::Result<()> {
        let ours = descendants();
        if ours.is_empty() {
            return Ok(());
        }
        unsafe {
            let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let devices = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
            for ix in 0..devices.GetCount()? {
                let Ok(manager) = devices.Item(ix).and_then(|device| device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None))
                else {
                    continue;
                };
                let sessions = manager.GetSessionEnumerator()?;
                for jx in 0..sessions.GetCount()? {
                    let Ok(session) = sessions.GetSession(jx).and_then(|s| s.cast::<IAudioSessionControl2>()) else {
                        continue;
                    };
                    if !session.GetProcessId().is_ok_and(|pid| ours.contains(&pid)) {
                        continue;
                    }
                    // Named already: setting it again would tell every listener it changed.
                    let current = session.GetDisplayName().ok().map(|text| {
                        let value = text.to_string().unwrap_or_default();
                        CoTaskMemFree(Some(text.as_ptr() as _));
                        value
                    });
                    if current.as_deref() == Some(NAME) {
                        continue;
                    }
                    session.SetDisplayName(name, std::ptr::null())?;
                    if !icon.is_empty() {
                        session.SetIconPath(icon, std::ptr::null())?;
                    }
                }
            }
        }
        Ok(())
    }

    /// The processes this one started, at any depth (the WebView2 browser and its helpers).
    fn descendants() -> HashSet<u32> {
        let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
        unsafe {
            let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return HashSet::new() };
            let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
            let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
            while more {
                children.entry(entry.th32ParentProcessID).or_default().push(entry.th32ProcessID);
                more = Process32NextW(snapshot, &mut entry).is_ok();
            }
            let _ = CloseHandle(snapshot);
        }
        let mut found = HashSet::new();
        let mut open = vec![std::process::id()];
        while let Some(pid) = open.pop() {
            for &child in children.get(&pid).into_iter().flatten() {
                // Process ids are reused, so a stale parent id could make a loop.
                if child != 0 && found.insert(child) {
                    open.push(child);
                }
            }
        }
        found
    }
}
