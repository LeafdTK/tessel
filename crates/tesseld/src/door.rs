use bytes::Bytes;
use http_body_util::{BodyExt as _, Full, combinators::BoxBody};
use hyper::body::Incoming;
use hyper::header::{self, HeaderMap, HeaderName, HeaderValue};
use hyper::{Method, Request, Response};
use hyper_util::rt::TokioIo;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tessel_proto::SessionId;
use tokio::net::{TcpListener, TcpStream};

const COOKIE: &str = "tessel_app";
const ASKED: &str = "tessel";
const KEPT: Duration = Duration::from_secs(30 * 24 * 3600);
const BIND_TRIES: u32 = 100;
const BIND_WAIT: Duration = Duration::from_millis(100);
const CONNECT: Duration = Duration::from_secs(5);
const SAYS_HTTP: Duration = Duration::from_secs(3);

const OURS: &str = "/__tessel/";
const BAR: &str = include_str!("bar.js");
const BAR_TAG: &str = "<script src=\"/__tessel/bar.js\"></script>";
const MOST_SAID: usize = 256 * 1024;
const HANDED: usize = 256 * 1024;

type Body = BoxBody<Bytes, hyper::Error>;
pub type Ask = Arc<dyn Fn(SessionId, serde_json::Value) -> tokio::sync::oneshot::Receiver<serde_json::Value> + Send + Sync>;

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Door {
    port: u16,
    gate: u16,
    key: String,
    #[serde(default)]
    pen: String,
    #[serde(default)]
    session: Option<SessionId>,
    #[serde(default)]
    here: bool,
    #[serde(default)]
    files: Option<PathBuf>,
}

impl Door {
    fn cookie(&self) -> String {
        if self.here { format!("{COOKIE}_{}", self.gate) } else { COOKIE.to_owned() }
    }
}

pub struct Doors {
    home: PathBuf,
    ask: Ask,
    open: Vec<(Door, tokio::task::AbortHandle)>,
}

type Offered = BTreeMap<String, PathBuf>;

pub fn safe(name: &str) -> String {
    let flat: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+') { c } else { '-' }).collect();
    let flat = flat.trim_start_matches(['.', '-']);
    if flat.is_empty() { "file".into() } else { flat.chars().rev().take(120).collect::<Vec<_>>().into_iter().rev().collect() }
}

