//! Gmail's addresses.
use url::Url;

/// Gmail's address, or a stand-in on this computer for tests.
pub fn base() -> String {
    std::env::var("KD_GMAIL_WEB").ok().filter(|b| b.starts_with("http://127.0.0.1:") && !b.contains('@')).unwrap_or("https://mail.google.com/".into())
}

/// Whether this is Gmail itself. Without a sign-in, Google leads elsewhere.
pub fn ours(url: &str) -> bool {
    url.starts_with(&format!("{}mail/", base()))
}

/// The place in Google's list of signed-in accounts that an address is for.
pub fn number(url: &str) -> Option<usize> {
    let u = Url::parse(url).ok().filter(|_| ours(url))?;
    let mut parts = u.path_segments()?.skip_while(|p| *p != "u");
    parts.next()?;
    parts.next()?.parse().ok()
}

/// An address in one account. `extra` makes it a new page rather than another
/// view of the one that is open.
pub fn at(number: usize, query: &[(&str, &str)], view: &str) -> String {
    let mut u = Url::parse(&format!("{}mail/u/{number}/", base())).expect("a fixed address");
    if !query.is_empty() {
        u.query_pairs_mut().extend_pairs(query);
    }
    u.set_fragment(Some(view).filter(|v| !v.is_empty()));
    u.into()
}

/// What Gmail shows for a search. Its own form for words in the address.
pub fn search(words: &str, page: u64) -> String {
    let words: String = url::form_urlencoded::byte_serialize(words.as_bytes()).collect();
    if page > 1 { format!("search/{words}/p{page}") } else { format!("search/{words}") }
}

/// Gmail's id of a conversation: the short one in addresses, or the long one.
pub fn is_id(id: &str) -> bool {
    let short = id.len() >= 10 && id.len() <= 20 && id.bytes().all(|b| b.is_ascii_hexdigit());
    short || id.strip_prefix("thread-").is_some_and(|r| r.len() > 2 && r.len() < 60 && r.bytes().all(|b| b.is_ascii_alphanumeric() || b":-".contains(&b)))
}

/// The long id for a short one. Conversations that came by mail have the same
/// number in both.
pub fn long(id: &str) -> Option<String> {
    if id.starts_with("thread-") { Some(id.into()) } else { u64::from_str_radix(id, 16).ok().map(|n| format!("thread-f:{n}")) }
}

/// The id Gmail's own addresses take, for either.
pub fn short(id: &str) -> String {
    id.strip_prefix("thread-f:").and_then(|n| n.parse::<u64>().ok()).map_or(id.into(), |n| format!("{n:x}"))
}

/// A plain mail address, so that nothing else gets into a draft's fields.
pub fn is_address(a: &str) -> bool {
    let Some((name, host)) = a.split_once('@') else { return false };
    !name.is_empty() && host.contains('.') && a.len() < 255 && host.bytes().all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b)) && !name.chars().any(|c| c.is_whitespace() || c.is_control() || "<>,;:\"()[]\\@".contains(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert_eq!(number("https://mail.google.com/mail/u/3/?x=1#inbox"), Some(3));
        for other in ["https://mail.google.com.evil.example/mail/u/1/", "https://accounts.google.com/mail/u/1/", "https://mail.google.com/mail/"] {
            assert_eq!(number(other), None, "{other}");
        }
        assert_eq!(at(1, &[("kd", "7")], &search("from:bo is:unread & #x", 2)), "https://mail.google.com/mail/u/1/?kd=7#search/from%3Abo+is%3Aunread+%26+%23x/p2");
    }

    #[test]
    fn ids_and_mail_addresses() {
        assert_eq!(long("11623a4bda0eea2f").as_deref(), Some("thread-f:1252627743817787951"));
        assert_eq!(short("thread-f:1252627743817787951"), "11623a4bda0eea2f");
        assert!(is_id("thread-a:r-123") && !is_id("inbox") && !is_id("thread-f:1&x=2") && !is_id("../../u/1"));
        assert!(is_address("bo.lin+x@acme.co.uk") && !is_address("bo") && !is_address("Bo <bo@acme.com>") && !is_address("a@b.c,d@e.f") && !is_address("a\n@b.co"));
    }
}
