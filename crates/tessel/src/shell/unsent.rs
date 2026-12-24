use super::remarks::{About, Remark};
use super::viewer::Spot;
use super::*;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

const SETTLE: Duration = Duration::from_millis(500);

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct Unsent {
    drafts: BTreeMap<SessionId, String>,
    chats: BTreeMap<SessionId, Vec<Remark>>,
    tasks: BTreeMap<String, Vec<Remark>>,
    pictures: BTreeMap<String, Vec<Spot>>,
}

fn read(path: &Path) -> Unsent {
    std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn write(path: &Path, unsent: &Unsent) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let next = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&next)?;
    file.write_all(&serde_json::to_vec(unsent)?)?;
    std::fs::rename(next, path)
}

impl Unsent {
    fn with(mut self, mine: Unsent, had: &Unsent) -> Unsent {
        let ids: HashSet<SessionId> = had.drafts.keys().chain(had.chats.keys()).copied().collect();
        self.drafts.retain(|id, _| !ids.contains(id));
        self.chats.retain(|id, _| !ids.contains(id));
        self.tasks.retain(|id, _| !had.tasks.contains_key(id));
        self.pictures.retain(|id, _| !had.pictures.contains_key(id));
        self.pictures.extend(mine.pictures);
        self.drafts.extend(mine.drafts);
        self.chats.extend(mine.chats);
        self.tasks.extend(mine.tasks);
        self
    }
}

impl Shell {
    fn unsent_path(&self) -> Option<PathBuf> {
        self.ui_path.as_ref().map(|p| p.with_file_name("unsent.json"))
    }

    pub(crate) fn load_unsent(&mut self) {
        let Some(path) = self.unsent_path() else { return };
        let was = read(&path);
        self.drafts.extend(was.drafts.clone());
        let kept = was.chats.iter().map(|(id, r)| (About::Chat(*id), r.clone())).chain(was.tasks.iter().map(|(id, r)| (About::Task(id.clone()), r.clone())));
        self.remarks.put_back(kept);
        self.viewer.put_back(was.pictures.clone());
        self.unsent = was;
    }

    fn unsent_now(&self, cx: &App) -> Unsent {
        let mut now = Unsent { drafts: self.drafts.iter().map(|(id, t)| (*id, t.clone())).collect(), pictures: self.viewer.all(), ..Default::default() };
        if let Some(open) = self.model.open.as_ref().map(|o| o.id).or(self.awaiting) {
            let text = self.draft_to_set.clone().unwrap_or_else(|| self.composer.read(cx).value().to_string());
            now.drafts.insert(open, text);
        }
        now.drafts.retain(|_, t| !t.trim().is_empty());
        for (about, kept) in self.remarks.all() {
            match about {
                About::Chat(id) => now.chats.insert(*id, kept.to_vec()),
                About::Task(id) => now.tasks.insert(id.clone(), kept.to_vec()),
            };
        }
        now
    }

    pub(crate) fn save_unsent(&mut self, cx: &App) {
        self.unsent_waits = None;
        let now = self.unsent_now(cx);
        if now == self.unsent {
            return;
        }
        let Some(path) = self.unsent_path() else { return };
        if write(&path, &read(&path).with(now.clone(), &self.unsent)).is_ok() {
            self.unsent = now;
        }
    }

    pub(crate) fn save_unsent_soon(&mut self, cx: &mut Context<Self>) {
        if self.unsent_waits.is_some() || self.ui_path.is_none() {
            return;
        }
        self.unsent_waits = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SETTLE).await;
            let _ = this.update(cx, |this, cx| this.save_unsent(cx));
        }));
    }
}
