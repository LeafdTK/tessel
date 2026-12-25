use super::board::limit_wait;
use super::face::Mood;
use super::frame::Mark;
use super::goal::Lane;
use super::*;
use tessel_proto::SessionSummary;
use tessel_proto::task::{Task, TaskState};

pub(crate) const TEAM: &str = "team:";

#[derive(Clone, Debug)]
pub(crate) enum Opens {
    Task(String),
    Chat(SessionId),
}

#[derive(Clone, Debug)]
pub(crate) struct Agent {
    pub key: String,
    pub role: String,
    pub on: String,
    pub doing: String,
    pub mood: Mood,
    pub opens: Opens,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Tally {
    pub working: usize,
    pub checking: usize,
    pub asking: usize,
}

impl Tally {
    pub(crate) fn of(marks: impl IntoIterator<Item = Mark>) -> Self {
        marks.into_iter().fold(Self::default(), |t, m| match m {
            Mark::Working => Self { working: t.working + 1, ..t },
            Mark::Checking => Self { checking: t.checking + 1, ..t },
            Mark::Needs => Self { asking: t.asking + 1, ..t },
            _ => t,
        })
    }

    pub(crate) fn busy(self) -> usize {
        self.working + self.checking
    }
}

pub(crate) struct Team<'a> {
    pub goals: Vec<&'a Task>,
    pub tasks: Vec<&'a Task>,
}

pub(crate) fn chat_repo(s: &SessionSummary) -> &str {
    s.worktree.as_ref().map_or(&s.cwd, |w| &w.repo)
}

pub(crate) fn plural(n: usize, one: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {one}s") }
}

impl Shell {
    pub(crate) fn team_named(&self, repo: &str) -> Team<'_> {
        let now = now_ms();
        let mine: Vec<&Task> = self.tasks.iter().filter(|t| t.repo == repo && super::project::on_the_board(t, now)).collect();
        let mut goals: Vec<&Task> = mine.iter().copied().filter(|t| self.is_goal(t)).collect();
        goals.sort_by_key(|t| (t.state.finished(), t.created_ms, t.id.clone()));
        let mut tasks: Vec<&Task> = mine.iter().copied().filter(|t| !self.is_goal(t)).collect();
        tasks.sort_by_key(|t| (t.created_ms, t.id.clone()));
        Team { goals, tasks }
    }

    pub(crate) fn agent_of(&self, t: &Task) -> Agent {
        let mood = match Lane::of(t) {
            _ if self.wants_you(t) => Mood::Needs,
            Lane::Needs => Mood::Needs,
            Lane::Done => Mood::Done,
            _ if self.task_live(t) => Mood::Working,
            _ => Mood::Waiting,
        };
        let role = if t.walk {
            "Tester".to_owned()
        } else if self.is_goal(t) {
            "Planner".to_owned()
        } else {
            let mut peers: Vec<&Task> = self.tasks.iter().filter(|x| x.repo == t.repo && x.parent == t.parent && !x.walk && !self.is_goal(x) && x.state != TaskState::Dropped).collect();
            peers.sort_by_key(|x| (x.created_ms, x.id.clone()));
            let n = peers.iter().position(|x| x.id == t.id).map_or(1, |i| i + 1);
            format!("Engineer {n}")
        };
        let doing = match mood {
            Mood::Needs | Mood::Done => t.title.clone(),
            _ => limit_wait(t).unwrap_or_else(|| match self.goal_doing(t) {
                _ if mood == Mood::Waiting => t.title.clone(),
                d => d,
            }),
        };
        Agent { key: t.id.clone(), role, on: t.title.clone(), doing, mood, opens: Opens::Task(t.id.clone()) }
    }

    pub(crate) fn chat_agent_name(&self, s: &SessionSummary) -> String {
        s.model.as_deref().map_or_else(|| "Agent".to_owned(), |m| self.model_name(m))
    }

    pub(crate) fn chat_who(&self, s: &SessionSummary) -> (String, String) {
        self.chat_member(s).unwrap_or_else(|| (s.id.to_string(), self.chat_agent_name(s)))
    }

    pub(crate) fn open_agent(&mut self, opens: Opens, cx: &mut Context<Self>) {
        match opens {
            Opens::Task(id) => self.stage_pick_now(Some(id)),
            Opens::Chat(s) => {
                self.factory_view = false;
                self.switch_open(s, false, cx);
            }
        }
        cx.notify();
    }
}
