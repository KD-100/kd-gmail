//! Opens Gmail's pages, by way of the program in `window.rs`.
use crate::place;
use crate::store::{Account, Store, lock};
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{Notify, oneshot};
use tokio::time::Instant;

/// Agents get one page at a time, this far apart, and so many in a day.
const APART: Duration = Duration::from_secs(2);
const PER_DAY: u32 = 300;
/// Google lets this many accounts be signed in at once.
const MOST: usize = 10;
/// Without use, the hidden page is closed after this.
const IDLE: Duration = Duration::from_secs(600);

/// A conversation in a list.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Row {
    pub id: String,
    /// Gmail's other id for it, which its print view wants
    pub long: String,
    pub unread: bool,
    pub from: String,
    pub subject: String,
    pub start: String,
    pub date: String,
}

pub struct Page {
    url: String,
    title: String,
    pub text: String,
    pub list: Vec<Row>,
    email: String,
    ik: String,
}
impl Page {
    /// Whose mailbox it is: Gmail says so in the page or in its title.
    fn owner(&self) -> Option<String> {
        let title = self.title.split(" - ").map(str::trim).find(|p| place::is_address(p));
        Some(self.email.trim()).filter(|e| place::is_address(e)).or(title).map(str::to_lowercase)
    }
}

/// The one page being read, and who wants it
type Waiting = Arc<Mutex<Option<(u64, oneshot::Sender<Value>)>>>;

struct Pages {
    _child: Child,
    stdin: ChildStdin,
    waiting: Waiting,
    ended: Arc<AtomicBool>,
    used: Instant,
}

pub struct Web {
    store: Arc<Store>,
    pages: tokio::sync::Mutex<Option<Pages>>,
    /// Held while a page is read, with the time the last one was opened
    turn: tokio::sync::Mutex<Option<Instant>>,
    next: AtomicU64,
    showing: Arc<AtomicBool>,
    /// By account, a key of the open session that Gmail's print view wants. Not
    /// a password; it is only good together with the sign-in.
    keys: Mutex<HashMap<String, String>>,
    /// The long ids of conversations seen in lists
    long: Mutex<HashMap<String, String>>,
    /// The user's window shows an account that isn't known yet
    pub arrived: Arc<Notify>,
}

impl Web {
    pub fn new(store: Arc<Store>) -> Self {
        Self { store, pages: Default::default(), turn: Default::default(), next: 1.into(), showing: Default::default(), keys: Default::default(), long: Default::default(), arrived: Default::default() }
    }

