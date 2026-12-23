use serde_yaml_ng::Value as Yaml;
use std::path::{Path, PathBuf};
use tessel_proto::team::{Access, Member, Team, split};
use tessel_proto::{StepDoes, Workflow};

const FILE: &str = "TEAM.yaml";
const MEMORY: &str = "memory.md";
const REMOVED: &str = ".removed";
const FILE_MAX: u64 = 64 * 1024;
const MEMORY_MAX: usize = 60;
const LINE_MAX: usize = 300;
const TOP: [&str; 11] = ["name", "about", "goal", "icon", "kind", "members", "projects", "calls", "access", "runs_a_day", "description"];
const MEMBER_KEYS: [&str; 4] = ["name", "does", "model", "role"];
const ACCESS_KEYS: [&str; 4] = ["servers", "web", "folders", "private"];

struct Ready {
    id: &'static str,
    team: &'static str,
    workflows: &'static [(&'static str, &'static str)],
}

const READY: [Ready; 4] = [
    Ready {
        id: "engineering",
        team: include_str!("../teams/engineering/TEAM.yaml"),
        workflows: &[
            ("checkup", include_str!("../teams/engineering/workflows/checkup.yaml")),
            ("feature", include_str!("../teams/engineering/workflows/feature.yaml")),
            ("fix", include_str!("../teams/engineering/workflows/fix.yaml")),
        ],
    },
    Ready {
        id: "general",
        team: include_str!("../teams/general/TEAM.yaml"),
        workflows: &[("look-into", include_str!("../teams/general/workflows/look-into.yaml")), ("write", include_str!("../teams/general/workflows/write.yaml"))],
    },
    Ready { id: "gdpr", team: include_str!("../teams/gdpr/TEAM.yaml"), workflows: &[("requests", include_str!("../teams/gdpr/workflows/requests.yaml"))] },
    Ready { id: "deadlines", team: include_str!("../teams/deadlines/TEAM.yaml"), workflows: &[("morning", include_str!("../teams/deadlines/workflows/morning.yaml"))] },
];

pub fn dir(home: &Path) -> PathBuf {
    home.join("teams")
}

pub fn works_in(id: &str) -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    home.join("tessel").join("teams").join(id)
}

fn good_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 40 && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-') && !id.starts_with('-')
}

fn plain_file(p: &Path) -> Option<String> {
    let meta = std::fs::symlink_metadata(p).ok()?;
    if !meta.is_file() || meta.len() > FILE_MAX { None } else { std::fs::read_to_string(p).ok() }
}

fn text(v: &Yaml) -> String {
    match v {
        Yaml::String(s) => s.split_whitespace().collect::<Vec<_>>().join(" "),
        Yaml::Number(n) => n.to_string(),
        Yaml::Bool(b) => b.to_string(),
        _ => String::new(),
    }
}

fn list(v: &Yaml) -> Vec<String> {
    match v {
        Yaml::Sequence(items) => items.iter().map(text).filter(|s| !s.is_empty()).collect(),
        other => Some(text(other)).filter(|s| !s.is_empty()).into_iter().collect(),
    }
}

fn members(v: &Yaml, problems: &mut Vec<String>) -> Vec<Member> {
    let Yaml::Sequence(items) = v else {
        problems.push("members is a list: each has a name and what it does".into());
        return Vec::new();
    };
    let mut out: Vec<Member> = Vec::new();
    for item in items {
        let mut m = Member::default();
        match item {
            Yaml::Mapping(map) => {
                for (k, v) in map {
                    match text(k).as_str() {
                        "name" => m.name = text(v),
                        "does" => m.does = text(v),
                        "model" => m.model = Some(text(v)).filter(|t| !t.is_empty()),
                        "role" => m.role = Some(text(v)).filter(|t| !t.is_empty()),
                        other => problems.push(format!("\"{other}\" isn't something a member has. it has: {}", MEMBER_KEYS.join(", "))),
                    }
                }
            }
            other => m.name = text(other),
        }
        if m.name.is_empty() {
            problems.push("a member has no name".into());
        } else if out.iter().any(|o| o.name.eq_ignore_ascii_case(&m.name)) {
            problems.push(format!("two members are called {}", m.name));
        } else {
            if let Some(r) = m.role.as_deref().filter(|r| !tessel_proto::ROLES.iter().any(|(id, _, _)| id == r)) {
                problems.push(format!("{}: there's no role {r}. roles: {}", m.name, tessel_proto::ROLES.map(|r| r.0).join(", ")));
            }
            out.push(m);
        }
    }
    out
}

