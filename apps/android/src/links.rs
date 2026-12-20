//! Radio stations and other web addresses that the user saved, the latest
//! first. Kept in `links.tsv` in the app's folder:
//! `address<TAB>name<TAB>details<TAB>the directory's number` per line.

use std::path::PathBuf;

use online::Station;

#[derive(Default)]
pub struct Links {
    file: PathBuf,
    list: Vec<Station>,
}

impl Links {
    pub fn load(file: PathBuf) -> Self {
        let list = std::fs::read_to_string(&file)
            .map(|t| parse(&t))
            .unwrap_or_default();
        Self { file, list }
    }

    pub fn list(&self) -> &[Station] {
        &self.list
    }

    pub fn has(&self, url: &str) -> bool {
        self.list.iter().any(|l| l.url == url)
    }

    /// Save it, or take it away. True: it is saved now.
    pub fn toggle(&mut self, station: &Station) -> bool {
        let had = self.has(&station.url);
        if had {
            self.list.retain(|l| l.url != station.url);
        } else {
            self.list.insert(0, station.clone());
        }
        self.save();
        !had
    }

    pub fn rename(&mut self, url: &str, name: &str) {
        if let Some(link) = self.list.iter_mut().find(|l| l.url == url) {
            name.clone_into(&mut link.name);
            self.save();
        }
    }

    fn save(&self) {
        // By way of a second file: a full phone must not cost the old list.
        let new = self.file.with_extension("new");
        let saved =
            std::fs::write(&new, text(&self.list)).and_then(|()| std::fs::rename(&new, &self.file));
        if let Err(e) = saved {
            log(&format!("could not save the links: {e}"));
        }
    }
}

fn log(_text: &str) {
    #[cfg(target_os = "android")]
    log::warn!("{_text}");
}

fn text(list: &[Station]) -> String {
    let clean = |s: &str| s.replace(['\t', '\n', '\r'], " ").trim().to_owned();
    list.iter()
        .map(|l| {
            let parts = [&l.url, &l.name, &l.detail, &l.uuid].map(|s| clean(s));
            parts.join("\t") + "\n"
        })
        .collect()
}

fn parse(text: &str) -> Vec<Station> {
    text.lines()
        .filter_map(|line| {
            let mut parts = line.split('\t').map(str::to_owned);
            let url = parts.next().filter(|u| !u.is_empty())?;
            Some(Station {
                url,
                name: parts.next()?,
                detail: parts.next().unwrap_or_default(),
                uuid: parts.next().unwrap_or_default(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn station(url: &str, name: &str) -> Station {
        Station {
            uuid: "u".into(),
            name: name.into(),
            url: url.into(),
            detail: "Moldova".into(),
        }
    }

    #[test]
    fn saved_and_loaded() {
        let file = std::env::temp_dir().join(format!("smp-links-{}.tsv", std::process::id()));
        let mut links = Links::load(file.clone());
        assert!(links.toggle(&station("http://a", "A")));
        assert!(links.toggle(&station("http://b", "b\tb\n")));
        links.rename("http://a", "Kiss");
        let again = Links::load(file.clone());
        let names: Vec<&str> = again.list().iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["b b", "Kiss"]);
        assert_eq!(again.list()[1], station("http://a", "Kiss"));
        assert!(!links.toggle(&station("http://b", "")));
        assert!(!links.has("http://b") && links.has("http://a"));
        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn skips_broken_lines() {
        assert_eq!(parse("\njust an address\n\tname\nhttp://a\tA\n").len(), 1);
    }
}
