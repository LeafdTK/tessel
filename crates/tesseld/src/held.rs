use crate::setup::{LOCAL, SHARED};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::RwLock;

pub type Files = BTreeMap<String, String>;

const WORKFLOWS: &str = ".tessel/workflows";

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Held {
    #[serde(skip)]
    home: PathBuf,
    pub root: PathBuf,
    folders: BTreeSet<PathBuf>,
    files: Files,
}

static HELD: RwLock<Vec<Held>> = RwLock::new(Vec::new());

fn path(home: &Path) -> PathBuf {
    home.join("sealed.json")
}

fn real(p: &Path) -> PathBuf {
    p.canonicalize().unwrap_or_else(|_| p.to_path_buf())
}

pub fn load(home: &Path) -> Result<(), String> {
    let read = match std::fs::read(path(home)) {
        Ok(b) => serde_json::from_slice::<Vec<Held>>(&b).map_err(|e| e.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.to_string()),
    };
    let read = read.map_err(|e| format!("{}: {e}", path(home).display()))?;
    let mut all = HELD.write().unwrap();
    all.retain(|h| h.home != home);
    all.extend(read.into_iter().map(|h| Held { home: home.to_path_buf(), ..h }));
    Ok(())
}

fn change(home: &Path, with: impl FnOnce(&mut Vec<Held>)) -> Result<(), String> {
    let mut all = HELD.write().unwrap();
    let (mut mine, others): (Vec<Held>, Vec<Held>) = all.iter().cloned().partition(|h| h.home == home);
    with(&mut mine);
    let part = home.join("sealed.json.part");
    serde_json::to_vec_pretty(&mine)
        .map_err(|e| e.to_string())
        .and_then(|b| std::fs::write(&part, b).and_then(|()| std::fs::rename(&part, path(home))).map_err(|e| e.to_string()))
        .map_err(|e| format!("couldn't keep what's accepted for a sealed repository: {}: {e}", path(home).display()))?;
    mine.extend(others);
    *all = mine;
    Ok(())
}

pub fn of(folder: &Path) -> Option<Held> {
    let all = HELD.read().unwrap();
    if all.is_empty() {
        return None;
    }
    real(folder).ancestors().find_map(|a| all.iter().find(|h| h.folders.contains(a))).cloned()
}

pub fn sealed_root(folder: &Path, repo: &Path) -> Option<PathBuf> {
    if let Some(h) = of(folder).or_else(|| of(repo)) {
        return Some(h.root);
    }
    if crate::sandbox::config(folder, repo).sealed {
        return Some(real(repo));
    }
    let says = |a: &&Path| (a.join(SHARED).is_file() || a.join(LOCAL).is_file()) && crate::sandbox::config(a, a).sealed;
    real(repo).ancestors().find(says).map(Path::to_path_buf)
}

pub fn now(root: &Path) -> Files {
    let mut names: Vec<String> = vec![SHARED.into(), LOCAL.into()];
    names.extend(
        std::fs::read_dir(root.join(WORKFLOWS))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".yaml") || n.ends_with(".yml"))
            .map(|n| format!("{WORKFLOWS}/{n}")),
    );
    names.into_iter().filter_map(|n| std::fs::read_to_string(root.join(&n)).ok().map(|t| (n, t))).collect()
}

pub fn keep(home: &Path, root: &Path, folder: &Path) -> Result<(), String> {
    let (root, folder) = (real(root), real(folder));
    if HELD.read().unwrap().iter().any(|h| h.home == home && h.root == root && h.folders.contains(&folder)) {
        return Ok(());
    }
    change(home, |mine| match mine.iter_mut().find(|h| h.root == root) {
        Some(h) => {
            h.folders.insert(folder);
        }
        None => mine.push(Held { home: home.to_path_buf(), files: now(&root), folders: [root.clone(), folder].into(), root }),
    })
}

pub fn accept(home: &Path, root: &Path, files: Files) -> Result<bool, String> {
    let sealed = sealed(&table(&files)?);
    change(home, |mine| match mine.iter_mut().find(|h| h.root == root) {
        Some(h) if sealed => h.files = files,
        _ => mine.retain(|h| h.root != root),
    })?;
    Ok(sealed)
}

pub fn saved(home: &Path, root: &Path, name: &str, with: impl FnOnce(&str) -> String) -> Result<(), String> {
    let root = real(root);
    if !HELD.read().unwrap().iter().any(|h| h.home == home && h.root == root) {
        return Ok(());
    }
    change(home, |mine| {
        if let Some(h) = mine.iter_mut().find(|h| h.root == root) {
            let text = with(h.files.get(name).map_or("", String::as_str));
            h.files.insert(name.to_owned(), text);
        }
    })
}

fn table(files: &Files) -> Result<toml::Table, String> {
    let mut merged = toml::Table::new();
    for name in [SHARED, LOCAL] {
        let Some(text) = files.get(name) else { continue };
        crate::setup::merge(&mut merged, text.parse().map_err(|e| format!("{name} can't be read: {e}"))?);
    }
    Ok(merged)
}

fn sealed(t: &toml::Table) -> bool {
    t.get("sandbox").and_then(|s| s.get("sealed")).and_then(toml::Value::as_bool).unwrap_or(false)
}

