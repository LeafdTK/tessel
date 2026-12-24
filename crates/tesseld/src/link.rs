use crate::connection::{Event, File, Look, Server};
use crate::keys::Secrets;
use crate::mcp::{Challenge, Client, Fail, Local, Remote, Signed};
use crate::oauth::{self, Lost};
use crate::web::{Http, Place};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;
use tessel_proto::connection::SignIn;

const ANSWER_MAX: usize = 8 * 1024 * 1024;
const LOOKS_IN: std::time::Duration = std::time::Duration::from_secs(30);
const SOON_MS: u64 = 60_000;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Secret {
    Key { key: String, only: Vec<String> },
    Tokens {
        access: String,
        #[serde(default)]
        refresh: Option<String>,
        #[serde(default)]
        until_ms: Option<u64>,
        token: String,
        app: String,
        #[serde(default)]
        app_secret: Option<String>,
        #[serde(default)]
        basic: bool,
        resource: String,
        only: Vec<String>,
    },
}

impl Secret {
    fn only(&self) -> &[String] {
        match self {
            Secret::Key { only, .. } | Secret::Tokens { only, .. } => only,
        }
    }

    fn runs_out(&self, now: u64) -> bool {
        matches!(self, Secret::Tokens { until_ms: Some(at), .. } if now + SOON_MS >= *at)
    }

    fn hidden(&self) -> Vec<&str> {
        match self {
            Secret::Key { key, .. } => vec![key],
            Secret::Tokens { access, refresh, app_secret, .. } => [Some(access), refresh.as_ref(), app_secret.as_ref()].into_iter().flatten().map(String::as_str).collect(),
        }
    }
}

pub fn named(id: &str) -> String {
    format!("connection:{id}")
}

#[derive(Default)]
enum Held {
    #[default]
    Unread,
    Read(Option<Secret>),
}

pub struct Link {
    pub file: File,
    client: Client,
    http: Arc<Http>,
    secrets: Arc<dyn Secrets>,
    held: tokio::sync::Mutex<Held>,
    asked: tokio::sync::Mutex<Option<oauth::Asked>>,
}

pub struct Checked {
    pub tools: Result<Vec<Value>, Fail>,
    pub signed: bool,
    pub sign_in: Option<SignIn>,
}

impl Link {
    pub fn new(file: File, http: Arc<Http>, secrets: Arc<dyn Secrets>) -> Option<Self> {
        let client = match file.server.clone()? {
            Server::Web(at) => Client::Remote(Remote::new(at, http.clone())),
            Server::Command(mut words) => {
                let command = crate::projects::expand(&words.remove(0)).to_string_lossy().into_owned();
                Client::Local { server: crate::mcp::Server { command, args: words, env: HashMap::new() }, local: Arc::new(Local::default()) }
            }
        };
        Some(Self { file, client, http, secrets, held: tokio::sync::Mutex::default(), asked: tokio::sync::Mutex::default() })
    }

