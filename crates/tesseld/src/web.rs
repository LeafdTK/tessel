use bytes::Bytes;
use http_body_util::{BodyExt as _, Full, LengthLimitError, Limited};
use hyper::HeaderMap;
use hyper::body::Incoming;
use hyper::client::conn::http1::SendRequest;
use hyper_util::rt::TokioIo;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const MOST_BYTES: usize = 16 * 1024 * 1024;
const MOST_IDLE: usize = 4;
const CONNECT: Duration = Duration::from_secs(20);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub tls: bool,
    pub host: String,
    pub port: u16,
    pub path: String,
}

pub fn is_here(host: &str) -> bool {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    bare.eq_ignore_ascii_case("localhost") || bare.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

pub fn place(url: &str) -> Result<Place, String> {
    let url = url.trim();
    let bad = || "that isn't an address: write https://…".to_owned();
    let uri: hyper::Uri = url.split('#').next().unwrap_or_default().parse().map_err(|_| bad())?;
    let host = uri.host().filter(|h| !h.is_empty()).ok_or_else(bad)?.to_ascii_lowercase();
    if uri.authority().is_some_and(|a| a.as_str().contains('@')) {
        return Err("an address can't have a name or password in it".into());
    }
    let tls = match uri.scheme_str() {
        Some("https") => true,
        Some("http") if is_here(&host) => false,
        Some("http") => return Err(format!("{host} has to be https: only something on this computer can be http")),
        _ => return Err(bad()),
    };
    Ok(Place { tls, port: uri.port_u16().unwrap_or(if tls { 443 } else { 80 }), path: uri.path_and_query().map_or_else(|| "/".to_owned(), ToString::to_string), host })
}

impl Place {
    pub fn origin(&self) -> String {
        let named = self.named();
        format!("{}://{named}", if self.tls { "https" } else { "http" })
    }

    fn named(&self) -> String {
        if self.port == if self.tls { 443 } else { 80 } { self.host.clone() } else { format!("{}:{}", self.host, self.port) }
    }

    pub fn url(&self) -> String {
        format!("{}{}", self.origin(), if self.path == "/" { "" } else { &self.path })
    }

    pub fn at(&self, path: &str) -> Place {
        Place { path: path.to_owned(), ..self.clone() }
    }

    pub fn bare(&self) -> &str {
        self.path.split('?').next().unwrap_or_default().trim_end_matches('/')
    }
}

type Sender = SendRequest<Full<Bytes>>;

pub struct Http {
    tls: Arc<rustls::ClientConfig>,
    idle: Arc<Mutex<Vec<(String, Sender)>>>,
}

pub struct Answer {
    pub status: u16,
    pub headers: HeaderMap,
    body: Incoming,
    back: Option<(String, Sender)>,
    idle: Arc<Mutex<Vec<(String, Sender)>>>,
    read: usize,
}

impl Answer {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }

    pub async fn next(&mut self) -> Result<Option<Bytes>, String> {
        loop {
            match self.body.frame().await {
                None => {
                    self.give_back();
                    return Ok(None);
                }
                Some(Err(_)) => return Err("the connection was cut while it answered".into()),
                Some(Ok(f)) => {
                    let Ok(data) = f.into_data() else { continue };
                    self.read += data.len();
                    if self.read > MOST_BYTES {
                        return Err("it answered with more than tessel reads".into());
                    }
                    return Ok(Some(data));
                }
            }
        }
    }

    fn give_back(&mut self) {
        if let Some((to, sender)) = self.back.take().filter(|(_, s)| !s.is_closed()) {
            let mut idle = self.idle.lock().unwrap();
            if idle.len() >= MOST_IDLE {
                idle.remove(0);
            }
            idle.push((to, sender));
        }
    }

    pub async fn whole(mut self) -> Result<Bytes, String> {
        let body = Limited::new(&mut self.body, MOST_BYTES).collect().await.map_err(|e| if e.is::<LengthLimitError>() { "it answered with more than tessel reads".to_owned() } else { "the connection was cut while it answered".to_owned() })?;
        self.give_back();
        Ok(body.to_bytes())
    }
}

impl Http {
    pub fn new() -> Result<Self, String> {
        Ok(Self { tls: crate::slack::tls()?, idle: Arc::default() })
    }

