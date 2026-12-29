mod bar;
mod camera;
mod cli;
mod controls;
mod device;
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