    async fn read<'a>(&self, held: &'a mut Held) -> Option<&'a mut Secret> {
        if let Held::Unread = held {
            let (secrets, name) = (self.secrets.clone(), named(&self.file.id));
            let kept = tokio::task::spawn_blocking(move || secrets.secret(&name)).await.ok().flatten();
            let kept = kept.and_then(|s| serde_json::from_str::<Secret>(&s).ok());
            *held = Held::Read(kept.filter(|s| self.trusted_with(s).iter().all(|t| s.only().contains(t))));
        }
        match held {
            Held::Read(s) => s.as_mut(),
            Held::Unread => None,
        }
    }

    fn trusted_with(&self, secret: &Secret) -> Vec<String> {
        match secret {
            Secret::Key { .. } => self.file.trusted_with_key(),
            Secret::Tokens { .. } => self.file.server.iter().map(Server::whose).collect(),
        }
    }

    pub fn key(&self, key: &str) -> Secret {
        Secret::Key { key: key.to_owned(), only: self.file.trusted_with_key() }
    }

    async fn put(&self, secret: &Secret) -> Result<(), String> {
        let (secrets, name, text) = (self.secrets.clone(), named(&self.file.id), serde_json::to_string(secret).map_err(|e| e.to_string())?);
        tokio::task::spawn_blocking(move || secrets.store(&name, &text)).await.map_err(|e| e.to_string())?
    }

    pub async fn keep(&self, secret: Secret) -> Result<(), String> {
        let mut held = self.held.lock().await;
        self.put(&secret).await.map_err(|e| hide(&e, Some(&secret)))?;
        *held = Held::Read(Some(secret));
        drop(held);
        self.client.stop().await;
        Ok(())
    }

    pub async fn forget(&self) {
        let mut held = self.held.lock().await;
        let (secrets, name) = (self.secrets.clone(), named(&self.file.id));
        let _ = tokio::task::spawn_blocking(move || secrets.forget(&name)).await;
        *held = Held::Read(None);
        drop(held);
        self.client.stop().await;
    }

    async fn renew(&self, held: &mut Held, old: &Secret) -> Result<Secret, Fail> {
        match oauth::again(&self.http, old, now_ms()).await {
            Ok(new) => {
                if let Err(e) = self.put(&new).await {
                    eprintln!("tesseld: keeping the sign-in of {}: {}", self.file.id, hide(&e, Some(&new)));
                }
                *held = Held::Read(Some(new.clone()));
                Ok(new)
            }
            Err(Lost::Over(why)) => {
                eprintln!("tesseld: {} has to be signed in to again: {}", self.file.id, hide(&why, Some(old)));
                let (secrets, name) = (self.secrets.clone(), named(&self.file.id));
                let _ = tokio::task::spawn_blocking(move || secrets.forget(&name)).await;
                *held = Held::Read(None);
                Err(Fail::SignIn(Challenge::default()))
            }
            Err(Lost::Trouble(why)) => Err(Fail::Said(hide(&why, Some(old)))),
        }
    }

    async fn secret(&self, refused: Option<&Secret>) -> Result<Option<Secret>, Fail> {
        let mut held = self.held.lock().await;
        let Some(have) = self.read(&mut held).await.map(|s| s.clone()) else { return Ok(None) };
        if refused == Some(&have) {
            return if matches!(have, Secret::Tokens { .. }) { self.renew(&mut held, &have).await.map(Some) } else { Ok(Some(have)) };
        }
        if !have.runs_out(now_ms()) {
            return Ok(Some(have));
        }
        match self.renew(&mut held, &have).await {
            Err(Fail::Said(_)) if matches!(&have, Secret::Tokens { until_ms: Some(at), .. } if now_ms() < *at) => Ok(Some(have)),
            other => other.map(Some),
        }
    }

    fn signs(&self, secret: Option<&Secret>, to: Option<&Place>) -> Result<Signed, Fail> {
        let mut signed = Signed::default();
        if let (Some(p), Some(s)) = (to, secret) {
            if !self.trusted_with(s).contains(&p.origin()) {
                return Err(Fail::Said(format!("{} isn't where you signed in, so tessel doesn't look there", p.host)));
            }
            if let Secret::Key { key, .. } = s {
                signed.headers.push((self.file.key.header.clone(), filled(&self.file.key.format, key)));
                return Ok(signed);
            }
        }
        match secret {
            None => {}
            Some(Secret::Tokens { access, .. }) => signed.headers.push(("Authorization".into(), format!("Bearer {access}"))),
            Some(Secret::Key { key, .. }) => match (&self.file.server, &self.file.key.env) {
                (Some(Server::Command(_)), Some(env)) => signed.env.push((env.clone(), key.clone())),
                (Some(Server::Command(_)), None) => {}
                _ => signed.headers.push((self.file.key.header.clone(), filled(&self.file.key.format, key))),
            },
        }
        Ok(signed)
    }

    async fn ask<T, F: Future<Output = Result<T, Fail>>>(&self, to: Option<&Place>, work: impl Fn(Signed) -> F) -> (Result<T, Fail>, Option<Secret>) {
        let secret = match self.secret(None).await {
            Ok(s) => s,
            Err(e) => return (Err(e), None),
        };
        if self.needs_sign_in(secret.as_ref()) {
            return (Err(Fail::SignIn(Challenge::default())), None);
        }
        let signed = match self.signs(secret.as_ref(), to) {
            Ok(s) => s,
            Err(e) => return (Err(e), secret),
        };
        let got = work(signed).await.map_err(|e| hidden(e, secret.as_ref()));
        if !matches!((&got, &secret), (Err(Fail::SignIn(_)), Some(Secret::Tokens { .. }))) {
            return (got, secret);
        }
        match self.secret(secret.as_ref()).await {
            Ok(Some(newer)) => match self.signs(Some(&newer), to) {
                Ok(signed) => (work(signed).await.map_err(|e| hidden(e, Some(&newer))), Some(newer)),
                Err(e) => (Err(e), Some(newer)),
            },
            Ok(None) => (got, None),
            Err(e) => (Err(e), secret),
        }
    }

    pub async fn start_sign_in(&self, back: &str) -> Result<String, String> {
        oauth::way_back(back)?;
        let Some(Server::Web(at)) = &self.file.server else { return Err(format!("{} runs on this computer, so there's nothing to sign in to", self.file.name)) };
        let Challenge { metadata, scope } = match Remote::new(at.clone(), self.http.clone()).tools_unsigned().await {
            Err(Fail::SignIn(c)) => c,
            _ => Challenge::default(),
        };
        let (url, asked) = oauth::ask(&self.http, at, metadata.as_deref(), scope.as_deref(), back, now_ms()).await?;
        *self.asked.lock().await = Some(asked);
        Ok(url)
    }

    pub async fn end_sign_in(&self, code: &str, state: &str) -> Result<(), String> {
        let over = || "that sign-in ran out, or was already used: start it again".to_owned();
        let Some(Server::Web(at)) = &self.file.server else { return Err(over()) };
        let asked = {
            let mut waiting = self.asked.lock().await;
            if waiting.as_ref().is_some_and(|a| a.over(now_ms())) {
                *waiting = None;
            }
            match waiting.as_ref() {
                None => return Err(over()),
                Some(a) if !a.is_for(state) => return Err("that isn't the sign-in tessel asked for: start it again".into()),
                Some(_) => waiting.take().ok_or_else(over)?,
            }
        };
        let secret = asked.end(&self.http, code, at.origin(), now_ms()).await.map_err(|e| if code.len() < 4 { e } else { e.replace(code, "…") })?;
        self.keep(secret).await
    }

    fn needs_sign_in(&self, secret: Option<&Secret>) -> bool {
        secret.is_none() && matches!(self.file.sign_in, Some(SignIn::Key | SignIn::Browser))
    }

    pub async fn call(&self, tool: &str, args: &Value) -> Result<Value, Fail> {
        let (got, secret) = self.ask(None, async |signed: Signed| self.client.call(&signed, tool, args).await).await;
        let got = got?;
        let text = got.to_string();
        if text.len() > ANSWER_MAX {
            return Err(Fail::Said("the answer was too big to pass on: ask for less at a time".into()));
        }
        let shown = hide(&text, secret.as_ref());
        if shown == text { Ok(got) } else { serde_json::from_str(&shown).map_err(|_| Fail::Said("the answer had the key in it, so it wasn't passed on".into())) }
    }

    async fn get(&self, at: &Place, signed: Signed) -> Result<Value, Fail> {
        let mut headers = vec![("accept".to_owned(), "application/json".to_owned())];
        headers.extend(signed.headers);
        let host = &at.host;
        tokio::time::timeout(LOOKS_IN, async {
            let got = self.http.send("GET", at, &headers, None, LOOKS_IN).await?;
            match got.status {
                200..=299 => serde_json::from_slice(&got.whole().await?).map_err(|_| Fail::Said(format!("{host} answered with something that isn't JSON"))),
                300..=399 => Err(Fail::Said(format!("{host} sent tessel to another address, and it doesn't take a sign-in there"))),
                401 => Err(Fail::SignIn(Challenge::default())),
                status => Err(Fail::Said(format!("{host} answered with an error ({status})"))),
            }
        })
        .await
        .map_err(|_| Fail::Said(format!("{host} took too long to answer")))?
    }

    pub async fn look(&self, event: &Event) -> Result<Value, Fail> {
        match &event.look {
            Look::Get(at) => self.ask(Some(at), async |signed: Signed| self.get(at, signed).await).await.0,
            Look::Tool { name, with } => {
                let args = if with.is_null() { serde_json::json!({}) } else { with.clone() };
                crate::mcp::said(&self.call(name, &args).await?).map_err(|why| Fail::Said(crate::team::one_line(&why, 200)))
            }
        }
    }

    pub async fn check(&self) -> Checked {
        let had = self.read(&mut *self.held.lock().await).await.is_some();
        let (tools, secret) = self.ask(None, async |signed: Signed| self.client.tools(&signed).await).await;
        let mut out = Checked { tools, signed: had, sign_in: self.file.sign_in };
        if out.sign_in.is_none() {
            out.sign_in = match &out.tools {
                _ if matches!(secret, Some(Secret::Tokens { .. })) => Some(SignIn::Browser),
                Ok(_) if secret.is_none() => Some(SignIn::None),
                Ok(_) => Some(SignIn::Key),
                Err(Fail::SignIn(c)) if c.metadata.is_some() => Some(SignIn::Browser),
                Err(Fail::SignIn(_)) => match &self.file.server {
                    Some(Server::Web(at)) if oauth::has_page(&self.http, at).await => Some(SignIn::Browser),
                    _ => Some(SignIn::Key),
                },
                Err(Fail::Said(_)) => None,
            };
        }
        out
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

fn filled(format: &str, key: &str) -> String {
    format.replace("{key}", key)
}

fn hide(why: &str, secret: Option<&Secret>) -> String {
    secret.iter().flat_map(|s| s.hidden()).filter(|h| h.len() >= 4).fold(why.to_owned(), |why, h| why.replace(h, "…"))
}

fn hidden(e: Fail, secret: Option<&Secret>) -> Fail {
    match e {
        Fail::Said(why) => Fail::Said(hide(&why, secret)),
        other => other,
    }
}
