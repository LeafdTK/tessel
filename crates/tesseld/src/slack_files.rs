use crate::slack::{Api, CANT_READ_FILES, CANT_SEND_FILES, Fail};
use base64::Engine as _;
use bytes::Bytes;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use tessel_proto::Attachment;

pub const MOST: usize = 10;
pub const MOST_OUT: u64 = 50 << 20;
const MOST_PICTURE: usize = 4_500_000;
const MOST_PDF: usize = 20 << 20;
const MOST_TEXT: usize = 60_000;

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Sent {
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub size: usize,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub small: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Brought {
    pub files: Vec<Attachment>,
    pub words: String,
    pub missed: Vec<String>,
}

const OUT_OF_REACH: &str = "it's from a conversation tessel isn't in, so send the file itself here";

fn one(f: &Value) -> Sent {
    let said = |k: &str| f[k].as_str().unwrap_or_default().to_owned();
    Sent {
        name: ["name", "title"].iter().map(|k| said(k)).find(|n| !n.is_empty()).unwrap_or_else(|| "a file".into()),
        kind: said("mimetype"),
        size: f["size"].as_u64().unwrap_or(0) as usize,
        url: ["url_private_download", "url_private"].iter().map(|k| said(k)).find(|u| !u.is_empty()).unwrap_or_default(),
        small: ["thumb_1024", "thumb_960", "thumb_720"].iter().map(|k| said(k)).find(|u| !u.is_empty()).unwrap_or_default(),
        id: said("id"),
    }
}

async fn looked_up(api: &dyn Api, f: &Sent) -> Result<Sent, Fail> {
    match api.call("files.info", &[("file", f.id.clone())]).await {
        Ok(v) => Ok(one(&v["file"])),
        Err(Fail::Said(code)) if code.starts_with("missing_scope") => Err(Fail::Other(CANT_READ_FILES.into())),
        Err(Fail::Said(_)) => Err(Fail::Other(OUT_OF_REACH.into())),
        Err(e) => Err(e),
    }
}

async fn bring_any(api: &dyn Api, f: &Sent, out: &mut Brought) -> Result<(), Fail> {
    if f.id.is_empty() {
        return bring_one(api, f, out).await;
    }
    let refused = |e: &Fail| matches!(e, Fail::Other(why) if why == CANT_READ_FILES);
    if !f.url.is_empty() {
        match bring_one(api, f, out).await {
            Err(e) if refused(&e) => {}
            done => return done,
        }
    }
    let found = looked_up(api, f).await?;
    bring_one(api, &found, out).await.map_err(|e| if refused(&e) { Fail::Other(OUT_OF_REACH.into()) } else { e })
}

pub fn sent(event: &Value) -> Vec<Sent> {
    std::iter::once(event)
        .chain(crate::slack::beside(event))
        .filter_map(|m| m["files"].as_array())
        .flatten()
        .take(MOST)
        .map(one)
        .collect()
}

pub fn picture(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [0xff, 0xd8, 0xff, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', ..] => Some("image/gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("image/webp"),
        _ => None,
    }
}

fn attached(name: &str, kind: &str, bytes: &[u8]) -> Attachment {
    Attachment { name: name.to_owned(), media_type: kind.to_owned(), data: base64::engine::general_purpose::STANDARD.encode(bytes), element: None }
}

async fn bring_one(api: &dyn Api, f: &Sent, out: &mut Brought) -> Result<(), Fail> {
    let cant = |why: &str| Fail::Other(why.to_owned());
    let looks = f.kind.starts_with("image/");
    let plain = matches!(f.kind.as_str(), "image/png" | "image/jpeg" | "image/gif" | "image/webp");
    if looks {
        let url = if plain && f.size <= MOST_PICTURE || f.small.is_empty() { &f.url } else { &f.small };
        let bytes = api.fetch(url, MOST_PICTURE).await?;
        let kind = picture(&bytes).ok_or_else(|| cant("it isn't a picture tessel can open"))?;
        out.files.push(attached(&f.name, kind, &bytes));
        return Ok(());
    }
    if f.kind.starts_with("audio/") || f.kind.starts_with("video/") {
        return Err(cant("tessel can't play sound or video"));
    }
    let bytes = api.fetch(&f.url, MOST_PDF).await?;
    if bytes.starts_with(b"%PDF-") {
        out.files.push(attached(&f.name, "application/pdf", &bytes));
        return Ok(());
    }
    let text = std::str::from_utf8(&bytes).ok().filter(|t| !t.contains('\0')).ok_or_else(|| cant("tessel can only open pictures, PDFs and text"))?;
    let cut: String = text.chars().take(MOST_TEXT).collect();
    let more = if cut.len() < text.len() { "\n(the rest is cut for length)" } else { "" };
    out.words.push_str(&format!("\n\nThe file {}:\n\n````\n{}\n````{more}", f.name, cut.trim_end()));
    Ok(())
}

pub async fn bring(api: &dyn Api, files: &[Sent]) -> Brought {
    let mut out = Brought::default();
    for f in files {
        match bring_any(api, f, &mut out).await {
            Ok(()) => {}
            Err(Fail::Other(why)) if why == CANT_READ_FILES => {
                out.missed.push(format!("I couldn't open {}: {CANT_READ_FILES}.", if files.len() == 1 { f.name.clone() } else { "what you sent".into() }));
                break;
            }
            Err(e) => out.missed.push(format!("I couldn't open {}: {}.", f.name, e.sentence())),
        }
    }
    out
}

pub fn may_send(home: &Path, path: &Path) -> Result<PathBuf, String> {
    let shown = path.display();
    let real = path.canonicalize().map_err(|_| format!("there's no file at {shown}"))?;
    let home = home.canonicalize().unwrap_or_else(|_| home.to_path_buf());
    let pictures = ["shots", "drops", "tasks"].iter().any(|d| real.starts_with(home.join(d)));
    let hidden = real.components().any(|c| c.as_os_str().to_string_lossy().starts_with('.') && c.as_os_str() != ".context");
    let inside = real.starts_with(&home);
    let name = real.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    let secret = ["secret", "credential", "password", "token", "id_rsa", "id_ed25519"].iter().any(|w| name.contains(w)) || [".pem", ".key", ".p12", ".pfx", ".keystore"].iter().any(|e| name.ends_with(e));
    if (inside && !(pictures && picture_name(&name))) || (hidden && !inside) || secret {
        return Err(format!("{shown} could hold a password or a key, so it isn't sent"));
    }
    let meta = real.metadata().map_err(|e| format!("couldn't read {shown}: {e}"))?;
    if !meta.is_file() {
        return Err(format!("{shown} is a folder: zip it first"));
    }
    if meta.len() == 0 {
        return Err(format!("{shown} is empty"));
    }
    if meta.len() > MOST_OUT {
        return Err(format!("{shown} is over {} MB: give them a link to it instead", MOST_OUT >> 20));
    }
    Ok(real)
}

fn picture_name(name: &str) -> bool {
    [".png", ".jpg", ".jpeg", ".gif", ".webp"].iter().any(|e| name.ends_with(e))
}

fn sending(e: Fail) -> String {
    match e {
        Fail::Said(code) if code.starts_with("missing_scope") => CANT_SEND_FILES.into(),
        e => e.sentence(),
    }
}

pub async fn send(api: &dyn Api, channel: &str, thread: &str, files: &[PathBuf], words: &str) -> Result<(), String> {
    let mut done = Vec::new();
    for f in files {
        let name = f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
        let bytes = tokio::fs::read(f).await.map_err(|e| format!("couldn't read {}: {e}", f.display()))?;
        let up = api.call("files.getUploadURLExternal", &[("filename", name.clone()), ("length", bytes.len().to_string())]).await.map_err(sending)?;
        let (Some(url), Some(id)) = (up["upload_url"].as_str(), up["file_id"].as_str()) else { return Err("Slack didn't say where to put the file".into()) };
        api.put(url, Bytes::from(bytes)).await.map_err(sending)?;
        done.push(json!({"id": id, "title": name}));
    }
    let mut params = vec![("files", Value::Array(done).to_string()), ("channel_id", channel.to_owned()), ("thread_ts", thread.to_owned())];
    if !words.trim().is_empty() {
        params.push(("initial_comment", words.trim().to_owned()));
    }
    api.call("files.completeUploadExternal", &params).await.map_err(sending)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 1, 2, 3];

    fn slack(reads: bool) -> impl Api {
        move |method: &str, params: &[(&str, String)]| {
            let url = params.iter().find(|(k, _)| *k == "url").map(|(_, v)| v.clone()).unwrap_or_default();
            let data = |b: &[u8]| Ok(json!({"data": base64::engine::general_purpose::STANDARD.encode(b)}));
            match (method, reads) {
                ("fetch", false) => Err(Fail::Other(CANT_READ_FILES.into())),
                ("fetch", true) if url.ends_with("shot") || url.ends_with("small") => data(PNG),
                ("fetch", true) if url.ends_with("page") => data(b"<html>sign in</html>"),
                ("fetch", true) if url.ends_with("notes") => data(b"one\ntwo\n"),
                ("fetch", true) if url.ends_with("zip") => data(&[b'P', b'K', 0, 0xff]),
                ("fetch", true) => data(b"%PDF-1.7"),
                _ => Err(Fail::Said("missing_scope (it needs the files:write scope)".into())),
            }
        }
    }

    fn file(name: &str, kind: &str, size: usize) -> Sent {
        Sent { name: name.into(), kind: kind.into(), size, url: format!("https://files.slack.com/{name}"), small: "https://files.slack.com/small".into(), id: String::new() }
    }

    #[tokio::test]
    async fn pictures_pdfs_and_text_come_along_and_the_rest_is_said() {
        let got = bring(&slack(true), &[file("shot", "image/png", 9), file("photo.heic", "image/heic", 9), file("big.png", "image/png", 9_000_000), file("doc", "application/pdf", 9), file("notes", "text/plain", 9), file("page", "image/png", 9), file("a.zip", "application/zip", 9), file("hum", "audio/mp4", 9)]).await;
        assert_eq!(got.files.iter().map(|a| (a.name.as_str(), a.media_type.as_str())).collect::<Vec<_>>(), [("shot", "image/png"), ("photo.heic", "image/png"), ("big.png", "image/png"), ("doc", "application/pdf")]);
        assert!(got.words.contains("The file notes:") && got.words.contains("one\ntwo"));
        assert_eq!(got.missed.len(), 3, "{:?}", got.missed);
        assert!(got.missed[0].contains("page") && got.missed[1].contains("a.zip") && got.missed[2].contains("sound"));
    }

    #[tokio::test]
    async fn a_missing_permission_is_said_once_with_what_to_do() {
        let got = bring(&slack(false), &[file("shot", "image/png", 9), file("shot", "image/png", 9)]).await;
        assert_eq!(got.missed.len(), 1);
        assert!(got.files.is_empty() && got.missed[0].contains("files:read"));
        let dir = std::env::temp_dir().join(format!("tessel-send-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.png"), PNG).unwrap();
        assert!(send(&slack(true), "D1", "1.0", &[dir.join("a.png")], "").await.unwrap_err().contains("files:write"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn a_file_tessel_cant_reach_is_told_apart_from_a_missing_permission() {
        for (info, says) in [("file_not_found", OUT_OF_REACH), ("missing_scope (it needs the files:read scope)", CANT_READ_FILES)] {
            let api = move |method: &str, _: &[(&str, String)]| if method == "files.info" { Err(Fail::Said(info.into())) } else { Err(Fail::Other(CANT_READ_FILES.into())) };
            let got = bring(&api, &[Sent { id: "F1".into(), ..file("a.md", "text/markdown", 9) }]).await;
            assert!(got.missed.len() == 1 && got.missed[0].contains(says), "{info}: {:?}", got.missed);
        }
        let api = |method: &str, _: &[(&str, String)]| {
            if method == "files.info" {
                return Ok(json!({"file": {"id": "F1", "name": "a.md", "mimetype": "text/markdown", "url_private": "https://files.slack.com/a.md"}}));
            }
            Ok(json!({"data": base64::engine::general_purpose::STANDARD.encode("found")}))
        };
        let got = bring(&api, &sent(&json!({"files": [{"id": "F1", "file_access": "check_file_info"}]}))).await;
        assert!(got.missed.is_empty() && got.words.contains("The file a.md:") && got.words.contains("found"), "{got:?}");
    }

    #[test]
    fn keys_and_tessels_own_files_are_never_sent() {
        let base = std::env::temp_dir().canonicalize().unwrap().join(format!("tessel-may-{}", uuid::Uuid::new_v4().simple()));
        let home = base.join(".tessel");
        for (at, sends) in [("web/out.zip", true), ("web/.env", false), ("web/server.pem", false), ("web/.context/shot.png", true), ("web/.context/.env", false), (".ssh/config", false), (".tessel/shots/t1/1.png", true), (".tessel/profile.json", false), (".tessel/shots/t1/tessel.db", false)] {
            let path = base.join(at);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "x").unwrap();
            assert_eq!(may_send(&home, &path).is_ok(), sends, "{at}: {:?}", may_send(&home, &path));
        }
        assert!(may_send(&home, &base.join("web")).is_err() && may_send(&home, &base.join("gone.png")).is_err());
        std::os::unix::fs::symlink(home.join("profile.json"), base.join("web/fine.txt")).unwrap();
        assert!(may_send(&home, &base.join("web/fine.txt")).is_err(), "a link to one isn't a way around it");
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn a_message_lists_its_files_with_the_best_way_to_get_each() {
        let e = json!({"files": [{"name": "a.png", "mimetype": "image/png", "size": 12, "url_private": "https://files.slack.com/a", "url_private_download": "https://files.slack.com/a/download", "thumb_720": "https://files.slack.com/t7"}, {}]});
        let got = sent(&e);
        assert_eq!(got[0], Sent { name: "a.png".into(), kind: "image/png".into(), size: 12, url: "https://files.slack.com/a/download".into(), small: "https://files.slack.com/t7".into(), id: String::new() });
        assert_eq!(got[1].name, "a file");
        assert!(sent(&json!({})).is_empty());
        let forwarded = json!({"files": [{"name": "mine.txt"}], "attachments": [{"is_share": true, "files": [{"name": "theirs.md"}]}, {"from_url": "https://example.com", "files": [{"name": "a page's"}]}]});
        assert_eq!(sent(&forwarded).iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["mine.txt", "theirs.md"]);
    }
}