fn access(v: &Yaml, problems: &mut Vec<String>) -> Access {
    let mut out = Access::default();
    let Yaml::Mapping(map) = v else {
        problems.push("access says what the team can reach: servers, web, folders, private".into());
        return out;
    };
    let flag = |k: &str, v: &Yaml, problems: &mut Vec<String>| {
        v.as_bool().unwrap_or_else(|| {
            problems.push(format!("access.{k} is true or false"));
            k == "private"
        })
    };
    for (k, v) in map {
        match text(k).as_str() {
            "servers" => match v {
                Yaml::Mapping(s) => out.servers.extend(s.iter().map(|(k, v)| (text(k), list(v)))),
                other => out.servers.extend(list(other).into_iter().map(|s| (s, Vec::new()))),
            },
            "web" => out.web = flag("web", v, problems),
            "private" => out.private = flag("private", v, problems),
            "folders" => out.folders = list(v),
            other => problems.push(format!("access has no \"{other}\". it has: {}", ACCESS_KEYS.join(", "))),
        }
    }
    if out.private && out.web {
        problems.push("a private team can't use the web: take one of the two out".into());
    }
    out
}

pub fn parse(id: &str, yaml: &str) -> Result<Team, String> {
    let doc: Yaml = serde_yaml_ng::from_str(yaml).map_err(|e| e.to_string())?;
    let Yaml::Mapping(top) = doc else { return Err("a team is a set of keys: name, about, members…".into()) };
    let mut t = Team { id: id.to_owned(), folder: works_in(id).to_string_lossy().into_owned(), ..Default::default() };
    let mut problems = Vec::new();
    for (k, v) in &top {
        match text(k).as_str() {
            "name" => t.name = text(v),
            "about" | "description" => t.about = text(v),
            "goal" => t.goal = text(v),
            "icon" => t.icon = Some(text(v)).filter(|s| !s.is_empty()),
            "kind" => t.kind = Some(text(v)).filter(|s| !s.is_empty()),
            "members" => t.members = members(v, &mut problems),
            "projects" => t.projects = list(v),
            "calls" => t.calls = list(v),
            "access" => t.access = Some(access(v, &mut problems)),
            "runs_a_day" => match v.as_u64().filter(|n| (1..=1000).contains(n)) {
                Some(n) => t.runs_a_day = Some(n as u32),
                None => problems.push("runs_a_day is a number, 1 or more".into()),
            },
            other => problems.push(format!("\"{other}\" isn't something a team has. it has: {}", TOP[..10].join(", "))),
        }
    }
    if t.name.is_empty() {
        t.name = id.replace('-', " ");
    }
    t.problems = problems;
    Ok(t)
}

fn settle(t: &mut Team) {
    for w in &t.workflows {
        let name = &w.name;
        t.problems.extend(w.problems.iter().map(|p| format!("{name}: {p}")));
        for s in &w.steps {
            if let Some(by) = s.by.as_deref().filter(|b| !t.members.iter().any(|m| m.name.eq_ignore_ascii_case(b))) {
                t.problems.push(format!("{name}: step \"{}\" is for {by}, who isn't in the team", s.name));
            }
            if let StepDoes::Call(to) = &s.does
                && !t.calls.iter().any(|c| c == to || split(to).is_some_and(|(team, _)| c == team))
            {
                t.problems.push(format!("{name}: it calls {to}, which isn't in the team's calls"));
            }
            if t.access.is_some() && matches!(s.does, StepDoes::Shell(_)) {
                t.problems.push(format!("{name}: step \"{}\" runs a command, which a team with limits can't", s.name));
            }
        }
    }
    t.problems.dedup();
}

fn workflow(team: &str, stem: &str, path: &str, yaml: &str) -> Workflow {
    let id = format!("{team}/{stem}");
    crate::workflow::parse(&id, path, yaml).unwrap_or_else(|e| Workflow { id, path: path.to_owned(), name: stem.replace(['-', '_'], " "), problems: vec![format!("it can't be read: {e}")], ..Default::default() })
}

pub fn memory(home: &Path, id: &str) -> Vec<String> {
    plain_file(&dir(home).join(id).join(MEMORY)).unwrap_or_default().lines().filter_map(|l| l.trim().strip_prefix("- ")).map(str::to_owned).take(MEMORY_MAX).collect()
}

