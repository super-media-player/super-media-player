//! Playing on a Chromecast, a DLNA TV or a network speaker, for the desktop
//! and the Android app: finding devices, telling them what to play, deciding
//! how a file goes to them, and the web server they fetch it from.
//!
//! Each app keeps the device and its own window in step by itself.

pub mod chromecast;
pub mod convert;
pub mod discovery;
mod dlna;
pub mod net;
pub mod send;
pub mod server;
pub mod session;
pub mod tls;

use std::ffi::OsStr;
use std::process::Command;

/// `Command::new(program)`, without a console window on Windows.
pub fn command(program: impl AsRef<OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    c
}
