//! Copying a result as a file (Ctrl+C), to paste in a file manager, a mail or a chat: the system's file list on Windows
//! (CF_HDROP, as Explorer's own Copy), GNOME's and the freedesktop file targets on Linux (Files, Dolphin and the rest take
//! one of them), the file as a file URL on macOS (Finder, Mail and the rest take one), with the path as text besides.

use std::path::Path;

#[cfg(windows)]
pub fn copy_file(window: &tauri::WebviewWindow, path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{GlobalFree, POINT};
    use windows_sys::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
    use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    use windows_sys::Win32::UI::Shell::DROPFILES;
    const CF_HDROP: u32 = 15;
    // DROPFILES, then the paths, each ending in a NUL and the list in another; written as Windows writes them (the helper
    // reports "D:/…").
    let native = std::path::PathBuf::from(path.to_string_lossy().replace('/', "\\"));
    let names: Vec<u16> = native.as_os_str().encode_wide().chain([0, 0]).collect();
    let header = std::mem::size_of::<DROPFILES>();
    let owner = window.hwnd().map_err(|error| error.to_string())?.0 as _;
    // SAFETY: the memory is allocated for the header and the names and written within that; once the clipboard has it,
    // it's the clipboard's (freed here only when it didn't take it).
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, header + names.len() * 2);
        if memory.is_null() {
            return Err("no memory for the clipboard".into());
        }
        let start = GlobalLock(memory) as *mut u8;
        start.cast::<DROPFILES>().write(DROPFILES { pFiles: header as u32, pt: POINT { x: 0, y: 0 }, fNC: 0, fWide: 1 });
        std::ptr::copy_nonoverlapping(names.as_ptr().cast::<u8>(), start.add(header), names.len() * 2);
        GlobalUnlock(memory);
        // The window owns the clipboard: without an owner, Windows won't take the data.
        if OpenClipboard(owner) == 0 {
            GlobalFree(memory);
            return Err("the clipboard is busy".into());
        }
        EmptyClipboard();
        let taken = !SetClipboardData(CF_HDROP, memory).is_null();
        CloseClipboard();
        if !taken {
            GlobalFree(memory);
            return Err("the clipboard didn't take the file".into());
        }
    }
    Ok(())
}

/// GTK's clipboard, from the main thread; it answers whoever pastes for as long as CornerDesk runs (it lives in the tray).
#[cfg(target_os = "linux")]
pub fn copy_file(window: &tauri::WebviewWindow, path: &Path) -> Result<(), String> {
    use gtk::prelude::*;
    let uri = gio::File::for_path(path).uri().to_string();
    let text = path.display().to_string();
    window
        .run_on_main_thread(move || {
            let targets = [
                gtk::TargetEntry::new("x-special/gnome-copied-files", gtk::TargetFlags::empty(), 0),
                gtk::TargetEntry::new("text/uri-list", gtk::TargetFlags::empty(), 1),
                gtk::TargetEntry::new("UTF8_STRING", gtk::TargetFlags::empty(), 2),
                gtk::TargetEntry::new("text/plain;charset=utf-8", gtk::TargetFlags::empty(), 2),
            ];
            let clipboard = gtk::Clipboard::get(&gtk::gdk::SELECTION_CLIPBOARD);
            clipboard.set_with_data(&targets, move |_, selection, info| match info {
                0 => selection.set(&selection.target(), 8, format!("copy\n{uri}").as_bytes()),
                1 => selection.set(&selection.target(), 8, format!("{uri}\r\n").as_bytes()),
                _ => {
                    selection.set_text(&text);
                }
            });
        })
        .map_err(|error| error.to_string())
}

/// The Mac's pasteboard: the file as a file URL, its path as text beside — the two things the Linux copy puts there.
#[cfg(target_os = "macos")]
pub fn copy_file(_: &tauri::WebviewWindow, path: &Path) -> Result<(), String> {
    use objc::runtime::Object;
    use objc::{msg_send, sel, sel_impl};
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let c_path = CString::new(path.as_os_str().as_bytes()).map_err(|_| "the path holds a NUL".to_string())?;
    let c_text = CString::new(path.display().to_string()).map_err(|_| "the path holds a NUL".to_string())?;
    // SAFETY: messages on the system's own classes; the pasteboard keeps what it is given.
    unsafe {
        let pasteboard_class = objc::runtime::Class::get("NSPasteboard").ok_or("no NSPasteboard")?;
        let pasteboard: *mut Object = msg_send![pasteboard_class, generalPasteboard];
        let _: () = msg_send![pasteboard, clearContents];
        let ns_url_class = objc::runtime::Class::get("NSURL").ok_or("no NSURL")?;
        let file_url: *mut Object = msg_send![ns_url_class, fileURLWithPath: c_path.as_ptr()];
        if file_url.is_null() {
            return Err("the path isn't a file".into());
        }
        let ns_string_class = objc::runtime::Class::get("NSString").ok_or("no NSString")?;
        let text: *mut Object = msg_send![ns_string_class, stringWithUTF8String: c_text.as_ptr()];
        let ns_array_class = objc::runtime::Class::get("NSArray").ok_or("no NSArray")?;
        let objects: [*mut Object; 2] = [file_url, text];
        let array: *mut Object = msg_send![ns_array_class, arrayWithObjects: objects.as_ptr() count: 2];
        let written: bool = msg_send![pasteboard, writeObjects: array];
        if !written {
            return Err("the clipboard didn't take the file".into());
        }
    }
    Ok(())
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub fn copy_file(_: &tauri::WebviewWindow, _: &Path) -> Result<(), String> {
    Err("copying a result as a file isn't available on this system".into())
}
