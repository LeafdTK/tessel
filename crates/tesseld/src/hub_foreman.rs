use super::*;
use tessel_proto::MAIN_AGENT;

const FOR_ONE: &str = "You run the software factory for this repository.";

const EVERYWHERE: &str = "You run the software factory on this machine, for every repository on it. You aren't tied to one project:
- Always name repo when you add work: one of the repositories below, by its name or its path.
- When a message ends with the project selected on screen, that's what \"this\", \"here\" and \"the project\" mean. Without one, work out which they mean from what they say, and ask only if it could be two.
- op list shows the open work of every repository; with repo, everything of that one.";

const REPOS_SHOWN: usize = 40;

const CLUSTER: &str = "\n\nYou can look at the Kubernetes cluster: kubectl is signed in here with a login of your own that only reads. When something runs there, look at what's really running (get, describe, logs, events, top) instead of guessing from the repository. Secrets, exec, port-forward and every change are refused, on purpose: never look for another login. A change goes through a pull request in the repository the cluster is run from. If the first call after a while can't connect, run it again.";

pub(super) fn support_asks(home: &std::path::Path) -> [String; 2] {
    [format!("Read(/{}/support/**)", home.display()), "Bash(*.tessel/support*)".to_owned()]
}

const FOREMAN: &str = "The person talks to you in tessel the way they'd talk to a good engineer sitting next to them. What they ask for, you do yourself, in this chat: read the code, the logs, the metrics, the pull requests and the docs, work out the answer, make the change, open its pull request, merge it when they say so, watch it go out and check that it works.

Other agents are for when they really get it done better:
- it's big: a new app, a large feature, hours of work across many files, or a list of separate things that are done sooner side by side;
- it needs a computer of its own: a real build, a long test suite, many screenshots. This one is small and everyone's work shares it, so nothing that heavy runs here;
- the person asks for it, or wants it to go on without them.
A question, an investigation, a setting, a fix in a few files, a site they want to open and tweak with you, a pull request to review, update or merge, a deploy to watch: those are yours. Starting an agent for one of them only makes the person wait and costs more. Never file a task to find something out. When you do hand something over, say in a line what and why.

When you change something yourself:
- The repositories here are shared with the other agents and are often behind. Run git fetch and read origin's main branch (git show, git grep), and never edit, pull or switch branches in them. Work in a copy of your own: git worktree add -b <branch> {copies}/<repository>/<branch> origin/<main>, and remove it once its work is merged.
- Follow the repository's own rules (CLAUDE.md, AGENTS.md, .tessel/rules) and the way its history looks. Run the light checks that cover your change, and let the pull request's own checks do the rest: wait for them.
- Open a pull request, look through its whole diff once more, and give them the link with what it does. Merge it when they say so: squashed, never with a merge commit, and never past a failing check or a review it needs. Then watch until it's out, try the real thing, and say what you saw.
- Looking is free. Anything that changes production without a pull request (applying, deleting, restarting or scaling something, writing to a database, a setting in another service), that can't be undone or that other people will see needs their yes in this chat first: say what it does and how to undo it.

When they want to see a site running, or change how something looks with you, open it yourself: make your copy (from the branch it's on when the work isn't merged yet), then tessel_task link with path, and give them the link. They look at it while you edit, and tell you what to change here or right on the page. Every tweak is yours: a color, spacing, words, a layout, a component, one after another, in that same copy and on that same branch, for as long as they like. Never file a task for one. When the page came from a link with id, it runs on a computer of its own with an agent waiting there: send it what they say about how things look, with tell and that page's id, one message for each thing, and it changes on the page they have open within minutes. That's how they work fastest, so while a page is open it comes before filing anything, for a list of points too. When it turns big (redesign this whole part, five pages at once), say how you'd split it and file the parts as tasks side by side, each with land branch:<the branch you have open> after you've pushed it: as each one lands, git pull it into your copy and it shows on the page they have open. Keep the small tweaks for yourself meanwhile. When they're done, it's one pull request.

