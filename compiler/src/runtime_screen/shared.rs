#[derive(Clone, Copy, Debug)] pub struct Screen;
#[derive(Clone, Debug, PartialEq)] pub struct KeyPress { pub key: String, pub shift: bool, pub ctrl: bool, pub alt: bool, pub meta: bool, pub again: bool }
#[derive(Clone, Copy, Debug, PartialEq)] pub struct MouseMove { pub x: i32, pub y: i32 }
#[derive(Clone, Copy, Debug, PartialEq)] pub struct MouseButton { pub x: i32, pub y: i32, pub button: u32, pub times: u32 }
#[derive(Clone, Copy, Debug, PartialEq)] pub struct MouseWheel { pub x: f32, pub y: f32 }
#[derive(Clone, Debug, PartialEq)] pub enum Event { Close, Resize, Focus(bool), Key(KeyPress), KeyUp(KeyPress), Text(String), Move(MouseMove), Leave, Press(MouseButton), Release(MouseButton), Wheel(MouseWheel) }
#[derive(Clone, Debug, PartialEq)] pub struct Frame { pub width: usize, pub height: usize, pub pixels: Vec<u32> }
impl SmpInspect for KeyPress { fn smp_inspect(&self) -> String { format!("{:?}", self) } }
impl SmpInspect for MouseMove { fn smp_inspect(&self) -> String { format!("{:?}", self) } }
impl SmpInspect for MouseButton { fn smp_inspect(&self) -> String { format!("{:?}", self) } }
impl SmpInspect for MouseWheel { fn smp_inspect(&self) -> String { format!("{:?}", self) } }
impl SmpInspect for Event { fn smp_inspect(&self) -> String { format!("{:?}", self) } }
impl SmpInspect for Frame { fn smp_inspect(&self) -> String { format!("{:?}", self) } }
// What the program and the thread with the window tell each other.
#[derive(Default)]
struct SmpWindowState {
    events: std::collections::VecDeque<Event>,
    frame: Vec<u32>, frame_width: usize, is_new: bool,
    width: usize, height: usize, scale: f32,
    title: String, cursor: String,
    last_click: Option<(MouseButton, u64)>,
    new_clip: Option<String>, got_clip: Option<String>, asks_clip: bool,
    gone: bool,
}
#[derive(Default)]
struct SmpWindowLink { state: std::sync::Mutex<SmpWindowState>, news: std::sync::Condvar }
impl SmpWindowLink { fn __smp_lock(&self) -> std::sync::MutexGuard<'_, SmpWindowState> { self.state.lock().unwrap_or_else(|e| e.into_inner()) } }
impl SmpWindowLink { fn __smp_tell(&self, e: Event) {
    let mut s = self.__smp_lock();
    // A slow program must not fall behind: of several places the mouse went through, the last one counts.
    match (s.events.back_mut(), e) {
        (Some(Event::Move(last)), Event::Move(e)) => *last = e,
        (Some(Event::Resize), Event::Resize) => {}
        (Some(Event::Wheel(last)), Event::Wheel(e)) => { last.x += e.x; last.y += e.y; }
        (_, e) => s.events.push_back(e),
    }
    drop(s);
    self.news.notify_all();
} }
impl SmpWindowLink { fn __smp_resized(&self, width: usize, height: usize, scale: f32) {
    let mut s = self.__smp_lock();
    let same = (s.width, s.height, s.scale) == (width, height, scale);
    (s.width, s.height, s.scale) = (width, height, scale);
    drop(s);
    if !same { self.__smp_tell(Event::Resize); }
} }
// The same button at the same place within half a second counts on: 2 is a double click.
impl SmpWindowLink { fn __smp_pressed(&self, x: i32, y: i32, button: u32, ms: u64) {
    let mut s = self.__smp_lock();
    let near = (4.0 * s.scale) as i32;
    let times = match s.last_click {
        Some((c, at)) if c.button == button && (c.x - x).abs() <= near && (c.y - y).abs() <= near && ms.wrapping_sub(at) <= 500 => c.times + 1,
        _ => 1,
    };
    let c = MouseButton { x, y, button, times };
    s.last_click = Some((c, ms));
    drop(s);
    self.__smp_tell(Event::Press(c));
} }
impl SmpWindowLink { fn __smp_released(&self, x: i32, y: i32, button: u32) {
    let times = self.__smp_lock().last_click.filter(|(c, _)| c.button == button).map_or(1, |(c, _)| c.times);
    self.__smp_tell(Event::Release(MouseButton { x, y, button, times }));
} }
impl SmpWindowLink { fn __smp_over(&self) { self.__smp_lock().gone = true; self.news.notify_all(); } }
impl SmpWindowLink { fn __smp_wait(&self, ms: Option<u32>) -> Option<Event> {
    let until = ms.map(|ms| std::time::Instant::now() + std::time::Duration::from_millis(ms as u64));
    let mut s = self.__smp_lock();
    loop {
        if let Some(e) = s.events.pop_front() { return Some(e); }
        if s.gone { return Some(Event::Close); }
        s = match until {
            None => self.news.wait(s).unwrap_or_else(|e| e.into_inner()),
            Some(until) => {
                let left = until.saturating_duration_since(std::time::Instant::now());
                if left.is_zero() { return None; }
                self.news.wait_timeout(s, left).unwrap_or_else(|e| e.into_inner()).0
            }
        };
    }
} }
// The side of the system: a word to the thread of the window, and the clipboard.
trait SmpOsWindow { fn poke(&self); fn clipboard(&self, link: &SmpWindowLink) -> String; fn set_clipboard(&self, link: &SmpWindowLink, text: &str); }
pub struct Window { link: std::sync::Arc<SmpWindowLink>, os: Option<Box<dyn SmpOsWindow>> }
impl std::fmt::Debug for Window { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "Window({:?})", self.link.__smp_lock().title) } }
impl Screen { pub fn open(&self, title: &str, width: usize, height: usize) -> Result<Window, String> {
    let fail = |why: &str| format!("cannot open a window: {}", why);
    if width == 0 || height == 0 || width > 16384 || height > 16384 { return Err(fail(&format!("{} x {} is no size for one", width, height))); }
    let link = std::sync::Arc::new(SmpWindowLink::default());
    { let mut s = link.__smp_lock(); s.title = title.to_string(); s.cursor = "default".to_string(); }
    __smp_os_window(&link, width, height).map_err(|e| fail(&e)).map(|os| Window { link, os })
} }
fn __smp_os_window(link: &std::sync::Arc<SmpWindowLink>, width: usize, height: usize) -> Result<Option<Box<dyn SmpOsWindow>>, String> {
    if __smp_in_test() { __smp_test_window(link, width, height) } else { __smp_sys::open_window(link.clone(), width, height).map(|w| Some(Box::new(w) as Box<dyn SmpOsWindow>)) }
}
impl Window { pub fn next(&mut self) -> Event { if __smp_in_test() { __smp_test_event(&self.link, None).unwrap_or(Event::Close) } else { self.link.__smp_wait(None).unwrap_or(Event::Close) } } }
impl Window { pub fn next_in(&mut self, ms: u32) -> Option<Event> { if __smp_in_test() { __smp_test_event(&self.link, Some(ms)) } else { self.link.__smp_wait(Some(ms)) } } }
impl Window { pub fn width(&self) -> usize { self.link.__smp_lock().width } }
impl Window { pub fn height(&self) -> usize { self.link.__smp_lock().height } }
impl Window { pub fn scale(&self) -> f32 { self.link.__smp_lock().scale } }
impl Window { #[track_caller] pub fn show(&mut self, pixels: &[u32], width: usize) {
    if width == 0 || pixels.len() % width != 0 { panic!("show: {} pixels are not whole rows of {}", pixels.len(), width); }
    let mut s = self.link.__smp_lock();
    s.frame.clear();
    s.frame.extend_from_slice(pixels);
    s.frame_width = width;
    s.is_new = true;
    drop(s);
    self.__smp_poke();
} }
impl Window { fn __smp_poke(&self) { if __smp_in_test() { __smp_test_shown(&self.link) } else { self.os.iter().for_each(|w| w.poke()) } } }
impl Window { pub fn set_title(&mut self, title: &str) { self.link.__smp_lock().title = title.to_string(); self.__smp_poke(); } }
impl Window { #[track_caller] pub fn set_cursor(&mut self, name: &str) {
    const ALL: [&str; 9] = ["default", "pointer", "text", "wait", "crosshair", "move", "col-resize", "row-resize", "not-allowed"];
    if !ALL.contains(&name) { panic!("set_cursor: there is no cursor {:?}, only {}", name, ALL.join(", ")); }
    let mut s = self.link.__smp_lock();
    if s.cursor == name { return; }
    s.cursor = name.to_string();
    drop(s);
    self.__smp_poke();
} }
impl Window { pub fn clipboard(&self) -> String { if __smp_in_test() { __smp_screen_world().clip.clone() } else { self.os.as_ref().map_or(String::new(), |w| w.clipboard(&self.link)) } } }
impl Window { pub fn set_clipboard(&mut self, text: &str) { if __smp_in_test() { __smp_screen_world().clip = text.to_string() } else { self.os.iter().for_each(|w| w.set_clipboard(&self.link, text)) } } }
// On a Mac the first thread of a program belongs to its windows.
#[cfg(target_os = "macos")] fn __smp_beside_the_screen(program: impl FnOnce() + Send + 'static) { __smp_sys::beside_the_screen(program) }
#[cfg(not(target_os = "macos"))] fn __smp_beside_the_screen(program: impl FnOnce() + Send + 'static) { program() }

