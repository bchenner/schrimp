//! The runtime of `Screen` and `Window`: plain Rust text, like `runtime_prelude`, for programs that use them.
//!
//! Every system has a module `__smp_sys` of its own with one way to open a window. It runs the window on a thread of
//! its own (on a Mac the first one of the program), which shares a list of events and the last picture with the program.
//! So a window moves, grows and shows its picture while the program is at work, and the program only takes what it asks for.

pub const SHARED: &str = include_str!("runtime_screen/shared.rs");
const SYSTEMS: [(&str, &str); 4] = [
    ("windows", include_str!("runtime_screen/windows.rs")),
    ("target_os = \"macos\"", include_str!("runtime_screen/mac.rs")),
    ("all(unix, not(target_os = \"macos\"))", include_str!("runtime_screen/x11.rs")),
    ("not(any(unix, windows))", include_str!("runtime_screen/none.rs")),
];

/// What a program or a test calls or names to have a window.
const NAMES: [&str; 18] = [
    "Screen", "Window", "Event", "KeyPress", "MouseMove", "MouseButton", "MouseWheel", "Frame",
    "dst_screen", "dst_event", "dst_key", "dst_typed", "dst_click", "dst_resize", "dst_quiet", "dst_frame", "dst_title", "dst_cursor",
];

/// The text that `user` needs beside the prelude: nothing, or all of it. `prelude_for` cuts it.
pub fn screen_prelude(user: &str) -> String {
    if !NAMES.iter().any(|n| user.contains(n)) || !crate::prelude_parts::idents(user).iter().any(|n| NAMES.contains(n)) {
        return String::new();
    }
    whole()
}

/// For every system.
pub fn whole() -> String {
    let mut out = SHARED.to_string();
    for (on, text) in SYSTEMS {
        out.push_str(&format!("#[cfg({})] mod __smp_sys {{\n{}}}\n", on, text));
    }
    out
}
