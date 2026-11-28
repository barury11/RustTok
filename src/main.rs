#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() {
    if let Err(error) = rusttok::platform::run() {
        rusttok::platform::report_error(&error.to_string());
        std::process::exit(1);
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("RustTok runs on Windows 10/11. Portable core tests can run on this platform.");
    std::process::exit(1);
}
