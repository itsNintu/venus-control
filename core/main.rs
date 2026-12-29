mod bar;
mod camera;
mod cli;
mod controls;
mod device;
mod files;
mod firmware;
mod hid;
mod i18n;
mod json;
mod microphone;
mod presets;
mod preview;
mod protocol;
mod session;
mod v4l2;
mod videomodes;

use std::ffi::OsString;

fn main() {
    // What the system says of a failure comes in the user's language, as it
    // did from the Qt app. Numbers stay as the program writes them.
    // SAFETY: no other thread runs yet, and the name is a terminated string.
    unsafe {
        libc::setlocale(libc::LC_CTYPE, c"".as_ptr());
        libc::setlocale(libc::LC_MESSAGES, c"".as_ptr());
    }
    let raw: Vec<OsString> = std::env::args_os().skip(1).collect();
    // An interface asks for its session with one word and nothing else.
    // Everything besides is the command line `venus` passes on.
    let code = if raw == ["watch"] {
        session::run(false)
    } else if raw == ["demo"] {
        session::run(true)
    } else {
        let args = cli::arguments(&raw);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        cli::run(&args)
    };
    std::process::exit(code);
}
