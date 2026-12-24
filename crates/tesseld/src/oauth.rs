use crate::link::Secret;
use crate::team::one_line;
use crate::web::{Http, Place, is_here, place};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use ring::rand::SecureRandom as _;
use serde_json::{Value, json};
use std::time::Duration;

const ANSWERS_IN: Duration = Duration::from_secs(30);
const LASTS_MS: u64 = 10 * 60_000;

#[derive(Clone, Debug, PartialEq)]
pub struct App {
    pub id: String,
    pub secret: Option<String>,
    pub basic: bool,
}

pub struct Asked {
    state: String,
    verifier: String,
    until_ms: u64,
    back: String,
    resource: String,
    token: Place,
    app: App,
}

#[derive(Debug, PartialEq)]
pub enum Lost {
    Over(String),
    Trouble(String),
}

impl Lost {
    pub fn why(self) -> String {
        match self {
            Lost::Over(w) | Lost::Trouble(w) => w,
        }
    }
}

struct Page {
    authorize: Place,
    token: Place,
    register: Option<Place>,
    how: Vec<String>,
    scopes: Vec<String>,
}

pub fn encoded(text: &str) -> String {
    text.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { char::from(b).to_string() } else { format!("%{b:02X}") }).collect()
}

fn form(pairs: &[(&str, &str)]) -> String {
    pairs.iter().map(|(k, v)| format!("{k}={}", encoded(v))).collect::<Vec<_>>().join("&")
}

fn random() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    ring::rand::SystemRandom::new().fill(&mut bytes).map_err(|_| "this computer gave no random numbers".to_owned())?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

pub fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(ring::digest::digest(&ring::digest::SHA256, verifier.as_bytes()))
}

pub fn way_back(back: &str) -> Result<(), String> {
    let p = place(back).map_err(|_| "the way back is an address on this computer, like http://127.0.0.1:4000/back".to_owned())?;
    if p.tls || !is_here(&p.host) || back.contains(['?', '#']) {
        return Err("the way back is an address on this computer, like http://127.0.0.1:4000/back".into());
    }
    Ok(())
}

fn words(v: &Value, key: &str) -> Vec<String> {
    v.get(key).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
}

fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str).filter(|t| !t.is_empty())
}

fn near(url: &str, server: &Place) -> Result<Place, String> {
    let p = place(url)?;
    if is_here(&p.host) && !is_here(&server.host) {
        return Err(format!("{} pointed its sign-in at this computer, which it can't", server.host));
    }
    Ok(p)
}

fn covers(resource: &str, server: &Place) -> bool {
    place(resource).is_ok_and(|r| r.origin() == server.origin() && (r.bare() == server.bare() || server.bare().starts_with(&format!("{}/", r.bare()))))
}

async fn json_at(http: &Http, at: &Place) -> Result<Option<Value>, String> {
    let got = tokio::time::timeout(ANSWERS_IN, async {
        let got = http.send("GET", at, &[("accept".into(), "application/json".into())], None, ANSWERS_IN).await?;
        if got.status != 200 {
            return Ok(None);
        }
        Ok::<_, String>(serde_json::from_slice::<Value>(&got.whole().await?).ok().filter(Value::is_object))
    });
    got.await.map_err(|_| format!("{} took too long to answer", at.host))?
}

async fn first(http: &Http, places: Vec<Place>) -> Result<Option<Value>, String> {
    let mut lost = None;
    for p in places {
        match json_at(http, &p).await {
            Ok(Some(v)) => return Ok(Some(v)),
            Ok(None) => {}
            Err(e) => lost = Some(e),
        }
    }
    lost.map_or(Ok(None), Err)
}

pub async fn has_page(http: &Http, server: &Place) -> bool {
    let mut places = about(server);
    places.push(server.at("/.well-known/oauth-authorization-server"));
    first(http, places).await.is_ok_and(|v| v.is_some())
}

fn about(server: &Place) -> Vec<Place> {
    let mut out = vec![server.at(&format!("/.well-known/oauth-protected-resource{}", server.bare()))];
    if !server.bare().is_empty() {
        out.push(server.at("/.well-known/oauth-protected-resource"));
    }
    out
}