fn offered(at: &Path) -> Offered {
    std::fs::read(at).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn write_private(at: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    std::fs::OpenOptions::new().create(true).write(true).truncate(true).mode(0o600).open(at)?.write_all(bytes)
}

fn kept(home: &Path) -> PathBuf {
    home.join("doors.json")
}

pub fn routes(home: &Path) -> BTreeMap<u16, String> {
    std::fs::read(home.join(tessel_remote::vercel::ROUTES)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

pub fn save_routes(home: &Path, routes: &BTreeMap<u16, String>) -> std::io::Result<()> {
    std::fs::write(home.join(tessel_remote::vercel::ROUTES), serde_json::to_vec(routes)?)
}

impl Doors {
    pub fn resume(home: &Path, ask: Ask) -> Doors {
        let mut doors = Doors { home: home.to_owned(), ask, open: Vec::new() };
        let was: Vec<Door> = std::fs::read(kept(home)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        for d in was {
            doors.start(d);
        }
        doors
    }

    fn start(&mut self, door: Door) {
        let job = tokio::spawn(serve(door.clone(), self.ask.clone())).abort_handle();
        self.open.push((door, job));
    }

    fn save(&self) -> Result<(), String> {
        let all: Vec<&Door> = self.open.iter().map(|(d, _)| d).collect();
        let bytes = serde_json::to_vec(&all).map_err(|e| e.to_string())?;
        write_private(&kept(&self.home), &bytes).map_err(|e| format!("couldn't keep the link: {e}"))
    }

    fn gate(&mut self, routes: &BTreeMap<u16, String>) -> Result<u16, String> {
        if routes.is_empty() {
            return Ok(std::net::TcpListener::bind(("127.0.0.1", 0)).and_then(|l| l.local_addr()).map_err(|e| format!("couldn't open a port for the link: {e}"))?.port());
        }
        let free = |doors: &Doors| routes.keys().find(|g| !doors.open.iter().any(|(d, _)| d.gate == **g)).copied();
        if let Some(g) = free(self) {
            return Ok(g);
        }
        let oldest = self.open.iter().find(|(d, _)| routes.contains_key(&d.gate) && d.files.is_none()).map(|(d, _)| d.gate).ok_or("this computer has no public address")?;
        self.shut(|d| d.gate == oldest);
        free(self).ok_or_else(|| "this computer has no public address".into())
    }

    pub fn file(&mut self, routes: &BTreeMap<u16, String>, path: &Path, name: &str) -> Result<String, String> {
        let here = routes.is_empty();
        let list = self.home.join("downloads.json");
        let mut all = offered(&list);
        all.retain(|_, p| p.is_file());
        let key = match all.iter().find(|(_, p)| *p == path).map(|(k, _)| k.clone()) {
            Some(k) => k,
            None => tessel_remote::ws::new_token().map_err(|e| e.to_string())?,
        };
        all.insert(key.clone(), path.to_owned());
        write_private(&list, &serde_json::to_vec(&all).map_err(|e| e.to_string())?).map_err(|e| format!("couldn't keep the link: {e}"))?;
        let up = self.open.iter().find(|(d, job)| d.files.is_some() && d.here == here && (here || routes.contains_key(&d.gate)) && !job.is_finished()).map(|(d, _)| d.gate);
        let gate = match up {
            Some(g) => g,
            None => {
                self.shut(|d| d.files.is_some());
                let gate = self.gate(routes)?;
                self.start(Door { port: 0, gate, key: String::new(), pen: String::new(), session: None, here, files: Some(list) });
                self.save()?;
                gate
            }
        };
        let at = if here { format!("http://localhost:{gate}") } else { routes.get(&gate).cloned().ok_or("this computer has no public address")? };
        Ok(format!("{}/{key}/{}", at.trim_end_matches('/'), safe(name)))
    }

    pub fn open(&mut self, port: u16, routes: &BTreeMap<u16, String>, session: SessionId, edits: bool) -> Result<String, String> {
        if routes.contains_key(&port) || port == tessel_remote::ws::PORT {
            return Err(format!("port {port} is tessel's own"));
        }
        let here = routes.is_empty();
        let at = |d: &Door| if here { d.here.then(|| format!("http://localhost:{}", d.gate)) } else { routes.get(&d.gate).cloned() };
        let link = |d: &Door, at: &str| format!("{}/?{ASKED}={}", at.trim_end_matches('/'), if edits { &d.pen } else { &d.key });
        if let Some((d, at)) = self.open.iter().filter(|(d, job)| d.port == port && d.session == Some(session) && !job.is_finished()).find_map(|(d, _)| at(d).map(|at| (d, at))) {
            return Ok(link(d, &at));
        }
        self.shut(|d| d.port == port && d.files.is_none());
        let gate = self.gate(routes)?;
        let key = || tessel_remote::ws::new_token().map_err(|e| e.to_string());
        let door = Door { port, gate, key: key()?, pen: key()?, session: Some(session), here, files: None };
        let at = at(&door).ok_or("this computer has no public address")?;
        let url = link(&door, &at);
        self.start(door);
        self.save()?;
        Ok(url)
    }

    fn shut(&mut self, which: impl Fn(&Door) -> bool) -> usize {
        let before = self.open.len();
        self.open.retain(|(d, job)| {
            let goes = which(d);
            if goes {
                job.abort();
            }
            !goes
        });
        before - self.open.len()
    }

    pub fn close(&mut self, port: Option<u16>) -> Result<usize, String> {
        let n = self.shut(|d| d.files.is_none() && port.is_none_or(|p| d.port == p));
        self.save()?;
        Ok(n)
    }
}

async fn reach(port: u16) -> Option<TcpStream> {
    for ip in [std::net::IpAddr::from([127, 0, 0, 1]), std::net::IpAddr::from(std::net::Ipv6Addr::LOCALHOST)] {
        if let Ok(Ok(s)) = tokio::time::timeout(CONNECT, TcpStream::connect((ip, port))).await {
            let _ = s.set_nodelay(true);
            return Some(s);
        }
    }
    None
}

pub async fn answers(port: u16) -> bool {
    reach(port).await.is_some()
}

pub async fn says_http(port: u16) -> bool {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let ask = async {
        let mut s = reach(port).await?;
        s.write_all(b"GET / HTTP/1.0\r\nHost: localhost\r\n\r\n").await.ok()?;
        let mut head = [0u8; 5];
        s.read_exact(&mut head).await.ok()?;
        Some(&head == b"HTTP/")
    };
    tokio::time::timeout(SAYS_HTTP, ask).await.ok().flatten().unwrap_or(false)
}

struct Tailed {
    page: Body,
    tail: Option<Bytes>,
}

impl hyper::body::Body for Tailed {
    type Data = Bytes;
    type Error = hyper::Error;

    fn poll_frame(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<Option<Result<hyper::body::Frame<Bytes>, hyper::Error>>> {
        match std::pin::Pin::new(&mut self.page).poll_frame(cx) {
            std::task::Poll::Ready(None) => std::task::Poll::Ready(self.tail.take().map(|t| Ok(hyper::body::Frame::data(t)))),
            other => other,
        }
    }
}

fn wants_page(req: &Request<Incoming>) -> bool {
    let head = |name: &str| req.headers().get(name).and_then(|v| v.to_str().ok());
    let whole = head("sec-fetch-dest").map_or_else(|| head("accept").is_some_and(|a| a.contains("text/html")), |d| d == "document");
    *req.method() == Method::GET && whole
}

fn with_bar(mut r: Response<Body>) -> Response<Body> {
    let html = r.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(|t| t.starts_with("text/html"));
    let empty = matches!(r.status().as_u16(), 100..=199 | 204 | 304);
    if !html || empty || r.headers().contains_key(header::CONTENT_ENCODING) {
        return r;
    }
    for name in [header::CONTENT_LENGTH, header::ETAG, header::LAST_MODIFIED] {
        r.headers_mut().remove(name);
    }
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r.map(|page| Tailed { page, tail: Some(Bytes::from_static(BAR_TAG.as_bytes())) }.boxed())
}

fn plain(code: u16, kind: &'static str, body: impl Into<Bytes>) -> Response<Body> {
    let mut r = Response::new(Full::new(body.into()).map_err(|never| match never {}).boxed());
    *r.status_mut() = hyper::StatusCode::from_u16(code).unwrap_or_default();
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

async fn from_page(door: &Door, ask: &Ask, what: &str, req: Request<Incoming>) -> Response<Body> {
    if what == "bar.js" && *req.method() == Method::GET {
        return plain(200, "text/javascript; charset=utf-8", BAR);
    }
    let ours = req.headers().get("x-tessel-page").is_some() && *req.method() == Method::POST && what == "page";
    let Some(session) = door.session.filter(|_| ours) else { return plain(404, "text/plain", "nothing here") };
    let Ok(said) = http_body_util::Limited::new(req.into_body(), MOST_SAID).collect().await else { return plain(413, "text/plain", "that's too much at once") };
    let Ok(said) = serde_json::from_slice(&said.to_bytes()) else { return plain(400, "text/plain", "that isn't json") };
    match ask(session, said).await {
        Ok(v) => plain(200, "application/json", v.to_string()),
        Err(_) => plain(503, "text/plain", "tessel is restarting"),
    }
}

async fn serve(door: Door, ask: Ask) {
    let mut tries = 0;
    let listener = loop {
        match TcpListener::bind((if door.here { "127.0.0.1" } else { "0.0.0.0" }, door.gate)).await {
            Ok(l) => break l,
            Err(e) if tries >= BIND_TRIES => {
                eprintln!("tesseld: the link to port {} is down: {e}", door.port);
                return;
            }
            Err(_) => {
                tries += 1;
                tokio::time::sleep(BIND_WAIT).await;
            }
        }
    };
    let door = Arc::new(door);
    let mut guests = tokio::task::JoinSet::new();
    loop {
        while guests.try_join_next().is_some() {}
        let Ok((tcp, _)) = listener.accept().await else {
            tokio::time::sleep(BIND_WAIT).await;
            continue;
        };
        let _ = tcp.set_nodelay(true);
        let (door, ask) = (door.clone(), ask.clone());
        guests.spawn(async move {
            let svc = hyper::service::service_fn(move |req| {
                let (door, ask) = (door.clone(), ask.clone());
                async move { Ok::<_, hyper::Error>(answer(&door, &ask, req).await) }
            });
            let _ = hyper::server::conn::http1::Builder::new().serve_connection(TokioIo::new(tcp), svc).with_upgrades().await;
        });
    }
}

fn page(code: u16, said: &str, again: bool) -> Response<Body> {
    let again = if again { "<meta http-equiv=\"refresh\" content=\"2\">" } else { "" };
    let html = format!(
        "<!doctype html><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\">{again}<title>tessel</title><style>body{{margin:0;min-height:100vh;display:grid;place-items:center;font:15px/1.5 -apple-system,system-ui,sans-serif;color:#1f2125;background:#faf7f2}}@media(prefers-color-scheme:dark){{body{{color:#eceae6;background:#191a1c}}}}p{{max-width:34ch;padding:0 24px;text-align:center}}</style><p>{said}</p>"
    );
    let mut r = Response::new(Full::new(Bytes::from(html)).map_err(|never| match never {}).boxed());
    *r.status_mut() = hyper::StatusCode::from_u16(code).unwrap_or_default();
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

fn key_in(path: &str) -> Option<(String, String)> {
    let (at, query) = path.split_once('?')?;
    let mine = |pair: &&str| pair.split_once('=').is_some_and(|(k, _)| k == ASKED);
    let key = query.split('&').find(mine)?.split_once('=')?.1.to_owned();
    let rest: Vec<&str> = query.split('&').filter(|p| !mine(p)).collect();
    let at = format!("/{}", at.trim_start_matches(['/', '\\']));
    Some((key, if rest.is_empty() { at } else { format!("{at}?{}", rest.join("&")) }))
}

fn take_cookie(headers: &mut HeaderMap, name: &str) -> Option<String> {
    let all: Vec<String> = headers.get_all(header::COOKIE).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(';')).map(|c| c.trim().to_owned()).filter(|c| !c.is_empty()).collect();
    let mine = |c: &String| c.split_once('=').filter(|(k, _)| *k == name).map(|(_, v)| v.to_owned());
    let key = all.iter().find_map(mine);
    let rest: Vec<String> = all.iter().filter(|c| mine(c).is_none()).cloned().collect();
    headers.remove(header::COOKIE);
    if let Some(v) = Some(rest.join("; ")).filter(|r| !r.is_empty()).and_then(|r| HeaderValue::from_str(&r).ok()) {
        headers.insert(header::COOKIE, v);
    }
    key
}

fn as_local(headers: &mut HeaderMap, port: u16) {
    let public = headers.get(header::HOST).and_then(|h| h.to_str().ok()).map(str::to_owned).unwrap_or_default();
    let local = format!("localhost:{port}");
    for name in [header::ORIGIN, header::REFERER] {
        let changed = headers.get(&name).and_then(|v| v.to_str().ok()).and_then(|v| {
            let rest = v.strip_prefix("https://").or(v.strip_prefix("http://"))?.strip_prefix(public.as_str()).filter(|r| !public.is_empty() && (r.is_empty() || r.starts_with('/')))?;
            HeaderValue::from_str(&format!("http://{local}{rest}")).ok()
        });
        if let Some(v) = changed {
            headers.insert(name, v);
        }
    }
    let proxied: Vec<HeaderName> = headers.keys().filter(|k| ["x-forwarded-", "x-vercel-", "x-real-ip", "forwarded"].iter().any(|p| k.as_str().starts_with(p))).cloned().collect();
    for name in proxied {
        headers.remove(name);
    }
    if let Ok(v) = HeaderValue::from_str(&local) {
        headers.insert(header::HOST, v);
    }
}

fn from_local(headers: &mut HeaderMap, port: u16) {
    let to = headers.get(header::LOCATION).and_then(|v| v.to_str().ok()).and_then(|v| {
        let rest = [format!("http://localhost:{port}"), format!("http://127.0.0.1:{port}")].iter().find_map(|l| v.strip_prefix(l.as_str()).map(str::to_owned))?;
        (rest.is_empty() || rest.starts_with('/')).then(|| if rest.is_empty() { "/".to_owned() } else { rest })
    });
    if let Some(v) = to.and_then(|t| HeaderValue::from_str(&t).ok()) {
        headers.insert(header::LOCATION, v);
    }
    headers.insert("x-robots-tag", HeaderValue::from_static("noindex"));
}

async fn handed(list: &Path, req: &Request<Incoming>) -> Response<Body> {
    let gone = || page(404, "This download is gone. Ask for a new link.", false);
    let path = req.uri().path();
    let key = path.trim_start_matches('/').split('/').next().unwrap_or_default();
    let Some(at) = offered(list).into_iter().find(|(k, _)| tessel_remote::ws::same(key, k)).map(|(_, p)| p) else { return gone() };
    if !matches!(*req.method(), Method::GET | Method::HEAD) {
        return page(405, "This is a download.", false);
    }
    let Ok(file) = tokio::fs::File::open(&at).await else { return gone() };
    let Some(size) = file.metadata().await.ok().filter(std::fs::Metadata::is_file).map(|m| m.len()) else { return gone() };
    let name = safe(path.rsplit('/').next().unwrap_or_default());
    let mut r = if *req.method() == Method::HEAD {
        plain(200, "application/octet-stream", "")
    } else {
        let parts = futures_util::stream::unfold(file, |mut f| async move {
            use tokio::io::AsyncReadExt as _;
            let mut b = vec![0; HANDED];
            let n = f.read(&mut b).await.ok().filter(|n| *n > 0)?;
            b.truncate(n);
            Some((Ok(hyper::body::Frame::data(Bytes::from(b))), f))
        });
        let mut r = plain(200, "application/octet-stream", "");
        *r.body_mut() = http_body_util::StreamBody::new(parts).boxed();
        r
    };
    for (k, v) in [(header::CONTENT_LENGTH, size.to_string()), (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\"")), (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_owned()), (header::REFERRER_POLICY, "no-referrer".to_owned())] {
        if let Ok(v) = HeaderValue::from_str(&v) {
            r.headers_mut().insert(k, v);
        }
    }
    r
}

async fn answer(door: &Door, ask: &Ask, mut req: Request<Incoming>) -> Response<Body> {
    if let Some(list) = &door.files {
        return handed(list, &req).await;
    }
    let edits = |key: &str| !door.pen.is_empty() && tessel_remote::ws::same(key, &door.pen);
    let opens = |key: &str| edits(key) || tessel_remote::ws::same(key, &door.key);
    let path = req.uri().path_and_query().map(|p| p.as_str().to_owned()).unwrap_or_else(|| "/".into());
    if let Some((key, clean)) = key_in(&path).filter(|(key, _)| opens(key)) {
        let mut r = page(302, "", false);
        let set = format!("{}={key}; Path=/; HttpOnly;{} SameSite=Lax; Max-Age={}", door.cookie(), if door.here { "" } else { " Secure;" }, KEPT.as_secs());
        for (name, value) in [(header::LOCATION, clean), (header::SET_COOKIE, set), (header::REFERRER_POLICY, "no-referrer".to_owned())] {
            if let Ok(v) = HeaderValue::from_str(&value) {
                r.headers_mut().insert(name, v);
            }
        }
        return r;
    }
    let key = take_cookie(req.headers_mut(), &door.cookie()).filter(|k| opens(k));
    let Some(key) = key else {
        return page(401, "This link needs its key. Open the whole link you were sent, or ask for a new one.", false);
    };
    let edits = edits(&key);
    if edits && let Some(what) = path.strip_prefix(OURS) {
        let what = what.split('?').next().unwrap_or_default().to_owned();
        return from_page(door, ask, &what, req).await;
    }
    let bar = edits && wants_page(&req);
    if bar {
        for name in [header::ACCEPT_ENCODING, header::IF_NONE_MATCH, header::IF_MODIFIED_SINCE] {
            req.headers_mut().remove(name);
        }
    }
    let reads = matches!(*req.method(), Method::GET | Method::HEAD);
    let visit = wants_page(&req);
    let Some(tcp) = reach(door.port).await else {
        if visit && let Some(session) = door.session {
            drop(ask(session, serde_json::json!({"do": "wake"})));
        }
        return page(502, &format!("Waiting for the app on port {}. This page opens it as soon as it answers.", door.port), reads);
    };
    as_local(req.headers_mut(), door.port);
    *req.uri_mut() = path.parse().unwrap_or_default();
    let theirs = req.headers().contains_key(header::UPGRADE).then(|| hyper::upgrade::on(&mut req));
    let (mut to, conn) = match hyper::client::conn::http1::handshake(TokioIo::new(tcp)).await {
        Ok(x) => x,
        Err(e) => return page(502, &format!("The app on port {} didn't answer: {e}", door.port), reads),
    };
    tokio::spawn(conn.with_upgrades());
    let mut resp = match to.send_request(req).await {
        Ok(r) => r,
        Err(e) => return page(502, &format!("The app on port {} didn't answer: {e}", door.port), reads),
    };
    if resp.status() == hyper::StatusCode::SWITCHING_PROTOCOLS
        && let Some(theirs) = theirs
    {
        let ours = hyper::upgrade::on(&mut resp);
        tokio::spawn(async move {
            if let (Ok(a), Ok(b)) = tokio::join!(theirs, ours) {
                let _ = tokio::io::copy_bidirectional(&mut TokioIo::new(a), &mut TokioIo::new(b)).await;
            }
        });
    }
    from_local(resp.headers_mut(), door.port);
    let resp = resp.map(|b| b.boxed());
    if bar { with_bar(resp) } else { resp }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    async fn ask(port: u16, text: &str) -> String {
        for _ in 0..100 {
            if let Ok(mut s) = TcpStream::connect(("127.0.0.1", port)).await {
                s.write_all(text.replace('\n', "\r\n").as_bytes()).await.unwrap();
                let mut out = Vec::new();
                let _ = tokio::time::timeout(Duration::from_secs(5), s.read_to_end(&mut out)).await;
                return String::from_utf8_lossy(&out).into_owned();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("nothing on {port}");
    }

    fn chat() -> SessionId {
        SessionId(uuid::Uuid::from_u128(1))
    }

    fn nobody() -> Ask {
        Arc::new(|_, _| tokio::sync::oneshot::channel().1)
    }

    fn free() -> u16 {
        std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
    }

    async fn app(on: &str) -> u16 {
        let l = TcpListener::bind((on, 0)).await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = l.accept().await {
                tokio::spawn(async move {
                    let (mut head, mut b) = (Vec::new(), [0u8; 1]);
                    while !head.ends_with(b"\r\n\r\n") && s.read_exact(&mut b).await.is_ok() {
                        head.push(b[0]);
                    }
                    let head = String::from_utf8_lossy(&head).to_lowercase();
                    if head.contains("upgrade: websocket") {
                        s.write_all(b"HTTP/1.1 101 Switching Protocols\r\nconnection: upgrade\r\nupgrade: websocket\r\n\r\n").await.unwrap();
                        let mut said = [0u8; 4];
                        s.read_exact(&mut said).await.unwrap();
                        s.write_all(&said).await.unwrap();
                        return;
                    }
                    let to = if head.starts_with("get /old") { format!("location: http://localhost:{port}/new\r\n") } else { String::new() };
                    s.write_all(format!("HTTP/1.1 200 OK\r\n{to}content-length: {}\r\nconnection: close\r\n\r\n{head}", head.len()).as_bytes()).await.unwrap();
                });
            }
        });
        port
    }

    #[tokio::test]
    async fn a_link_lets_in_who_has_it_and_the_app_thinks_its_on_localhost() {
        let home = tempfile::tempdir().unwrap();
        for on in ["127.0.0.1", "::1"] {
            let (port, gate) = (app(on).await, free());
            let routes = BTreeMap::from([(gate, "https://sb-x.vercel.run".to_owned())]);
            let mut doors = Doors::resume(home.path(), nobody());
            let url = doors.open(port, &routes, chat(), false).unwrap();
            assert_eq!(doors.open(port, &routes, chat(), false).unwrap(), url, "asked again, it's the same link");
            let key = url.strip_prefix("https://sb-x.vercel.run/?tessel=").unwrap().to_owned();

            let no = ask(gate, "GET / HTTP/1.1\nhost: sb-x.vercel.run\nconnection: close\n\n").await;
            assert!(no.starts_with("HTTP/1.1 401"), "{no}");
            let wrong = ask(gate, "GET /?tessel=nope HTTP/1.1\nhost: sb-x.vercel.run\nconnection: close\n\n").await;
            assert!(wrong.starts_with("HTTP/1.1 401") && !wrong.contains("set-cookie"), "{wrong}");
            let first = ask(gate, &format!("GET //evil.example/a?x=1&tessel={key}&y=2 HTTP/1.1\nhost: sb-x.vercel.run\nconnection: close\n\n")).await;
            assert!(first.starts_with("HTTP/1.1 302") && first.contains("location: /evil.example/a?x=1&y=2\r\n") && first.contains("HttpOnly; Secure"), "{first}");

            let yes = ask(gate, &format!("GET /a?b=c HTTP/1.1\nhost: sb-x.vercel.run\norigin: https://sb-x.vercel.run\nx-forwarded-host: sb-x.vercel.run\ncookie: a=1; tessel_app={key}; b=2\nconnection: close\n\n")).await;
            assert!(yes.starts_with("HTTP/1.1 200") && yes.contains("get /a?b=c http/1.1"), "{yes}");
            assert!(yes.contains(&format!("host: localhost:{port}")) && yes.contains(&format!("origin: http://localhost:{port}")) && yes.contains("cookie: a=1; b=2"), "{yes}");
            assert!(!yes.contains("vercel") && !yes.contains(&key.to_lowercase()), "the app never sees the key or the public address: {yes}");
            let moved = ask(gate, &format!("GET /old HTTP/1.1\nhost: sb-x.vercel.run\ncookie: tessel_app={key}\nconnection: close\n\n")).await;
            assert!(moved.contains("location: /new\r\n"), "{moved}");

            let mut ws = TcpStream::connect(("127.0.0.1", gate)).await.unwrap();
            ws.write_all(format!("GET /hmr HTTP/1.1\r\nhost: sb-x.vercel.run\r\ncookie: tessel_app={key}\r\nconnection: upgrade\r\nupgrade: websocket\r\n\r\n").as_bytes()).await.unwrap();
            let (mut head, mut b) = (Vec::new(), [0u8; 1]);
            while !head.ends_with(b"\r\n\r\n") {
                ws.read_exact(&mut b).await.unwrap();
                head.push(b[0]);
            }
            assert!(head.starts_with(b"HTTP/1.1 101"));
            ws.write_all(b"ping").await.unwrap();
            let mut back = [0u8; 4];
            ws.read_exact(&mut back).await.unwrap();
            assert_eq!(&back, b"ping", "live reload works");
            assert_eq!(doors.close(None).unwrap(), 1);
        }
    }

    #[tokio::test]
    async fn a_link_outlives_a_restart_waits_for_its_app_and_stops_when_closed() {
        let home = tempfile::tempdir().unwrap();
        let (port, gate) = (free(), free());
        let routes = BTreeMap::from([(gate, "https://sb-x.vercel.run".to_owned())]);
        let mut doors = Doors::resume(home.path(), nobody());
        assert!(doors.open(gate, &routes, chat(), false).is_err(), "not a door onto itself");
        let url = doors.open(port, &routes, chat(), false).unwrap();
        let key = url.split_once("tessel=").unwrap().1.to_owned();
        let hello = format!("GET / HTTP/1.1\nhost: h\ncookie: tessel_app={key}\nconnection: close\n\n");
        let waits = ask(gate, &hello).await;
        assert!(waits.starts_with("HTTP/1.1 502") && waits.contains("refresh"), "{waits}");
        doors.shut(|_| true);
        drop(doors);
        tokio::time::sleep(Duration::from_millis(50)).await;

        let mut doors = Doors::resume(home.path(), nobody());
        assert!(ask(gate, &hello).await.starts_with("HTTP/1.1 502"), "the same key still opens it");
        assert_eq!(doors.open(port, &routes, chat(), false).unwrap(), url);
        let other = doors.open(free(), &routes, chat(), false).unwrap();
        assert_ne!(other, url, "out of addresses, the newest link takes the oldest one's");
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(ask(gate, &hello).await.starts_with("HTTP/1.1 401"), "and the old key is no good");
        assert_eq!(doors.close(None).unwrap(), 1);
        assert_eq!(Doors::resume(home.path(), nobody()).open.len(), 0);
    }

    #[tokio::test]
    async fn the_link_that_edits_brings_a_bar_and_what_it_says_reaches_the_chat() {
        let home = tempfile::tempdir().unwrap();
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = l.accept().await {
                let (mut head, mut b) = (Vec::new(), [0u8; 1]);
                while !head.ends_with(b"\r\n\r\n") && s.read_exact(&mut b).await.is_ok() {
                    head.push(b[0]);
                }
                let head = String::from_utf8_lossy(&head).to_lowercase();
                let kind = if head.starts_with("get /data") { "application/json" } else { "text/html; charset=utf-8" };
                let body = if head.contains("accept-encoding") { "packed" } else { "<h1>shop</h1>" };
                s.write_all(format!("HTTP/1.1 200 OK\r\ncontent-type: {kind}\r\netag: x\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
            }
        });
        let ask: Ask = Arc::new(|s, v| {
            let (tx, rx) = tokio::sync::oneshot::channel();
            let _ = tx.send(serde_json::json!({"from": s.to_string(), "heard": v["text"]}));
            rx
        });
        let mut doors = Doors::resume(home.path(), ask);
        let none = BTreeMap::new();
        let (sees, edits) = (doors.open(port, &none, chat(), false).unwrap(), doors.open(port, &none, chat(), true).unwrap());
        assert_ne!(sees, edits);
        let gate: u16 = edits.strip_prefix("http://localhost:").unwrap().split('/').next().unwrap().parse().unwrap();
        let key = |url: &str| url.split_once("tessel=").unwrap().1.to_owned();
        let (sees, edits) = (key(&sees), key(&edits));
        let first = ask_for(gate, "/", &format!("GET /?tessel={edits} HTTP/1.1"), "", "").await;
        assert!(first.contains(&format!("tessel_app_{gate}={edits}; Path=/; HttpOnly; SameSite")), "on this computer the cookie works without https: {first}");
        let page = |key: String, path: &'static str| async move { ask_for(gate, path, &format!("GET {path} HTTP/1.1"), &key, "accept: text/html\naccept-encoding: gzip\n").await };
        let theirs = page(edits.clone(), "/").await;
        assert!(theirs.contains("<h1>shop</h1>") && theirs.contains(BAR_TAG) && !theirs.contains("etag") && !theirs.contains("content-length"), "{theirs}");
        assert!(!page(edits.clone(), "/data").await.contains(BAR_TAG), "only on pages");
        let shared = page(sees.clone(), "/").await;
        assert!(shared.contains("packed") && !shared.contains(BAR_TAG), "who only sees gets the page as it is: {shared}");
        assert!(ask_for(gate, "", "GET /__tessel/bar.js HTTP/1.1", &edits, "").await.contains("text/javascript"));
        let say = |key: String, more: &'static str| async move { ask_for(gate, "", "POST /__tessel/page HTTP/1.1", &key, more).await };
        let heard = say(edits.clone(), "x-tessel-page: 1\ncontent-length: 14\n").await;
        assert!(heard.starts_with("HTTP/1.1 200") && heard.contains(r#""heard":"red""#) && heard.contains(&chat().to_string()), "{heard}");
        assert!(say(edits, "content-length: 14\n").await.starts_with("HTTP/1.1 404"), "another site's form can't say anything");
        assert!(!say(sees, "x-tessel-page: 1\ncontent-length: 14\n").await.contains("heard"), "seeing isn't changing");
    }

    #[tokio::test]
    async fn a_file_downloads_whole_from_its_own_link_and_from_no_other() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("7-app 1.0.zip");
        std::fs::write(&file, "z".repeat(700_000)).unwrap();
        std::fs::write(home.path().join("secret"), "no").unwrap();
        let mut doors = Doors::resume(home.path(), nobody());
        let url = doors.file(&BTreeMap::new(), &file, "app 1.0.zip").unwrap();
        assert_eq!(doors.file(&BTreeMap::new(), &file, "app 1.0.zip").unwrap(), url, "the same file keeps its link");
        let (gate, path) = url.strip_prefix("http://localhost:").unwrap().split_once('/').unwrap();
        let gate: u16 = gate.parse().unwrap();
        assert!(path.ends_with("/app-1.0.zip"), "{url}");
        let get = |how: &'static str, path: String| async move { ask(gate, &format!("{how} /{path} HTTP/1.1\nhost: localhost\nconnection: close\n\n")).await };
        let got = get("GET", path.to_owned()).await;
        assert!(got.starts_with("HTTP/1.1 200") && got.contains("content-length: 700000") && got.contains("attachment; filename=\"app-1.0.zip\"") && got.ends_with("zzz"), "{}", &got[..400.min(got.len())]);
        assert_eq!(got.split_once("\r\n\r\n").unwrap().1.matches('z').count(), 700_000);
        let head = get("HEAD", path.to_owned()).await;
        assert!(head.contains("content-length: 700000") && !head.contains("zzz"));
        for bad in ["", "secret", "../secret", "x/app-1.0.zip"] {
            assert!(get("GET", bad.to_owned()).await.starts_with("HTTP/1.1 404"), "{bad}");
        }
        assert_eq!(doors.close(None).unwrap(), 0, "closing an app's link leaves downloads");
        std::fs::remove_file(&file).unwrap();
        assert!(get("GET", path.to_owned()).await.starts_with("HTTP/1.1 404"));
    }

    async fn ask_for(gate: u16, _: &str, line: &str, key: &str, more: &str) -> String {
        let body = if line.starts_with("POST") { r#"{"text":"red"}"# } else { "" };
        ask(gate, &format!("{line}\nhost: localhost:{gate}\ncookie: tessel_app_{gate}={key}\n{more}connection: close\n\n{body}")).await
    }
}
