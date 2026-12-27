use super::*;
type SmpHandle = *mut std::ffi::c_void;
#[repr(C)] struct SmpWndClass { size: u32, style: u32, answer: Option<unsafe extern "system" fn(SmpHandle, u32, usize, isize) -> isize>, extra: [i32; 2], instance: SmpHandle, icon: SmpHandle, cursor: SmpHandle, back: SmpHandle, menu: *const u16, name: *const u16, small_icon: SmpHandle }
#[repr(C)] struct SmpWinMsg { window: SmpHandle, message: u32, w: usize, l: isize, time: u32, at: [i32; 2], private: u32 }
#[repr(C)] struct SmpWinPaint { dc: SmpHandle, erase: i32, rect: [i32; 4], flags: [i32; 2], rest: [u8; 32] }
#[repr(C)] struct SmpBitmapInfo { size: u32, width: i32, height: i32, planes: u16, bits: u16, compression: u32, image: u32, per_meter: [i32; 2], colors: [u32; 2], palette: u32 }
#[repr(C)] struct SmpTrack { size: u32, flags: u32, window: SmpHandle, hover: u32 }
#[link(name = "user32")]
unsafe extern "system" {
    fn RegisterClassExW(class: *const SmpWndClass) -> u16;
    fn CreateWindowExW(ex: u32, class: *const u16, title: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32, parent: SmpHandle, menu: SmpHandle, instance: SmpHandle, param: SmpHandle) -> SmpHandle;
    fn DestroyWindow(w: SmpHandle) -> i32;
    fn DefWindowProcW(w: SmpHandle, m: u32, a: usize, b: isize) -> isize;
    fn GetMessageW(m: *mut SmpWinMsg, w: SmpHandle, first: u32, last: u32) -> i32;
    fn TranslateMessage(m: *const SmpWinMsg) -> i32;
    fn DispatchMessageW(m: *const SmpWinMsg) -> isize;
    fn PostMessageW(w: SmpHandle, m: u32, a: usize, b: isize) -> i32;
    fn PostQuitMessage(code: i32);
    fn GetMessageTime() -> i32;
    fn SetWindowLongPtrW(w: SmpHandle, at: i32, value: isize) -> isize;
    fn GetWindowLongPtrW(w: SmpHandle, at: i32) -> isize;
    fn GetClientRect(w: SmpHandle, r: *mut [i32; 4]) -> i32;
    fn GetWindowRect(w: SmpHandle, r: *mut [i32; 4]) -> i32;
    fn SetWindowPos(w: SmpHandle, after: SmpHandle, x: i32, y: i32, cx: i32, cy: i32, flags: u32) -> i32;
    fn ShowWindow(w: SmpHandle, how: i32) -> i32;
    fn SetWindowTextW(w: SmpHandle, s: *const u16) -> i32;
    fn InvalidateRect(w: SmpHandle, r: *const [i32; 4], erase: i32) -> i32;
    fn BeginPaint(w: SmpHandle, p: *mut SmpWinPaint) -> SmpHandle;
    fn EndPaint(w: SmpHandle, p: *const SmpWinPaint) -> i32;
    fn FillRect(dc: SmpHandle, r: *const [i32; 4], brush: SmpHandle) -> i32;
    fn LoadCursorW(instance: SmpHandle, name: *const u16) -> SmpHandle;
    fn SetCursor(c: SmpHandle) -> SmpHandle;
    fn SetCapture(w: SmpHandle) -> SmpHandle;
    fn ReleaseCapture() -> i32;
    fn TrackMouseEvent(t: *mut SmpTrack) -> i32;
    fn ScreenToClient(w: SmpHandle, at: *mut [i32; 2]) -> i32;
    fn GetKeyState(key: i32) -> i16;
    fn MapVirtualKeyW(code: u32, how: u32) -> u32;
    fn OpenClipboard(w: SmpHandle) -> i32;
    fn CloseClipboard() -> i32;
    fn EmptyClipboard() -> i32;
    fn GetClipboardData(format: u32) -> SmpHandle;
    fn SetClipboardData(format: u32, data: SmpHandle) -> SmpHandle;
}
#[link(name = "gdi32")]
unsafe extern "system" {
    fn SetDIBitsToDevice(dc: SmpHandle, x: i32, y: i32, w: u32, h: u32, from_x: i32, from_y: i32, first: u32, lines: u32, bits: *const u32, info: *const SmpBitmapInfo, how: u32) -> i32;
    fn CreateSolidBrush(color: u32) -> SmpHandle;
    fn DeleteObject(o: SmpHandle) -> i32;
}
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> SmpHandle;
    fn GetProcAddress(module: SmpHandle, name: *const u8) -> SmpHandle;
    fn GetConsoleProcessList(all: *mut u32, room: u32) -> u32;
    fn FreeConsole() -> i32;
    fn GlobalAlloc(flags: u32, size: usize) -> SmpHandle;
    fn GlobalLock(h: SmpHandle) -> SmpHandle;
    fn GlobalUnlock(h: SmpHandle) -> i32;
    fn GlobalFree(h: SmpHandle) -> SmpHandle;
}
fn __smp_wide(s: &str) -> Vec<u16> { s.encode_utf16().filter(|c| *c != 0).chain([0]).collect() }
// A function that only newer systems have.
fn __smp_user32(name: &std::ffi::CStr) -> Option<SmpHandle> {
    let user32 = __smp_wide("user32.dll");
    // Safety: both names end with a zero, and user32 is loaded, as this program is linked to it.
    Some(unsafe { GetProcAddress(GetModuleHandleW(user32.as_ptr()), name.as_ptr().cast()) }).filter(|f| !f.is_null())
}
// The window as a number: only the thread that made it uses it, others post messages, which any thread may do.
pub struct OsWindow(usize);
// 0x8000 is the first message that a program may give a meaning.
impl SmpOsWindow for OsWindow {
    fn poke(&self) { unsafe { PostMessageW(self.0 as SmpHandle, 0x8000, 0, 0); } }
    fn clipboard(&self, _: &SmpWindowLink) -> String { clipboard() }
    fn set_clipboard(&self, _: &SmpWindowLink, text: &str) { set_clipboard(text) }
}
impl Drop for OsWindow { fn drop(&mut self) { unsafe { PostMessageW(self.0 as SmpHandle, 0x8001, 0, 0); } } }
// What the thread of a window keeps.
struct SmpWinOwn { link: std::sync::Arc<SmpWindowLink>, half: u16, inside: bool, buttons: u32, title: String }
pub fn open_window(link: std::sync::Arc<SmpWindowLink>, width: usize, height: usize) -> Result<OsWindow, String> {
    // Started with a double click, a program gets a console of its own, which nobody needs beside a window.
    if __smp_is_program() && unsafe { GetConsoleProcessList(&mut 0, 1) } == 1 { unsafe { FreeConsole(); } }
    let (to, from) = std::sync::mpsc::channel();
    // A window belongs to a thread, and while somebody drags its edge Windows does not return to that thread. So it
    // is not the one of the program.
    let started = std::thread::Builder::new().spawn(move || unsafe {
        let made = __smp_make_window(&link, width as i32, height as i32);
        let _ = to.send(made.map(|w| w as usize));
        if made.is_none() { return; }
        let mut m = std::mem::zeroed::<SmpWinMsg>();
        while GetMessageW(&mut m, std::ptr::null_mut(), 0, 0) > 0 { TranslateMessage(&m); DispatchMessageW(&m); }
        link.__smp_over();
    });
    started.map_err(|e| e.to_string())?;
    match from.recv() { Ok(Some(w)) => Ok(OsWindow(w)), _ => Err(std::io::Error::last_os_error().to_string()) }
}
unsafe fn __smp_make_window(link: &std::sync::Arc<SmpWindowLink>, width: i32, height: i32) -> Option<SmpHandle> {
    use std::mem::{size_of, transmute, zeroed};
    use std::ptr::null_mut;
    unsafe {
        // -4: every pixel is one of the screen, also when the window moves to another screen.
        if let Some(f) = __smp_user32(c"SetProcessDpiAwarenessContext") { transmute::<SmpHandle, unsafe extern "system" fn(isize) -> i32>(f)(-4); }
        let (name, title) = (__smp_wide("schrimp window"), __smp_wide(&link.__smp_lock().title));
        let instance = GetModuleHandleW(std::ptr::null());
        let class = SmpWndClass { size: size_of::<SmpWndClass>() as u32, answer: Some(__smp_window_answers), instance, name: name.as_ptr(), ..zeroed() };
        // The second window finds it there.
        RegisterClassExW(&class);
        // 0x00CF0000: a frame with a title, an edge to drag and all buttons. i32::MIN: Windows chooses the place.
        let w = CreateWindowExW(0, name.as_ptr(), title.as_ptr(), 0x00CF0000, i32::MIN, i32::MIN, width, height, null_mut(), null_mut(), instance, null_mut());
        if w.is_null() { return None; }
        let own = Box::new(SmpWinOwn { link: link.clone(), half: 0, inside: false, buttons: 0, title: link.__smp_lock().title.clone() });
        SetWindowLongPtrW(w, -21, Box::into_raw(own) as isize);
        let scale = __smp_dpi(w);
        let (mut outer, mut inner) = ([0; 4], [0; 4]);
        GetWindowRect(w, &mut outer);
        GetClientRect(w, &mut inner);
        let size = |of: i32, outer: i32, inner: i32| (of as f32 * scale).round() as i32 + outer - inner;
        // 0x16: only the size changes.
        SetWindowPos(w, null_mut(), 0, 0, size(width, outer[2] - outer[0], inner[2]), size(height, outer[3] - outer[1], inner[3]), 0x16);
        GetClientRect(w, &mut inner);
        link.__smp_resized(inner[2].max(1) as usize, inner[3].max(1) as usize, scale);
        // The program asks for the size anyway before it draws for the first time.
        link.__smp_lock().events.clear();
        ShowWindow(w, 5);
        Some(w)
    }
}
fn __smp_dpi(w: SmpHandle) -> f32 {
    static F: std::sync::OnceLock<Option<usize>> = std::sync::OnceLock::new();
    let f = F.get_or_init(|| __smp_user32(c"GetDpiForWindow").map(|f| f as usize));
    // Safety: that is its type in winuser.h.
    let dpi = f.map_or(96, |f| unsafe { std::mem::transmute::<usize, unsafe extern "system" fn(SmpHandle) -> u32>(f)(w) });
    if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 }
}
unsafe extern "system" fn __smp_window_answers(w: SmpHandle, m: u32, a: usize, b: isize) -> isize {
    unsafe {
        let own = GetWindowLongPtrW(w, -21) as *mut SmpWinOwn;
        // Messages that come while the window is made.
        if own.is_null() { return DefWindowProcW(w, m, a, b); }
        // A call to Windows may come back here with another message before it returns, so nothing of `own` is held then.
        let link = (*own).link.clone();
        let (x, y) = (b as i16 as i32, (b >> 16) as i16 as i32);
        match m {
            0x000F => { __smp_paint(w, &link); return 0; }
            0x0014 => return 1,
            0x0005 if a != 1 => { link.__smp_resized((x & 0xffff).max(1) as usize, (y & 0xffff).max(1) as usize, __smp_dpi(w)); return 0; }
            0x02E0 => {
                let r = &*(b as *const [i32; 4]);
                SetWindowPos(w, std::ptr::null_mut(), r[0], r[1], r[2] - r[0], r[3] - r[1], 0x14);
                let mut inner = [0; 4];
                GetClientRect(w, &mut inner);
                link.__smp_resized(inner[2].max(1) as usize, inner[3].max(1) as usize, __smp_dpi(w));
                return 0;
            }
            0x0010 => { link.__smp_tell(Event::Close); return 0; }
            0x0007 | 0x0008 => link.__smp_tell(Event::Focus(m == 7)),
            0x0020 if b & 0xffff == 1 => { __smp_win_cursor(&link); return 1; }
            0x8000 => {
                let title = { let s = link.__smp_lock(); (s.title != (*own).title).then(|| s.title.clone()) };
                if let Some(t) = title { SetWindowTextW(w, __smp_wide(&t).as_ptr()); (*own).title = t; }
                if (*own).inside { __smp_win_cursor(&link); }
                if std::mem::take(&mut link.__smp_lock().is_new) { InvalidateRect(w, std::ptr::null(), 0); }
                return 0;
            }
            0x8001 => { DestroyWindow(w); return 0; }
            0x0002 => {
                SetWindowLongPtrW(w, -21, 0);
                drop(Box::from_raw(own));
                PostQuitMessage(0);
                return 0;
            }
            0x0100 | 0x0101 | 0x0104 | 0x0105 => {
                if let Some(key) = __smp_win_key(a as u32) {
                    let is = |k| GetKeyState(k) < 0;
                    let up = m & 1 == 1;
                    let k = KeyPress { key, shift: is(0x10), ctrl: is(0x11), alt: is(0x12), meta: is(0x5B) || is(0x5C), again: !up && b & (1 << 30) != 0 };
                    link.__smp_tell(if up { Event::KeyUp(k) } else { Event::Key(k) });
                }
            }
            0x0102 => {
                // Two of them make a letter beyond the first 65536.
                let unit = a as u16;
                if (0xD800..0xDC00).contains(&unit) { (*own).half = unit; return 0; }
                let half = std::mem::take(&mut (*own).half);
                let units = if (0xDC00..0xE000).contains(&unit) { vec![half, unit] } else { vec![unit] };
                if let Ok(s) = String::from_utf16(&units) { if !s.chars().any(char::is_control) { link.__smp_tell(Event::Text(s)); } }
                return 0;
            }
            0x0200 => {
                if !(*own).inside {
                    (*own).inside = true;
                    TrackMouseEvent(&mut SmpTrack { size: std::mem::size_of::<SmpTrack>() as u32, flags: 2, window: w, hover: 0 });
                }
                link.__smp_tell(Event::Move(MouseMove { x, y }));
                return 0;
            }
            0x02A3 => { (*own).inside = false; link.__smp_tell(Event::Leave); return 0; }
            0x0201 | 0x0204 | 0x0207 | 0x0202 | 0x0205 | 0x0208 => {
                let (button, down) = match m { 0x0201 => (0, true), 0x0202 => (0, false), 0x0204 => (2, true), 0x0205 => (2, false), 0x0207 => (1, true), _ => (1, false) };
                let before = (*own).buttons;
                (*own).buttons = if down { before | 1 << button } else { before & !(1 << button) };
                // Whoever drags out of the window is still heard.
                if down { if before == 0 { SetCapture(w); } link.__smp_pressed(x, y, button, GetMessageTime() as u32 as u64); }
                else { if before == 1 << button { ReleaseCapture(); } link.__smp_released(x, y, button); }
                return 0;
            }
            0x020A | 0x020E => {
                let steps = (a >> 16) as i16 as f32 / 120.0;
                link.__smp_tell(Event::Wheel(if m == 0x020A { MouseWheel { x: 0.0, y: -steps } } else { MouseWheel { x: steps, y: 0.0 } }));
                return 0;
            }
            _ => {}
        }
        DefWindowProcW(w, m, a, b)
    }
}
unsafe fn __smp_paint(w: SmpHandle, link: &SmpWindowLink) {
    unsafe {
        let mut p = std::mem::zeroed::<SmpWinPaint>();
        let dc = BeginPaint(w, &mut p);
        let mut inner = [0; 4];
        GetClientRect(w, &mut inner);
        let s = link.__smp_lock();
        let (width, height) = if s.frame_width == 0 { (0, 0) } else { (s.frame_width as i32, (s.frame.len() / s.frame_width) as i32) };
        if height > 0 {
            // A height below zero: the first row is the one on top.
            let info = SmpBitmapInfo { size: 40, width, height: -height, planes: 1, bits: 32, compression: 0, image: 0, per_meter: [0; 2], colors: [0; 2], palette: 0 };
            SetDIBitsToDevice(dc, 0, 0, width as u32, height as u32, 0, 0, 0, height as u32, s.frame.as_ptr(), &info, 0);
        }
        // Until the program has drawn for a larger window, the rest looks like the last pixel.
        let last = s.frame.last().copied().unwrap_or(0xffffff);
        drop(s);
        let brush = CreateSolidBrush((last & 0xff) << 16 | last & 0xff00 | last >> 16 & 0xff);
        FillRect(dc, &[width, 0, inner[2], inner[3]], brush);
        FillRect(dc, &[0, height, width.min(inner[2]), inner[3]], brush);
        DeleteObject(brush);
        EndPaint(w, &p);
    }
}
fn __smp_win_cursor(link: &SmpWindowLink) {
    let id = match &link.__smp_lock().cursor[..] { "pointer" => 32649, "text" => 32513, "wait" => 32514, "crosshair" => 32515, "move" => 32646, "col-resize" => 32644, "row-resize" => 32645, "not-allowed" => 32648, _ => 32512usize };
    // Safety: these are numbers of cursors that every Windows has.
    unsafe { SetCursor(LoadCursorW(std::ptr::null_mut(), id as *const u16)); }
}
// The name of a key as in a browser. A key that writes something is what it writes without Shift.
fn __smp_win_key(code: u32) -> Option<String> {
    let name = match code {
        0x08 => "Backspace", 0x09 => "Tab", 0x0D => "Enter", 0x10 => "Shift", 0x11 => "Control", 0x12 => "Alt", 0x14 => "CapsLock", 0x1B => "Escape",
        0x21 => "PageUp", 0x22 => "PageDown", 0x23 => "End", 0x24 => "Home", 0x25 => "ArrowLeft", 0x26 => "ArrowUp", 0x27 => "ArrowRight", 0x28 => "ArrowDown",
        0x2D => "Insert", 0x2E => "Delete", 0x5B | 0x5C => "Meta",
        0x70..=0x87 => return Some(format!("F{}", code - 0x6F)),
        _ => "",
    };
    if !name.is_empty() { return Some(name.to_string()); }
    // Safety: it only looks up a table. The highest bit says that the key waits for the next one, as `^` does.
    let c = char::from_u32(unsafe { MapVirtualKeyW(code, 2) } & 0x7fff_ffff)?;
    (c >= ' ').then(|| c.to_lowercase().collect())
}
fn clipboard() -> String {
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 { return String::new(); }
        // 13 is text in UTF-16 with a zero at its end. It belongs to Windows, and is there until the clipboard is closed.
        let data = GetClipboardData(13);
        let from = if data.is_null() { std::ptr::null_mut() } else { GlobalLock(data) } as *const u16;
        let mut units = Vec::new();
        if !from.is_null() {
            while *from.add(units.len()) != 0 { units.push(*from.add(units.len())); }
            GlobalUnlock(data);
        }
        CloseClipboard();
        String::from_utf16_lossy(&units).replace("\r\n", "\n")
    }
}
fn set_clipboard(text: &str) {
    let units = __smp_wide(&text.replace("\r\n", "\n").replace('\n', "\r\n"));
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 { return; }
        EmptyClipboard();
        // 2: memory that Windows may move, which the clipboard wants.
        let data = GlobalAlloc(2, units.len() * 2);
        let to = if data.is_null() { data } else { GlobalLock(data) } as *mut u16;
        if !to.is_null() {
            std::ptr::copy_nonoverlapping(units.as_ptr(), to, units.len());
            GlobalUnlock(data);
            // From here on it belongs to the clipboard.
            if SetClipboardData(13, data).is_null() { GlobalFree(data); }
        }
        CloseClipboard();
    }
}
