//! Windows integration the old app had in its menu: song notifications, always on top
//! and starting with Windows.

use std::path::Path;

/// Gives the process the identity "YTM": Windows shows it on notifications and in the
/// media overlay. Must run before the first window opens.
pub fn register_app_id() {
    #[cfg(target_os = "windows")]
    imp::register_app_id();
}

/// A notification for the song that just started; `cover` is a local image file.
pub fn notify_song(title: &str, artists: &str, cover: Option<&Path>) {
    #[cfg(target_os = "windows")]
    if let Err(err) = imp::notify_song(title, artists, cover) {
        log::warn!("notification failed: {err}");
    }
    #[cfg(not(target_os = "windows"))]
    let _ = (title, artists, cover);
}

pub fn set_always_on_top(window: &gpui_kit::Window, on: bool) {
    #[cfg(target_os = "windows")]
    imp::set_always_on_top(window, on);
    #[cfg(not(target_os = "windows"))]
    let _ = (window, on);
}

pub fn set_start_with_windows(on: bool) {
    #[cfg(target_os = "windows")]
    if let Err(err) = imp::set_start_with_windows(on) {
        log::warn!("could not change autostart: {err}");
    }
    #[cfg(not(target_os = "windows"))]
    let _ = on;
}

#[cfg(target_os = "windows")]
mod imp {
    use std::path::Path;

    use raw_window_handle::RawWindowHandle;
    use windows::Data::Xml::Dom::XmlDocument;
    use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey, RegCreateKeyExW,
        RegDeleteKeyValueW, RegSetValueExW,
    };
    use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
    use windows::Win32::UI::WindowsAndMessaging::{
        HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos,
    };
    use windows::core::{HSTRING, PCWSTR};

    const APP_ID: &str = "YTM";
    const ICON: &[u8] = include_bytes!("../resources/app-icon/256.png");

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(Some(0)).collect()
    }

    fn set_string(key: &str, name: &str, value: &str) -> windows::core::Result<()> {
        unsafe {
            let mut handle = HKEY::default();
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(wide(key).as_ptr()),
                None,
                None,
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &mut handle,
                None,
            )
            .ok()?;
            let data = wide(value);
            let bytes = std::slice::from_raw_parts(data.as_ptr() as *const u8, data.len() * 2);
            let result = RegSetValueExW(handle, PCWSTR(wide(name).as_ptr()), None, REG_SZ, Some(bytes)).ok();
            let _ = RegCloseKey(handle);
            result
        }
    }

    pub fn register_app_id() {
        // Unpackaged apps need their identity in the registry for notifications to show.
        let icon = crate::instance::profile_dir().with_file_name("app-icon.png");
        let _ = std::fs::create_dir_all(icon.parent().unwrap_or(Path::new(".")));
        let _ = std::fs::write(&icon, ICON);
        let key = format!("Software\\Classes\\AppUserModelId\\{APP_ID}");
        let registered = set_string(&key, "DisplayName", "YTM").and_then(|_| set_string(&key, "IconUri", &icon.display().to_string()));
        if let Err(err) = registered {
            log::warn!("could not register the app id: {err}");
        }
        unsafe {
            let _ = SetCurrentProcessExplicitAppUserModelID(&HSTRING::from(APP_ID));
        }
    }

    fn escape(text: &str) -> String {
        text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
    }

    pub fn notify_song(title: &str, artists: &str, cover: Option<&Path>) -> windows::core::Result<()> {
        let image = cover
            .map(|path| format!(r#"<image placement="appLogoOverride" src="{}"/>"#, escape(&path.display().to_string())))
            .unwrap_or_default();
        let xml = format!(
            r#"<toast><visual><binding template="ToastGeneric"><text>{}</text><text>{}</text>{image}</binding></visual><audio silent="true"/></toast>"#,
            escape(title),
            escape(artists)
        );
        let document = XmlDocument::new()?;
        document.LoadXml(&HSTRING::from(xml))?;
        let toast = ToastNotification::CreateToastNotification(&document)?;
        // Each song replaces the previous notification instead of piling up.
        toast.SetTag(&HSTRING::from("song"))?;
        toast.SetGroup(&HSTRING::from("ytm"))?;
        ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP_ID))?.Show(&toast)
    }

    pub fn set_always_on_top(window: &gpui_kit::Window, on: bool) {
        let Ok(handle) = raw_window_handle::HasWindowHandle::window_handle(window) else { return };
        let RawWindowHandle::Win32(handle) = handle.as_raw() else { return };
        let hwnd = HWND(handle.hwnd.get() as *mut _);
        let after = if on { HWND_TOPMOST } else { HWND_NOTOPMOST };
        unsafe {
            let _ = SetWindowPos(hwnd, Some(after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }

    pub fn set_start_with_windows(on: bool) -> windows::core::Result<()> {
        let run = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
        if on {
            let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default();
            set_string(run, APP_ID, &format!("\"{exe}\""))
        } else {
            unsafe {
                let result = RegDeleteKeyValueW(HKEY_CURRENT_USER, PCWSTR(wide(run).as_ptr()), PCWSTR(wide(APP_ID).as_ptr()));
                // Not set is fine.
                if result.is_err() && result.0 != 2 {
                    return result.ok();
                }
            }
            Ok(())
        }
    }
}
