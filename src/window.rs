//! Gmail's own web page, with a sign-in of its own, in a program of its own.
//!
//! There is a window for the user, and a hidden page on the same sign-in that
//! opens what an agent wants to read. The sign-in stays in WebKit: this program
//! never sees a password or cookie.
use anyhow::{Context, Result, anyhow};
use muda::{Menu, PredefinedMenuItem, Submenu};
use serde_json::{Value, json};
use std::io::{BufRead, Write};
use std::time::{Duration, Instant};
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy, EventLoopWindowTarget};
use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS, EventLoopWindowTargetExtMacOS};
use tao::window::{Window, WindowBuilder, WindowId};
use wry::{BackgroundThrottlingPolicy, NewWindowResponse, PageLoadEvent, WebView, WebViewBuilder, WebViewBuilderExtDarwin, WebViewExtDarwin};

/// The engine it runs in, and who we are: Gmail is told that this is KDCode.
const AGENT: &str = concat!("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15 KDCode/", env!("CARGO_PKG_VERSION"));

enum Ask {
    Line(Value),
    Read(Value),
    /// The user's window shows this address now.
    At(String),
    Quit,
}

fn say(v: &Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{v}").and_then(|()| out.flush());
}

/// Runs in the hidden page: waits until Gmail shows what was asked for, and
/// returns it. It presses nothing. Gmail's class names are short codes that
/// have stayed the same for many years.
const READ: &str = r#"(async (ask) => {
  // Asked again and again, as Gmail may never say that it is done loading.
  if (window.kdReading === ask.id || location.protocol === "about:" || !document.body) return;
  window.kdReading = ask.id;
  const answer = (more) => window.ipc.postMessage(JSON.stringify({ id: ask.id, url: location.href, title: document.title, ...more }));
  const rest = (ms) => new Promise((r) => setTimeout(r, ms));
  const seen = (n) => n.offsetParent !== null || n.getClientRects().length > 0;
  const words = (n) => n ? n.innerText.replace(/\s+/g, " ").trim() : "";
  const main = () => [...document.querySelectorAll("[role=main]")].find(seen);
  const rows = () => main() ? [...main().querySelectorAll("tr.zA")].filter(seen) : [];
  try {
    // Google may lead through other pages on the way. One that stays is a
    // sign-in, or a question to the user.
    if (location.origin !== new URL(ask.url).origin || !location.pathname.startsWith("/mail/")) { await rest(3500); return answer({}); }
    const print = ask.view === "print";
    let last = "", still = 0;
    for (const end = Date.now() + 25000; Date.now() < end; await rest(400)) {
      const at = print ? document.body : main();
      const now = at ? at.innerText : "";
      still = at && now === last && now.trim() ? still + 1 : 0;
      last = now;
      if (still >= (print ? 1 : rows().length ? 2 : 8)) break;
    }
    const globals = Array.isArray(window.GLOBALS) ? window.GLOBALS : [];
    const known = { ik: typeof globals[9] === "string" ? globals[9] : "", email: typeof globals[10] === "string" ? globals[10] : "" };
    if (print) return answer({ ...known, text: document.body.innerText.slice(0, 400000) });
    const list = rows().map((r) => {
      const id = r.querySelector("[data-legacy-thread-id]") || r.querySelector("[data-thread-id]");
      const who = [...r.querySelectorAll(".yW [email]")].map((n) => { const e = n.getAttribute("email"), name = words(n); return name && name !== e ? name + " <" + e + ">" : e; });
      const date = r.querySelector(".xW span[title]") || r.querySelector(".xW span");
      return {
        id: id ? id.getAttribute("data-legacy-thread-id") || "" : "",
        long: id ? (id.getAttribute("data-thread-id") || "").replace(/^#/, "") : "",
        unread: r.classList.contains("zE"),
        from: [...new Set(who)].join(", ") || words(r.querySelector(".yW")),
        subject: words(r.querySelector(".bog")),
        start: words(r.querySelector(".y2")).replace(/^[-–—\s]+/, ""),
        date: date ? date.getAttribute("title") || words(date) : "",
      };
    });
    answer({ ...known, list, text: list.length ? "" : (main() ? main().innerText : "").slice(0, 400000) });
  } catch (e) { answer({ failed: String(e && e.message || e) }); }
})"#;

/// Nothing is drawn in a hidden page, so its frames never come and pages that
/// wait for one stand still. Gmail's print view would ask for a printer.
const FRAMES: &str = "window.requestAnimationFrame = (f) => setTimeout(() => f(performance.now()), 16); window.cancelAnimationFrame = clearTimeout; window.print = () => {};";

/// A page of its own for each question. In a used one, Gmail gets stuck.
struct Reading {
    page: WebView,
    ask: Value,
    since: Instant,
    looked: Instant,
}
const TICK: Duration = Duration::from_millis(1500);
const PATIENCE: Duration = Duration::from_secs(45);

