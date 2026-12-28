use super::*;
use std::ffi::{CStr, c_char, c_void};
type Id = *mut c_void;
#[repr(C)] #[derive(Clone, Copy)] struct Pair { x: f64, y: f64 }
#[repr(C)] #[derive(Clone, Copy)] struct Rect { x: f64, y: f64, w: f64, h: f64 }
#[repr(C)] #[derive(Clone, Copy)] struct Range { at: usize, len: usize }
#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> Id;
    fn objc_getProtocol(name: *const c_char) -> Id;
    fn sel_registerName(name: *const c_char) -> Id;
    fn objc_msgSend();
    fn objc_msgSendSuper();
    fn objc_allocateClassPair(parent: Id, name: *const c_char, extra: usize) -> Id;
    fn objc_registerClassPair(class: Id);
    fn class_addMethod(class: Id, name: Id, f: *const c_void, types: *const c_char) -> i8;
    fn class_addProtocol(class: Id, p: Id) -> i8;
    fn objc_autoreleasePoolPush() -> Id;
    fn objc_autoreleasePoolPop(pool: Id);
}
#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {}
#[link(name = "QuartzCore", kind = "framework")]
unsafe extern "C" {}
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFDataCreate(how: Id, from: *const u8, n: isize) -> Id;
    fn CFRelease(what: Id);
}
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    static kCGColorSpaceSRGB: Id;
    fn CGColorSpaceCreateWithName(name: Id) -> Id;
    fn CGColorCreate(space: Id, parts: *const f64) -> Id;
    fn CGDataProviderCreateWithCFData(data: Id) -> Id;
    fn CGImageCreate(w: usize, h: usize, bits: usize, pixel: usize, row: usize, space: Id, kind: u32, from: Id, map: *const f64, smooth: i8, intent: i32) -> Id;
}
// `ask!(object, c"name:", value => type; result)`: [object name: value]. The types have to be those of the method.
macro_rules! ask { ($to:expr, $name:literal $(, $v:expr => $t:ty)*; $r:ty) => {{
    let f = std::mem::transmute::<*const (), unsafe extern "C" fn(Id, Id $(, $t)*) -> $r>(objc_msgSend as unsafe extern "C" fn() as *const ());
    f($to, sel_registerName($name.as_ptr()) $(, $v)*)
}} }
fn class(name: &CStr) -> Id { unsafe { objc_getClass(name.as_ptr()) } }
unsafe fn new(name: &CStr) -> Id { unsafe { ask!(ask!(class(name), c"alloc"; Id), c"init"; Id) } }
// 4 is UTF-8.
unsafe fn string(s: &str) -> Id { unsafe { ask!(ask!(ask!(class(c"NSString"), c"alloc"; Id), c"initWithBytes:length:encoding:", s.as_ptr() => *const u8, s.len() => usize, 4 => usize; Id), c"autorelease"; Id) } }
unsafe fn text_of(s: Id) -> String {
    if s.is_null() { return String::new(); }
    let p = unsafe { ask!(s, c"UTF8String"; *const c_char) };
    if p.is_null() { String::new() } else { unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned() }
}
struct Own { link: std::sync::Arc<SmpWindowLink>, window: Id, view: Id, layer: Id, size: Pair, title: String, cursor: String, composing: bool }
struct Ask { link: std::sync::Arc<SmpWindowLink>, width: usize, height: usize, to: std::sync::mpsc::Sender<usize> }
// Where the program asks for a window: the first thread takes it from here.
static ASKS: std::sync::Mutex<Vec<Ask>> = std::sync::Mutex::new(Vec::new());
static ASKED: std::sync::Condvar = std::sync::Condvar::new();
// 0: this is not a program. 1: no window yet. Else the object that hears of the next one.
static HELPER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
// Only the first thread has them.
thread_local! { static OWNS: std::cell::RefCell<Vec<Own>> = const { std::cell::RefCell::new(Vec::new()) }; }
// A Mac gives its events to the first thread of a program only, and takes that thread for itself. So the program runs
// on another one, and the first waits for a window that it may never have to open.
pub fn beside_the_screen(program: impl FnOnce() + Send + 'static) {
    HELPER.store(1, std::sync::atomic::Ordering::SeqCst);
    let started = std::thread::Builder::new().name("main".to_string()).stack_size(8 << 20).spawn(move || {
        let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(program));
        std::process::exit(if done.is_ok() { 0 } else { 101 })
    });
    if let Err(e) = started { __smp_failed(&e.to_string()) }
    let mut asks = ASKS.lock().unwrap_or_else(|e| e.into_inner());
    while asks.is_empty() { asks = ASKED.wait(asks).unwrap_or_else(|e| e.into_inner()); }
    drop(asks);
    unsafe { runs() }
}
// The window as a number, for the messages to the first thread.
pub struct OsWindow(usize);
impl SmpOsWindow for OsWindow {
    fn poke(&self) { unsafe { tell(self.0 as Id, c"smpNews:") } }
    fn clipboard(&self, _: &SmpWindowLink) -> String { clipboard() }
    fn set_clipboard(&self, _: &SmpWindowLink, text: &str) { set_clipboard(text) }
}
impl Drop for OsWindow { fn drop(&mut self) { unsafe { tell(self.0 as Id, c"smpClose:") } } }
unsafe fn tell(who: Id, what: &CStr) { unsafe { ask!(who, c"performSelectorOnMainThread:withObject:waitUntilDone:", sel_registerName(what.as_ptr()) => Id, std::ptr::null_mut() => Id, 0 => i8; ()) } }
pub fn open_window(link: std::sync::Arc<SmpWindowLink>, width: usize, height: usize) -> Result<OsWindow, String> {
    let helper = HELPER.load(std::sync::atomic::Ordering::SeqCst);
    if helper == 0 { return Err("on a Mac only the program itself can, and this is a part of another one".to_string()); }
    let (to, from) = std::sync::mpsc::channel();
    ASKS.lock().unwrap_or_else(|e| e.into_inner()).push(Ask { link, width, height, to });
    ASKED.notify_all();
    if helper != 1 { unsafe { tell(helper as Id, c"smpOpen:") } }
    match from.recv() { Ok(view) if view != 0 => Ok(OsWindow(view)), _ => Err("there is no screen here".to_string()) }
}
unsafe fn runs() {
    unsafe {
        let pool = objc_autoreleasePoolPush();
        let app = ask!(class(c"NSApplication"), c"sharedApplication"; Id);
        // 0: with a place in the Dock and a menu.
        ask!(app, c"setActivationPolicy:", 0 => isize; i8);
        let helper = ask!(ask!(make_helper(), c"alloc"; Id), c"init"; Id);
        ask!(app, c"setDelegate:", helper => Id; ());
        make_view();
        make_menu(app);
        ask!(app, c"finishLaunching"; ());
        HELPER.store(helper as usize, std::sync::atomic::Ordering::SeqCst);
        opens(helper, std::ptr::null_mut(), std::ptr::null_mut());
        ask!(app, c"activateIgnoringOtherApps:", 1 => i8; ());
        objc_autoreleasePoolPop(pool);
        // It ends with the program.
        ask!(app, c"run"; ());
    }
}
// The only menu: `Quit` with its key.
unsafe fn make_menu(app: Id) {
    unsafe {
        let (bar, menu, holder) = (new(c"NSMenu"), new(c"NSMenu"), new(c"NSMenuItem"));
        ask!(menu, c"addItemWithTitle:action:keyEquivalent:", string("Quit") => Id, sel_registerName(c"terminate:".as_ptr()) => Id, string("q") => Id; Id);
        ask!(holder, c"setSubmenu:", menu => Id; ());
        ask!(bar, c"addItem:", holder => Id; ());
        ask!(app, c"setMainMenu:", bar => Id; ());
    }
}
// The letters after each name are the types of the result, the object, the name of the method, and its values.
unsafe fn make_class(name: &CStr, parent: &CStr, methods: &[(&CStr, *const c_void, &CStr)]) -> Id {
    unsafe {
        let made = objc_allocateClassPair(class(parent), name.as_ptr(), 0);
        for (name, f, types) in methods { class_addMethod(made, sel_registerName(name.as_ptr()), *f, types.as_ptr()); }
        made
    }
}
unsafe fn make_helper() -> Id {
    unsafe {
        let made = make_class(c"SchrimpHelper", c"NSObject", &[
            (c"smpOpen:", opens as extern "C" fn(Id, Id, Id) as _, c"v@:@"),
            (c"applicationShouldTerminate:", quits as extern "C" fn(Id, Id, Id) -> usize as _, c"Q@:@"),
        ]);
        objc_registerClassPair(made);
        made
    }
}
unsafe fn make_view() {
    unsafe {
        let hears = hears as extern "C" fn(Id, Id, Id) as *const c_void;
        let mut methods = vec![
            (c"smpNews:", news as extern "C" fn(Id, Id, Id) as *const c_void, c"v@:@"),
            (c"smpClose:", closes as extern "C" fn(Id, Id, Id) as _, c"v@:@"),
            (c"windowShouldClose:", should_close as extern "C" fn(Id, Id, Id) -> i8 as _, c"c@:@"),
            (c"windowDidBecomeKey:", gains as extern "C" fn(Id, Id, Id) as _, c"v@:@"),
            (c"windowDidResignKey:", loses as extern "C" fn(Id, Id, Id) as _, c"v@:@"),
            (c"acceptsFirstResponder", yes as extern "C" fn(Id, Id) -> i8 as _, c"c@:"),
            (c"setFrameSize:", resizes as extern "C" fn(Id, Id, Pair) as _, c"v@:{CGSize=dd}"),
            (c"viewDidChangeBackingProperties", rescales as extern "C" fn(Id, Id) as _, c"v@:"),
            (c"resetCursorRects", points as extern "C" fn(Id, Id) as _, c"v@:"),
            // For accents and for Chinese, Japanese and the like: the keys go to the system, and it says what they make.
            (c"insertText:replacementRange:", inserts as extern "C" fn(Id, Id, Id, Range) as _, c"v@:@{_NSRange=QQ}"),
            (c"setMarkedText:selectedRange:replacementRange:", composes as extern "C" fn(Id, Id, Id, Range, Range) as _, c"v@:@{_NSRange=QQ}{_NSRange=QQ}"),
            (c"unmarkText", composed as extern "C" fn(Id, Id) as _, c"v@:"),
            (c"hasMarkedText", is_composing as extern "C" fn(Id, Id) -> i8 as _, c"c@:"),
            (c"selectedRange", nowhere as extern "C" fn(Id, Id) -> Range as _, c"{_NSRange=QQ}@:"),
            (c"markedRange", nowhere as extern "C" fn(Id, Id) -> Range as _, c"{_NSRange=QQ}@:"),
            (c"attributedSubstringForProposedRange:actualRange:", no_text as extern "C" fn(Id, Id, Range, Id) -> Id as _, c"@@:{_NSRange=QQ}^v"),
            (c"validAttributesForMarkedText", no_list as extern "C" fn(Id, Id) -> Id as _, c"@@:"),
            (c"firstRectForCharacterRange:actualRange:", place_of_text as extern "C" fn(Id, Id, Range, Id) -> Rect as _, c"{CGRect={CGPoint=dd}{CGSize=dd}}@:{_NSRange=QQ}^v"),
            (c"characterIndexForPoint:", no_place as extern "C" fn(Id, Id, Pair) -> usize as _, c"Q@:{CGPoint=dd}"),
            (c"doCommandBySelector:", ignores as extern "C" fn(Id, Id, Id) as _, c"v@::"),
        ];
        for name in [c"mouseDown:", c"mouseUp:", c"rightMouseDown:", c"rightMouseUp:", c"otherMouseDown:", c"otherMouseUp:", c"mouseMoved:", c"mouseDragged:", c"rightMouseDragged:", c"otherMouseDragged:", c"mouseExited:", c"scrollWheel:", c"keyDown:", c"keyUp:", c"flagsChanged:"] {
            methods.push((name, hears, c"v@:@"));
        }
        let made = make_class(c"SchrimpView", c"NSView", &methods);
        class_addProtocol(made, objc_getProtocol(c"NSTextInputClient".as_ptr()));
        objc_registerClassPair(made);
    }
}
// What `f` does must not call the system: that may come back here before it returns.
fn with<R>(view: Id, f: impl FnOnce(&mut Own) -> R) -> Option<R> { OWNS.with(|o| o.borrow_mut().iter_mut().find(|w| w.view == view).map(f)) }
fn link_of(view: Id) -> Option<std::sync::Arc<SmpWindowLink>> { with(view, |w| w.link.clone()) }
extern "C" fn opens(_: Id, _: Id, _: Id) {
    let asks = std::mem::take(&mut *ASKS.lock().unwrap_or_else(|e| e.into_inner()));
    for a in asks { let made = unsafe { make_window(&a) }; let _ = a.to.send(made as usize); }
}
unsafe fn make_window(a: &Ask) -> Id {
    use std::ptr::null_mut;
    unsafe {
        if ask!(class(c"NSScreen"), c"mainScreen"; Id).is_null() { return null_mut(); }
        let at = Rect { x: 0.0, y: 0.0, w: a.width as f64, h: a.height as f64 };
        // 15: a title, the three buttons and an edge to drag. 2: what is drawn is kept.
        let window = ask!(ask!(class(c"NSWindow"), c"alloc"; Id), c"initWithContentRect:styleMask:backing:defer:", at => Rect, 15 => usize, 2 => usize, 0 => i8; Id);
        if window.is_null() { return window; }
        ask!(window, c"setReleasedWhenClosed:", 0 => i8; ());
        let view = ask!(ask!(class(c"SchrimpView"), c"alloc"; Id), c"initWithFrame:", at => Rect; Id);
        let layer = ask!(class(c"CALayer"), c"layer"; Id);
        ask!(layer, c"setContentsGravity:", string("topLeft") => Id; ());
        ask!(layer, c"setMasksToBounds:", 1 => i8; ());
        // In this order the layer is ours, and the system does not draw into it.
        ask!(view, c"setLayer:", layer => Id; ());
        ask!(view, c"setWantsLayer:", 1 => i8; ());
        // The mouse coming, going and moving, in the window with the keys, all over the view.
        let area = ask!(ask!(class(c"NSTrackingArea"), c"alloc"; Id), c"initWithRect:options:owner:userInfo:", at => Rect, 0x223 => usize, view => Id, null_mut() => Id; Id);
        ask!(view, c"addTrackingArea:", area => Id; ());
        OWNS.with(|o| o.borrow_mut().push(Own { link: a.link.clone(), window, view, layer, size: Pair { x: at.w, y: at.h }, title: String::new(), cursor: String::new(), composing: false }));
        ask!(window, c"setContentView:", view => Id; ());
        ask!(window, c"setDelegate:", view => Id; ());
        ask!(window, c"makeFirstResponder:", view => Id; i8);
        rescales(view, null_mut());
        // The program asks for the size anyway before it draws for the first time.
        a.link.__smp_lock().events.clear();
        news(view, null_mut(), null_mut());
        ask!(window, c"center"; ());
        ask!(window, c"makeKeyAndOrderFront:", null_mut() => Id; ());
        view
    }
}
extern "C" fn quits(_: Id, _: Id, _: Id) -> usize {
    for link in OWNS.with(|o| o.borrow().iter().map(|w| w.link.clone()).collect::<Vec<_>>()) { link.__smp_tell(Event::Close); }
    // 0: not now. The program ends when it wants to.
    0
}
extern "C" fn closes(view: Id, _: Id, _: Id) {
    let Some(own) = OWNS.with(|o| { let mut o = o.borrow_mut(); let at = o.iter().position(|w| w.view == view)?; Some(o.remove(at)) }) else { return };
    unsafe {
        ask!(own.window, c"setDelegate:", std::ptr::null_mut() => Id; ());
        ask!(own.window, c"close"; ());
        ask!(own.window, c"release"; ());
        ask!(view, c"release"; ());
    }
    own.link.__smp_over();
}
extern "C" fn should_close(view: Id, _: Id, _: Id) -> i8 { if let Some(l) = link_of(view) { l.__smp_tell(Event::Close); } 0 }
extern "C" fn gains(view: Id, _: Id, _: Id) { if let Some(l) = link_of(view) { l.__smp_tell(Event::Focus(true)); } }
extern "C" fn loses(view: Id, _: Id, _: Id) { if let Some(l) = link_of(view) { l.__smp_tell(Event::Focus(false)); } }
extern "C" fn yes(_: Id, _: Id) -> i8 { 1 }
extern "C" fn resizes(view: Id, name: Id, size: Pair) {
    #[repr(C)] struct Super { of: Id, class: Id }
    unsafe {
        let f = std::mem::transmute::<*const (), unsafe extern "C" fn(*const Super, Id, Pair)>(objc_msgSendSuper as unsafe extern "C" fn() as *const ());
        f(&Super { of: view, class: class(c"NSView") }, name, size);
    }
    with(view, |w| w.size = size);
    rescales(view, name);
}
extern "C" fn rescales(view: Id, _: Id) {
    let Some((link, window, layer, size)) = with(view, |w| (w.link.clone(), w.window, w.layer, w.size)) else { return };
    let scale = unsafe { ask!(window, c"backingScaleFactor"; f64) };
    unsafe { ask!(layer, c"setContentsScale:", scale => f64; ()) };
    let of = |points: f64| (points * scale).round().max(1.0) as usize;
    link.__smp_resized(of(size.x), of(size.y), scale as f32);
}
extern "C" fn points(view: Id, _: Id) {
    let Some((name, size)) = with(view, |w| (w.cursor.clone(), w.size)) else { return };
    unsafe {
        let c = class(c"NSCursor");
        let c = match &name[..] {
            "pointer" => ask!(c, c"pointingHandCursor"; Id), "text" => ask!(c, c"IBeamCursor"; Id), "crosshair" => ask!(c, c"crosshairCursor"; Id), "move" => ask!(c, c"openHandCursor"; Id),
            "col-resize" => ask!(c, c"resizeLeftRightCursor"; Id), "row-resize" => ask!(c, c"resizeUpDownCursor"; Id), "not-allowed" => ask!(c, c"operationNotAllowedCursor"; Id), _ => ask!(c, c"arrowCursor"; Id),
        };
        ask!(view, c"addCursorRect:cursor:", Rect { x: 0.0, y: 0.0, w: size.x, h: size.y } => Rect, c => Id; ());
    }
}
extern "C" fn news(view: Id, _: Id, _: Id) {
    let Some((window, layer, title, cursor, frame)) = with(view, |w| {
        let mut s = w.link.__smp_lock();
        let title = (s.title != w.title).then(|| s.title.clone());
        let cursor = s.cursor != w.cursor;
        let frame = (std::mem::take(&mut s.is_new) && !s.frame.is_empty()).then(|| (s.frame_width, s.frame.clone()));
        if cursor { w.cursor = s.cursor.clone(); }
        drop(s);
        if let Some(t) = &title { w.title = t.clone(); }
        (w.window, w.layer, title, cursor, frame)
    }) else { return };
    unsafe {
        if let Some(t) = title { ask!(window, c"setTitle:", string(&t) => Id; ()); }
        if cursor { ask!(window, c"invalidateCursorRectsForView:", view => Id; ()); }
        if let Some((width, pixels)) = frame {
            let space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
            let data = CFDataCreate(std::ptr::null_mut(), pixels.as_ptr().cast(), pixels.len() as isize * 4);
            let from = CGDataProviderCreateWithCFData(data);
            // 0x2006: four bytes in the order of the computer, the first of them unused.
            let image = CGImageCreate(width, pixels.len() / width, 8, 32, width * 4, space, 0x2006, from, std::ptr::null(), 0, 0);
            // Until the program has drawn for a larger window, the rest looks like the last pixel.
            let last = pixels[pixels.len() - 1];
            let part = |by: u32| (last >> by & 0xff) as f64 / 255.0;
            let color = CGColorCreate(space, [part(16), part(8), part(0), 1.0].as_ptr());
            // Without this the old picture fades into the new one.
            let change = class(c"CATransaction");
            ask!(change, c"begin"; ());
            ask!(change, c"setDisableActions:", 1 => i8; ());
            ask!(layer, c"setContents:", image => Id; ());
            ask!(layer, c"setBackgroundColor:", color => Id; ());
            ask!(change, c"commit"; ());
            for x in [space, data, from, image, color] { if !x.is_null() { CFRelease(x); } }
        }
    }
}
extern "C" fn hears(view: Id, _: Id, e: Id) {
    let Some((link, composing)) = with(view, |w| (w.link.clone(), w.composing)) else { return };
    unsafe {
        let kind = ask!(e, c"type"; usize);
        let flags = ask!(e, c"modifierFlags"; usize);
        let is = |bit: u32| flags >> bit & 1 != 0;
        let key = |name: String, again| KeyPress { key: name, shift: is(17), ctrl: is(18), alt: is(19), meta: is(20), again };
        if matches!(kind, 10..=12) {
            let code = ask!(e, c"keyCode"; u16);
            let Some(name) = key_name(e, code, kind) else { return };
            if kind == 12 {
                let down = match &name[..] { "Shift" => is(17), "Control" => is(18), "Alt" => is(19), "Meta" => is(20), _ => is(16) };
                link.__smp_tell(if down { Event::Key(key(name, false)) } else { Event::KeyUp(key(name, false)) });
            } else if kind == 11 { link.__smp_tell(Event::KeyUp(key(name, false))); }
            else {
                // While a letter is put together, the keys belong to that.
                if !composing { link.__smp_tell(Event::Key(key(name, ask!(e, c"isARepeat"; i8) != 0))); }
                if !is(18) && !is(20) { ask!(view, c"interpretKeyEvents:", ask!(class(c"NSArray"), c"arrayWithObject:", e => Id; Id) => Id; ()); }
            }
            return;
        }
        let at = ask!(e, c"locationInWindow"; Pair);
        let (height, scale) = { let s = link.__smp_lock(); (s.height as f64, s.scale as f64) };
        // The system counts from the bottom.
        let (x, y) = ((at.x * scale).floor() as i32, (height - at.y * scale).floor() as i32);
        match kind {
            5 | 6 | 7 | 27 => link.__smp_tell(Event::Move(MouseMove { x, y })),
            9 => link.__smp_tell(Event::Leave),
            22 => {
                // With a touchpad they are points, else lines; a step of a wheel is three lines or about 40 points.
                let one = if ask!(e, c"hasPreciseScrollingDeltas"; i8) != 0 { -40.0 } else { -3.0 };
                let (x, y) = (ask!(e, c"scrollingDeltaX"; f64) / one, ask!(e, c"scrollingDeltaY"; f64) / one);
                if x != 0.0 || y != 0.0 { link.__smp_tell(Event::Wheel(MouseWheel { x: x as f32, y: y as f32 })); }
            }
            1 | 2 | 3 | 4 | 25 | 26 => {
                let button = match kind { 1 | 2 => 0, 3 | 4 => 2, _ => 1 };
                let ms = (ask!(e, c"timestamp"; f64) * 1000.0) as u64;
                if matches!(kind, 1 | 3 | 25) { link.__smp_pressed(x, y, button, ms); } else { link.__smp_released(x, y, button); }
            }
            _ => {}
        }
    }
}
// The name of a key as in a browser. A key that writes something is what it writes without Shift.
unsafe fn key_name(e: Id, code: u16, kind: usize) -> Option<String> {
    let name = match code {
        36 | 76 => "Enter", 48 => "Tab", 51 => "Backspace", 53 => "Escape", 117 => "Delete", 114 => "Insert", 115 => "Home", 119 => "End", 116 => "PageUp", 121 => "PageDown",
        123 => "ArrowLeft", 124 => "ArrowRight", 125 => "ArrowDown", 126 => "ArrowUp", 56 | 60 => "Shift", 59 | 62 => "Control", 58 | 61 => "Alt", 54 | 55 => "Meta", 57 => "CapsLock",
        122 => "F1", 120 => "F2", 99 => "F3", 118 => "F4", 96 => "F5", 97 => "F6", 98 => "F7", 100 => "F8", 101 => "F9", 109 => "F10", 103 => "F11", 111 => "F12",
        _ => "",
    };
    // Only Shift and the like come as a change of flags, and those have no letters.
    if !name.is_empty() || kind == 12 { return Some(name.to_string()).filter(|n| !n.is_empty()); }
    let c = unsafe { text_of(ask!(e, c"charactersByApplyingModifiers:", 0 => usize; Id)) }.to_lowercase();
    // From 0xF700 on the system has numbers for keys without a letter.
    Some(c).filter(|c| !c.is_empty() && !c.chars().any(|c| c.is_control() || ('\u{F700}'..='\u{F8FF}').contains(&c)))
}
extern "C" fn inserts(view: Id, _: Id, what: Id, _: Range) {
    let text = unsafe {
        let styled = ask!(what, c"isKindOfClass:", class(c"NSAttributedString") => Id; i8) != 0;
        text_of(if styled { ask!(what, c"string"; Id) } else { what })
    };
    let Some(link) = with(view, |w| { w.composing = false; w.link.clone() }) else { return };
    if !text.is_empty() && !text.chars().any(char::is_control) { link.__smp_tell(Event::Text(text)); }
}
extern "C" fn composes(view: Id, _: Id, what: Id, _: Range, _: Range) { let n = unsafe { ask!(what, c"length"; usize) }; with(view, |w| w.composing = n > 0); }
extern "C" fn composed(view: Id, _: Id) { with(view, |w| w.composing = false); }
extern "C" fn is_composing(view: Id, _: Id) -> i8 { with(view, |w| w.composing).unwrap_or(false) as i8 }
// isize::MAX is `NSNotFound`.
extern "C" fn nowhere(_: Id, _: Id) -> Range { Range { at: isize::MAX as usize, len: 0 } }
extern "C" fn no_text(_: Id, _: Id, _: Range, _: Id) -> Id { std::ptr::null_mut() }
extern "C" fn no_list(_: Id, _: Id) -> Id { unsafe { ask!(class(c"NSArray"), c"array"; Id) } }
extern "C" fn no_place(_: Id, _: Id, _: Pair) -> usize { isize::MAX as usize }
extern "C" fn ignores(_: Id, _: Id, _: Id) {}
// The list of letters to choose from opens at the mouse, as only the program knows where it writes.
extern "C" fn place_of_text(_: Id, _: Id, _: Range, _: Id) -> Rect { let p = unsafe { ask!(class(c"NSEvent"), c"mouseLocation"; Pair) }; Rect { x: p.x, y: p.y, w: 1.0, h: 16.0 } }
fn clipboard() -> String {
    unsafe {
        let pool = objc_autoreleasePoolPush();
        let board = ask!(class(c"NSPasteboard"), c"generalPasteboard"; Id);
        let text = text_of(ask!(board, c"stringForType:", string("public.utf8-plain-text") => Id; Id));
        objc_autoreleasePoolPop(pool);
        text
    }
}
fn set_clipboard(text: &str) {
    unsafe {
        let pool = objc_autoreleasePoolPush();
        let board = ask!(class(c"NSPasteboard"), c"generalPasteboard"; Id);
        ask!(board, c"clearContents"; isize);
        ask!(board, c"setString:forType:", string(text) => Id, string("public.utf8-plain-text") => Id; i8);
        objc_autoreleasePoolPop(pool);
    }
}