fn pages(issuer: &Place) -> Vec<Place> {
    let path = issuer.bare();
    let mut out = vec![issuer.at(&format!("/.well-known/oauth-authorization-server{path}")), issuer.at(&format!("/.well-known/openid-configuration{path}"))];
    if !path.is_empty() {
        out.push(issuer.at(&format!("{path}/.well-known/openid-configuration")));
    }
    out
}

async fn page(http: &Http, server: &Place, issuer: &Place) -> Result<Page, String> {
    let Some(v) = first(http, pages(issuer)).await? else {
        if issuer.origin() != server.origin() {
            return Err(format!("{} doesn't say how to sign in", issuer.host));
        }
        return Ok(Page { authorize: server.at("/authorize"), token: server.at("/token"), register: Some(server.at("/register")), how: Vec::new(), scopes: Vec::new() });
    };
    if let Some(said) = text(&v, "issuer")
        && said.trim_end_matches('/') != issuer.url().trim_end_matches('/')
    {
        return Err(format!("{} says it's somebody else ({}), so tessel doesn't sign in there", issuer.host, one_line(said, 120)));
    }
    let ways = words(&v, "code_challenge_methods_supported");
    if !ways.is_empty() && !ways.iter().any(|w| w == "S256") {
        return Err(format!("{} has no safe way to sign in from an app", issuer.host));
    }
    let at = |key: &str| text(&v, key).map(|u| near(u, server)).transpose();
    let missing = || format!("{} doesn't say how to sign in", issuer.host);
    Ok(Page {
        authorize: at("authorization_endpoint")?.ok_or_else(missing)?,
        token: at("token_endpoint")?.ok_or_else(missing)?,
        register: at("registration_endpoint")?,
        how: words(&v, "token_endpoint_auth_methods_supported"),
        scopes: words(&v, "scopes_supported"),
    })
}

async fn post(http: &Http, to: &Place, headers: &[(String, String)], kind: &str, body: String) -> Result<(u16, Value), String> {
    let mut all = vec![("accept".to_owned(), "application/json".to_owned())];
    all.extend_from_slice(headers);
    tokio::time::timeout(ANSWERS_IN, async {
        let got = http.send("POST", to, &all, Some((kind, body)), ANSWERS_IN).await?;
        let status = got.status;
        Ok((status, serde_json::from_slice(&got.whole().await?).unwrap_or_default()))
    })
    .await
    .map_err(|_| format!("{} took too long to answer", to.host))?
}

fn why(v: &Value) -> String {
    let said = text(v, "error_description").or_else(|| text(v, "error")).map(|s| one_line(s, 200));
    said.map(|s| format!(": {s}")).unwrap_or_default()
}

async fn register(http: &Http, page: &Page, back: &str, scope: Option<&str>) -> Result<App, String> {
    let Some(at) = &page.register else {
        return Err(format!("{} only lets in apps it knows, and tessel isn't one of them. If it gives out keys, use one of those", page.authorize.host));
    };
    let offers = |how: &str| page.how.iter().any(|h| h == how);
    let how = if page.how.is_empty() || offers("none") {
        "none"
    } else if offers("client_secret_post") {
        "client_secret_post"
    } else {
        "client_secret_basic"
    };
    let mut ask = json!({"client_name": "tessel", "redirect_uris": [back], "grant_types": ["authorization_code", "refresh_token"], "response_types": ["code"], "token_endpoint_auth_method": how});
    if let Some(s) = scope {
        ask["scope"] = json!(s);
    }
    let (status, v) = post(http, at, &[], "application/json", ask.to_string()).await?;
    let id = text(&v, "client_id").filter(|_| (200..300).contains(&status)).ok_or_else(|| format!("{} didn't let tessel in{}", at.host, why(&v)))?;
    let secret = text(&v, "client_secret").map(str::to_owned);
    Ok(App { id: id.to_owned(), basic: secret.is_some() && text(&v, "token_endpoint_auth_method").unwrap_or(how) == "client_secret_basic", secret })
}

