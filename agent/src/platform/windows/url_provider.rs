//! Windows active-tab URL provider on top of the `browser-url` crate.
//!
//! UI Automation calls wait on the browser, so they run on a thread of their own. That thread
//! also remembers which window is a browser and where its address bar is: while the same
//! window stays in front, a lookup is one property query.
//!
//! Answers [`None`] when the browser is unavailable, when extraction fails, or when the
//! address bar still shows partial input (omnibox typing), so URL history and analytics
//! only record completed navigations.

use std::net::IpAddr;
use std::sync::{mpsc, OnceLock};
use std::time::{Duration, Instant};

use tokio::sync::oneshot;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowTextW, GetWindowThreadProcessId,
};

pub use crate::platform::types::ActiveUrl;

fn looks_like_complete_navigation_url(raw: &str) -> bool {
    let s = raw.trim();
    if s.is_empty() {
        return false;
    }
    let lower = s.to_ascii_lowercase();

    if lower.starts_with("chrome:")
        || lower.starts_with("edge:")
        || lower.starts_with("brave:")
        || lower.starts_with("about:")
        || lower.starts_with("file:")
        || lower.starts_with("moz-extension:")
        || lower.starts_with("devtools:")
    {
        return true;
    }

    let to_parse = if s.contains("://") {
        s.to_string()
    } else {
        format!("https://{s}")
    };

    let Ok(u) = url::Url::parse(&to_parse) else {
        return false;
    };

    let Some(host) = u.host_str() else {
        return false;
    };

    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    if host.parse::<IpAddr>().is_ok() {
        return true;
    }
    if host.starts_with('[')
        && host.ends_with(']')
        && host[1..host.len() - 1].parse::<IpAddr>().is_ok()
    {
        return true;
    }
    host.contains('.')
}

/// Look up the active browser tab and answer on `reply`; a dropped `reply` means none.
pub fn lookup_active_url(reply: oneshot::Sender<Option<ActiveUrl>>) {
    static WORKER: OnceLock<Option<mpsc::Sender<oneshot::Sender<Option<ActiveUrl>>>>> =
        OnceLock::new();
    let worker = WORKER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<oneshot::Sender<Option<ActiveUrl>>>();
        std::thread::Builder::new()
            .name("browser-url".into())
            .spawn(move || {
                let mut lookup = Lookup::default();
                while let Ok(reply) = rx.recv() {
                    let _ = reply.send(lookup.active_url());
                }
            })
            .ok()
            .map(|_| tx)
    });
    if let Some(worker) = worker {
        let _ = worker.send(reply);
    }
}

/// What the lookup thread remembers between lookups.
#[derive(Default)]
struct Lookup {
    reader: Option<browser_url::UrlReader>,
    foreground: Option<Foreground>,
    misses: Option<Misses>,
}

/// The window in front at the last lookup, and the browser it belongs to, if any.
struct Foreground {
    window: isize,
    pid: u32,
    browser: Option<browser_url::Browser>,
}

impl Lookup {
    fn active_url(&mut self) -> Option<ActiveUrl> {
        if !crate::permissions::allowed(crate::permissions::Module::BrowserUrls) {
            return None;
        }
        let hwnd = unsafe { GetForegroundWindow() };
        if hwnd.0.is_null() {
            return None;
        }
        let window = hwnd.0 as isize;
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&raw mut pid)) };
        if !self
            .foreground
            .as_ref()
            .is_some_and(|f| f.window == window && f.pid == pid)
        {
            let browser = match browser_url::active_browser() {
                Ok(browser) => Some(browser),
                Err(browser_url::BrowserInfoError::NotABrowser) => None,
                Err(_) => return None,
            };
            // The answer is about whatever was in front when it was asked.
            if unsafe { GetForegroundWindow() } != hwnd {
                return None;
            }
            self.foreground = Some(Foreground {
                window,
                pid,
                browser,
            });
        }
        let browser = self.foreground.as_ref()?.browser.as_ref()?;

        let title = window_title(hwnd);
        let now = Instant::now();
        let patience = match &self.misses {
            Some(m) if m.waiting(window, &title, now) => return None,
            // Browsers build their accessibility tree when first asked, so the first lookup
            // in a window may have to wait for it.
            Some(m) if m.window == window => Duration::ZERO,
            _ => Duration::from_secs(1),
        };
        if self.reader.is_none() {
            self.reader = browser_url::UrlReader::new().ok();
        }
        let url = match self
            .reader
            .as_mut()?
            .read(window, &title, &browser.browser_type, patience)
        {
            Ok(url) => {
                self.misses = None;
                url?
            }
            Err(_) => {
                self.misses = Some(Misses::after(self.misses.take(), window, title, now));
                return None;
            }
        };
        looks_like_complete_navigation_url(&url).then(|| ActiveUrl {
            url,
            title,
            browser_name: browser.name.clone(),
        })
    }
}

/// Failed searches in one window showing one title. Windows without an address bar (installed
/// web apps, full-screen video) would otherwise be searched in full at every lookup.
struct Misses {
    window: isize,
    title: String,
    count: u32,
    retry_at: Instant,
}

impl Misses {
    fn after(previous: Option<Self>, window: isize, title: String, now: Instant) -> Self {
        let count = previous
            .filter(|p| p.window == window && p.title == title)
            .map_or(1, |p| p.count.saturating_add(1));
        let wait = match count {
            1 => 0,
            2 => 3,
            _ => 5,
        };
        Self {
            window,
            title,
            count,
            retry_at: now + Duration::from_secs(wait),
        }
    }

    fn waiting(&self, window: isize, title: &str, now: Instant) -> bool {
        self.window == window && self.title == title && now < self.retry_at
    }
}

fn window_title(hwnd: HWND) -> String {
    let mut buf = [0u16; 512];
    let len = unsafe { GetWindowTextW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..usize::try_from(len).unwrap_or(0)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_searches_back_off_until_the_page_or_window_changes() {
        let now = Instant::now();
        let at = |secs| now + Duration::from_secs(secs);
        let first = Misses::after(None, 1, "Video".into(), now);
        assert!(!first.waiting(1, "Video", now));
        let second = Misses::after(Some(first), 1, "Video".into(), now);
        assert!(second.waiting(1, "Video", at(2)));
        assert!(!second.waiting(1, "Video", at(3)));
        assert!(!second.waiting(1, "Next video", now));
        assert!(!second.waiting(2, "Video", now));
        let other_page = Misses::after(Some(second), 1, "Next video".into(), now);
        assert!(!other_page.waiting(1, "Next video", now));
    }

    #[test]
    fn typed_words_are_not_navigations() {
        assert!(looks_like_complete_navigation_url("example.com/page"));
        assert!(looks_like_complete_navigation_url("http://localhost:3000"));
        assert!(!looks_like_complete_navigation_url("how to"));
        assert!(!looks_like_complete_navigation_url("weather"));
    }
}
