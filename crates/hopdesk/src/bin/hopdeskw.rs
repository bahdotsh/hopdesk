//! The same program with no console window, for Windows to start at login.
#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() -> std::process::ExitCode {
    hopdesk::cli::main(std::env::args_os())
}