pub async fn ask(http: &Http, server: &Place, metadata: Option<&str>, scope: Option<&str>, back: &str, now: u64) -> Result<(String, Asked), String> {
    way_back(back)?;
    let mut places = metadata.map(|m| near(m, server)).transpose()?.into_iter().collect::<Vec<_>>();
    places.extend(about(server));
    let about = first(http, places).await?;
    let (issuer, resource, offered) = match &about {
        Some(v) => {
            if let Some(r) = text(v, "resource").filter(|r| !covers(r, server)) {
                return Err(format!("{} says its sign-in is for something else ({}), so tessel doesn't use it", server.host, one_line(r, 120)));
            }
            let issuer = words(v, "authorization_servers").first().map(|i| near(i, server)).transpose()?;
            (issuer.unwrap_or_else(|| server.at("/")), text(v, "resource").map_or_else(|| server.url(), str::to_owned), words(v, "scopes_supported"))
        }
        None => (server.at("/"), server.url(), Vec::new()),
    };
    let page = page(http, server, &issuer).await?;
    let mut scope = scope.map(str::to_owned).or_else(|| (!offered.is_empty()).then(|| offered.join(" ")));
    if let Some(s) = scope.as_mut().filter(|s| !s.split(' ').any(|w| w == "offline_access") && page.scopes.iter().any(|w| w == "offline_access")) {
        s.push_str(" offline_access");
    }
    let app = register(http, &page, back, scope.as_deref()).await?;
    let (state, verifier) = (random()?, random()?);
    let proof = challenge(&verifier);
    let mut pairs = vec![("response_type", "code"), ("client_id", app.id.as_str()), ("redirect_uri", back), ("state", &state), ("code_challenge", &proof), ("code_challenge_method", "S256"), ("resource", &resource)];
    if let Some(s) = &scope {
        pairs.push(("scope", s));
    }
    let to = page.authorize.url();
    let url = format!("{to}{}{}", if to.contains('?') { "&" } else { "?" }, form(&pairs));
    Ok((url, Asked { state, verifier, until_ms: now + LASTS_MS, back: back.to_owned(), resource, token: page.token, app }))
}

async fn tokens(http: &Http, to: &Place, app: &App, pairs: &[(&str, &str)], now: u64) -> Result<(String, Option<String>, Option<u64>), Lost> {
    let mut pairs = pairs.to_vec();
    let mut headers = Vec::new();
    match &app.secret {
        Some(s) if app.basic => headers.push(("authorization".to_owned(), format!("Basic {}", STANDARD.encode(format!("{}:{}", encoded(&app.id), encoded(s)))))),
        Some(s) => pairs.extend([("client_id", app.id.as_str()), ("client_secret", s.as_str())]),
        None => pairs.push(("client_id", &app.id)),
    }
    let (status, v) = post(http, to, &headers, "application/x-www-form-urlencoded", form(&pairs)).await.map_err(Lost::Trouble)?;
    let said = || format!("{} didn't give tessel a sign-in{}", to.host, why(&v));
    match status {
        200..=299 => {
            let access = text(&v, "access_token").filter(|_| text(&v, "token_type").is_none_or(|t| t.eq_ignore_ascii_case("bearer"))).ok_or_else(|| Lost::Trouble(said()))?;
            let lasts = v.get("expires_in").and_then(|e| e.as_f64().or_else(|| e.as_str()?.parse().ok())).filter(|s| *s > 0.0);
            Ok((access.to_owned(), text(&v, "refresh_token").map(str::to_owned), lasts.map(|s| now.saturating_add((s * 1000.0) as u64))))
        }
        400 | 401 => Err(Lost::Over(said())),
        _ => Err(Lost::Trouble(said())),
    }
}

impl Asked {
    pub fn is_for(&self, state: &str) -> bool {
        ring::digest::digest(&ring::digest::SHA256, self.state.as_bytes()).as_ref() == ring::digest::digest(&ring::digest::SHA256, state.as_bytes()).as_ref()
    }

    pub fn over(&self, now: u64) -> bool {
        now >= self.until_ms
    }