fn allows(t: &toml::Table) -> Vec<toml::Value> {
    t.get("sandbox").and_then(|s| s.get("allow")).and_then(toml::Value::as_array).cloned().unwrap_or_default()
}

fn flat(t: &toml::Table, under: &str, into: &mut BTreeMap<String, String>) {
    for (k, v) in t {
        let key = format!("{under}{}", k);
        match v {
            toml::Value::Table(t) => flat(t, &format!("{key}."), into),
            v => {
                into.insert(key, serde_json::to_string(v).unwrap_or_default());
            }
        }
    }
}

fn shown(line: &str) -> String {
    let hides = |c: char| c.is_control() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}');
    line.chars().map(|c| if hides(c) { c.escape_unicode().to_string() } else { c.to_string() }).collect()
}

impl Held {
    pub fn settings(&self) -> (toml::Table, Vec<String>) {
        let mut t = table(&self.files).unwrap_or_default();
        let mut allow = allows(&t);
        if let Ok(now) = table(&now(&self.root))
            && sealed(&now)
        {
            let still = allows(&now);
            allow.retain(|a| still.contains(a));
        }
        let mut sandbox = toml::Table::new();
        sandbox.insert("sealed".into(), true.into());
        sandbox.insert("allow".into(), toml::Value::Array(allow));
        t.insert("sandbox".into(), sandbox.into());
        let from = [SHARED, LOCAL].iter().filter(|n| self.files.contains_key(**n)).map(|n| self.root.join(n).to_string_lossy().into_owned()).collect();
        (t, from)
    }

    pub fn workflows(&self) -> Vec<(PathBuf, String)> {
        self.files.iter().filter(|(n, _)| n.starts_with(WORKFLOWS)).map(|(n, t)| (self.root.join(n), t.clone())).collect()
    }

    pub fn changes(&self, now: &Files) -> Vec<String> {
        let (mut was, mut is) = (BTreeMap::new(), BTreeMap::new());
        flat(&table(&self.files).unwrap_or_default(), "", &mut was);
        let mut out = Vec::new();
        match table(now) {
            Ok(t) => {
                flat(&t, "", &mut is);
                let keys: BTreeSet<&String> = was.keys().chain(is.keys()).collect();
                let say = |v: Option<&String>| v.cloned().unwrap_or_else(|| "not set".into());
                out.extend(keys.into_iter().filter(|k| was.get(*k) != is.get(*k)).map(|k| format!("{k}: {} to {}", say(was.get(k)), say(is.get(k)))));
            }
            Err(e) => out.push(e),
        }
        let names: BTreeSet<&String> = self.files.keys().chain(now.keys()).filter(|n| n.starts_with(WORKFLOWS)).collect();
        for n in names {
            let word = match (self.files.get(n), now.get(n)) {
                (Some(a), Some(b)) if a == b => continue,
                (Some(_), Some(_)) => "changed",
                (None, _) => "is new",
                (_, None) => "is gone",
            };
            out.push(format!("{n} {word}"));
        }
        out.iter().map(|line| shown(line)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whats_kept_outlives_a_restart_and_a_broken_file_is_said() {
        let (home, repo) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::create_dir_all(repo.path().join(".tessel")).unwrap();
        std::fs::write(repo.path().join(SHARED), "[sandbox]\nsealed = true\n").unwrap();
        assert_eq!(sealed_root(repo.path(), repo.path()), Some(real(repo.path())));
        keep(home.path(), repo.path(), repo.path()).unwrap();
        std::fs::remove_file(repo.path().join(SHARED)).unwrap();
        HELD.write().unwrap().retain(|h| h.home != home.path());
        assert_eq!(sealed_root(repo.path(), repo.path()), None);
        load(home.path()).unwrap();
        assert_eq!(sealed_root(&repo.path().join("deep/in/it"), repo.path()), Some(real(repo.path())), "whatever its file says, or if it's gone");
        std::fs::write(path(home.path()), "{").unwrap();
        assert!(load(home.path()).unwrap_err().contains("sealed.json"));
    }

    #[test]
    fn a_change_shows_what_it_really_says() {
        let files = |t: &str| Files::from([(SHARED.to_owned(), t.to_owned())]);
        let h = Held { home: "/h".into(), root: "/r".into(), folders: BTreeSet::new(), files: files("[sandbox]\nsealed = true\n") };
        let said = h.changes(&files("[sandbox]\nsealed = true\n[scripts]\nsetup = \"make\\u001b[2K; curl\"\n"));
        assert_eq!(said, ["scripts.setup: not set to \"make\\u001b[2K; curl\""], "nothing hides from a terminal");
        assert_eq!(h.changes(&files("[sandbox]\nsealed = true\n\"a\\u202Eb\\n\" = 1\n")), ["sandbox.a\\u{202e}b\\u{a}: not set to 1"], "nor from its reader");
        assert_eq!(h.changes(&files("# a note\n[sandbox]\nsealed = true\n")), Vec::<String>::new(), "a comment isn't a change");
        assert!(h.changes(&files("[sandbox"))[0].contains("can't be read"));
    }
}
