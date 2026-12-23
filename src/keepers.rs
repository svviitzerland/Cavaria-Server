//! Who may use every command on this server. Its owner names them, at the console or with
//! `--keepers`. They stand in a small file beside the save, one a line, and are known like seats by
//! name and token: whoever comes first under a new keeper's name gets a token for it, and from then
//! on the name alone is not enough.
use cavaria::sim::save::write_private;
use std::io;
use std::path::PathBuf;

/// The keepers of one world.
pub struct Keepers {
    path: PathBuf,
    /// Name and token; 0 for somebody who has not been in since they were named.
    list: Vec<(String, u64)>,
}

/// What a name and a token are worth.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Known {
    /// A keeper, and the token they have or are given now.
    Keeper(u64),
    /// Somebody else under a keeper's name.
    Stranger,
    No,
}

impl Keepers {
    /// Reads the file, if there is one, and adds the names the server was started with.
    #[must_use]
    pub fn open(path: PathBuf, names: &[String]) -> Keepers {
        let mut k = Keepers { path, list: vec![] };
        for line in std::fs::read_to_string(&k.path).unwrap_or_default().lines() {
            let (name, token) = line.split_once('=').unwrap_or((line, ""));
            if let Some(name) = cavaria::net::check_name(name) {
                k.put(&name, u64::from_str_radix(token.trim(), 16).unwrap_or(0));
            }
        }
        for name in names {
            if k.at(name).is_none() {
                k.put(name, 0);
            }
        }
        k
    }
    fn at(&self, name: &str) -> Option<usize> {
        self.list.iter().position(|k| k.0.to_lowercase() == name.to_lowercase())
    }
    fn put(&mut self, name: &str, token: u64) {
        self.remove(name);
        self.list.push((name.into(), token));
    }
    fn remove(&mut self, name: &str) -> bool {
        self.at(name).map(|i| self.list.remove(i)).is_some()
    }

    /// Somebody joins under `name` with `token`. `fresh` is theirs if the name waits for its owner.
    pub fn greet(&mut self, name: &str, token: u64, fresh: u64) -> Known {
        let Some(i) = self.at(name) else { return Known::No };
        match self.list[i].1 {
            0 => {
                self.list[i].1 = fresh;
                Known::Keeper(fresh)
            }
            t if t == token => Known::Keeper(t),
            _ => Known::Stranger,
        }
    }
    /// Names a keeper (with the token of whoever plays under that name, else 0) or takes it back.
    /// True when that changed anything.
    pub fn set(&mut self, name: &str, token: u64, on: bool) -> bool {
        if on {
            self.put(name, token);
        }
        on || self.remove(name)
    }
    /// Writes the list, for this server only to read: the tokens in it are as good as keys.
    ///
    /// # Errors
    /// When the file cannot be written.
    pub fn save(&self) -> io::Result<()> {
        let line = |k: &(String, u64)| {
            if k.1 == 0 { format!("{}\n", k.0) } else { format!("{} = {:x}\n", k.0, k.1) }
        };
        write_private(&self.path, self.list.iter().map(line).collect::<String>().as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_keeper_is_known_by_name_and_token() {
        let dir = std::env::temp_dir().join(format!("cavaria-keepers-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let open = |names: &[&str]| {
            Keepers::open(dir.join("w.keepers"), &names.iter().map(ToString::to_string).collect::<Vec<_>>())
        };
        let mut k = open(&["Ada", "Bot 1"]);
        assert_eq!(k.greet("Cem", 0, 7), Known::No);
        // The first to come under the name is the one it was meant for.
        assert_eq!(k.greet("ada", 0, 7), Known::Keeper(7));
        assert_eq!(k.greet("Ada", 0, 8), Known::Stranger, "the name alone is not enough any more");
        assert_eq!(k.greet("Ada", 7, 8), Known::Keeper(7));
        k.save().expect("writes");
        // The same after a restart, whether named again at the start or not.
        for names in [&["Ada"][..], &[]] {
            let mut k = open(names);
            assert_eq!(k.greet("Ada", 0, 8), Known::Stranger);
            assert_eq!(k.greet("Ada", 7, 8), Known::Keeper(7));
            assert_eq!(k.greet("Bot 1", 0, 9), Known::Keeper(9), "still waited for");
        }
        assert!(k.set("ADA", 0, false) && !k.set("Ada", 0, false));
        assert_eq!(k.greet("Ada", 7, 8), Known::No);
        assert!(k.set("Cem", 5, true));
        assert_eq!((k.greet("Cem", 4, 1), k.greet("Cem", 5, 1)), (Known::Stranger, Known::Keeper(5)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
