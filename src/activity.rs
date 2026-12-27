use crate::{config::Config, inventory::Host};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

const LIMIT: usize = 50;

// Neither an inventory index nor a hostname alone identifies a connection.
#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct Target {
    source: String,
    name: String,
    address: Option<String>,
    user: Option<String>,
    port: Option<u16>,
    proxy: Option<String>,
}

impl Target {
    pub fn new(host: &Host, config: &Config) -> Self {
        let tp = config
            .teleport
            .as_ref()
            .filter(|_| host.source == "teleport");
        Self {
            source: host.source.clone(),
            name: host.hostname.clone(),
            address: host.ip.clone(),
            user: host.user.clone(),
            port: host.port,
            proxy: tp.and_then(|t| t.proxy.clone()),
        }
    }
}

#[derive(Default)]
pub struct Activity {
    dir: Option<PathBuf>,
    favorites: HashSet<Target>,
    recent: Vec<Target>,
    logins: Vec<(Target, String)>,
}

impl Activity {
    pub fn load(dir: PathBuf, history: bool) -> io::Result<Self> {
        Ok(Self {
            favorites: read(&dir.join("favorites.json"))?,
            recent: if history {
                read(&dir.join("recent.json"))?
            } else {
                Vec::new()
            },
            logins: if history {
                read(&dir.join("logins.json"))?
            } else {
                Vec::new()
            },
            dir: Some(dir),
        })
    }

    pub fn is_empty(&self) -> bool {
        self.favorites.is_empty() && self.recent.is_empty()
    }

    pub fn login(&self, key: &Target) -> Option<&str> {
        self.logins.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }

    pub fn record_login(&mut self, key: Target, login: &str) -> io::Result<()> {
        if let Some(dir) = &self.dir {
            self.logins = read(&dir.join("logins.json"))?;
        }
        self.logins.retain(|(k, _)| k != &key);
        self.logins.insert(0, (key, login.to_string()));
        self.logins.truncate(LIMIT);
        if let Some(dir) = &self.dir {
            save(dir, "logins.json", &self.logins)?;
        }
        Ok(())
    }

    pub fn favorite(&self, key: &Target) -> bool {
        self.favorites.contains(key)
    }

    pub fn rank(&self, key: &Target) -> (bool, usize) {
        (
            !self.favorite(key),
            self.recent
                .iter()
                .position(|v| v == key)
                .unwrap_or(usize::MAX),
        )
    }

    pub fn toggle(&mut self, key: Target) -> io::Result<()> {
        let pin = !self.favorite(&key);
        if let Some(dir) = &self.dir {
            self.favorites = read(&dir.join("favorites.json"))?;
        }
        if pin {
            self.favorites.insert(key);
        } else {
            self.favorites.remove(&key);
        }
        if let Some(dir) = &self.dir {
            save(dir, "favorites.json", &self.favorites)?;
        }
        Ok(())
    }

    pub fn record(&mut self, key: Target) -> io::Result<()> {
        // A different session may have finished while this SSH client was open.
        if let Some(dir) = &self.dir {
            self.recent = read(&dir.join("recent.json"))?;
        }
        self.recent.retain(|v| v != &key);
        self.recent.insert(0, key);
        self.recent.truncate(LIMIT);
        if let Some(dir) = &self.dir {
            save(dir, "recent.json", &self.recent)?;
        }
        Ok(())
    }
}

fn read<T: DeserializeOwned + Default>(path: &Path) -> io::Result<T> {
    match fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e),
    }
}

fn save(dir: &Path, name: &str, data: &impl Serialize) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&tmp)?;
    let result = file
        .write_all(&serde_json::to_vec(data)?)
        .and_then(|_| fs::rename(&tmp, dir.join(name)));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn persists_private_favorites_separately_from_bounded_history() {
        let dir = std::env::temp_dir().join(format!(
            "sojourn-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        let mut a = Activity::load(dir.clone(), true).unwrap();
        let key = Target::new(
            &Host {
                hostname: "prod".into(),
                ..Host::default()
            },
            &Config::default(),
        );
        a.toggle(key.clone()).unwrap();
        a.record(key.clone()).unwrap();
        let mut b = Activity::load(dir.clone(), false).unwrap();
        assert!(b.favorite(&key));
        assert!(b.recent.is_empty());
        b.toggle(key.clone()).unwrap();
        let mut c = Activity::load(dir.clone(), true).unwrap();
        assert!(!c.favorite(&key));
        assert_eq!(c.recent, vec![key.clone()]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(dir.join("recent.json"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        fs::remove_dir_all(dir).unwrap();
        c.dir = None;
        for i in 0..60 {
            c.record(Target {
                name: i.to_string(),
                ..key.clone()
            })
            .unwrap();
        }
        assert_eq!(c.recent.len(), LIMIT);
        assert_eq!(c.recent[0].name, "59");
    }
}