    pub async fn end(self, http: &Http, code: &str, only: String, now: u64) -> Result<Secret, String> {
        let pairs = [("grant_type", "authorization_code"), ("code", code), ("redirect_uri", &self.back), ("code_verifier", &self.verifier), ("resource", &self.resource)];
        let (access, refresh, until_ms) = tokens(http, &self.token, &self.app, &pairs, now).await.map_err(Lost::why)?;
        Ok(Secret::Tokens { access, refresh, until_ms, token: self.token.url(), app: self.app.id, app_secret: self.app.secret, basic: self.app.basic, resource: self.resource, only: vec![only] })
    }
}

pub async fn again(http: &Http, held: &Secret, now: u64) -> Result<Secret, Lost> {
    let Secret::Tokens { refresh: Some(refresh), token, app, app_secret, basic, resource, only, .. } = held else { return Err(Lost::Over("the sign-in ran out".into())) };
    let to = place(token).map_err(Lost::Over)?;
    let who = App { id: app.clone(), secret: app_secret.clone(), basic: *basic };
    let (access, newer, until_ms) = tokens(http, &to, &who, &[("grant_type", "refresh_token"), ("refresh_token", refresh), ("resource", resource)], now).await?;
    Ok(Secret::Tokens { access, refresh: newer.or_else(|| Some(refresh.clone())), until_ms, token: token.clone(), app: app.clone(), app_secret: app_secret.clone(), basic: *basic, resource: resource.clone(), only: only.clone() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_proof_is_the_one_the_standard_gives() {
        assert_eq!(challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        assert_eq!(form(&[("a", "x y&z"), ("b", "http://127.0.0.1:4/back")]), "a=x%20y%26z&b=http%3A%2F%2F127.0.0.1%3A4%2Fback");
        assert_ne!(random().unwrap(), random().unwrap());
    }

    #[test]
    fn a_sign_in_waits_ten_minutes_for_the_right_answer() {
        let at = place("https://a.example/token").unwrap();
        let asked = Asked { state: "right".into(), verifier: String::new(), until_ms: 5 + LASTS_MS, back: String::new(), resource: String::new(), token: at, app: App { id: String::new(), secret: None, basic: false } };
        assert!(asked.is_for("right") && !asked.is_for("wrong") && !asked.is_for(""));
        assert!(!asked.over(600_004) && asked.over(600_005));
    }

    #[test]
    fn a_sign_in_only_comes_back_to_this_computer() {
        for ok in ["http://127.0.0.1:4000/back", "http://localhost:1/x", "http://[::1]:9/back"] {
            assert!(way_back(ok).is_ok(), "{ok}");
        }
        for no in ["https://example.com/back", "http://example.com/back", "http://127.0.0.1.example.com/back", "https://127.0.0.1/back", "http://127.0.0.1:4/back?x=1", "tessel://back", ""] {
            assert!(way_back(no).is_err(), "{no}");
        }
    }

    #[test]
    fn a_sign_in_is_for_the_server_it_was_asked_of() {
        let server = place("https://mcp.example.com/a/mcp").unwrap();
        for ok in ["https://mcp.example.com/a/mcp", "https://mcp.example.com/a/mcp/", "https://mcp.example.com/a", "https://mcp.example.com", "https://MCP.example.com/"] {
            assert!(covers(ok, &server), "{ok}");
        }
        for no in ["https://other.example.com/a/mcp", "https://mcp.example.com/b", "https://mcp.example.com/a/m", "http://mcp.example.com/a/mcp", "urn:x"] {
            assert!(!covers(no, &server), "{no}");
        }
        assert!(near("http://127.0.0.1:9/token", &server).unwrap_err().contains("this computer"));
        assert!(near("http://auth.example.com/token", &server).is_err());
        let paths = |u: &str| pages(&place(u).unwrap()).iter().map(|p| p.path.clone()).collect::<Vec<_>>();
        assert_eq!(paths("https://a.example/t/1"), ["/.well-known/oauth-authorization-server/t/1", "/.well-known/openid-configuration/t/1", "/t/1/.well-known/openid-configuration"]);
        assert_eq!(paths("https://a.example").len(), 2);
    }
}
