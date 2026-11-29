//! Taskbar media buttons (Windows): previous, play/pause and next in the window's
//! taskbar preview, like the old app's "taskbar media control" mod.
//!
//! The buttons talk to the window through WM_COMMAND, so the GPUI window is subclassed
//! to catch those messages and "TaskbarButtonCreated" (sent again when Explorer restarts).

use crate::media::MediaCommand;

pub enum TaskbarEvent {
    Command(MediaCommand),
    /// Explorer made a new taskbar button; the buttons must be added again.
    Recreated,
}

#[cfg(target_os = "windows")]
pub use imp::Taskbar;

#[cfg(not(target_os = "windows"))]
pub struct Taskbar;

#[cfg(not(target_os = "windows"))]
impl Taskbar {
    pub fn new(_: &gpui_kit::Window) -> Option<(Self, futures::channel::mpsc::UnboundedReceiver<TaskbarEvent>)> {
        None
    }
    pub fn show(&mut self, _: bool, _: bool) {}
    pub fn recreated(&mut self) {}
}

#[cfg(target_os = "windows")]
mod imp {
    use std::sync::OnceLock;

    use futures::channel::mpsc;
    use gpui_kit::AssetSource as _;
    use raw_window_handle::RawWindowHandle;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS, DeleteObject, HGDIOBJ,
    };
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx};
    use windows::Win32::UI::Shell::{
        DefSubclassProc, ITaskbarList3, SetWindowSubclass, THB_FLAGS, THB_ICON, THB_TOOLTIP, THBF_ENABLED, THBF_HIDDEN,
        THUMBBUTTON, TaskbarList,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateIconIndirect, GetSystemMetrics, HICON, ICONINFO, RegisterWindowMessageW, SM_CXSMICON, WM_COMMAND,
    };
    use windows::core::w;

    use super::TaskbarEvent;
    use crate::media::MediaCommand;

    const THBN_CLICKED: u32 = 0x1800;
    const ID_PREVIOUS: u32 = 1;
    const ID_PLAY: u32 = 2;
    const ID_NEXT: u32 = 3;

    static BUTTON_CREATED: OnceLock<u32> = OnceLock::new();

    pub struct Taskbar {
        hwnd: HWND,
        list: ITaskbarList3,
        previous: HICON,
        play: HICON,
        pause: HICON,
        next: HICON,
        added: bool,
        /// What the buttons last showed: (visible, playing).
        shown: Option<(bool, bool)>,
    }

    impl Taskbar {
        pub fn new(window: &gpui_kit::Window) -> Option<(Self, mpsc::UnboundedReceiver<TaskbarEvent>)> {
            let RawWindowHandle::Win32(handle) = raw_window_handle::HasWindowHandle::window_handle(window).ok()?.as_raw()
            else {
                return None;
            };
            let hwnd = HWND(handle.hwnd.get() as *mut _);
            unsafe {
                // Already initialized by the windowing code in most cases; that is fine.
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            }
            let list: ITaskbarList3 = unsafe { CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER) }
                .map_err(|err| log::warn!("taskbar buttons unavailable: {err}"))
                .ok()?;
            unsafe { list.HrInit() }.ok()?;

            let size = unsafe { GetSystemMetrics(SM_CXSMICON) }.max(16) as u32;
            let icon = |path: &str| render_icon(path, size);
            let (previous, play, pause, next) = (
                icon("icons/skip-back.svg")?,
                icon("icons/play.svg")?,
                icon("icons/pause.svg")?,
                icon("icons/skip-forward.svg")?,
            );

            let (tx, rx) = mpsc::unbounded();
            BUTTON_CREATED.get_or_init(|| unsafe { RegisterWindowMessageW(w!("TaskbarButtonCreated")) });
            let sender = Box::into_raw(Box::new(tx)) as usize;
            if !unsafe { SetWindowSubclass(hwnd, Some(subclass_proc), 0x5954_4d00, sender) }.as_bool() {
                log::warn!("could not watch the window for taskbar buttons");
                drop(unsafe { Box::from_raw(sender as *mut mpsc::UnboundedSender<TaskbarEvent>) });
                return None;
            }
            Some((
                Self {
                    hwnd,
                    list,
                    previous,
                    play,
                    pause,
                    next,
                    added: false,
                    shown: None,
                },
                rx,
            ))
        }

        fn buttons(&self, visible: bool, playing: bool) -> [THUMBBUTTON; 3] {
            let flags = if visible { THBF_ENABLED } else { THBF_HIDDEN };
            [
                button(ID_PREVIOUS, self.previous, crate::i18n::t("Zurück"), flags),
                if playing {
                    button(ID_PLAY, self.pause, crate::i18n::t("Pause"), flags)
                } else {
                    button(ID_PLAY, self.play, crate::i18n::t("Abspielen"), flags)
                },
                button(ID_NEXT, self.next, crate::i18n::t("Weiter"), flags),
            ]
        }

        /// Shows or hides the buttons and switches between play and pause.
        pub fn show(&mut self, visible: bool, playing: bool) {
            if self.shown == Some((visible, playing)) {
                return;
            }
            let buttons = self.buttons(visible, playing);
            let result = unsafe {
                if self.added {
                    self.list.ThumbBarUpdateButtons(self.hwnd, &buttons)
                } else {
                    self.list.ThumbBarAddButtons(self.hwnd, &buttons)
                }
            };
            match result {
                Ok(()) => {
                    self.added = true;
                    self.shown = Some((visible, playing));
                }
                // Before the taskbar button exists; "TaskbarButtonCreated" will bring us back.
                Err(err) => log::debug!("taskbar buttons not set yet: {err}"),
            }
        }

        pub fn recreated(&mut self) {
            self.added = false;
            if let Some((visible, playing)) = self.shown.take() {
                self.show(visible, playing);
            }
        }
    }

    fn button(id: u32, icon: HICON, tip: &str, flags: windows::Win32::UI::Shell::THUMBBUTTONFLAGS) -> THUMBBUTTON {
        let mut sz_tip = [0u16; 260];
        for (slot, unit) in sz_tip.iter_mut().zip(tip.encode_utf16()) {
            *slot = unit;
        }
        THUMBBUTTON {
            dwMask: THB_ICON | THB_TOOLTIP | THB_FLAGS,
            iId: id,
            iBitmap: 0,
            hIcon: icon,
            szTip: sz_tip,
            dwFlags: flags,
        }
    }

    unsafe extern "system" fn subclass_proc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _id: usize,
        data: usize,
    ) -> LRESULT {
        let sender = unsafe { &*(data as *const mpsc::UnboundedSender<TaskbarEvent>) };
        if message == WM_COMMAND && ((wparam.0 >> 16) & 0xffff) as u32 == THBN_CLICKED {
            let command = match (wparam.0 & 0xffff) as u32 {
                ID_PREVIOUS => Some(MediaCommand::Previous),
                ID_PLAY => Some(MediaCommand::Toggle),
                ID_NEXT => Some(MediaCommand::Next),
                _ => None,
            };
            if let Some(command) = command {
                let _ = sender.unbounded_send(TaskbarEvent::Command(command));
                return LRESULT(0);
            }
        }
        if Some(&message) == BUTTON_CREATED.get() {
            let _ = sender.unbounded_send(TaskbarEvent::Recreated);
        }
        unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
    }

    /// Draws one of the app's Lucide icons in white into a small Windows icon.
    fn render_icon(path: &str, size: u32) -> Option<HICON> {
        let svg = crate::assets::AppAssets.load(path).ok()??;
        let svg = String::from_utf8_lossy(&svg).replace("currentColor", "#ffffff");
        let tree = resvg::usvg::Tree::from_str(&svg, &resvg::usvg::Options::default()).ok()?;
        let mut pixmap = resvg::tiny_skia::Pixmap::new(size, size)?;
        let scale = size as f32 / tree.size().width().max(tree.size().height());
        resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());

        unsafe {
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: size as i32,
                    biHeight: -(size as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let color = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
            // tiny-skia gives premultiplied RGBA; Windows wants premultiplied BGRA.
            let target = std::slice::from_raw_parts_mut(bits as *mut u8, (size * size * 4) as usize);
            for (out, px) in target.chunks_exact_mut(4).zip(pixmap.data().chunks_exact(4)) {
                out.copy_from_slice(&[px[2], px[1], px[0], px[3]]);
            }
            let mask = CreateBitmap(size as i32, size as i32, 1, 1, None);
            let icon = CreateIconIndirect(&ICONINFO {
                fIcon: true.into(),
                xHotspot: 0,
                yHotspot: 0,
                hbmMask: mask,
                hbmColor: color,
            });
            let _ = DeleteObject(HGDIOBJ(color.0));
            let _ = DeleteObject(HGDIOBJ(mask.0));
            icon.ok()
        }
    }
}