struct Host {
    id: [u8; 16],
    base: String,
    events: EventLoopProxy<Ask>,
    /// Never shown. The hidden page lives in it.
    hidden: Window,
    reader: Option<Reading>,
    window: Option<(Window, WebView)>,
}

fn data(id: &str) -> Result<[u8; 16]> {
    Ok(*uuid::Uuid::parse_str(id).context("not a window id")?.as_bytes())
}

pub fn run(id: &str) -> Result<()> {
    let id = data(id)?;
    let mut events = EventLoopBuilder::<Ask>::with_user_event().build();
    events.set_activation_policy(ActivationPolicy::Accessory);
    let ask = events.create_proxy();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if let Ok(v) = serde_json::from_str(&line) {
                let _ = ask.send_event(Ask::Line(v));
            }
        }
        // The extension is gone.
        let _ = ask.send_event(Ask::Quit);
    });
    let menu = menu()?;
    let hidden = WindowBuilder::new().with_visible(false).with_inner_size(LogicalSize::new(1280.0, 1600.0)).build(&events)?;
    let mut host = Host { id, base: crate::place::base(), events: events.create_proxy(), hidden, reader: None, window: None };
    let mut started = false;
    events.run(move |event, target, flow| {
        *flow = ControlFlow::Wait;
        if !started {
            started = true;
            menu.init_for_nsapp();
        }
        match event {
            Event::UserEvent(Ask::Quit) => *flow = ControlFlow::Exit,
            Event::UserEvent(ask) => {
                if let Err(e) = host.take(ask, target) {
                    eprintln!("{e:#}");
                }
            }
            Event::WindowEvent { event: WindowEvent::CloseRequested, window_id, .. } => host.close(window_id, target),
            _ => {}
        }
        if *flow != ControlFlow::Exit && host.look() {
            *flow = ControlFlow::WaitUntil(Instant::now() + TICK / 3);
        }
    });
}

impl Host {
    /// Asks the hidden page once more. False when there is nothing to wait for.
    fn look(&mut self) -> bool {
        let Some(r) = &mut self.reader else { return false };
        if r.looked.elapsed() < TICK {
            return true;
        }
        r.looked = Instant::now();
        if r.since.elapsed() > PATIENCE {
            let id = r.ask["id"].clone();
            let at = r.page.url().unwrap_or_default();
            // Where it is stuck, without anything the user searched for.
            let at = at.split(['?', '#']).next().unwrap_or_default().to_string();
            say(&json!({ "id": id, "failed": format!("Gmail didn't finish opening (at {at})") }));
            self.reader = None;
            return false;
        }
        let _ = r.page.evaluate_script(&format!("{READ}({}); 0", r.ask));
        true
    }

    fn take(&mut self, ask: Ask, target: &EventLoopWindowTarget<Ask>) -> Result<()> {
        match ask {
            Ask::Line(v) if v["do"] == "show" => self.show(v["url"].as_str(), target)?,
            Ask::Line(v) if v["do"] == "read" => {
                let id = v["id"].clone();
                if let Err(e) = self.open(v) {
                    say(&json!({ "id": id, "failed": e.to_string() }));
                }
            }
            Ask::Read(v) => {
                if self.reader.as_ref().is_some_and(|r| r.ask["id"] == v["id"]) {
                    self.reader = None;
                    say(&v);
                }
            }
            Ask::At(url) => say(&json!({ "at": url })),
            Ask::Line(_) | Ask::Quit => {}
        }
        Ok(())
    }

    fn open(&mut self, ask: Value) -> Result<()> {
        self.reader = None;
        let heard = self.events.clone();
        let page = WebViewBuilder::new()
            .with_data_store_identifier(self.id)
            .with_user_agent(AGENT)
            .with_background_throttling(BackgroundThrottlingPolicy::Disabled)
            .with_initialization_script(FRAMES)
            .with_url(ask["url"].as_str().unwrap_or_default())
            .with_navigation_handler(web)
            .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
            .with_download_started_handler(|_, _| false)
            .with_ipc_handler(move |r| {
                if let Ok(v) = serde_json::from_str(r.body()) {
                    let _ = heard.send_event(Ask::Read(v));
                }
            })
            .build_as_child(&self.hidden)
            .map_err(|e| anyhow!("the hidden page couldn't be made: {e}"))?;
        self.reader = Some(Reading { page, ask, since: Instant::now(), looked: Instant::now() });
        Ok(())
    }

