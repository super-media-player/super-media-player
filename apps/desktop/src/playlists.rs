//! Playlists: save and open M3U / PLS / XSPF files, search the playlist,
//! sort it, move entries, remove duplicates and missing files.
//!
//! mpv owns the playlist; this module reorders it with `playlist-move`
//! and reads it back from the `playlist` property.

use std::path::Path;
use std::rc::Rc;

use online::playlist::{self, EXTENSIONS, Entry, display_name};
use player_core::Player;
use slint::{ComponentHandle, Model, ModelRc, VecModel};

use crate::AppWindow;

pub fn is_playlist(p: &Path) -> bool {
    p.extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .is_some_and(|e| EXTENSIONS.contains(&e.as_str()))
}

fn entries(p: &Player) -> Vec<Entry> {
    p.get_value("playlist")
        .unwrap_or_default()
        .as_array()
        .iter()
        .filter_map(|e| {
            Some(Entry {
                file: e.str_field("filename")?,
                title: e.str_field("title").filter(|t| !t.is_empty()),
            })
        })
        .collect()
}

const MAX_PLAYLIST_BYTES: u64 = 16 * 1024 * 1024;

// ---- reading ----

/// The entries of a playlist file, paths made absolute against its folder.
pub fn read(path: &Path) -> std::io::Result<Vec<Entry>> {
    use std::io::Read;
    let base = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let file = std::fs::File::open(path)?;
    let mut bytes = Vec::new();
    file.take(MAX_PLAYLIST_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_PLAYLIST_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "playlist file is too large",
        ));
    }
    let mut list = playlist::parse(&bytes, base);
    // Made on another computer or a phone: the files may lie beside it.
    for e in list.iter_mut().filter(|e| !e.is_link()) {
        let name = playlist::file_name(&e.file);
        if !name.is_empty() && name != "." && name != ".." {
            let beside = base.join(name);
            if !Path::new(&e.file).exists() && beside.is_file() {
                e.file = beside.to_string_lossy().into_owned();
            }
        }
    }
    Ok(list)
}

// ---- reordering ----

/// The order (old indices) for a sort: "title", "file", "folder", "reverse".
pub fn order(entries: &[Entry], how: &str) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..entries.len()).collect();
    match how {
        "title" => idx.sort_by(|&a, &b| {
            crate::natural_cmp(
                &display_name(&entries[a]).to_lowercase(),
                &display_name(&entries[b]).to_lowercase(),
            )
        }),
        "file" => idx.sort_by(|&a, &b| {
            let name = |e: &Entry| {
                Path::new(&e.file)
                    .file_name()
                    .map(|n| n.to_string_lossy().to_lowercase())
            };
            crate::natural_cmp(
                &name(&entries[a]).unwrap_or_default(),
                &name(&entries[b]).unwrap_or_default(),
            )
        }),
        "folder" => idx.sort_by(|&a, &b| crate::natural_cmp(&entries[a].file, &entries[b].file)),
        "reverse" => idx.reverse(),
        _ => {}
    }
    idx
}

/// `playlist-move` steps that turn the playlist into `order`.
pub fn moves(order: &[usize]) -> Vec<(usize, usize)> {
    let mut cur: Vec<usize> = (0..order.len()).collect();
    let mut out = Vec::new();
    for (target, want) in order.iter().enumerate() {
        let from = cur.iter().position(|x| x == want).unwrap_or(target);
        if from != target {
            out.push((from, target));
            let v = cur.remove(from);
            cur.insert(target, v);
        }
    }
    out
}

/// Indices of entries already seen earlier in the list.
pub fn duplicates(entries: &[Entry]) -> Vec<usize> {
    let mut seen = std::collections::HashSet::new();
    (0..entries.len())
        .filter(|&i| !seen.insert(entries[i].file.clone()))
        .collect()
}

fn missing(entries: &[Entry]) -> Vec<usize> {
    (0..entries.len())
        .filter(|&i| {
            let f = &entries[i].file;
            !f.contains("://") && !Path::new(f).exists()
        })
        .collect()
}

fn remove(p: &Player, mut idx: Vec<usize>) -> usize {
    idx.sort_unstable();
    for &i in idx.iter().rev() {
        let _ = p.command(&["playlist-remove", &i.to_string()]);
    }
    idx.len()
}

// ---- UI ----

pub fn install(ui: &AppWindow, player: &Rc<Player>) {
    let (p, weak) = (player.clone(), ui.as_weak());
    ui.on_playlist_action(move |action, i| {
        let Some(ui) = weak.upgrade() else { return };
        act(&ui, &p, action.as_str(), i);
    });
    let weak = ui.as_weak();
    ui.on_playlist_search(move |q| {
        if let Some(ui) = weak.upgrade() {
            ui.set_playlist_query(q);
            refresh_filter(&ui);
        }
    });
}

