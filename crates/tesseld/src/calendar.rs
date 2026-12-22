use crate::ics::Feed;
use bytes::Bytes;
use http_body_util::{BodyExt, Empty, Limited};
use hyper::header;
use hyper_util::rt::TokioIo;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tessel_proto::calendar::{Calendar, KEY, link};
use tokio::sync::watch;

pub const EVERY: Duration = Duration::from_secs(5 * 60);
const RETRY: Duration = Duration::from_secs(60);
const PATIENCE: Duration = Duration::from_secs(30);
const MOST_BYTES: usize = 32 * 1024 * 1024;
const MOST_HOPS: usize = 5;
const BEFORE: i64 = 26 * 3600;
const AHEAD: i64 = 7 * 86_400;

pub struct Heard {
    pub round: u64,
    pub calendar: Calendar,
}

#[derive(Default)]
struct Kept {
    link: String,
    email: Option<String>,
    etag: Option<String>,
    modified: Option<String>,
    feed: Option<Arc<Feed>>,
}

enum Got {
    Same,
    New { body: Bytes, etag: Option<String>, modified: Option<String> },
}

struct Place {
    tls: bool,
    host: String,
    port: u16,
    path: String,
}

fn place(url: &str, plain_ok: bool) -> Result<Place, String> {
    let bad = || "The calendar sent tessel to a link it can't open".to_owned();
    let uri: hyper::Uri = url.split('#').next().unwrap_or_default().parse().map_err(|_| bad())?;
    let tls = match uri.scheme_str() {
        Some("https") => true,
        Some("http") if plain_ok => false,
        _ => return Err(bad()),
    };
    let host = uri.host().filter(|h| !h.is_empty()).ok_or_else(bad)?.to_owned();
    Ok(Place { tls, port: uri.port_u16().unwrap_or(if tls { 443 } else { 80 }), path: uri.path_and_query().map_or_else(|| "/".to_owned(), ToString::to_string), host })
}

fn next(at: &Place, to: &str) -> String {
    let scheme = if at.tls { "https" } else { "http" };
    if to.contains("://") {
        to.to_owned()
    } else if let Some(rest) = to.strip_prefix("//") {
        format!("{scheme}://{rest}")
    } else if to.starts_with('/') {
        format!("{scheme}://{}:{}{to}", at.host, at.port)
    } else {
        let folder = at.path.split('?').next().unwrap_or_default().rsplit_once('/').map_or("", |(f, _)| f);
        format!("{scheme}://{}:{}{folder}/{to}", at.host, at.port)
    }
}

async fn send(at: &Place, kept: &Kept, unreachable: &str) -> Result<hyper::Response<hyper::body::Incoming>, String> {
    let lost = |_| unreachable.to_owned();
    let tcp = tokio::net::TcpStream::connect((at.host.as_str(), at.port)).await.map_err(|_| unreachable.to_owned())?;
    let mut sender = if at.tls {
        let name = rustls::pki_types::ServerName::try_from(at.host.clone()).map_err(|_| unreachable.to_owned())?;
        let tls = tokio_rustls::TlsConnector::from(crate::slack::tls()?).connect(name, tcp).await.map_err(|_| unreachable.to_owned())?;
        let (s, conn) = hyper::client::conn::http1::handshake(TokioIo::new(tls)).await.map_err(lost)?;
        tokio::spawn(conn);
        s
    } else {
        let (s, conn) = hyper::client::conn::http1::handshake(TokioIo::new(tcp)).await.map_err(lost)?;
        tokio::spawn(conn);
        s
    };
    let named = if at.port == if at.tls { 443 } else { 80 } { at.host.clone() } else { format!("{}:{}", at.host, at.port) };
    let mut req = hyper::Request::get(at.path.as_str()).header(header::HOST, named).header(header::USER_AGENT, "tessel").header(header::ACCEPT, "text/calendar, */*;q=0.5");
    if kept.feed.is_some() {
        if let Some(tag) = &kept.etag {
            req = req.header(header::IF_NONE_MATCH, tag);
        }
        if let Some(when) = &kept.modified {
            req = req.header(header::IF_MODIFIED_SINCE, when);
        }
    }
    let req = req.body(Empty::<Bytes>::new()).map_err(|_| unreachable.to_owned())?;
    sender.send_request(req).await.map_err(lost)
}

