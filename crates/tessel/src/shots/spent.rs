use chrono::{Days, NaiveDate};
use tessel_proto::{Response, Spent, TurnUsage};

const PROJECTS: [(&str, u64); 9] = [
    ("/Users/you/code/harbor", 38),
    ("/Users/you/code/orchard-dashboard-and-billing-service", 21),
    ("team:engineering", 14),
    ("/Users/you/code/tessel", 11),
    ("/Users/you/code/ports", 7),
    ("team:gdpr", 4),
    ("/Users/you/code/site", 3),
    ("/Users/you/code/notes", 1),
    ("/Users/you/code/dotfiles", 1),
];
const MODELS: [(&str, u64); 4] = [("claude-opus-5-6", 58), ("claude-sonnet-5-6", 27), ("claude-haiku-5-5", 3), ("", 12)];
const DAYS: [u64; 7] = [310, 520, 0, 140, 890, 1240, 460];

pub fn spent(new: bool) -> Response {
    let today = NaiveDate::from_ymd_opt(2026, 12, 23).unwrap();
    let mut all = Vec::new();
    for (back, scale) in DAYS.iter().rev().enumerate().filter(|_| !new) {
        for (project, share) in PROJECTS {
            for (model, part) in MODELS {
                all.push(Spent { day: (today - Days::new(back as u64)).to_string(), project: project.into(), model: model.into(), tokens: TurnUsage { output: scale * share * part, cache_read: scale * 90_000, ..Default::default() } });
            }
        }
    }
    Response::UsageSpent { spent: all, today: today.to_string() }
}