// The windows of a test are in memory: it says what happens, and looks at what was shown.
struct SmpScreenWorld { todo: std::collections::VecDeque<SmpHappens>, frame: Option<Frame>, title: String, cursor: String, clip: String }
enum SmpHappens { It(Event), Nothing, Size(usize, usize) }
static SMP_SCREEN_WORLD: std::sync::Mutex<SmpScreenWorld> = std::sync::Mutex::new(SmpScreenWorld { todo: std::collections::VecDeque::new(), frame: None, title: String::new(), cursor: String::new(), clip: String::new() });
fn __smp_screen_world() -> std::sync::MutexGuard<'static, SmpScreenWorld> { SMP_SCREEN_WORLD.lock().unwrap_or_else(|e| e.into_inner()) }
fn __smp_reset_screen() { *__smp_screen_world() = SmpScreenWorld { todo: Default::default(), frame: None, title: String::new(), cursor: String::new(), clip: String::new() }; }
fn __smp_test_window(link: &SmpWindowLink, width: usize, height: usize) -> Result<Option<Box<dyn SmpOsWindow>>, String> {
    let mut s = link.__smp_lock();
    (s.width, s.height, s.scale) = (width, height, 1.0);
    drop(s);
    __smp_test_shown(link);
    Ok(None)
}
fn __smp_test_shown(link: &SmpWindowLink) {
    let (s, mut w) = (link.__smp_lock(), __smp_screen_world());
    (w.title, w.cursor) = (s.title.clone(), s.cursor.clone());
    if s.frame_width > 0 { w.frame = Some(Frame { width: s.frame_width, height: s.frame.len() / s.frame_width, pixels: s.frame.clone() }); }
}
// After the last event the window is closed, so a program that waits for more comes to its end.
fn __smp_test_event(link: &SmpWindowLink, ms: Option<u32>) -> Option<Event> {
    loop {
        let next = __smp_screen_world().todo.pop_front();
        match next {
            None => return Some(Event::Close),
            Some(SmpHappens::It(e)) => return Some(e),
            Some(SmpHappens::Nothing) => if ms.is_some() { return None; },
            Some(SmpHappens::Size(width, height)) => { let mut s = link.__smp_lock(); (s.width, s.height) = (width, height); return Some(Event::Resize); }
        }
    }
}
fn dst_screen() -> Screen { Screen }
fn dst_event(e: Event) { __smp_screen_world().todo.push_back(SmpHappens::It(e)); }
fn dst_key(key: &str) { for up in [false, true] { let k = KeyPress { key: key.to_string(), shift: false, ctrl: false, alt: false, meta: false, again: false }; dst_event(if up { Event::KeyUp(k) } else { Event::Key(k) }); } }
fn dst_typed(text: &str) { for c in text.chars() { dst_event(Event::Text(c.to_string())); } }
fn dst_click(x: i32, y: i32) { let c = MouseButton { x, y, button: 0, times: 1 }; dst_event(Event::Move(MouseMove { x, y })); dst_event(Event::Press(c)); dst_event(Event::Release(c)); }
fn dst_resize(width: usize, height: usize) { __smp_screen_world().todo.push_back(SmpHappens::Size(width, height)); }
fn dst_quiet() { __smp_screen_world().todo.push_back(SmpHappens::Nothing); }
fn dst_frame() -> Option<Frame> { __smp_screen_world().frame.clone() }
fn dst_title() -> String { __smp_screen_world().title.clone() }
fn dst_cursor() -> String { __smp_screen_world().cursor.clone() }
