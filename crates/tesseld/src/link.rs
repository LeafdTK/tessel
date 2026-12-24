use crate::connection::{File, Server};
use crate::keys::Secrets;
use crate::mcp::{Client, Fail, Local, Remote, Signed};
use crate::web::{Http, Place};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tessel_proto::connection::SignIn;

const ANSWER_MAX: usize = 8 * 1024 * 1024;
const LOOKS_IN: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Secret {
    Key { key: String, only: Vec<String> },
}

impl Secret {
    fn only(&self) -> &[String] {
        match self {
            Secret::Key { only, .. } => only,
        }
    }

    fn hidden(&self) -> Vec<&str> {
        match self {
            Secret::Key { key, .. } => vec![key],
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
        Some(Self { file, client, http, secrets, held: tokio::sync::Mutex::default() })
    }

    async fn read<'a>(&self, held: &'a mut Held) -> Option<&'a mut Secret> {
        if let Held::Unread = held {
            let (secrets, name) = (self.secrets.clone(), named(&self.file.id));
            let kept = tokio::task::spawn_blocking(move || secrets.secret(&name)).await.ok().flatten();
            let trusted = self.file.trusted_with_key();
            *held = Held::Read(kept.and_then(|s| serde_json::from_str::<Secret>(&s).ok()).filter(|s| trusted.iter().all(|t| s.only().contains(t))));
        }
        match held {
            Held::Read(s) => s.as_mut(),
            Held::Unread => None,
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

    async fn signed(&self) -> (Signed, Option<Secret>) {
        let mut held = self.held.lock().await;
        let secret = self.read(&mut held).await.map(|s| s.clone());
        let mut signed = Signed::default();
        match &secret {
            None => {}
            Some(Secret::Key { key, .. }) => match (&self.file.server, &self.file.key.env) {
                (Some(Server::Command(_)), Some(env)) => signed.env.push((env.clone(), key.clone())),
                (Some(Server::Command(_)), None) => {}
                _ => signed.headers.push((self.file.key.header.clone(), filled(&self.file.key.format, key))),
            },
        }
        (signed, secret)
    }

    fn needs_sign_in(&self, secret: Option<&Secret>) -> bool {
        secret.is_none() && matches!(self.file.sign_in, Some(SignIn::Key | SignIn::Browser))
    }

    pub async fn call(&self, tool: &str, args: &Value) -> Result<Value, Fail> {
        let (signed, secret) = self.signed().await;
        if self.needs_sign_in(secret.as_ref()) {
            return Err(Fail::SignIn { metadata: None });
        }
        let got = self.client.call(&signed, tool, args).await.map_err(|e| hidden(e, secret.as_ref()))?;
        let text = got.to_string();
        if text.len() > ANSWER_MAX {
            return Err(Fail::Said("the answer was too big to pass on: ask for less at a time".into()));
        }
        let shown = hide(&text, secret.as_ref());
        if shown == text { Ok(got) } else { serde_json::from_str(&shown).map_err(|_| Fail::Said("the answer had the key in it, so it wasn't passed on".into())) }
    }

    pub async fn check(&self) -> Checked {
        let (signed, secret) = self.signed().await;
        let mut out = Checked { tools: Err(Fail::SignIn { metadata: None }), signed: secret.is_some(), sign_in: self.file.sign_in };
        if self.needs_sign_in(secret.as_ref()) {
            return out;
        }
        out.tools = self.client.tools(&signed).await.map_err(|e| hidden(e, secret.as_ref()));
        if out.sign_in.is_none() {
            out.sign_in = match &out.tools {
                Ok(_) if secret.is_none() => Some(SignIn::None),
                Ok(_) => Some(SignIn::Key),
                Err(Fail::SignIn { metadata: Some(_) }) => Some(SignIn::Browser),
                Err(Fail::SignIn { metadata: None }) => Some(if self.has_sign_in_page().await { SignIn::Browser } else { SignIn::Key }),
                Err(Fail::Said(_)) => None,
            };
        }
        out
    }

    async fn has_sign_in_page(&self) -> bool {
        let Some(Server::Web(at)) = &self.file.server else { return false };
        for path in [format!("/.well-known/oauth-protected-resource{}", at.bare()), "/.well-known/oauth-protected-resource".into(), "/.well-known/oauth-authorization-server".into()] {
            if self.json(&at.at(&path), &[]).await.is_ok_and(|v| v.is_object()) {
                return true;
            }
        }
        false
    }

    async fn json(&self, at: &Place, headers: &[(String, String)]) -> Result<Value, String> {
        tokio::time::timeout(LOOKS_IN, async {
            let mut all = vec![("accept".to_owned(), "application/json".to_owned())];
            all.extend_from_slice(headers);
            let got = self.http.send("GET", at, &all, None, LOOKS_IN).await?;
            if got.status != 200 {
                return Err(format!("{} answered with an error ({})", at.host, got.status));
            }
            serde_json::from_slice(&got.whole().await?).map_err(|_| format!("{} answered with something that isn't JSON", at.host))
        })
        .await
        .map_err(|_| format!("{} took too long to answer", at.host))?
    }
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