    async fn connect(&self, to: &Place) -> Result<Sender, String> {
        let lost = || format!("couldn't reach {}", to.host);
        let host = to.host.trim_start_matches('[').trim_end_matches(']');
        let tcp = tokio::net::TcpStream::connect((host, to.port)).await.map_err(|_| lost())?;
        let _ = tcp.set_nodelay(true);
        if !to.tls {
            let (s, conn) = hyper::client::conn::http1::handshake(TokioIo::new(tcp)).await.map_err(|_| lost())?;
            tokio::spawn(conn);
            return Ok(s);
        }
        let name = rustls::pki_types::ServerName::try_from(host.to_owned()).map_err(|_| lost())?;
        let tls = tokio_rustls::TlsConnector::from(self.tls.clone()).connect(name, tcp).await.map_err(|_| format!("{} couldn't prove who it is", to.host))?;
        let (s, conn) = hyper::client::conn::http1::handshake(TokioIo::new(tls)).await.map_err(|_| lost())?;
        tokio::spawn(conn);
        Ok(s)
    }

    fn waiting(&self, origin: &str) -> Option<Sender> {
        let mut idle = self.idle.lock().unwrap();
        idle.retain(|(_, s)| !s.is_closed());
        let at = idle.iter().position(|(o, s)| o == origin && s.is_ready())?;
        Some(idle.remove(at).1)
    }

    pub async fn send(&self, method: &str, to: &Place, headers: &[(String, String)], body: Option<(&str, String)>, patience: Duration) -> Result<Answer, String> {
        let late = || format!("{} took too long to answer", to.host);
        let origin = to.origin();
        let mut req = hyper::Request::builder().method(method).uri(to.path.as_str()).header(hyper::header::HOST, to.named()).header(hyper::header::USER_AGENT, "tessel");
        for (k, v) in headers {
            let v = hyper::header::HeaderValue::from_str(v).map_err(|_| format!("the {k} header can't be sent like that"))?;
            req = req.header(k.as_str(), v);
        }
        let body = match body {
            Some((kind, text)) => {
                req = req.header(hyper::header::CONTENT_TYPE, kind);
                Full::new(Bytes::from(text))
            }
            None => Full::default(),
        };
        let mut req = req.body(body).map_err(|_| format!("{} can't be asked like that", to.host))?;
        let mut reused = self.waiting(&origin);
        loop {
            let again = reused.is_some();
            let mut sender = match reused.take() {
                Some(s) => s,
                None => tokio::time::timeout(CONNECT, self.connect(to)).await.map_err(|_| late())??,
            };
            match tokio::time::timeout(patience, sender.try_send_request(req)).await.map_err(|_| late())? {
                Ok(resp) => {
                    let (parts, body) = resp.into_parts();
                    return Ok(Answer { status: parts.status.as_u16(), headers: parts.headers, body, back: Some((origin, sender)), idle: self.idle.clone(), read: 0 });
                }
                Err(mut e) => match e.take_message().filter(|_| again) {
                    Some(unsent) => req = unsent,
                    None => return Err(format!("{} hung up without answering", to.host)),
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_https_or_this_computer_is_an_address() {
        let p = place("https://MCP.linear.app/mcp?x=1#y").unwrap();
        assert_eq!((p.tls, p.host.as_str(), p.port, p.path.as_str()), (true, "mcp.linear.app", 443, "/mcp?x=1"));
        assert_eq!((p.origin().as_str(), p.bare()), ("https://mcp.linear.app", "/mcp"));
        assert_eq!(place("https://mcp.stripe.com").unwrap().url(), "https://mcp.stripe.com");
        for here in ["http://localhost:8080/mcp", "http://127.0.0.1:9/x", "http://[::1]:9/x"] {
            assert_eq!(place(here).unwrap().url(), here);
        }
        assert!(place("http://example.com/mcp").unwrap_err().contains("has to be https"));
        assert!(place("http://localhost.evil.com/mcp").is_err() && place("http://127.0.0.1.evil.com/").is_err());
        assert!(place("https://me:secret@example.com/").unwrap_err().contains("password"));
        assert!(place("ftp://example.com").is_err() && place("linear").is_err() && place("https://").is_err());
    }
}
