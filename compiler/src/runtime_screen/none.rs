use super::*;
pub struct OsWindow;
impl SmpOsWindow for OsWindow {
    fn poke(&self) {}
    fn clipboard(&self, _: &SmpWindowLink) -> String { String::new() }
    fn set_clipboard(&self, _: &SmpWindowLink, _: &str) {}
}
pub fn open_window(_: std::sync::Arc<SmpWindowLink>, _: usize, _: usize) -> Result<OsWindow, String> { Err("there is no screen here".to_string()) }