pub fn load(home: &Path, id: &str) -> Option<Team> {
    if !good_id(id) {
        return None;
    }
    let at = dir(home).join(id);
    let yaml = plain_file(&at.join(FILE))?;
    let mut t = parse(id, &yaml).unwrap_or_else(|e| Team {
        id: id.to_owned(),
        name: id.replace('-', " "),
        access: Some(Access { private: true, ..Default::default() }),
        problems: vec![format!("it can't be read: {e}")],
        ..Default::default()
    });
    let mut files: Vec<PathBuf> = std::fs::read_dir(at.join("workflows")).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "yaml" || e == "yml")).collect();
    files.sort();
    for f in files {
        let stem = f.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        if let Some(yaml) = plain_file(&f) {
            t.workflows.push(workflow(id, &stem, &f.to_string_lossy(), &yaml));
        }
    }
    t.memory = memory(home, id);
    settle(&mut t);
    Some(t)
}

pub fn all(home: &Path) -> Vec<Team> {
    let mut ids: Vec<String> = std::fs::read_dir(dir(home)).into_iter().flatten().flatten().filter(|e| e.path().join(FILE).is_file()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    ids.sort();
    ids.iter().filter_map(|id| load(home, id)).collect()
}

fn ready(r: &Ready) -> Team {
    let mut t = parse(r.id, r.team).unwrap_or_default();
    t.workflows = r.workflows.iter().map(|(stem, yaml)| workflow(r.id, stem, "", yaml)).collect();
    settle(&mut t);
    t
}

pub fn shelf() -> Vec<Team> {
    READY.iter().map(ready).collect()
}

pub fn workflow_named(home: &Path, id: &str) -> Option<Workflow> {
    let (team, _) = split(id)?;
    load(home, team)?.workflows.into_iter().find(|w| w.id == id)
}

pub fn triggered(home: &Path) -> Vec<Workflow> {
    all(home).into_iter().filter(|t| t.problems.is_empty()).flat_map(|t| t.workflows).filter(|w| !w.on.is_empty()).collect()
}

fn put(p: &Path, text: &str) -> Result<(), String> {
    std::fs::write(p, text).map_err(|e| format!("{}: {e}", p.display()))
}

pub fn add(home: &Path, id: &str) -> Result<String, String> {
    let r = READY.iter().find(|r| r.id == id).ok_or_else(|| format!("there's no ready-made team called {id}"))?;
    let at = dir(home).join(r.id);
    if at.join(FILE).exists() {
        return Err(format!("{} is already here", ready(r).name));
    }
    let flows = at.join("workflows");
    std::fs::create_dir_all(&flows).map_err(|e| format!("{}: {e}", flows.display()))?;
    for (stem, yaml) in r.workflows {
        put(&flows.join(format!("{stem}.yaml")), yaml)?;
    }
    put(&at.join(FILE), r.team)?;
    Ok(r.id.to_owned())
}

pub fn save(home: &Path, id: &str, yaml: &str) -> Result<String, String> {
    if !good_id(id) {
        return Err("a team's id is lowercase letters, digits and dashes".into());
    }
    let t = parse(id, yaml)?;
    if !t.problems.is_empty() {
        return Err(t.problems.join("; "));
    }
    let at = dir(home).join(id);
    std::fs::create_dir_all(at.join("workflows")).map_err(|e| format!("{}: {e}", at.display()))?;
    put(&at.join(FILE), yaml)?;
    Ok(id.to_owned())
}

pub fn remove(home: &Path, id: &str) -> Result<(), String> {
    let at = dir(home).join(id);
    if !good_id(id) || !at.join(FILE).is_file() {
        return Err(format!("there's no team called {id}"));
    }
    let kept = dir(home).join(REMOVED);
    std::fs::create_dir_all(&kept).map_err(|e| format!("{}: {e}", kept.display()))?;
    let to = kept.join(format!("{id}-{}", uuid::Uuid::new_v4().simple()));
    std::fs::rename(&at, &to).map_err(|e| format!("{}: {e}", at.display()))
}

pub fn remember(home: &Path, id: &str, said: &str, forget: bool) -> Result<(), String> {
    let at = dir(home).join(id);
    if !good_id(id) || !at.join(FILE).is_file() {
        return Err(format!("there's no team called {id}"));
    }
    let line: String = said.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(LINE_MAX).collect();
    if line.is_empty() {
        return Err("there's nothing to remember".into());
    }
    let mut lines = memory(home, id);
    if forget {
        lines.retain(|l| *l != line);
    } else if !lines.contains(&line) {
        if lines.len() >= MEMORY_MAX {
            return Err(format!("it remembers {MEMORY_MAX} things already: take one out first"));
        }
        lines.push(line);
    }
    put(&at.join(MEMORY), &lines.iter().map(|l| format!("- {l}\n")).collect::<String>())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ready_made_teams_are_whole() {
        let shelf = shelf();
        assert_eq!(shelf.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), ["engineering", "general", "gdpr", "deadlines"]);
        for t in &shelf {
            assert!(t.problems.is_empty(), "{}: {:?}", t.name, t.problems);
            assert!(!t.members.is_empty() && !t.workflows.is_empty() && !t.goal.is_empty() && !t.about.is_empty(), "{}", t.name);
            for c in t.calls.iter().filter(|c| c.contains('/')) {
                assert!(shelf.iter().flat_map(|o| &o.workflows).any(|w| w.id == *c), "{} calls {c}, which isn't there", t.name);
            }
        }
        let gdpr = &shelf[2];
        assert!(gdpr.private() && gdpr.access.as_ref().is_some_and(|a| !a.web && a.servers.is_empty()));
        assert!(shelf[3].may_call("gdpr/requests"));
        assert_eq!(shelf[0].access, None);
    }

    #[test]
    fn a_team_is_added_changed_remembered_and_taken_away() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        assert!(all(home).is_empty());
        add(home, "gdpr").unwrap();
        assert!(add(home, "gdpr").unwrap_err().contains("already here"));
        assert!(add(home, "nope").is_err());
        let t = load(home, "gdpr").unwrap();
        assert!(t.problems.is_empty(), "{:?}", t.problems);
        assert_eq!(t.workflows[0].id, "gdpr/requests");
        assert_eq!(workflow_named(home, "gdpr/requests").unwrap().name, "Answer requests");
        assert!(workflow_named(home, "gdpr/../gdpr/requests").is_none());
        remember(home, "gdpr", "  Customers are  in the old shop too ", false).unwrap();
        remember(home, "gdpr", "Customers are in the old shop too", false).unwrap();
        assert_eq!(load(home, "gdpr").unwrap().memory, ["Customers are in the old shop too"]);
        remember(home, "gdpr", "Customers are in the old shop too", true).unwrap();
        assert!(load(home, "gdpr").unwrap().memory.is_empty());
        assert!(save(home, "gdpr", "name: X\naccess: { private: true, web: true }").unwrap_err().contains("can't use the web"));
        assert!(save(home, "../x", "name: X").is_err());
        save(home, "gdpr", "name: Privacy\nmembers: [Reader]").unwrap();
        let t = load(home, "gdpr").unwrap();
        assert_eq!(t.name, "Privacy");
        assert!(t.problems.iter().any(|p| p.contains("Finder, who isn't in the team")), "{:?}", t.problems);
        remove(home, "gdpr").unwrap();
        assert!(all(home).is_empty());
        assert_eq!(std::fs::read_dir(dir(home).join(REMOVED)).unwrap().count(), 1, "what was there is kept aside");
    }

    #[test]
    fn a_team_that_cannot_be_read_gets_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let at = dir(tmp.path()).join("odd");
        std::fs::create_dir_all(&at).unwrap();
        std::fs::write(at.join(FILE), "name: [unclosed").unwrap();
        let t = load(tmp.path(), "odd").unwrap();
        assert!(t.private(), "limits it can't read are the strictest ones");
        assert!(t.problems[0].starts_with("it can't be read"));
        assert!(triggered(tmp.path()).is_empty());
        let odd = parse("x", "name: X\naccess: { private: maybe }").unwrap();
        assert!(odd.private() && !odd.problems.is_empty());
    }

    #[test]
    fn a_limited_team_runs_no_commands() {
        let mut t = parse("x", "name: X\nmembers: [A]\ncalls: [general]\naccess: { servers: { mail: [search] }, folders: [~/legal] }").unwrap();
        assert_eq!(t.access.as_ref().unwrap().servers["mail"], ["search"]);
        t.workflows = vec![workflow("x", "a", "", "name: A\nsteps:\n  - shell: ls\n  - call: general/write\n  - call: gdpr/requests\n  - prompt: hi\n    by: B")];
        settle(&mut t);
        let all = t.problems.join("\n");
        assert!(all.contains("runs a command"), "{all}");
        assert!(all.contains("calls gdpr/requests") && !all.contains("calls general/write"), "{all}");
        assert!(all.contains("is for B"), "{all}");
    }
}