fn act(ui: &AppWindow, p: &Player, action: &str, i: i32) {
    let list = entries(p);
    let n = list.len();
    let toast = |t: String| ui.set_toast(t.into());
    match action {
        "up" if i > 0 && (i as usize) < n => {
            let _ = p.command(&["playlist-move", &i.to_string(), &(i - 1).to_string()]);
        }
        "down" if i >= 0 && (i as usize) + 1 < n => {
            let _ = p.command(&["playlist-move", &i.to_string(), &(i + 2).to_string()]);
        }
        "title" | "file" | "folder" | "reverse" => {
            for (from, to) in moves(&order(&list, action)) {
                let _ = p.command(&["playlist-move", &from.to_string(), &to.to_string()]);
            }
            toast(match action {
                "reverse" => "Playlist reversed".into(),
                "folder" => "Sorted by folder and file".into(),
                "file" => "Sorted by file name".into(),
                _ => "Sorted by title".into(),
            });
        }
        "shuffle" => {
            let _ = p.command(&["playlist-shuffle"]);
            toast("Playlist shuffled".into());
        }
        "dedupe" => {
            let k = remove(p, duplicates(&list));
            toast(if k == 0 {
                "No duplicates".into()
            } else {
                format!("Removed {k} duplicate(s)")
            });
        }
        "missing" => {
            let k = remove(p, missing(&list));
            toast(if k == 0 {
                "Every file is there".into()
            } else {
                format!("Removed {k} missing file(s)")
            });
        }
        "save" => save(ui, &list),
        "open" => open(ui),
        _ => {}
    }
}

fn save(ui: &AppWindow, list: &[Entry]) {
    if list.is_empty() {
        ui.set_toast("The playlist is empty".into());
        return;
    }
    let dialog = rfd::AsyncFileDialog::new()
        .set_title("Save playlist")
        .set_file_name("playlist.m3u8")
        .add_filter("M3U playlist", &["m3u8", "m3u"])
        .add_filter("XSPF playlist", &["xspf"])
        .save_file();
    let list = list.to_vec();
    crate::show_dialog(ui, dialog, move |ui, path| {
        if let Some(path) = path {
            write_playlist(ui, path.into(), &list);
        }
    });
}

fn write_playlist(ui: &AppWindow, mut path: std::path::PathBuf, list: &[Entry]) {
    if path.extension().is_none() {
        path.set_extension("m3u8");
    }
    let xspf = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("xspf"));
    let folder = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let text = if xspf {
        playlist::write_xspf(list)
    } else {
        playlist::write_m3u(&playlist::relative_to(list, folder))
    };
    ui.set_toast(
        match crate::process::atomic_write(&path, text.as_bytes(), false) {
            Ok(()) => format!("Saved {} items to {}", list.len(), path.display()),
            Err(e) => format!("Couldn't save the playlist: {e}"),
        }
        .into(),
    );
}

fn open(ui: &AppWindow) {
    let dialog = rfd::AsyncFileDialog::new()
        .set_title("Open playlist")
        .add_filter("Playlists", EXTENSIONS)
        .pick_file();
    crate::show_dialog(ui, dialog, |ui, path| {
        if let Some(path) = path {
            crate::open_inputs(ui, vec![crate::Input::Path(path.into())], false);
        }
    });
}

/// Which rows match the search (empty: all).
pub fn refresh_filter(ui: &AppWindow) {
    let q = ui.get_playlist_query().to_lowercase();
    let q = q.trim();
    if q.is_empty() {
        ui.set_playlist_shown(ModelRc::new(VecModel::from(Vec::<bool>::new())));
        return;
    }
    let list = ui.get_playlist();
    let shown: Vec<bool> = (0..list.row_count())
        .map(|i| {
            list.row_data(i).is_some_and(|r| {
                let hay = format!("{} {}", r.title, r.detail).to_lowercase();
                q.split_whitespace().all(|w| hay.contains(w))
            })
        })
        .collect();
    ui.set_playlist_shown(ModelRc::new(VecModel::from(shown)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_files_beside_the_playlist() {
        let dir = std::env::temp_dir().join(format!("smp-list-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.mp3"), "").unwrap();
        let file = dir.join("list.m3u8");
        std::fs::write(&file, "D:\\Music\\a.mp3\nb.mp3\n").unwrap();
        let list = read(&file).unwrap();
        let path = |name| dir.join(name).to_string_lossy().into_owned();
        assert_eq!(list[0].file, path("a.mp3"));
        assert_eq!(list[1].file, path("b.mp3"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn moves_reach_the_order() {
        for order in [
            vec![2, 0, 1],
            vec![3, 2, 1, 0],
            vec![0, 1, 2],
            vec![1, 3, 0, 2],
        ] {
            let mut list: Vec<usize> = (0..order.len()).collect();
            for (from, to) in moves(&order) {
                let v = list.remove(from);
                list.insert(to, v);
            }
            assert_eq!(list, order);
        }
    }

    #[test]
    fn sorts_and_duplicates() {
        let e = |f: &str| Entry {
            file: f.into(),
            title: None,
        };
        let list = vec![e("/b/track10.mp3"), e("/a/track2.mp3"), e("/b/track10.mp3")];
        assert_eq!(order(&list, "file"), [1, 0, 2]);
        assert_eq!(order(&list, "folder"), [1, 0, 2]);
        assert_eq!(duplicates(&list), [2]);
    }
}
