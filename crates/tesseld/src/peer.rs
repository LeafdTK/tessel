use std::collections::{HashMap, HashSet};
use tessel_proto::SessionId;

const DEEPEST: usize = 64;
const SAME_START_SECS: u64 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Who {
    Person,
    Terminal,
    Agent,
    Unknown,
}

#[derive(Debug, Default)]
pub struct Known {
    pub daemon: i32,
    pub agents: HashSet<i32>,
    pub terms: HashMap<i32, bool>,
    pub seen: HashMap<i32, u64>,
    pub claude_started_daemon: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Proc {
    pub parent: i32,
    pub started: Option<u64>,
    pub env: Vec<String>,
    pub app: bool,
}

impl Proc {
    fn has(&self, names: &[&str]) -> bool {
        self.env.iter().any(|e| e.split_once('=').is_some_and(|(k, _)| names.contains(&k)))
    }
}

impl Who {
    pub fn is_person(self, client: &str) -> bool {
        match self {
            Who::Person => !client.ends_with("-agent") && !client.ends_with("-mcp"),
            Who::Terminal => !client.ends_with("-mcp"),
            Who::Agent | Who::Unknown => false,
        }
    }
}

pub fn who(peer: Option<i32>, known: &Known, look: impl Fn(i32) -> Option<Proc>) -> Who {
    let Some(peer) = peer.filter(|p| *p > 0) else { return Who::Unknown };
    if peer == known.daemon {
        return Who::Person;
    }
    let (mut tessels, mut claudes) = (false, false);
    let mut pid = peer;
    for _ in 0..DEEPEST {
        if pid <= 1 {
            return if tessels || claudes { Who::Agent } else { Who::Person };
        }
        if pid == known.daemon || known.agents.contains(&pid) {
            return Who::Agent;
        }
        let Some(p) = look(pid) else { return Who::Unknown };
        if known.seen.get(&pid).is_some_and(|at| p.started.is_none_or(|s| s.abs_diff(*at) <= SAME_START_SECS)) {
            return Who::Agent;
        }
        if pid == peer && p.env.is_empty() {
            return Who::Unknown;
        }
        let opened_app = pid == peer && p.app && p.parent == 1;
        if !opened_app {
            claudes |= p.has(&["CLAUDECODE"]);
            tessels |= p.has(&["TESSEL_SESSION", "TESSEL_WORKSPACE_PATH"]);
        }
        if let Some(theirs) = known.terms.get(&pid) {
            return if *theirs && (!claudes || known.claude_started_daemon) { Who::Terminal } else { Who::Agent };
        }
        pid = p.parent;
    }
    Who::Unknown
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chat {
    Under(SessionId),
    Says(SessionId),
}

impl Chat {
    pub fn session(self) -> SessionId {
        match self {
            Chat::Under(s) | Chat::Says(s) => s,
        }
    }
}

pub fn chat(peer: Option<i32>, agents: &HashMap<i32, SessionId>, seen: &HashMap<i32, (SessionId, u64)>, look: impl Fn(i32) -> Option<Proc>) -> Option<Chat> {
    let mut pid = peer.filter(|p| *p > 0)?;
    let mut says = None;
    for _ in 0..DEEPEST {
        if let Some(s) = agents.get(&pid) {
            return Some(Chat::Under(*s));
        }
        let Some(p) = look(pid).filter(|_| pid > 1) else { break };
        if let Some((s, _)) = seen.get(&pid).filter(|(_, at)| p.started.is_none_or(|s| s.abs_diff(*at) <= SAME_START_SECS)) {
            return Some(Chat::Under(*s));
        }
        says = p.env.iter().find_map(|e| e.strip_prefix("TESSEL_SESSION=")?.parse().ok()).or(says);
        pid = p.parent;
    }
    says.map(Chat::Says)
}

#[cfg(target_os = "macos")]
pub fn look(pid: i32) -> Option<Proc> {
    const SHORT_INFO: libc::c_int = 13;
    let mut short = [0u32; 16];
    let size = std::mem::size_of_val(&short) as libc::c_int;
    if unsafe { libc::proc_pidinfo(pid, SHORT_INFO, 0, short.as_mut_ptr().cast(), size) } != size {
        return None;
    }
    let mut full: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    let got = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&mut full as *mut libc::proc_bsdinfo).cast(), size) };
    let mut path = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    let n = unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
    path.truncate(n.max(0) as usize);
    Some(Proc {
        parent: short[1] as i32,
        started: (got == size).then_some(full.pbi_start_tvsec),
        env: crate::procs::args_env(pid).map(|(_, env)| env).unwrap_or_default(),
        app: String::from_utf8_lossy(&path).contains(".app/Contents/MacOS/"),
    })
}

