use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};

pub(crate) const PATH: &str = "/back";
const WAIT: Duration = Duration::from_secs(600);
const MOST: usize = 16 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Came {
    Code { code: String, state: String },
    No(String),
}

pub(crate) struct Back {
    listener: TcpListener,
    pub address: String,
}

pub(crate) fn listen() -> std::io::Result<Back> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    listener.set_nonblocking(true)?;
    let address = format!("http://127.0.0.1:{}{PATH}", listener.local_addr()?.port());
    Ok(Back { listener, address })
}

impl Back {
    pub fn wait(self, still: impl Fn() -> bool) -> Option<Came> {
        let until = Instant::now() + WAIT;
        while Instant::now() < until && still() {
            match self.listener.accept() {
                Ok((conn, _)) => {
                    if let Some(came) = answer(conn) {
                        return Some(came);
                    }
                }
                Err(_) => std::thread::sleep(Duration::from_millis(60)),
            }
        }
        None
    }
}

fn answer(mut conn: TcpStream) -> Option<Came> {
    conn.set_nonblocking(false).ok()?;
    conn.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    let mut head = Vec::new();
    let mut part = [0u8; 2048];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") && head.len() < MOST {
        match conn.read(&mut part) {
            Ok(n) if n > 0 => head.extend_from_slice(&part[..n]),
            _ => break,
        }
    }
    let came = came(&String::from_utf8_lossy(&head));
    let (status, said) = match &came {
        Some(Came::Code { .. }) => ("200 OK", "You're signed in. You can close this tab."),
        Some(Came::No(_)) => ("200 OK", "Sign-in didn't finish. You can close this tab and try again in tessel."),
        None => ("404 Not Found", "Nothing here."),
    };
    let page = format!("<!doctype html><meta charset=utf-8><title>tessel</title><body style=\"font:16px system-ui;display:grid;place-items:center;height:90vh\"><p>{said}</p>");
    let _ = write!(conn, "HTTP/1.1 {status}\r\ncontent-type: text/html; charset=utf-8\r\ncontent-length: {}\r\ncache-control: no-store\r\nreferrer-policy: no-referrer\r\nconnection: close\r\n\r\n{page}", page.len());
    came
}

fn came(head: &str) -> Option<Came> {
    let target = head.strip_prefix("GET ")?.split_whitespace().next()?;
    let url = url::Url::parse(&format!("http://127.0.0.1{target}")).ok().filter(|u| u.path() == PATH)?;
    let of = |name: &str| url.query_pairs().find(|(k, _)| k == name).map(|(_, v)| v.into_owned()).filter(|v| !v.is_empty());
    if let Some(error) = of("error") {
        return Some(Came::No(of("error_description").unwrap_or(error)));
    }
    Some(Came::Code { code: of("code")?, state: of("state")? })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn visit(address: &str) -> String {
        let at = url::Url::parse(address).unwrap();
        let mut conn = TcpStream::connect(("127.0.0.1", at.port().unwrap())).unwrap();
        let query = at.query().map(|q| format!("?{q}")).unwrap_or_default();
        write!(conn, "GET {}{query} HTTP/1.1\r\nhost: 127.0.0.1\r\n\r\n", at.path()).unwrap();
        let mut said = String::new();
        conn.read_to_string(&mut said).unwrap();
        said
    }

    #[test]
    fn the_browser_comes_back_with_a_code_and_anything_else_is_ignored() {
        let back = listen().unwrap();
        let address = back.address.clone();
        let waiting = std::thread::spawn(move || back.wait(|| true));
        assert!(visit(&address.replace(PATH, "/favicon.ico")).starts_with("HTTP/1.1 404"));
        assert!(visit(&address).starts_with("HTTP/1.1 404"), "a visit without a code isn't an answer");
        let said = visit(&format!("{address}?code=a%2Fb&state=s1"));
        assert!(said.contains("signed in") && !said.contains("a/b"), "{said}");
        assert_eq!(waiting.join().unwrap(), Some(Came::Code { code: "a/b".into(), state: "s1".into() }));
    }

    #[test]
    fn a_no_says_why_and_a_cancelled_wait_ends() {
        assert_eq!(came("GET /back?error=access_denied&error_description=You+said+no HTTP/1.1"), Some(Came::No("You said no".into())));
        assert_eq!(came("POST /back?code=a&state=b HTTP/1.1"), None);
        assert_eq!(listen().unwrap().wait(|| false), None);
    }
}