    // ── The window ────────────────────────────────────────────────
    fn show(&mut self, url: Option<&str>, target: &EventLoopWindowTarget<Ask>) -> Result<()> {
        target.set_activation_policy_at_runtime(ActivationPolicy::Regular);
        if let Some((window, page)) = &self.window {
            if let Some(url) = url {
                page.load_url(url)?;
            }
            window.set_minimized(false);
            window.set_focus();
            return Ok(());
        }
        let window = WindowBuilder::new()
            .with_title("Gmail")
            .with_inner_size(LogicalSize::new(1240.0, 820.0))
            .with_min_inner_size(LogicalSize::new(560.0, 420.0))
            .build(target)?;
        let (events, at) = (self.events.clone(), self.events.clone());
        let page = WebViewBuilder::new()
            .with_data_store_identifier(self.id)
            .with_user_agent(AGENT)
            .with_url(url.unwrap_or(&format!("{}mail/u/0/", self.base)))
            .with_navigation_handler(web)
            .with_on_page_load_handler(move |event, url| {
                if matches!(event, PageLoadEvent::Finished) {
                    let _ = at.send_event(Ask::At(url));
                }
            })
            .with_new_window_req_handler(move |url, _| {
                if crate::place::ours(&url) {
                    let _ = events.send_event(Ask::Line(json!({ "do": "show", "url": url })));
                } else {
                    outside(&url);
                }
                NewWindowResponse::Deny
            })
            .with_download_started_handler(|_, path| {
                let name = path.file_name().map(std::path::PathBuf::from).unwrap_or_else(|| "Gmail file".into());
                match std::env::var_os("HOME") {
                    Some(home) => {
                        *path = free(&std::path::Path::new(&home).join("Downloads"), &name);
                        true
                    }
                    None => false,
                }
            })
            .build(&window)
            .map_err(|e| anyhow!("the window couldn't be made: {e}"))?;
        window.set_focus();
        self.window = Some((window, page));
        say(&json!({ "window": true }));
        Ok(())
    }

    fn close(&mut self, id: WindowId, target: &EventLoopWindowTarget<Ask>) {
        if self.window.as_ref().is_some_and(|(w, _)| w.id() == id) {
            self.window = None;
            target.set_activation_policy_at_runtime(ActivationPolicy::Accessory);
            say(&json!({ "window": false }));
        }
    }
}

/// Signing in leads through other sites, such as Google's, so any web page may
/// open.
fn web(url: String) -> bool {
    ["https://", "http://127.0.0.1:", "blob:https://", "about:"].iter().any(|s| url.starts_with(s))
}

/// Links go to the user's browser. Anything but a web address is dropped.
fn outside(url: &str) {
    if url.starts_with("https://") || url.starts_with("http://") {
        let _ = std::process::Command::new("/usr/bin/open").arg(url).stdin(std::process::Stdio::null()).status();
    }
}

fn free(folder: &std::path::Path, name: &std::path::Path) -> std::path::PathBuf {
    let stem = name.file_stem().unwrap_or_default().to_string_lossy();
    let ending = name.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    (1..)
        .map(|n| folder.join(if n == 1 { format!("{stem}{ending}") } else { format!("{stem} {n}{ending}") }))
        .find(|path| !path.exists())
        .unwrap_or_else(|| folder.join(name))
}

/// Without this menu, copy and paste have no keys.
fn menu() -> Result<Menu> {
    let menu = Menu::new();
    let app = Submenu::new("Gmail", true);
    app.append_items(&[&PredefinedMenuItem::hide(None)])?;
    let edit = Submenu::new("Edit", true);
    edit.append_items(&[
        &PredefinedMenuItem::undo(None),
        &PredefinedMenuItem::redo(None),
        &PredefinedMenuItem::separator(),
        &PredefinedMenuItem::cut(None),
        &PredefinedMenuItem::copy(None),
        &PredefinedMenuItem::paste(None),
        &PredefinedMenuItem::select_all(None),
    ])?;
    let window = Submenu::new("Window", true);
    window.append_items(&[&PredefinedMenuItem::minimize(None), &PredefinedMenuItem::close_window(None)])?;
    menu.append_items(&[&app, &edit, &window])?;
    Ok(menu)
}

/// Deletes the sign-in and everything else the pages kept.
pub fn forget(id: &str) -> Result<()> {
    let id = data(id)?;
    let mut events = EventLoopBuilder::<bool>::with_user_event().build();
    events.set_activation_policy(ActivationPolicy::Prohibited);
    // WebKit crashes when it reports back without ever having had a page.
    let window = WindowBuilder::new().with_visible(false).build(&events)?;
    let page = WebViewBuilder::new().with_incognito(true).with_html("").build(&window).map_err(|e| anyhow!("{e}"))?;
    let done = events.create_proxy();
    let start = Instant::now();
    let mut asked = false;
    events.run(move |event, _, flow| {
        *flow = ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(200));
        let _keep = &page;
        if !asked {
            asked = true;
            let done = done.clone();
            WebView::remove_data_store(&id, move |result| {
                let _ = done.send_event(result.is_ok());
            });
        }
        if let Event::UserEvent(ok) = event {
            *flow = ControlFlow::ExitWithCode(i32::from(!ok));
        } else if start.elapsed() > Duration::from_secs(15) {
            *flow = ControlFlow::ExitWithCode(1);
        }
    });
}
