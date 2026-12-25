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
use tokio::net::{TcpListener, TcpStream};

const COOKIE: &str = "tessel_app";
const ASKED: &str = "tessel";
const KEPT: Duration = Duration::from_secs(30 * 24 * 3600);
const BIND_TRIES: u32 = 100;
const BIND_WAIT: Duration = Duration::from_millis(100);
const CONNECT: Duration = Duration::from_secs(5);
const SAYS_HTTP: Duration = Duration::from_secs(3);

type Body = BoxBody<Bytes, hyper::Error>;

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Door {
    port: u16,
    gate: u16,
    key: String,
}

pub struct Doors {
    home: PathBuf,
    open: Vec<(Door, tokio::task::AbortHandle)>,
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
    pub fn resume(home: &Path) -> Doors {
        let mut doors = Doors { home: home.to_owned(), open: Vec::new() };
        let was: Vec<Door> = std::fs::read(kept(home)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        for d in was {
            doors.start(d);
        }
        doors
    }

    fn start(&mut self, door: Door) {
        let job = tokio::spawn(serve(door.clone())).abort_handle();
        self.open.push((door, job));
    }

    fn save(&self) -> Result<(), String> {
        use std::io::Write as _;
        use std::os::unix::fs::OpenOptionsExt as _;
        let all: Vec<&Door> = self.open.iter().map(|(d, _)| d).collect();
        let write = || -> std::io::Result<()> {
            let mut f = std::fs::OpenOptions::new().create(true).write(true).truncate(true).mode(0o600).open(kept(&self.home))?;
            f.write_all(&serde_json::to_vec(&all)?)
        };
        write().map_err(|e| format!("couldn't keep the link: {e}"))
    }

    pub fn open(&mut self, port: u16, routes: &BTreeMap<u16, String>) -> Result<String, String> {
        if routes.contains_key(&port) || port == tessel_remote::ws::PORT {
            return Err(format!("port {port} is tessel's own"));
        }
        let link = |d: &Door, at: &str| format!("{}/?{ASKED}={}", at.trim_end_matches('/'), d.key);
        if let Some((d, at)) = self.open.iter().find_map(|(d, _)| (d.port == port).then(|| routes.get(&d.gate).map(|at| (d, at))).flatten()) {
            return Ok(link(d, at));
        }
        self.shut(|d| d.port == port);
        let free = |doors: &Doors| routes.iter().find(|(g, _)| !doors.open.iter().any(|(d, _)| d.gate == **g)).map(|(g, at)| (*g, at.clone()));
        let (gate, at) = match free(self) {
            Some(x) => x,
            None => {
                let oldest = self.open.first().map(|(d, _)| d.port).ok_or("this computer has no public address")?;
                self.shut(|d| d.port == oldest);
                free(self).ok_or("this computer has no public address")?
            }
        };
        let door = Door { port, gate, key: tessel_remote::ws::new_token().map_err(|e| e.to_string())? };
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
        let n = self.shut(|d| port.is_none_or(|p| d.port == p));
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

async fn serve(door: Door) {
    let mut tries = 0;
    let listener = loop {
        match TcpListener::bind(("0.0.0.0", door.gate)).await {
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
        let door = door.clone();
        guests.spawn(async move {
            let svc = hyper::service::service_fn(move |req| {
                let door = door.clone();
                async move { Ok::<_, hyper::Error>(answer(&door, req).await) }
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

fn take_cookie(headers: &mut HeaderMap) -> Option<String> {
    let all: Vec<String> = headers.get_all(header::COOKIE).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(';')).map(|c| c.trim().to_owned()).filter(|c| !c.is_empty()).collect();
    let mine = |c: &String| c.split_once('=').filter(|(k, _)| *k == COOKIE).map(|(_, v)| v.to_owned());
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

async fn answer(door: &Door, mut req: Request<Incoming>) -> Response<Body> {
    let path = req.uri().path_and_query().map(|p| p.as_str().to_owned()).unwrap_or_else(|| "/".into());
    if let Some((key, clean)) = key_in(&path).filter(|(key, _)| tessel_remote::ws::same(key, &door.key)) {
        let mut r = page(302, "", false);
        let set = format!("{COOKIE}={key}; Path=/; HttpOnly; Secure; SameSite=Lax; Max-Age={}", KEPT.as_secs());
        for (name, value) in [(header::LOCATION, clean), (header::SET_COOKIE, set), (header::REFERRER_POLICY, "no-referrer".to_owned())] {
            if let Ok(v) = HeaderValue::from_str(&value) {
                r.headers_mut().insert(name, v);
            }
        }
        return r;
    }
    if !take_cookie(req.headers_mut()).is_some_and(|k| tessel_remote::ws::same(&k, &door.key)) {
        return page(401, "This link needs its key. Open the whole link you were sent, or ask for a new one.", false);
    }
    let reads = matches!(*req.method(), Method::GET | Method::HEAD);
    let Some(tcp) = reach(door.port).await else {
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
    resp.map(|b| b.boxed())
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
            let mut doors = Doors::resume(home.path());
            let url = doors.open(port, &routes).unwrap();
            assert_eq!(doors.open(port, &routes).unwrap(), url, "asked again, it's the same link");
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
        let mut doors = Doors::resume(home.path());
        assert!(doors.open(gate, &routes).is_err(), "not a door onto itself");
        let url = doors.open(port, &routes).unwrap();
        let key = url.split_once("tessel=").unwrap().1.to_owned();
        let hello = format!("GET / HTTP/1.1\nhost: h\ncookie: tessel_app={key}\nconnection: close\n\n");
        let waits = ask(gate, &hello).await;
        assert!(waits.starts_with("HTTP/1.1 502") && waits.contains("refresh"), "{waits}");
        doors.shut(|_| true);
        drop(doors);
        tokio::time::sleep(Duration::from_millis(50)).await;

        let mut doors = Doors::resume(home.path());
        assert!(ask(gate, &hello).await.starts_with("HTTP/1.1 502"), "the same key still opens it");
        assert_eq!(doors.open(port, &routes).unwrap(), url);
        let other = doors.open(free(), &routes).unwrap();
        assert_ne!(other, url, "out of addresses, the newest link takes the oldest one's");
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(ask(gate, &hello).await.starts_with("HTTP/1.1 401"), "and the old key is no good");
        assert_eq!(doors.close(None).unwrap(), 1);
        assert_eq!(Doors::resume(home.path()).open.len(), 0);
    }
}