    fn start(&self) -> Result<Pages> {
        let mut child = Command::new(std::env::current_exe()?)
            .args(["window", &self.store.window()?])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else { bail!("Gmail's page didn't start") };
        let waiting: Waiting = Default::default();
        let ended: Arc<AtomicBool> = Default::default();
        let (answers, over, showing, store, arrived) = (waiting.clone(), ended.clone(), self.showing.clone(), self.store.clone(), self.arrived.clone());
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
                if let Some(open) = v["window"].as_bool() {
                    showing.store(open, Ordering::Relaxed);
                    store.changed();
                } else if let Some(url) = v["at"].as_str() {
                    if let Some(n) = place::number(url)
                        && !store.get().accounts.iter().any(|a| a.signed_in && a.number == n)
                    {
                        arrived.notify_one();
                    }
                } else {
                    let mut waiting = lock(&answers);
                    if waiting.as_ref().is_some_and(|(id, _)| v["id"] == *id)
                        && let Some((_, answer)) = waiting.take()
                    {
                        let _ = answer.send(v);
                    }
                }
            }
            over.store(true, Ordering::Relaxed);
            showing.store(false, Ordering::Relaxed);
            lock(&answers).take();
            store.changed();
        });
        Ok(Pages { _child: child, stdin, waiting, ended, used: Instant::now() })
    }

    async fn tell(&self, v: Value, answer: Option<(u64, oneshot::Sender<Value>)>) -> Result<()> {
        let mut pages = self.pages.lock().await;
        if pages.as_ref().is_some_and(|p| p.ended.load(Ordering::Relaxed)) {
            *pages = None;
        }
        if pages.is_none() {
            *pages = Some(self.start()?);
        }
        let p = pages.as_mut().context("Gmail's page didn't start")?;
        p.used = Instant::now();
        if answer.is_some() {
            *lock(&p.waiting) = answer;
        }
        if p.stdin.write_all(format!("{v}\n").as_bytes()).await.is_err() || p.stdin.flush().await.is_err() {
            *pages = None;
            bail!("Gmail's page closed. Try again.");
        }
        Ok(())
    }

    /// Opens a page out of sight and returns what it shows. `view` is list or
    /// print.
    async fn open(&self, url: &str, view: &str) -> Result<Page> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (answer, heard) = oneshot::channel();
        self.tell(json!({ "do": "read", "id": id, "url": url, "view": view }), Some((id, answer))).await?;
        let v = match tokio::time::timeout(Duration::from_secs(50), heard).await {
            Ok(Ok(v)) => v,
            Ok(Err(_)) => bail!("Gmail's page closed. Try again."),
            Err(_) => bail!("Gmail didn't open in time. Is this computer online?"),
        };
        if let Some(e) = v["failed"].as_str() {
            bail!("{e}");
        }
        let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
        Ok(Page { url: s("url"), title: s("title"), text: s("text"), email: s("email"), ik: s("ik"), list: serde_json::from_value(v["list"].clone()).unwrap_or_default() })
    }

    /// Opens a page in one account, and makes sure that it is that account's:
    /// Google's numbers for accounts change when the user signs out of one.
    async fn visit(&self, a: &Account, view: &str) -> Result<Page> {
        let nonce = self.next.load(Ordering::Relaxed).to_string();
        let page = self.open(&place::at(a.number, &[("kd", &nonce)], view), "list").await?;
        if !place::ours(&page.url) || page.owner().as_deref() != Some(&a.email) {
            bail!("The sign-ins in the Gmail window changed, so nothing was read. The user can press “Look again” on the extension's page, or sign in again.");
        }
        if !page.ik.is_empty() {
            lock(&self.keys).insert(a.email.clone(), page.ik.clone());
        }
        let mut long = lock(&self.long);
        if long.len() > 5000 {
            long.clear();
        }
        long.extend(page.list.iter().filter(|r| place::is_id(&r.id) && place::is_id(&r.long)).map(|r| (r.id.clone(), r.long.clone())));
        drop(long);
        Ok(page)
    }

    /// Waits for this agent's turn, and checks that it may read.
    async fn turn(&self, email: &str) -> Result<(Account, tokio::sync::MutexGuard<'_, Option<Instant>>)> {
        let last = self.turn.lock().await;
        // The user may have closed the account while this one waited.
        let a = self.store.account(email)?;
        if !a.may_read() || !a.signed_in {
            bail!("You may not read {email}, or the user is signed out there.");
        }
        self.store.count(PER_DAY)?;
        if let Some(t) = *last {
            tokio::time::sleep_until(t + APART).await;
        }
        Ok((a, last))
    }

    pub async fn list(&self, email: &str, words: &str, page: u64) -> Result<Page> {
        let (a, mut last) = self.turn(email).await?;
        let found = self.visit(&a, &place::search(words, page)).await;
        *last = Some(Instant::now());
        found
    }

    /// A whole conversation, as Gmail would print it. That shows every message
    /// in full, where the usual view folds the older ones.
    pub async fn thread(&self, email: &str, id: &str) -> Result<String> {
        let (a, mut last) = self.turn(email).await?;
        let known = lock(&self.keys).get(email).cloned();
        let ik = match known {
            Some(ik) => ik,
            None => {
                self.visit(&a, "inbox").await?;
                lock(&self.keys).get(email).cloned().context("Gmail didn't give what its print view needs. Its site may have changed.")?
            }
        };
        let long = lock(&self.long).get(id).cloned().or_else(|| place::long(id)).context("That isn't a conversation's id")?;
        let url = place::at(a.number, &[("ik", &ik), ("view", "pt"), ("search", "all"), ("permthid", &long)], "");
        let page = self.open(&url, "print").await;
        *last = Some(Instant::now());
        let page = page?;
        // The print view names the account at its top.
        if !place::ours(&page.url) || !page.text.to_lowercase().contains(email) {
            lock(&self.keys).remove(email);
            bail!("Gmail didn't show that conversation. The id may be wrong, or the sign-ins changed: the user can press “Look again” on the extension's page.");
        }
        Ok(page.text)
    }

    /// Finds out which accounts are signed in.
    pub async fn who(&self) -> Result<()> {
        let mut last = self.turn.lock().await;
        lock(&self.keys).clear();
        let mut found: Vec<String> = Vec::new();
        for n in 0..MOST {
            let page = self.open(&place::at(n, &[("kd", "who")], "inbox"), "list").await?;
            // Past the last one, Google leads to the first or to a sign-in.
            if place::number(&page.url) != Some(n) {
                break;
            }
            match page.owner() {
                Some(email) if !found.contains(&email) => found.push(email),
                Some(_) => break,
                None => bail!("Gmail opened, but didn't say whose mailbox it is. Try “Look again” in a moment."),
            }
        }
        *last = Some(Instant::now());
        self.store.sync(&found)?;
        if found.is_empty() {
            bail!("No Google account is signed in yet. Sign in in the Gmail window.");
        }
        Ok(())
    }

    // ── The window ────────────────────────────────────────────────
    pub fn showing(&self) -> bool {
        self.showing.load(Ordering::Relaxed)
    }
    pub async fn show(&self, url: Option<&str>) -> Result<()> {
        self.tell(json!({ "do": "show", "url": url }), None).await
    }
    /// Closes the hidden page when nobody has used it for a while.
    pub async fn rest(&self) {
        let mut pages = self.pages.lock().await;
        if !self.showing() && pages.as_ref().is_some_and(|p| p.used.elapsed() > IDLE && lock(&p.waiting).is_none()) {
            *pages = None;
        }
    }
    pub async fn stop(&self) {
        *self.pages.lock().await = None;
    }
    /// Deletes the sign-in from this computer.
    pub async fn forget(&self) -> Result<()> {
        let mut pages = self.pages.lock().await;
        *pages = None;
        // WebKit needs a moment to let go of it.
        for _ in 0..5 {
            tokio::time::sleep(Duration::from_millis(700)).await;
            let done = Command::new(std::env::current_exe()?).args(["forget", &self.store.window()?]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().await?;
            if done.success() {
                return self.store.clear();
            }
        }
        bail!("The sign-in couldn't be deleted. Sign out in the Gmail window instead.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whose_mailbox() {
        let page = |title: &str, email: &str| Page { url: String::new(), title: title.into(), text: String::new(), list: Vec::new(), email: email.into(), ik: String::new() }.owner();
        assert_eq!(page("Inbox (2) - Ann.Lee@x.com - Gmail", "").as_deref(), Some("ann.lee@x.com"));
        assert_eq!(page("Re: a - b - Ann@x.com - Acme Mail", "bo@x.com").as_deref(), Some("bo@x.com"));
        assert_eq!(page("Gmail", ""), None);
    }
}
