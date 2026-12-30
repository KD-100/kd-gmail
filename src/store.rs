//! What is kept on this computer: settings and drafts, in one small file. Mail
//! is never written to it, and the sign-in stays with WebKit.
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::watch;

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?;
    file.write_all(data)?;
    file.sync_all()?;
    Ok(())
}

/// A mail an agent wrote. The user sends it.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Draft {
    pub id: u64,
    pub made: i64,
    pub account: String,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub subject: String,
    pub text: String,
    /// The conversation it answers, or empty for a new mail
    pub thread: String,
}

/// One Google account the user is signed in to in the window.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Account {
    pub email: String,
    /// Its place in Google's list, which can change
    pub number: usize,
    pub signed_in: bool,
    /// read or draft; anything else is closed
    pub access: String,
}
impl Account {
    pub fn may_read(&self) -> bool {
        self.access == "read" || self.access == "draft"
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Data {
    /// Which warning the user accepted, and when
    pub accepted: i64,
    pub accepted_at: i64,
    /// Names the storage WebKit keeps the sign-in in
    window: String,
    pub accounts: Vec<Account>,
    pub drafts: Vec<Draft>,
    next_draft: u64,
    /// Pages opened for agents on this day
    pub day: i64,
    pub pages: u32,
}

pub struct Store {
    data: Mutex<Data>,
    home: PathBuf,
    bell: watch::Sender<u64>,
}

impl Store {
    pub fn open(home: &Path) -> Result<Self> {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(home).with_context(|| format!("can't make {}", home.display()))?;
        std::fs::set_permissions(home, std::fs::Permissions::from_mode(0o700))?;
        let path = home.join("gmail.json");
        let data = match std::fs::read(&path) {
            Ok(text) => serde_json::from_slice(&text).with_context(|| format!("{} is damaged", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Data::default(),
            Err(e) => return Err(e).with_context(|| format!("can't read {}", path.display())),
        };
        Ok(Self { data: Mutex::new(data), home: home.to_path_buf(), bell: watch::channel(1).0 })
    }

    /// Something a page may want to know about.
    pub fn changed(&self) {
        self.bell.send_modify(|n| *n += 1);
    }
    pub fn listen(&self) -> watch::Receiver<u64> {
        self.bell.subscribe()
    }
    pub fn get(&self) -> Data {
        lock(&self.data).clone()
    }

    fn write<T>(&self, work: impl FnOnce(&mut Data) -> Result<T>) -> Result<T> {
        let mut data = lock(&self.data);
        let mut new = data.clone();
        let result = work(&mut new)?;
        // Whole or not at all, should the computer stop in between.
        let part = self.home.join("gmail.json.new");
        write_private(&part, &serde_json::to_vec_pretty(&new)?)?;
        std::fs::rename(&part, self.home.join("gmail.json"))?;
        *data = new;
        drop(data);
        self.changed();
        Ok(result)
    }

    pub fn accept(&self, version: i64) -> Result<()> {
        self.write(|d| {
            (d.accepted, d.accepted_at) = (version, now());
            Ok(())
        })
    }
    pub fn window(&self) -> Result<String> {
        let known = self.get().window;
        if !known.is_empty() {
            return Ok(known);
        }
        self.write(|d| {
            d.window = uuid::Uuid::new_v4().to_string();
            Ok(d.window.clone())
        })
    }
    /// Takes over who is signed in, in Google's order. New accounts start closed
    /// to agents, and ones that are gone keep their settings.
    pub fn sync(&self, found: &[String]) -> Result<()> {
        self.write(|d| {
            for a in &mut d.accounts {
                a.signed_in = false;
            }
            for (number, email) in found.iter().enumerate() {
                match d.accounts.iter_mut().find(|a| a.email == *email) {
                    Some(a) => (a.number, a.signed_in) = (number, true),
                    None => d.accounts.push(Account { email: email.clone(), number, signed_in: true, access: "none".into() }),
                }
            }
            Ok(())
        })
    }
    pub fn account(&self, email: &str) -> Result<Account> {
        self.get().accounts.into_iter().find(|a| a.email == email).context("That account isn't here any more")
    }
    pub fn allow(&self, email: &str, access: &str) -> Result<()> {
        if !["none", "read", "draft"].contains(&access) {
            bail!("Access can't be “{access}”");
        }
        self.write(|d| {
            d.accounts.iter_mut().find(|a| a.email == email).context("That account isn't here any more")?.access = access.into();
            Ok(())
        })
    }
    pub fn remove(&self, email: &str) -> Result<()> {
        self.write(|d| {
            if d.accounts.iter().any(|a| a.email == email && a.signed_in) {
                bail!("You are still signed in there. Sign out in the Gmail window first.");
            }
            d.accounts.retain(|a| a.email != email);
            d.drafts.retain(|x| x.account != email);
            Ok(())
        })
    }
    /// Counts a page opened for an agent, up to `most` on one day.
    pub fn count(&self, most: u32) -> Result<()> {
        let day = now() / 86_400;
        self.write(|d| {
            if d.day != day {
                (d.day, d.pages) = (day, 0);
            }
            if d.pages >= most {
                bail!("Agents have opened {most} Gmail pages today, which is as many as this allows.");
            }
            d.pages += 1;
            Ok(())
        })
    }
    pub fn clear(&self) -> Result<()> {
        self.write(|d| {
            *d = Data::default();
            Ok(())
        })
    }

    pub fn add_draft(&self, draft: Draft) -> Result<()> {
        self.write(|d| {
            d.next_draft += 1;
            d.drafts.push(Draft { id: d.next_draft, made: now(), ..draft });
            Ok(())
        })
    }
    /// Keeps what the user changed.
    pub fn edit_draft(&self, id: u64, text: &str) -> Result<Draft> {
        self.write(|d| {
            let draft = d.drafts.iter_mut().find(|x| x.id == id).context("That draft is gone")?;
            draft.text = text.into();
            Ok(draft.clone())
        })
    }
    pub fn drop_draft(&self, id: u64) -> Result<()> {
        self.write(|d| {
            d.drafts.retain(|x| x.id != id);
            Ok(())
        })
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    pub fn folder() -> PathBuf {
        std::env::temp_dir().join(format!("kd-gmail-{}", uuid::Uuid::new_v4()))
    }

    #[test]
    fn accounts_keep_their_settings_when_the_order_changes() {
        let home = folder();
        let s = Store::open(&home).unwrap();
        let (a, b) = ("a@x.com".to_string(), "b@x.com".to_string());
        s.sync(&[a.clone(), b.clone()]).unwrap();
        assert!(s.get().accounts.iter().all(|x| !x.may_read()), "closed until the user says otherwise");
        s.allow(&b, "draft").unwrap();
        assert!(s.allow(&b, "send").is_err() && s.remove(&b).is_err());
        s.sync(std::slice::from_ref(&b)).unwrap();
        let s = Store::open(&home).unwrap();
        let (x, y) = (s.account(&a).unwrap(), s.account(&b).unwrap());
        assert!(!x.signed_in && y.signed_in && y.may_read() && y.number == 0);
        s.remove(&a).unwrap();
        assert_eq!(s.get().accounts.len(), 1);
        assert_eq!(std::fs::metadata(home.join("gmail.json")).unwrap().permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn a_day_has_only_so_many_pages() {
        let s = Store::open(&folder()).unwrap();
        s.count(2).unwrap();
        s.count(2).unwrap();
        assert!(s.count(2).is_err());
    }

    #[test]
    fn a_damaged_file_is_not_overwritten() {
        let home = folder();
        Store::open(&home).unwrap();
        std::fs::write(home.join("gmail.json"), "{oops").unwrap();
        assert!(Store::open(&home).is_err());
        assert_eq!(std::fs::read_to_string(home.join("gmail.json")).unwrap(), "{oops");
    }
}