#[cfg(not(target_os = "macos"))]
pub fn look(pid: i32) -> Option<Proc> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let fields: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
    let booted = std::fs::read_to_string("/proc/stat").ok().and_then(|s| s.lines().find_map(|l| l.strip_prefix("btime ").and_then(|b| b.trim().parse::<u64>().ok())));
    let hertz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as u64;
    let ticks = fields.get(19).and_then(|t| t.parse::<u64>().ok());
    Some(Proc {
        parent: fields.get(1)?.parse().ok()?,
        started: booted.zip(ticks).map(|(b, t)| b + t / hertz),
        env: crate::procs::args_env(pid).map(|(_, env)| env).unwrap_or_default(),
        app: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAEMON: i32 = 50;

    fn proc(parent: i32, env: &[&str]) -> Proc {
        Proc { parent, started: Some(1000), env: env.iter().map(|e| (*e).to_owned()).collect(), app: false }
    }

    fn ask(known: Known, table: &[(i32, Proc)], peer: i32) -> Who {
        let table: HashMap<i32, Proc> = table.iter().cloned().collect();
        who(Some(peer), &Known { daemon: DAEMON, ..known }, |p| table.get(&p).cloned())
    }

    #[test]
    fn the_app_and_a_shell_of_ones_own_are_the_person() {
        let home = "HOME=/Users/someone";
        let table = [(10, proc(11, &[home])), (11, proc(12, &[])), (12, proc(1, &[home])), (20, Proc { app: true, ..proc(1, &[home, "TESSEL_SESSION=x", "CLAUDECODE=1"]) })];
        assert_eq!(ask(Known::default(), &table, 10), Who::Person);
        assert_eq!(ask(Known::default(), &table, 20), Who::Person, "an agent opened it, but it's the person's window");
        assert_eq!(ask(Known::default(), &table, DAEMON), Who::Person);
    }

    #[test]
    fn whatever_an_agent_starts_is_the_agent() {
        let home = "HOME=/Users/someone";
        let agent = || Known { agents: [30].into(), ..Known::default() };
        let table = [(10, proc(11, &[home])), (11, proc(30, &[])), (30, proc(DAEMON, &[home])), (40, proc(1, &[home, "TESSEL_SESSION=x"])), (41, proc(1, &[home, "CLAUDECODE=1"])), (42, proc(1, &[home])), (43, proc(DAEMON, &[home])), (44, Proc { app: true, ..proc(30, &[home]) })];
        assert_eq!(ask(agent(), &table, 10), Who::Agent, "under it");
        assert_eq!(ask(agent(), &table, 44), Who::Agent, "an app it runs itself");
        assert_eq!(ask(agent(), &table, 40), Who::Agent, "let go of, but still carrying its chat");
        assert_eq!(ask(agent(), &table, 41), Who::Agent, "any Claude Code's command");
        assert_eq!(ask(agent(), &table, 43), Who::Agent, "started by the daemon");
        assert_eq!(ask(Known { seen: [(42, 1001)].into(), ..agent() }, &table, 42), Who::Agent, "seen under it before");
        assert_eq!(ask(Known { seen: [(42, 400)].into(), ..agent() }, &table, 42), Who::Person, "another process with a used pid");
    }

    #[test]
    fn a_terminal_is_whoever_uses_it() {
        let chat = "TESSEL_SESSION=x";
        let table = [(10, proc(60, &["HOME=/h", chat])), (60, proc(DAEMON, &["HOME=/h", chat])), (11, proc(60, &["HOME=/h", chat, "CLAUDECODE=1"]))];
        let term = |theirs, claude_started_daemon| Known { terms: [(60, theirs)].into(), claude_started_daemon, ..Known::default() };
        assert_eq!(ask(term(true, false), &table, 10), Who::Terminal);
        assert_eq!(ask(term(false, false), &table, 10), Who::Agent);
        assert_eq!(ask(term(true, false), &table, 11), Who::Agent, "a claude run in it");
        assert_eq!(ask(term(true, true), &table, 11), Who::Terminal, "everything has it when the daemon does");
    }

    #[test]
    fn a_process_belongs_to_the_chat_its_under_whatever_it_says() {
        let (mine, other) = (SessionId::new(), SessionId::new());
        let claims = |s: SessionId| format!("TESSEL_SESSION={s}");
        let table: HashMap<i32, Proc> = [(10, proc(30, &["HOME=/h", &claims(other)])), (30, proc(DAEMON, &["HOME=/h"])), (40, proc(1, &["HOME=/h", &claims(other)])), (42, proc(1, &["HOME=/h"]))].into();
        let ask = |seen: HashMap<i32, (SessionId, u64)>, peer| chat(Some(peer), &[(30, mine)].into(), &seen, |p| table.get(&p).cloned());
        assert_eq!(ask(HashMap::new(), 10), Some(Chat::Under(mine)));
        assert_eq!(ask(HashMap::new(), 40), Some(Chat::Says(other)), "let go of: its word is all there is");
        assert_eq!(ask([(40, (mine, 1000))].into(), 40), Some(Chat::Under(mine)), "seen under it before");
        assert_eq!(ask([(42, (mine, 400))].into(), 42), None, "another process with a used pid");
        assert_eq!(chat(None, &HashMap::new(), &HashMap::new(), look), None);
    }

    #[test]
    fn a_client_that_says_its_an_agents_is_one_unless_its_in_the_persons_terminal() {
        let person = |who: Who| ["tessel", "tesselctl-agent", "tesselctl-mcp"].map(|c| who.is_person(c));
        assert_eq!(person(Who::Person), [true, false, false], "an agent reaching another machine comes in through its service");
        assert_eq!(person(Who::Terminal), [true, true, false], "tesselctl calls itself that in any chat's terminal");
        assert_eq!(person(Who::Agent), [false; 3]);
        assert_eq!(person(Who::Unknown), [false; 3]);
    }

    #[test]
    fn who_cant_be_told_is_nobody() {
        let table = [(10, proc(11, &["HOME=/h"])), (12, proc(1, &[])), (13, proc(13, &["HOME=/h"]))];
        assert_eq!(ask(Known::default(), &table, 10), Who::Unknown, "its parent is gone");
        assert_eq!(ask(Known::default(), &table, 12), Who::Unknown, "it hides its environment");
        assert_eq!(ask(Known::default(), &table, 13), Who::Unknown, "it goes in a circle");
        assert_eq!(who(None, &Known::default(), look), Who::Unknown);
    }

    #[test]
    fn a_real_process_is_read_from_the_kernel() {
        let mine = look(std::process::id() as i32).unwrap();
        assert_eq!(mine.parent, unsafe { libc::getppid() });
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        assert!(mine.started.is_some_and(|s| s <= now + 1 && s + 86_400 > now), "{:?}", mine.started);
        assert!(!mine.env.is_empty());
        assert!(look(1).is_some(), "someone else's process can still be walked past");
    }
}
