//! Files copied in the file manager, on X11. Some file managers (Lubuntu's
//! PCManFM-Qt) hand them out only as a list of files, and Slint's clipboard
//! reads only text. On Wayland, wayland_drop.rs does this.

use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt, CreateWindowAux, WindowClass};

/// How long the other program may take to answer.
const PATIENCE: Duration = Duration::from_secs(1);

/// The copied list (`text/uri-list`), or nothing when something else was
/// copied.
pub fn uri_list() -> Option<String> {
    read()
        .inspect_err(|e| log::debug!("copied files: {e}"))
        .ok()
        .flatten()
}

fn read() -> Result<Option<String>, Box<dyn std::error::Error>> {
    let (conn, screen) = x11rb::connect(None)?;
    let root = conn.setup().roots[screen].root;
    let window = conn.generate_id()?;
    // Never shown: the answer is put on it.
    conn.create_window(
        0,
        window,
        root,
        0,
        0,
        1,
        1,
        0,
        WindowClass::INPUT_ONLY,
        0,
        &CreateWindowAux::new(),
    )?;
    let atom = |name: &str| -> Result<u32, Box<dyn std::error::Error>> {
        Ok(conn.intern_atom(false, name.as_bytes())?.reply()?.atom)
    };
    let (clipboard, list) = (atom("CLIPBOARD")?, atom("text/uri-list")?);
    let answer = atom("SMP_COPIED_FILES")?;
    conn.convert_selection(window, clipboard, list, answer, x11rb::CURRENT_TIME)?;
    conn.flush()?;
    let until = Instant::now() + PATIENCE;
    loop {
        match conn.poll_for_event()? {
            Some(Event::SelectionNotify(e)) if e.requestor == window => {
                if e.property == x11rb::NONE {
                    return Ok(None);
                }
                break;
            }
            Some(_) => {}
            None if Instant::now() > until => return Err("no answer".into()),
            None => std::thread::sleep(Duration::from_millis(5)),
        }
    }
    // In units of 4 bytes: up to 4 MB. (A longer list comes in pieces under
    // another type, and is left alone.)
    let got = conn
        .get_property(true, window, answer, AtomEnum::ANY, 0, 1 << 20)?
        .reply()?;
    Ok((got.type_ == list && got.format == 8)
        .then(|| String::from_utf8_lossy(&got.value).into_owned()))
}
