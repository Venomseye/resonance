//! Resonance, Qt 6 frontend. The UI is written in C++ (Qt Widgets, see `cpp/`)
//! and talks to the shared Rust core through the `Backend` QObject.
// Windows: release builds are GUI-subsystem executables, so starting the app
// does not open a console window. Debug builds keep the console for log output.
// Ignored on other platforms.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod bridge;
mod state;

#[cfg(test)]
mod icon_tests;

use std::ffi::{CString, c_char, c_int};

unsafe extern "C" {
    fn resonance_run(argc: c_int, argv: *mut *mut c_char) -> c_int;
}

fn main() {
    let args: Vec<CString> = std::env::args_os()
        .map(|a| CString::new(a.as_encoded_bytes()).unwrap_or_default())
        .collect();
    let mut argv: Vec<*mut c_char> = args.iter().map(|a| a.as_ptr() as *mut c_char).collect();
    argv.push(std::ptr::null_mut());
    // SAFETY: `args` outlives the call and argv is null-terminated.
    let code = unsafe { resonance_run(args.len() as c_int, argv.as_mut_ptr()) };
    std::process::exit(code);
}