async fn fetch(url: &str, kept: &Kept, plain_ok: bool) -> Result<Got, String> {
    let mut at = place(url, plain_ok)?;
    let first = at.host.clone();
    let unreachable = format!("Couldn't reach {first}");
    for _ in 0..MOST_HOPS {
        let resp = send(&at, kept, &unreachable).await?;
        let status = resp.status().as_u16();
        let said = |name| resp.headers().get(name).and_then(|v| v.to_str().ok()).map(str::to_owned);
        match status {
            304 => return Ok(Got::Same),
            301 | 302 | 303 | 307 | 308 => {
                let to = said(header::LOCATION).ok_or_else(|| unreachable.clone())?;
                at = place(&next(&at, &to), plain_ok)?;
            }
            200..=299 => {
                let (etag, modified) = (said(header::ETAG), said(header::LAST_MODIFIED));
                let body = Limited::new(resp.into_body(), MOST_BYTES).collect().await.map_err(|e| {
                    if e.is::<http_body_util::LengthLimitError>() { "The calendar is too big to read: over 32 MB".to_owned() } else { unreachable.clone() }
                })?;
                return Ok(Got::New { body: body.to_bytes(), etag, modified });
            }
            401 | 403 | 404 | 410 => return Err(format!("{first} doesn't know this link anymore: copy a new one from your calendar's settings")),
            _ => return Err(format!("{first} answered with an error ({status})")),
        }
    }
    Err(format!("{first} keeps redirecting"))
}

async fn refresh(url: &str, kept: &mut Kept, plain_ok: bool) -> Result<(), String> {
    let got = tokio::time::timeout(PATIENCE, fetch(url, kept, plain_ok)).await.map_err(|_| format!("{} took too long to answer", place(url, plain_ok).map(|p| p.host).unwrap_or_default()))??;
    if let Got::New { body, etag, modified } = got {
        let mut owners = crate::ics::owners(url);
        owners.extend(kept.email.as_ref().map(|e| e.trim().to_ascii_lowercase()));
        let feed = tokio::task::spawn_blocking(move || Feed::read(&body, &owners, crate::ics::local_zone())).await.ok().flatten().ok_or("That link doesn't lead to a calendar")?;
        (kept.feed, kept.etag, kept.modified) = (Some(Arc::new(feed)), etag, modified);
    }
    Ok(())
}

async fn look(home: PathBuf, stub: Option<String>, kept: &mut Kept) -> Calendar {
    let plain_ok = stub.is_some();
    let mut email = None;
    let url = match stub {
        Some(s) => Some(Ok(s)),
        None => {
            let found = tokio::task::spawn_blocking(move || {
                let key = crate::keys::load(&home).into_iter().find(|k| k.name == KEY)?;
                Some((key.email, crate::keys::secret(&home, KEY)?))
            });
            found.await.ok().flatten().map(|(said, secret)| {
                email = said;
                link(&secret)
            })
        }
    };
    let url = match url {
        None => return Calendar::default(),
        Some(Err(why)) => return Calendar { connected: true, error: Some(why.to_owned()), events: Vec::new() },
        Some(Ok(url)) => url,
    };
    if kept.link != url || kept.email != email {
        *kept = Kept { link: url.clone(), email, ..Kept::default() };
    }
    let error = refresh(&url, kept, plain_ok).await.err();
    let now = (crate::hub::now_ms() / 1000) as i64;
    let events = match kept.feed.clone() {
        Some(feed) => tokio::task::spawn_blocking(move || feed.between(now - BEFORE, now + AHEAD)).await.unwrap_or_default(),
        None => Vec::new(),
    };
    Calendar { connected: true, events, error }
}

pub async fn follow(home: PathBuf, stub: Option<String>, every: Duration, mut rounds: watch::Receiver<u64>, tell: impl Fn(Heard) -> bool + Send + 'static) {
    let mut kept = Kept::default();
    loop {
        let round = *rounds.borrow_and_update();
        let calendar = tokio::select! {
            c = look(home.clone(), stub.clone(), &mut kept) => c,
            changed = rounds.changed() => match changed {
                Ok(()) => continue,
                Err(_) => return,
            },
        };
        let connected = calendar.connected;
        let wait = if calendar.error.is_some() { every.min(RETRY) } else { every };
        if !tell(Heard { round, calendar }) {
            return;
        }
        let pause = async {
            if connected { tokio::time::sleep(wait).await } else { std::future::pending().await }
        };
        tokio::select! {
            () = pause => {}
            changed = rounds.changed() => if changed.is_err() { return },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_redirect_is_followed_only_over_https() {
        let at = place("https://cal.example.com/a/b.ics?k=1#x", false).unwrap();
        assert_eq!((at.host.as_str(), at.port, at.path.as_str()), ("cal.example.com", 443, "/a/b.ics?k=1"));
        assert_eq!(next(&at, "/c.ics"), "https://cal.example.com:443/c.ics");
        assert_eq!(next(&at, "c.ics"), "https://cal.example.com:443/a/c.ics");
        assert_eq!(next(&at, "//other.example.com/c.ics"), "https://other.example.com/c.ics");
        assert!(place(&next(&at, "http://cal.example.com/c.ics"), false).is_err());
        assert!(place("file:///etc/passwd", true).is_err());
    }
}
