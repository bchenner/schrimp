use super::*;
// Linux and the other systems with X11, also inside Wayland, which brings an X11 server along. The library is looked
// up when a window opens, so a program starts without it too.
type SmpXId = std::ffi::c_ulong;
type SmpXPtr = *mut std::ffi::c_void;
// All events begin with the same five fields; what follows depends on the kind. 24 numbers is the size in Xlib.h.
#[repr(C)] #[derive(Clone, Copy)] union SmpXEvent { kind: std::ffi::c_int, input: SmpXInput, size: SmpXSize, message: SmpXMessage, asked: SmpXAsked, all: [std::ffi::c_long; 24] }
#[repr(C)] #[derive(Clone, Copy)] struct SmpXHead { kind: std::ffi::c_int, serial: SmpXId, sent: std::ffi::c_int, display: SmpXPtr, window: SmpXId }
#[repr(C)] #[derive(Clone, Copy)] struct SmpXInput { head: SmpXHead, root: SmpXId, sub: SmpXId, time: SmpXId, x: std::ffi::c_int, y: std::ffi::c_int, root_x: std::ffi::c_int, root_y: std::ffi::c_int, state: std::ffi::c_uint, code: std::ffi::c_uint, same: std::ffi::c_int }
#[repr(C)] #[derive(Clone, Copy)] struct SmpXSize { head: SmpXHead, window: SmpXId, x: std::ffi::c_int, y: std::ffi::c_int, width: std::ffi::c_int, height: std::ffi::c_int }
#[repr(C)] #[derive(Clone, Copy)] struct SmpXMessage { head: SmpXHead, about: SmpXId, format: std::ffi::c_int, data: [std::ffi::c_long; 5] }
// For an answer (31) `window` is who asked, and the fields are one place earlier.
#[repr(C)] #[derive(Clone, Copy)] struct SmpXAsked { head: SmpXHead, a: SmpXId, b: SmpXId, c: SmpXId, d: SmpXId, e: SmpXId }
#[repr(C)] #[derive(Clone, Copy)] struct SmpXVisual { visual: SmpXPtr, id: SmpXId, screen: std::ffi::c_int, depth: std::ffi::c_int, class: std::ffi::c_int, red: SmpXId, green: SmpXId, blue: SmpXId, map_size: std::ffi::c_int, bits: std::ffi::c_int }
#[repr(C)] #[derive(Clone, Copy)] struct SmpXLook { back_map: SmpXId, back: SmpXId, border_map: SmpXId, border: SmpXId, keep: std::ffi::c_int, place: std::ffi::c_int, store: std::ffi::c_int, planes: SmpXId, pixel: SmpXId, under: std::ffi::c_int, events: std::ffi::c_long, not_on: std::ffi::c_long, alone: std::ffi::c_int, colors: SmpXId, cursor: SmpXId }
macro_rules! __smp_xlib { ($($name:ident($($t:ty),*) $(-> $r:ty)?;)*) => {
    #[allow(non_snake_case)]
    struct SmpX { $($name: unsafe extern "C" fn($($t),*) $(-> $r)?,)* create_ic: unsafe extern "C" fn(SmpXPtr, ...) -> SmpXPtr }
    impl SmpX { fn __smp_load() -> Option<SmpX> {
        use std::ffi::{c_char, c_int};
        unsafe extern "C" {
            fn dlopen(name: *const c_char, how: c_int) -> SmpXPtr;
            fn dlsym(lib: SmpXPtr, name: *const c_char) -> SmpXPtr;
        }
        // Safety: the types are those of Xlib.h, which have not changed since 1987.
        unsafe {
            let lib = [c"libX11.so.6", c"libX11.so"].iter().map(|n| dlopen(n.as_ptr(), 2)).find(|l| !l.is_null())?;
            let get = |name: &str| { let name = std::ffi::CString::new(name).ok()?; Some(dlsym(lib, name.as_ptr())).filter(|f| !f.is_null()) };
            Some(SmpX { $($name: std::mem::transmute::<SmpXPtr, unsafe extern "C" fn($($t),*) $(-> $r)?>(get(stringify!($name))?),)*
                create_ic: std::mem::transmute::<SmpXPtr, unsafe extern "C" fn(SmpXPtr, ...) -> SmpXPtr>(get("XCreateIC")?) })
        }
    } }
} }
__smp_xlib! {
    XOpenDisplay(*const std::ffi::c_char) -> SmpXPtr;
    XCloseDisplay(SmpXPtr) -> std::ffi::c_int;
    XConnectionNumber(SmpXPtr) -> std::ffi::c_int;
    XDefaultScreen(SmpXPtr) -> std::ffi::c_int;
    XDefaultRootWindow(SmpXPtr) -> SmpXId;
    XResourceManagerString(SmpXPtr) -> *const std::ffi::c_char;
    XMatchVisualInfo(SmpXPtr, std::ffi::c_int, std::ffi::c_int, std::ffi::c_int, *mut SmpXVisual) -> std::ffi::c_int;
    XCreateColormap(SmpXPtr, SmpXId, SmpXPtr, std::ffi::c_int) -> SmpXId;
    XCreateWindow(SmpXPtr, SmpXId, std::ffi::c_int, std::ffi::c_int, std::ffi::c_uint, std::ffi::c_uint, std::ffi::c_uint, std::ffi::c_int, std::ffi::c_uint, SmpXPtr, SmpXId, *const SmpXLook) -> SmpXId;
    XMapWindow(SmpXPtr, SmpXId) -> std::ffi::c_int;
    XInternAtom(SmpXPtr, *const std::ffi::c_char, std::ffi::c_int) -> SmpXId;
    XSetWMProtocols(SmpXPtr, SmpXId, *mut SmpXId, std::ffi::c_int) -> std::ffi::c_int;
    XStoreName(SmpXPtr, SmpXId, *const std::ffi::c_char) -> std::ffi::c_int;
    XChangeProperty(SmpXPtr, SmpXId, SmpXId, SmpXId, std::ffi::c_int, std::ffi::c_int, *const u8, std::ffi::c_int) -> std::ffi::c_int;
    XGetWindowProperty(SmpXPtr, SmpXId, SmpXId, std::ffi::c_long, std::ffi::c_long, std::ffi::c_int, SmpXId, *mut SmpXId, *mut std::ffi::c_int, *mut SmpXId, *mut SmpXId, *mut *mut u8) -> std::ffi::c_int;
    XCreateGC(SmpXPtr, SmpXId, SmpXId, SmpXPtr) -> SmpXPtr;
    XSetForeground(SmpXPtr, SmpXPtr, SmpXId) -> std::ffi::c_int;
    XFillRectangle(SmpXPtr, SmpXId, SmpXPtr, std::ffi::c_int, std::ffi::c_int, std::ffi::c_uint, std::ffi::c_uint) -> std::ffi::c_int;
    XCreateImage(SmpXPtr, SmpXPtr, std::ffi::c_uint, std::ffi::c_int, std::ffi::c_int, *const u32, std::ffi::c_uint, std::ffi::c_uint, std::ffi::c_int, std::ffi::c_int) -> SmpXPtr;
    XPutImage(SmpXPtr, SmpXId, SmpXPtr, SmpXPtr, std::ffi::c_int, std::ffi::c_int, std::ffi::c_int, std::ffi::c_int, std::ffi::c_uint, std::ffi::c_uint) -> std::ffi::c_int;
    XFree(SmpXPtr) -> std::ffi::c_int;
    XFlush(SmpXPtr) -> std::ffi::c_int;
    XPending(SmpXPtr) -> std::ffi::c_int;
    XNextEvent(SmpXPtr, *mut SmpXEvent) -> std::ffi::c_int;
    XSendEvent(SmpXPtr, SmpXId, std::ffi::c_int, std::ffi::c_long, *const SmpXEvent) -> std::ffi::c_int;
    XFilterEvent(*const SmpXEvent, SmpXId) -> std::ffi::c_int;
    XSetErrorHandler(unsafe extern "C" fn(SmpXPtr, SmpXPtr) -> std::ffi::c_int) -> SmpXPtr;
    XkbSetDetectableAutoRepeat(SmpXPtr, std::ffi::c_int, *mut std::ffi::c_int) -> std::ffi::c_int;
    XLookupString(*const SmpXEvent, *mut u8, std::ffi::c_int, *mut SmpXId, SmpXPtr) -> std::ffi::c_int;
    Xutf8LookupString(SmpXPtr, *const SmpXEvent, *mut u8, std::ffi::c_int, *mut SmpXId, *mut std::ffi::c_int) -> std::ffi::c_int;
    XSetLocaleModifiers(*const std::ffi::c_char) -> *const std::ffi::c_char;
    XOpenIM(SmpXPtr, SmpXPtr, SmpXPtr, SmpXPtr) -> SmpXPtr;
    XSetICFocus(SmpXPtr);
    XUnsetICFocus(SmpXPtr);
    XCreateFontCursor(SmpXPtr, std::ffi::c_uint) -> SmpXId;
    XFreeCursor(SmpXPtr, SmpXId) -> std::ffi::c_int;
    XDefineCursor(SmpXPtr, SmpXId, SmpXId) -> std::ffi::c_int;
    XSetSelectionOwner(SmpXPtr, SmpXId, SmpXId, SmpXId) -> std::ffi::c_int;
    XConvertSelection(SmpXPtr, SmpXId, SmpXId, SmpXId, SmpXId, SmpXId) -> std::ffi::c_int;
    XExtendedMaxRequestSize(SmpXPtr) -> std::ffi::c_long;
}
// Two ends of a pipe: a byte into one of them wakes the thread of the window. It ends when this end is closed.
pub struct OsWindow(std::os::unix::net::UnixStream);
impl SmpOsWindow for OsWindow {
    fn poke(&self) { let _ = std::io::Write::write(&mut &self.0, &[1]); }
    // Only the thread of the window can ask. Another program that does not answer costs a second.
    fn clipboard(&self, link: &SmpWindowLink) -> String {
        let mut s = link.__smp_lock();
        (s.got_clip, s.asks_clip) = (None, true);
        drop(s);
        self.poke();
        let s = link.__smp_lock();
        let (mut s, _) = link.news.wait_timeout_while(s, std::time::Duration::from_secs(1), |s| s.got_clip.is_none() && !s.gone).unwrap_or_else(|e| e.into_inner());
        s.got_clip.take().unwrap_or_default()
    }
    fn set_clipboard(&self, link: &SmpWindowLink, text: &str) { link.__smp_lock().new_clip = Some(text.to_string()); self.poke(); }
}
struct SmpXOwn { x: SmpX, display: SmpXPtr, window: SmpXId, visual: SmpXVisual, gc: SmpXPtr, input: SmpXPtr, names: [SmpXId; 8], title: String, cursor: String, down: Vec<u32>, clip: Option<String>, scale: f32, parts: Option<Vec<u8>> }
pub fn open_window(link: std::sync::Arc<SmpWindowLink>, width: usize, height: usize) -> Result<OsWindow, String> {
    let (ours, theirs) = std::os::unix::net::UnixStream::pair().map_err(|e| e.to_string())?;
    // A byte that finds no room is not needed: others are waiting already.
    ours.set_nonblocking(true).and_then(|()| theirs.set_nonblocking(true)).map_err(|e| e.to_string())?;
    let (to, from) = std::sync::mpsc::channel();
    let started = std::thread::Builder::new().spawn(move || {
        match unsafe { __smp_make_window(&link, width, height) } {
            Ok(own) => { let _ = to.send(Ok(())); unsafe { __smp_window_runs(own, &link, theirs) } }
            Err(e) => { let _ = to.send(Err(e)); }
        }
        link.__smp_over();
    });
    started.map_err(|e| e.to_string())?;
    from.recv().unwrap_or_else(|_| Err("the window has gone".to_string())).map(|()| OsWindow(ours))
}
unsafe extern "C" fn __smp_x_error(_: SmpXPtr, _: SmpXPtr) -> std::ffi::c_int { 0 }
unsafe fn __smp_make_window(link: &SmpWindowLink, width: usize, height: usize) -> Result<SmpXOwn, String> {
    use std::ffi::{c_char, c_int};
    use std::ptr::{null, null_mut};
    unsafe extern "C" { fn setlocale(what: c_int, to: *const c_char) -> *const c_char; }
    let Some(x) = SmpX::__smp_load() else { return Err("it needs the library libX11".to_string()) };
    unsafe {
        // 0 is LC_CTYPE: which letters a key makes, for the input of Chinese, Japanese and the like.
        setlocale(0, c"".as_ptr());
        (x.XSetLocaleModifiers)(c"".as_ptr());
        let display = (x.XOpenDisplay)(null());
        if display.is_null() { return Err(match std::env::var("DISPLAY") { Ok(d) => format!("no answer from the display {}", d), Err(_) => "there is no screen here (`DISPLAY` is not set)".to_string() }); }
        // Without this, a program that goes away while it asks for the clipboard would end this one.
        (x.XSetErrorHandler)(__smp_x_error);
        let (screen, root) = ((x.XDefaultScreen)(display), (x.XDefaultRootWindow)(display));
        let mut visual = std::mem::zeroed::<SmpXVisual>();
        // 4: a pixel holds its color, 8 bits each for red, green and blue.
        if (x.XMatchVisualInfo)(display, screen, 24, 4, &mut visual) == 0 { (x.XCloseDisplay)(display); return Err("the screen has no 24 bit colors".to_string()); }
        let all = (x.XResourceManagerString)(display);
        let all = if all.is_null() { String::new() } else { std::ffi::CStr::from_ptr(all).to_string_lossy().into_owned() };
        let dpi = all.lines().find_map(|l| l.strip_prefix("Xft.dpi:")?.trim().parse::<f32>().ok()).unwrap_or(96.0);
        let scale = if (48.0..=960.0).contains(&dpi) { dpi / 96.0 } else { 1.0 };
        let size = |n: usize| (n as f32 * scale).round().clamp(1.0, 32767.0) as usize;
        let (w, h) = (size(width), size(height));
        let mut look = std::mem::zeroed::<SmpXLook>();
        look.colors = (x.XCreateColormap)(display, root, visual.visual, 0);
        // Whatever grows keeps what is there, in the corner on top and left, and is not cleared.
        look.keep = 1;
        // Keys, buttons, the mouse coming, going and moving, the focus, a new size, parts to draw again, the clipboard.
        look.events = 0x62807f;
        // Which fields of `look` count: back_map, border, keep, events, colors.
        let window = (x.XCreateWindow)(display, root, 0, 0, w as u32, h as u32, 0, 24, 1, visual.visual, 0x2819, &look);
        let names = [c"WM_DELETE_WINDOW", c"_NET_WM_NAME", c"UTF8_STRING", c"CLIPBOARD", c"TARGETS", c"SCHRIMP_CLIPBOARD", c"INCR", c"_NET_WM_PING"].map(|n| (x.XInternAtom)(display, n.as_ptr(), 0));
        (x.XSetWMProtocols)(display, window, [names[0]].as_mut_ptr(), 1);
        (x.XkbSetDetectableAutoRepeat)(display, 1, null_mut());
        let im = (x.XOpenIM)(display, null_mut(), null_mut(), null_mut());
        // 0x408: whoever helps with the input shows its own windows.
        let input = if im.is_null() { null_mut() } else { (x.create_ic)(im, c"inputStyle".as_ptr(), 0x408 as SmpXId, c"clientWindow".as_ptr(), window, c"focusWindow".as_ptr(), window, null_mut::<u8>()) };
        let gc = (x.XCreateGC)(display, window, 0, null_mut());
        let mut own = SmpXOwn { x, display, window, visual, gc, input, names, title: String::new(), cursor: String::new(), down: Vec::new(), clip: None, scale, parts: None };
        own.__smp_news(link);
        (own.x.XMapWindow)(display, window);
        (own.x.XFlush)(display);
        let mut s = link.__smp_lock();
        (s.width, s.height, s.scale) = (w, h, scale);
        drop(s);
        Ok(own)
    }
}
unsafe fn __smp_window_runs(mut own: SmpXOwn, link: &SmpWindowLink, wake: std::os::unix::net::UnixStream) {
    use std::os::fd::AsRawFd;
    #[repr(C)] struct Wait { file: std::ffi::c_int, want: i16, got: i16 }
    unsafe extern "C" { fn poll(files: *mut Wait, n: std::ffi::c_ulong, ms: std::ffi::c_int) -> std::ffi::c_int; }
    unsafe {
        loop {
            while (own.x.XPending)(own.display) > 0 {
                let mut e = SmpXEvent { all: [0; 24] };
                (own.x.XNextEvent)(own.display, &mut e);
                if (own.x.XFilterEvent)(&e, 0) == 0 { own.__smp_event(link, &mut e); }
            }
            own.__smp_news(link);
            (own.x.XFlush)(own.display);
            // Drawing may have read more events, which `poll` does not see.
            if (own.x.XPending)(own.display) > 0 { continue; }
            let mut files = [Wait { file: (own.x.XConnectionNumber)(own.display), want: 1, got: 0 }, Wait { file: wake.as_raw_fd(), want: 1, got: 0 }];
            poll(files.as_mut_ptr(), 2, -1);
            let mut some = [0; 64];
            // No bytes and no error: the other end is closed, as the program has let go of the window.
            loop { match std::io::Read::read(&mut &wake, &mut some) { Ok(0) => { (own.x.XCloseDisplay)(own.display); return; } Ok(_) => {} Err(_) => break } }
        }
    }
}
impl SmpXOwn { unsafe fn __smp_news(&mut self, link: &SmpWindowLink) {
    unsafe {
        let mut s = link.__smp_lock();
        let title = (s.title != self.title).then(|| s.title.clone());
        let cursor = (s.cursor != self.cursor).then(|| s.cursor.clone());
        let (draw, clip, ask) = (std::mem::take(&mut s.is_new), s.new_clip.take(), std::mem::take(&mut s.asks_clip));
        drop(s);
        if let Some(t) = title {
            // 8 bits for each letter. The old name is for window managers from before UTF-8.
            (self.x.XChangeProperty)(self.display, self.window, self.names[1], self.names[2], 8, 0, t.as_ptr(), t.len() as i32);
            if let Ok(t) = std::ffi::CString::new(&t[..]) { (self.x.XStoreName)(self.display, self.window, t.as_ptr()); }
            self.title = t;
        }
        if let Some(c) = cursor {
            // The numbers of cursorfont.h.
            let id = match &c[..] { "pointer" => 60, "text" => 152, "wait" => 150, "crosshair" => 34, "move" => 52, "col-resize" => 108, "row-resize" => 116, "not-allowed" => 0, _ => 68 };
            let shape = (self.x.XCreateFontCursor)(self.display, id);
            (self.x.XDefineCursor)(self.display, self.window, shape);
            (self.x.XFreeCursor)(self.display, shape);
            self.cursor = c;
        }
        if let Some(t) = clip { self.clip = Some(t); (self.x.XSetSelectionOwner)(self.display, self.names[3], self.window, 0); }
        if ask {
            if let Some(t) = &self.clip { link.__smp_clip_is(t.clone()); }
            else { (self.x.XConvertSelection)(self.display, self.names[3], self.names[2], self.names[5], self.window, 0); }
        }
        if draw { self.__smp_draw(link); }
    }
} }
impl SmpXOwn { unsafe fn __smp_draw(&mut self, link: &SmpWindowLink) {
    let s = link.__smp_lock();
    let (width, height) = if s.frame_width == 0 { (0, 0) } else { (s.frame_width, s.frame.len() / s.frame_width) };
    unsafe {
        if height > 0 {
            // Safety: the image only points at the pixels, and is gone before they change.
            let image = (self.x.XCreateImage)(self.display, self.visual.visual, 24, 2, 0, s.frame.as_ptr(), width as u32, height as u32, 32, width as i32 * 4);
            if !image.is_null() {
                (self.x.XPutImage)(self.display, self.window, self.gc, image, 0, 0, 0, 0, width as u32, height as u32);
                (self.x.XFree)(image);
            }
        }
        // Until the program has drawn for a larger window, the rest looks like the last pixel.
        (self.x.XSetForeground)(self.display, self.gc, s.frame.last().map_or(0xffffff, |p| p & 0xffffff) as SmpXId);
        if s.width > width { (self.x.XFillRectangle)(self.display, self.window, self.gc, width as i32, 0, (s.width - width) as u32, s.height as u32); }
        if s.height > height { (self.x.XFillRectangle)(self.display, self.window, self.gc, 0, height as i32, width as u32, (s.height - height) as u32); }
    }
} }
impl SmpXOwn { unsafe fn __smp_event(&mut self, link: &SmpWindowLink, e: &mut SmpXEvent) {
    // Safety: `kind` says which of the fields X11 has filled.
    unsafe {
        match e.kind {
            2 | 3 => {
                let (up, k) = (e.kind == 3, e.input);
                if let Some(key) = self.__smp_key(e) {
                    let again = !up && self.down.contains(&k.code);
                    self.down.retain(|c| *c != k.code);
                    if !up { self.down.push(k.code); }
                    let is = |bit| k.state & bit != 0;
                    // What X11 says is from before this key; elsewhere a key like Shift counts for itself.
                    let with = |name: &str, bit| if key == name { !up } else { is(bit) };
                    let k = KeyPress { shift: with("Shift", 1), ctrl: with("Control", 4), alt: with("Alt", 8), meta: with("Meta", 64), again, key };
                    link.__smp_tell(if up { Event::KeyUp(k) } else { Event::Key(k) });
                }
                // With Alt or the Windows key it is a command, not a text.
                if !up && k.state & 0x48 == 0 {
                    let t = self.__smp_text(e);
                    if !t.is_empty() && !t.chars().any(char::is_control) { link.__smp_tell(Event::Text(t)); }
                }
            }
            4 | 5 => {
                let (b, down) = (e.input, e.kind == 4);
                let at = |i: u32| [0, 0, 1, 2][i as usize];
                match b.code {
                    1..=3 if down => link.__smp_pressed(b.x, b.y, at(b.code), b.time as u64),
                    1..=3 => link.__smp_released(b.x, b.y, at(b.code)),
                    // The wheel is four buttons.
                    4..=7 if down => link.__smp_tell(Event::Wheel(match b.code { 4 => MouseWheel { x: 0.0, y: -1.0 }, 5 => MouseWheel { x: 0.0, y: 1.0 }, 6 => MouseWheel { x: -1.0, y: 0.0 }, _ => MouseWheel { x: 1.0, y: 0.0 } })),
                    _ => {}
                }
            }
            6 => link.__smp_tell(Event::Move(MouseMove { x: e.input.x, y: e.input.y })),
            // `state` stands where `mode` is here: a pressed button borrows the mouse, and only 0 is a mouse that leaves.
            8 if e.input.state == 0 => link.__smp_tell(Event::Leave),
            9 | 10 => {
                if !self.input.is_null() { if e.kind == 9 { (self.x.XSetICFocus)(self.input) } else { (self.x.XUnsetICFocus)(self.input) } }
                self.down.clear();
                link.__smp_tell(Event::Focus(e.kind == 9));
            }
            12 => self.__smp_draw(link),
            22 => { let s = e.size; link.__smp_resized(s.width.max(1) as usize, s.height.max(1) as usize, self.scale); }
            // The clipboard belongs to another program now.
            29 => self.clip = None,
            30 => self.__smp_gives_clip(e.asked),
            31 => self.__smp_takes_clip(link, e.asked),
            28 => self.__smp_more_clip(link, e.asked),
            33 if e.message.data[0] as SmpXId == self.names[0] => link.__smp_tell(Event::Close),
            _ => {}
        }
    }
} }
// The name of a key as in a browser. A key that writes something is what it writes without Shift.
impl SmpXOwn { unsafe fn __smp_key(&self, e: &SmpXEvent) -> Option<String> {
    unsafe {
        // 0: a text of an input method, not a key.
        if e.input.code == 0 { return None; }
        let (mut some, mut sym) = ([0; 32], 0);
        (self.x.XLookupString)(e, some.as_mut_ptr(), 32, &mut sym, std::ptr::null_mut());
        // The numbers of keysymdef.h; those from 0xff80 on are on the block of digits.
        let name = match sym {
            0xff08 => "Backspace", 0xff09 | 0xfe20 | 0xff89 => "Tab", 0xff0d | 0xff8d => "Enter", 0xff1b => "Escape", 0xffff | 0xff9f => "Delete", 0xff63 | 0xff9e => "Insert",
            0xff50 | 0xff95 => "Home", 0xff57 | 0xff9c => "End", 0xff55 | 0xff9a => "PageUp", 0xff56 | 0xff9b => "PageDown",
            0xff51 | 0xff96 => "ArrowLeft", 0xff52 | 0xff97 => "ArrowUp", 0xff53 | 0xff98 => "ArrowRight", 0xff54 | 0xff99 => "ArrowDown",
            0xffe1 | 0xffe2 => "Shift", 0xffe3 | 0xffe4 => "Control", 0xffe5 => "CapsLock", 0xffe9 | 0xffea | 0xfe03 => "Alt", 0xffe7 | 0xffe8 | 0xffeb | 0xffec => "Meta",
            0xffbe..=0xffd5 => return Some(format!("F{}", sym - 0xffbd)),
            _ => "",
        };
        if !name.is_empty() { return Some(name.to_string()); }
        // The same key without Shift, Control and so on; bits 13 and 14 are the chosen layout. The digits need Num Lock.
        let mut plain = *e;
        plain.kind = 2;
        plain.input.state &= if (0xff80..=0xffbd).contains(&sym) { 0x6010 } else { 0x6000 };
        (self.x.XLookupString)(&plain, some.as_mut_ptr(), 32, &mut sym, std::ptr::null_mut());
        let c = match sym { 0x20..=0x7e | 0xa0..=0xff => char::from_u32(sym as u32), 0x0100_0100..=0x0110_ffff => char::from_u32(sym as u32 - 0x0100_0000), _ => self.__smp_text(&plain).chars().next() };
        c.filter(|c| !c.is_control()).map(|c| c.to_lowercase().collect())
    }
} }
impl SmpXOwn { unsafe fn __smp_text(&self, e: &SmpXEvent) -> String {
    let (mut some, mut sym, mut how) = (vec![0; 256], 0, 0);
    unsafe {
        // Without an input method there are only the letters of Latin-1.
        if self.input.is_null() {
            let n = (self.x.XLookupString)(e, some.as_mut_ptr(), 256, &mut sym, std::ptr::null_mut());
            return some[..n.max(0) as usize].iter().map(|b| *b as char).collect();
        }
        let mut n = (self.x.Xutf8LookupString)(self.input, e, some.as_mut_ptr(), 256, &mut sym, &mut how);
        // -1: it did not fit, and `n` is the room that it needs.
        if how == -1 { some.resize(n.max(0) as usize, 0); n = (self.x.Xutf8LookupString)(self.input, e, some.as_mut_ptr(), n, &mut sym, &mut how); }
        // 2 and 4: there is a text.
        if how == 2 || how == 4 { some.truncate(n.max(0) as usize); String::from_utf8(some).unwrap_or_default() } else { String::new() }
    }
} }
// Another program wants the text that this one has put into the clipboard: which one, and where it goes.
impl SmpXOwn { unsafe fn __smp_gives_clip(&self, ask: SmpXAsked) {
    let (who, selection, target, place, time) = (ask.a, ask.b, ask.c, ask.d, ask.e);
    let place = if place == 0 { target } else { place };
    unsafe {
        let most = (self.x.XExtendedMaxRequestSize)(self.display) as usize * 4;
        let mut done = 0;
        // 4 is the type ATOM, and 31 the type STRING.
        if target == self.names[4] {
            let kinds = [self.names[4], self.names[2]];
            (self.x.XChangeProperty)(self.display, who, place, 4, 32, 0, kinds.as_ptr().cast(), 2);
            done = place;
        } else if let Some(t) = self.clip.as_ref().filter(|t| target == self.names[2] && t.len() + 64 < most.max(1 << 17)) {
            (self.x.XChangeProperty)(self.display, who, place, target, 8, 0, t.as_ptr(), t.len() as i32);
            done = place;
        }
        let mut answer = SmpXEvent { all: [0; 24] };
        answer.asked = SmpXAsked { head: SmpXHead { kind: 31, window: who, ..ask.head }, a: selection, b: target, c: done, d: time, e: 0 };
        (self.x.XSendEvent)(self.display, who, 0, 0, &answer);
    }
} }
impl SmpXOwn { unsafe fn __smp_clip_part(&self) -> (SmpXId, Vec<u8>) {
    let (mut kind, mut bits, mut n, mut left, mut data) = (0, 0, 0, 0, std::ptr::null_mut());
    unsafe {
        // Read and removed, which tells the other program to go on. 0: whatever type it has.
        (self.x.XGetWindowProperty)(self.display, self.window, self.names[5], 0, 0x1fff_ffff, 1, 0, &mut kind, &mut bits, &mut n, &mut left, &mut data);
        if data.is_null() { return (kind, Vec::new()); }
        let part = if bits == 8 { std::slice::from_raw_parts(data, n as usize).to_vec() } else { Vec::new() };
        (self.x.XFree)(data.cast());
        (kind, part)
    }
} }
impl SmpXOwn { unsafe fn __smp_takes_clip(&mut self, link: &SmpWindowLink, answer: SmpXAsked) {
    // Nothing there, or not a text.
    if answer.c == 0 { link.__smp_clip_is(String::new()); return; }
    let (kind, part) = unsafe { self.__smp_clip_part() };
    // A long text comes in parts.
    if kind == self.names[6] { self.parts = Some(Vec::new()); } else { link.__smp_clip_is(String::from_utf8_lossy(&part).into_owned()); }
} }
impl SmpXOwn { unsafe fn __smp_more_clip(&mut self, link: &SmpWindowLink, change: SmpXAsked) {
    // `a` is the name, and `c` holds 0 for a new value and 1 for a removed one.
    if self.parts.is_none() || change.a != self.names[5] || change.c as u32 != 0 { return; }
    let (_, part) = unsafe { self.__smp_clip_part() };
    // A part without bytes is the end.
    if part.is_empty() { link.__smp_clip_is(String::from_utf8_lossy(&self.parts.take().unwrap_or_default()).into_owned()); }
    else if let Some(all) = &mut self.parts { all.extend(part); }
} }
impl SmpWindowLink { fn __smp_clip_is(&self, text: String) { self.__smp_lock().got_clip = Some(text); self.news.notify_all(); } }