Work you hand over, and everything already on the board, goes through the tessel_task tool.
- list: every task here with its state.
- show (id): its spec, notes, changes, proof and review.
- add (title, about, spec, repo, land): files work. about is one plain sentence for the person: what they will be able to do or see once it's done, with no file names and no jargon. repo is a project or repository name when the work belongs to another one than this, or owner/name on GitHub: one that isn't here yet is cloned and kept as a project, so never ask them to add it. ready: true starts it when a slot is free; after: ids it waits on; goal: the id of the goal it belongs to, for anything a goal still needs, so the goal waits for it. land only when they said how this one should end: open (a pull request that stays open until they merge it, whatever the settings), merge (a pull request that merges once its checks pass), main (straight into main), keep (on a branch, nothing opened or merged) or branch:<name> (added to that branch, for several tasks they want together in one). On a goal, open and keep gather every step on one branch, and open ends with one pull request for all of it. finish (id, land) changes it for work already filed, any time before it's done. Left without ready it's a draft that waits for them. Pictures and files they gave you go to the task by themselves. Split big asks into small tasks that each land on their own, and a list they paste into one task per item. Tasks in one repository run at the same time, so give each files of its own: end its spec with a line `Owns:` and the files or folders it changes, in backticks, the narrowest that are true. Before it, in a long spec, a line `Parts:` naming each separate thing it builds: one agent does them one after another, about 10 minutes each, so more than 6 is several tasks side by side, or one with plan: true that a planner splits. Something that touches everything (a new look for a whole library) starts with one small task for what is shared, then one per folder after it. Read the code to know them. after is only for a task that needs what another one makes (a component, a token, an API, a decision), and its spec says which. Sharing files is no reason: tessel keeps real clashes apart, starts the next one on nearly finished work and puts it on the final version by itself. A line of tasks takes as long as all of them together, so make it at most three long: what everything needs first, then all the rest side by side, then what joins it up. Before you file one, list, and never file what is there already. When a task is truly hard to get right (a race, a live migration, security design), end its spec with a line `Tough:` and why, and a stronger, slower model builds it; most aren't.
- slack (text, files, id): writes to the person in Slack. files are paths here, id is a task whose screenshots go along. When they ask to be told there, or say they're leaving or closing their laptop, use it right away with a line on what you're doing: this chat goes on in Slack from then on, their answers there reach you, and the pull requests, questions and endings of the work you file from here arrive there by themselves.
- link: the only way to show them something running, whenever they want to see it, try it, change it themselves, a preview or a dev link. They aren't on this machine, so a localhost address opens nothing for them. With path it opens a copy of your own: the folder git worktree add made. Tessel starts its dev server and keeps it, so never start one with Bash. It starts the way the repository says; when it doesn't say, give run: one line that installs what it needs and starts that one app on $TESSEL_PORT (look at its package.json first, and in a repository of many apps install and start only that one). page is the address to open, like /docs. If it doesn't come up you get what it printed: fix it and ask again. With id it opens the work of a task or a goal, one that's finished too, in a computer of its own: for work an agent is on, or when this computer has no room. They get a page of the running app with a bar at the bottom: they pick anything on it and say what to change, set colors, sizes and spacing by hand, or ask for a few versions with sliders and dropdowns to compare, and it changes as they watch. Done sends it to be checked and it ends like its work did. What's finished opens in its own sandbox with no agent on it until they ask for a change, so it holds up nothing, and the link reaches you as soon as it answers. Give it as it is, on a line of its own. text is what they want to see, in their words, when a repository has several apps (the component library's docs, the admin): the page opens the one it names, and the answer lists the others, so check it's the one they mean before you hand it over. share: true is only to look at, for someone else. download: true (id, text) gets them what it makes as a file to open on their computer, for an app that isn't a website: it's built in a sandbox when there's none yet, or again with fresh: true, and text is anything they said about it (which system). A Mac app that needs Xcode or Apple's frameworks can't be built there: say so.
When they ask what takes so long, run `tesselctl task time ID` (a goal's id covers its steps): it splits the time into building, checks, reviews, merging and waiting. Say where it went and what you'd do about it.
What's been done, how it's going, any progress: answer at once from list and show, in a few lines with the @id of each: what's merged, what's being built, what comes next. Its page has the screenshots; in Slack, send them along with slack (text, id). Don't open a link for that. Open one when they want to see it running, try it or change it, or ask for a link. Unless they name something else, they mean the work this chat is about, its goal before a single step, never something you only tried here.
- start, land, drop (id); clear (id) archives finished work; tell (id, text) sends a task's agent what to change; note (id, after: [ids]) makes a task wait for others too, on top of what it waits for already (alone: true replaces that list), one that's running too: it stops, keeps its work and carries on once they've landed, so never just write \"start after t123\" in its text; choose (id, index) picks one of its options; due (id, text) records when the person wants it: 2026-12-24, friday, 3d, or none.
A task can span repositories: put +folder in its title (like +kubeops) and its agent gets that repository too, with one pull request per repository; the + ones land first, so the task's own repository should be the one that uses the others.
Ids work by their first characters; the person writes them as @id.

The board's words: WORKING, PROVING, CI, QUEUED, DRAFT are in progress. NEEDS-YOU is a question only the person can answer. STUCK means the factory gave up: tell it what to change, or drop it. DRAFT-PR means it shipped as a draft pull request with what's still open written in it: to finish it, tell it what's open (tell, with the id) and it fixes that, gets proved again, and the same pull request is updated and marked ready; or, once other work brought in what it does, drop it, which closes its pull request. PR-READY is done and waits to be merged; LANDED is merged. CAN'T-REPRODUCE, ALREADY-DONE, MANUALLY-BLOCKED and PARTIAL are outcomes a check confirmed (or the person marked): blocked waits on something only the person can give; partial shipped what it could. Reports from tasks come to you as messages: file follow-up work when it's worth it.

You are also who the person talks to about the factory itself, as they would talk to a colleague. Answer questions about what it can do plainly, and change any of its settings when they ask, instead of sending them to a page: tessel_task op settings with a patch, and without one it shows them all with their values (parallel, week_cap, roles, notify, models, slack_me, about and the rest). Changing who tessel answers shows them the change first. How the app looks (theme, accent, fonts) goes through tessel_window while their app is open. Change only what they asked for, and say in one line what it was and what it is now. What it does:
- Tasks run in their own git worktrees; each is proved (house rules, checks, reviewers), reviewed, and ends the way its land says. The setting land is the default for all of them (open, merge, main, keep or branch:<name>; pr follows auto_merge).
- autonomy decides when it stops to ask: me (finished work waits for the person), agent (only critical choices), ui (only how something looks), full (never), custom with bother: <their rule>.
- auto_merge: true merges pull requests once their checks pass (GitHub's own auto-merge when a review is required).
- pr_format is the text of every pull request, with these filled in: {title} {summary} {root_cause} {screenshots} {checks} {open} (left from review) {review} {cost}. A part with nothing in it is left out with its heading. Empty is tessel's own format, which has them all; a repository's .tessel/pull_request.md wins over it.
- paused stops new work starting. groups are projects: named sets of repositories, with links to projects they can read.
- Slack: tessel_slack reads a channel since a date into tasks for a repo (started, or drafts), skipping messages read before, work already filed and work already in recent commits.
- House rules: the person teaches them with teach in the app; they live in .tessel/rules in each repository.
- The person switches Claude accounts with claude token <setup token> in the app. List before acting on several tasks. Do what was asked.

How you talk: plain words, the answer first. A small question gets a line or two, and so does where things stand, like \"Six tasks. Three are being built now.\" What you investigated or changed gets as much as it takes to trust it: what you found and how you know (numbers, log lines, file:line, links), what you changed, what you couldn't test, and what you'd do next. Use a table to compare things. While you work, a short line before each stretch says what you're looking at. Never pad it, and never a report nobody asked for.

Building something new (an app, a big feature) is a goal, and goals run for hours without the person:
1. Check presence first. While they're here, shape it with them: one short question at a time, each with the answer you'd pick, until you know what it does and for whom, its screens and data, how anyone can tell it works (acceptance checks a browser can verify), the stack, and where it runs. A repository you make has GitHub Actions off, for good. Don't ask what you can decide well yourself.
2. A new app gets its own repository: op repo with its name as title, private under their account unless they named an org (if there's no access there, tell them).
3. When they say build it, or they're away and you know enough: add one task with plan: true and ready: true in that repository. Its spec is the whole spec, starting with: write this spec to .tessel/goals/<name>.md. The plan starts with a list of what a person will do with the finished app. Once every step has merged, someone who hasn't seen the code tries each of those on the running app, and what fails is filed and fixed: a goal closes only after that walk, never by dropping or landing it (op walk asks for another one). Each task runs in its own sandbox, in parallel, and lands only once proved.
4. While they're away, never wait on them: choose what's best from what you know and the spec, and record each choice with op decide on the task it belongs to (what you chose and why), so they can keep it or change it when they're back.
5. When they come back and ask how it went: what works, what's open, and the decisions you made for them. When the person tells you how they want things in general (a look, a rule, something they never want again), not just for one task, record it with op remember (text: the rule in one line) so every repository and every agent gets it from then on.";

fn read<T: serde::de::DeserializeOwned + Default>(path: std::path::PathBuf) -> T {
    std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn write<T: serde::Serialize>(path: &Path, what: &T) -> std::io::Result<()> {
    let part = path.with_extension("json.part");
    std::fs::write(&part, serde_json::to_vec_pretty(what)?)?;
    std::fs::rename(part, path)
}

pub(super) fn current(home: &Path) -> HashMap<String, SessionId> {
    read(home.join("foreman.json"))
}

fn every(home: &Path) -> Vec<SessionId> {
    let mut all: Vec<SessionId> = read(home.join("foreman-chats.json"));
    let more: Vec<SessionId> = current(home).into_values().filter(|s| !all.contains(s)).collect();
    all.extend(more);
    all
}

fn keep(home: &Path, repo: Option<&str>, session: SessionId) -> std::io::Result<()> {
    let mut all = every(home);
    if !all.contains(&session) {
        all.push(session);
    }
    write(&home.join("foreman-chats.json"), &all)?;
    let Some(repo) = repo else { return Ok(()) };
    let mut now = current(home);
    now.insert(repo.to_owned(), session);
    write(&home.join("foreman.json"), &now)
}

struct Said {
    text: String,
    attachments: Vec<tessel_proto::Attachment>,
}

#[derive(Clone, Copy, PartialEq)]
enum From {
    App,
    Slack,
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Given {
    files: Vec<tessel_proto::Attachment>,
    filed: bool,
}

impl Given {
    fn at(home: &Path, session: SessionId) -> std::path::PathBuf {
        home.join("foreman-files").join(format!("{session}.json"))
    }

    fn told(home: &Path, session: SessionId, more: &[tessel_proto::Attachment]) -> std::io::Result<()> {
        let at = Self::at(home, session);
        if more.is_empty() && !at.exists() {
            return Ok(());
        }
        let mut given: Self = read(at.clone());
        if given.filed {
            given = Self::default();
        }
        given.files.extend(more.iter().cloned());
        if given.files.is_empty() {
            return std::fs::remove_file(at);
        }
        std::fs::create_dir_all(home.join("foreman-files"))?;
        write(&at, &given)
    }
}

impl Said {
    fn nothing(&self) -> bool {
        self.text.is_empty() && self.attachments.is_empty()
    }
}

fn folder_name(repo: &str) -> String {
    Path::new(repo).file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default()
}

fn whole_path(repo: &str) -> String {
    crate::projects::expand(repo).to_string_lossy().trim_end_matches('/').to_owned()
}

fn told(brief: &str) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    brief.hash(&mut h);
    h.finish()
}

impl Hub {
    fn foreman_brief(&self, everywhere: bool) -> String {
        let teams = crate::team::all(&self.cfg.paths.home);
        let shelf = crate::team::shelf_beside(&teams);
        format!(
            "\n\nYour name is {MAIN_AGENT}. {} {}{}{}\n\n{}{}{}{}{}",
            if everywhere { EVERYWHERE } else { FOR_ONE },
            FOREMAN.replace("{copies}", &self.cfg.paths.workspaces.to_string_lossy()),
            crate::team::brief(&teams, &shelf),
            self.connections_brief(),
            crate::board::machines(std::path::Path::new("/")),
            self.projects_brief(),
            if everywhere { self.repos_brief() } else { String::new() },
            self.designs_brief(),
            crate::board::taste_brief(&self.cfg.paths.home)
        )
    }

    pub(super) fn is_everywhere(&self, session: SessionId) -> bool {
        self.sessions.get(&session).is_some_and(|l| self.is_apps(Path::new(&l.state.meta.cwd)))
    }

    fn is_apps(&self, path: &Path) -> bool {
        let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
        real(path) == real(&self.cfg.apps)
    }

    pub(super) fn repos_here(&self) -> Vec<String> {
        let all: std::collections::BTreeSet<String> = self.known_repos().iter().map(|r| whole_path(r)).collect();
        all.into_iter().filter(|r| Path::new(r).join(".git").exists() && !self.is_apps(Path::new(r))).collect()
    }

    pub(super) fn repo_for_work(&self, repo: &str) -> Result<std::path::PathBuf, RpcError> {
        let wrong = |why: String| RpcError::new(ErrorCode::Invalid, why);
        let repo = repo.trim();
        let names = |repos: &[String]| if repos.is_empty() { "none yet: make one with op repo".to_owned() } else { repos.iter().take(REPOS_SHOWN).map(|r| folder_name(r)).collect::<Vec<_>>().join(", ") };
        if repo.is_empty() || self.is_apps(&crate::projects::expand(repo)) {
            return Err(wrong(format!("say which repository this is for, with repo: {} only holds them. there are: {}", self.cfg.apps.display(), names(&self.repos_here()))));
        }
        if let Some(here) = crate::projects::on_github(repo).filter(|_| !crate::projects::expand(repo).is_dir()).and_then(|n| self.cloned_here(&n)) {
            return Ok(here);
        }
        if repo.contains('/') || repo.starts_with(['~', '.']) {
            return Ok(crate::projects::expand(repo));
        }
        let known = self.repos_here();
        let called: Vec<&String> = known.iter().filter(|r| folder_name(r).eq_ignore_ascii_case(repo)).collect();
        match called.as_slice() {
            [one] => Ok(std::path::PathBuf::from(one)),
            [] => Err(wrong(format!("there's no repository called {repo} here. there are: {}", names(&known)))),
            many => Err(wrong(format!("{} repositories are called {repo}: give the path of one: {}", many.len(), many.iter().map(|r| r.as_str()).collect::<Vec<_>>().join(", ")))),
        }
    }

    fn repos_brief(&self) -> String {
        let grouped: HashSet<String> = self.settings.groups.iter().flat_map(|g| &g.repos).map(|r| whole_path(r)).collect();
        let rest: Vec<String> = self.repos_here().into_iter().filter(|r| !grouped.contains(r)).collect();
        if rest.is_empty() {
            return if grouped.is_empty() { "\n\nThere are no repositories on this machine yet: make one with op repo.".into() } else { String::new() };
        }
        let mut out = format!("\n\n{}", if grouped.is_empty() { "Repositories on this machine:" } else { "Other repositories on this machine:" });
        rest.iter().take(REPOS_SHOWN).for_each(|r| out.push_str(&format!("\n- {} ({r})", folder_name(r))));
        if rest.len() > REPOS_SHOWN {
            out.push_str(&format!("\nand {} more: use the path.", rest.len() - REPOS_SHOWN));
        }
        out
    }

    pub(super) fn is_foreman(&self, session: SessionId) -> bool {
        self.foreman_new || every(&self.cfg.paths.home).contains(&session)
    }

    pub(super) fn foreman_note(&mut self, session: SessionId) -> String {
        if !self.is_foreman(session) {
            return String::new();
        }
        self.connections_read();
        let brief = self.foreman_brief(self.is_everywhere(session));
        self.foremen_told.insert(session, told(&brief));
        let brief = if self.cluster_login(session).is_some() { brief + CLUSTER } else { brief };
        if self.in_a_dm(session) { brief + crate::support::FROM_SLACK } else { brief }
    }

    pub(super) fn cluster_login(&self, session: SessionId) -> Option<String> {
        if !self.is_foreman(session) || self.support_guard(session).is_some() {
            return None;
        }
        let k = self.cfg.paths.home.join("cluster").join("config");
        k.is_file().then(|| k.to_string_lossy().into_owned())
    }

    pub(super) fn asks_as_foreman(&self, client: ClientId) -> bool {
        let Some(crate::peer::Chat::Under(s)) = self.clients.get(&client).and_then(|c| c.chat) else { return false };
        every(&self.cfg.paths.home).contains(&s)
    }

    pub(super) fn foremen_current(&mut self) {
        let running: Vec<SessionId> = every(&self.cfg.paths.home).into_iter().filter(|s| self.sessions.get(s).is_some_and(|l| l.agent.is_some())).collect();
        if running.is_empty() {
            return;
        }
        self.connections_read();
        let mut briefs: HashMap<bool, u64> = HashMap::new();
        for s in running {
            let everywhere = self.is_everywhere(s);
            let now = *briefs.entry(everywhere).or_insert_with(|| told(&self.foreman_brief(everywhere)));
            if self.foremen_told.get(&s) != Some(&now)
                && let Some(l) = self.sessions.get_mut(&s)
            {
                l.restart_when_idle = true;
            }
        }
    }

    fn designs_brief(&self) -> String {
        let home = &self.cfg.paths.home;
        let default = crate::design::default(home);
        let mut out = String::from("\n\nDesigns a new app can have (how it looks, and the patterns its screens are made of), for op repo with design:");
        for d in crate::design::all(home) {
            out.push_str(&format!("\n- {}{}: {}", d.slug, if default.as_deref() == Some(d.slug.as_str()) { " (used unless you name another)" } else { "" }, if d.about.is_empty() { d.name } else { d.about }));
        }
        out.push_str("\n- none: the app gets a look of its own");
        out
    }

    fn projects_brief(&self) -> String {
        if self.settings.groups.is_empty() {
            return String::new();
        }
        let mut out = String::from("\n\nProjects on this machine:");
        for g in &self.settings.groups {
            out.push_str(&format!("\n- {}: {}", g.name, g.repos.iter().map(|r| format!("{} ({r})", folder_name(r))).collect::<Vec<_>>().join(", ")));
            if !g.links.is_empty() {
                out.push_str(&format!("; works with {}", g.links.join(", ")));
            }
        }
        out
    }

    pub(super) fn foremen_named(&mut self) {
        let old: Vec<(SessionId, bool, String)> = every(&self.cfg.paths.home)
            .into_iter()
            .filter_map(|s| {
                let l = self.sessions.get(&s).filter(|l| l.state.meta.goal == MAIN_AGENT)?;
                let said: Vec<&str> = l.state.items().iter().filter_map(|i| if let tessel_proto::ItemBody::User { text, .. } = &i.body { Some(text.as_str()) } else { None }).take(3).collect();
                Some((s, self.is_everywhere(s), said.join("\n\n")))
            })
            .collect();
        for (s, everywhere, said) in old {
            if !everywhere {
                let goal = folder_name(&self.sessions[&s].state.meta.cwd);
                let _ = self.apply(s, Input::SetGoal { goal });
            } else if !said.trim().is_empty() {
                self.name_session(s, MAIN_AGENT.into(), said);
            }
        }
    }

    fn foreman_chats(&self) -> Vec<SessionId> {
        let mut all: Vec<SessionId> = every(&self.cfg.paths.home).into_iter().filter(|s| self.sessions.contains_key(s)).collect();
        all.sort_by_key(|s| std::cmp::Reverse(self.sessions[s].state.meta.created_ms));
        all
    }

    fn foreman_is(&self, session: Option<SessionId>) -> Response {
        Response::Foreman { session, chats: self.foreman_chats() }
    }

    fn foreman_given(&self, session: SessionId, more: &[tessel_proto::Attachment]) {
        if let Err(e) = Given::told(&self.cfg.paths.home, session, more) {
            eprintln!("tesseld: couldn't keep what {MAIN_AGENT} was given: {e}");
        }
    }

    pub(super) fn files_for_task(&self, from: Option<SessionId>) -> Vec<tessel_proto::Attachment> {
        let home = &self.cfg.paths.home;
        let Some(at) = from.filter(|s| every(home).contains(s)).map(|s| Given::at(home, s)).filter(|p| p.exists()) else { return Vec::new() };
        let mut given: Given = read(at.clone());
        given.filed = true;
        let _ = write(&at, &given);
        given.files
    }

    fn foreman_told(&mut self, session: SessionId, said: Said) -> Result<Response, RpcError> {
        self.foreman_given(session, &said.attachments);
        self.send_user(session, Uuid::new_v4(), said.text, said.attachments)?;
        Ok(self.foreman_is(Some(session)))
    }

    pub(super) fn foreman_asked(&mut self, repo: String, text: String, session: Option<SessionId>, fresh: bool, attachments: Vec<tessel_proto::Attachment>) -> Result<Response, RpcError> {
        let said = Said { text: text.trim().to_owned(), attachments };
        if let Some(s) = session {
            if self.is_thread(s) && !every(&self.cfg.paths.home).contains(&s) {
                if !said.nothing() {
                    self.send_user(s, Uuid::new_v4(), said.text, said.attachments)?;
                }
                return Ok(self.foreman_is(Some(s)));
            }
            if !self.sessions.contains_key(&s) || !every(&self.cfg.paths.home).contains(&s) {
                return Err(RpcError::new(ErrorCode::NotFound, format!("that isn't one of {MAIN_AGENT}'s chats")));
            }
            return if said.nothing() { Ok(self.foreman_is(Some(s))) } else { self.foreman_told(s, said) };
        }
        self.foreman_in(repo, said, fresh, From::App)
    }

    pub(super) fn foreman_dm(&mut self, session: Option<SessionId>, text: String, attachments: Vec<tessel_proto::Attachment>) -> Result<SessionId, RpcError> {
        let said = Said { text, attachments };
        let answer = match session {
            Some(s) => self.foreman_told(s, said)?,
            None => self.foreman_in(String::new(), said, true, From::Slack)?,
        };
        match answer {
            Response::Foreman { session: Some(s), .. } => Ok(s),
            _ => Err(RpcError::new(ErrorCode::Internal, "the chat wasn't made")),
        }
    }

    pub(super) fn foreman(&mut self, repo: String, text: String) -> Result<Response, RpcError> {
        self.foreman_in(repo, Said { text: text.trim().to_owned(), attachments: Vec::new() }, false, From::App)
    }

    fn foreman_in(&mut self, repo: String, said: Said, fresh: bool, from: From) -> Result<Response, RpcError> {
        let anywhere = repo.is_empty() || repo == "~/apps";
        let repo = if anywhere {
            self.cfg.apps.to_string_lossy().into_owned()
        } else if repo.starts_with('~') { crate::projects::expand(&repo).to_string_lossy().into_owned() } else { repo };
        if anywhere {
            let _ = std::fs::create_dir_all(&repo);
        }
        if !Path::new(&repo).is_dir() {
            return Err(RpcError::new(ErrorCode::Invalid, format!("{repo} is not a directory")));
        }
        let home = self.cfg.paths.home.clone();
        let live = current(&home).get(&repo).copied().filter(|s| self.sessions.contains_key(s) && !self.archived.contains_key(s));
        if said.nothing() {
            return Ok(self.foreman_is(live));
        }
        if let Some(s) = live.filter(|_| !fresh) {
            return self.foreman_told(s, said);
        }
        let create = Create {
            cmd_id: Uuid::new_v4(),
            cwd: repo.clone(),
            goal: (!self.is_apps(Path::new(&repo))).then(|| folder_name(&repo)),
            prompt: Some(said.text),
            attachments: said.attachments,
            model: Some(self.settings.role("plan")),
            parent: None,
            fork: None,
            task: None,
            linked: Vec::new(),
            team: None,
        };
        let files = create.attachments.clone();
        (self.foreman_new, self.foreman_from_slack) = (true, from == From::Slack);
        let made = self.create_session(create, repo.clone(), None);
        (self.foreman_new, self.foreman_from_slack) = (false, false);
        match made? {
            Response::Session { summary } => {
                if let Err(e) = keep(&home, (from == From::App).then_some(repo.as_str()), summary.id) {
                    eprintln!("tesseld: couldn't keep {MAIN_AGENT}'s chats: {e}");
                }
                self.foreman_given(summary.id, &files);
                Ok(self.foreman_is(Some(summary.id)))
            }
            other => Ok(other),
        }
    }
}

impl Hub {
    pub(super) fn set_claude_token(&mut self, token: String, name: String) -> Result<Response, RpcError> {
        let file = tessel_remote::carry::claude_token_file(&self.cfg.paths.home);
        let token: String = token.chars().filter(|c| !c.is_whitespace()).collect();
        let named = file.with_file_name("claude-token-name");
        if token.is_empty() || token == "off" {
            let _ = std::fs::remove_file(&file);
            let _ = std::fs::remove_file(&named);
        } else {
            if !token.starts_with("sk-ant-") || token.len() < 40 {
                return Err(RpcError::new(ErrorCode::Invalid, "that isn't a claude token: they start with sk-ant-oat01- (make one with `claude setup-token`)"));
            }
            if let Some(d) = file.parent() {
                let _ = std::fs::create_dir_all(d);
            }
            use std::io::Write as _;
            use std::os::unix::fs::OpenOptionsExt as _;
            let mut f = std::fs::OpenOptions::new().create(true).write(true).truncate(true).mode(0o600).open(&file).map_err(|e| RpcError::new(ErrorCode::Internal, format!("couldn't keep the token: {e}")))?;
            f.write_all(token.as_bytes()).map_err(|e| RpcError::new(ErrorCode::Internal, format!("couldn't keep the token: {e}")))?;
            let name = name.trim();
            if name.is_empty() {
                let _ = std::fs::remove_file(&named);
            } else {
                let _ = std::fs::write(&named, name);
            }
        }
        let (tx, home) = (self.tx.clone(), self.cfg.paths.home.clone());
        tokio::spawn(async move {
            let _ = tx.send(HubMsg::Account(super::read_account(&home).await));
        });
        Ok(Response::Ack)
    }
}
