use std::path::{Path, PathBuf};

use tessel_proto::proof::{Finding, How, Severity, Tried};
use tessel_proto::task::Accept;

pub const MOST_SCREENS: usize = 8;
const EYES: &str = "look-at-it";

pub const NOT_YOURS: &str = "Tessel, this machine's own services and you yourself run here too. Never stop, kill or restart a process you didn't start, with a command or through the app you're trying: that ends your own work. To try something that stops, kills or deletes, start one of your own first and use only that.";

pub const AFTER_YOU: &str = "\nThe pull request, its description and pictures, the merge and the deploy all come after you, and only if this passes. When an item mentions them, leave that part out: never fail it, or call it not run, because they aren't there yet.\n";

pub fn how_to_run(screen: bool) -> &'static str {
    if screen {
        "A native app runs on a screen of its own here: `tesselctl screen start --size 1440x900`, then `tesselctl screen run -- COMMAND`. `tesselctl screen shot PATH` saves a picture of it: open the picture with Read, and a point in it is the point to click. Then `tesselctl screen click X Y`, `type TEXT`, `key ctrl+f`, `scroll X Y LINES`, `drag X Y X2 Y2`, and `log` for what the app printed. \
A website goes on the same screen: `tesselctl screen run -- chromium --no-sandbox --no-first-run URL`. \
For Docker run `tesselctl docker up`; for a real Kubernetes cluster, `tesselctl cluster up` (kubectl is pointed at it). When you're done: `tesselctl screen stop`, and stop what else you started."
    } else {
        "This computer belongs to a person: never open a window, an app or a browser on it. Use only what runs in a terminal; an item that needs a screen is \"not_run\" here."
    }
}

pub fn eyes() -> Accept {
    Accept {
        id: EYES.into(),
        title: "Look at every screen this change touches".into(),
        steps: "open the app, go to each screen the change touches, and use what's new on it".into(),
        expect: "each one looks finished and does what it says, with long names and with lots of data too".into(),
        needs: vec!["screen".into()],
        hidden: false,
    }
}

pub fn prompt(items: &[Accept], screen: bool, shots: &str, task: Option<&str>, start: Option<&tessel_proto::task::Start>) -> String {
    let mut p = String::from(
        "Use what's in this folder the way the person it's for would, and report exactly what happened, item by item. You didn't build it, and nobody's word about it counts, its README's included: only what you do and see.\n",
    );
    if let Some(t) = task {
        p.push_str(&format!("\n## What this change was asked to do\n{t}\n\nJudge only this part. What another task builds may be missing or do nothing yet: don't fail an item for it, and leave it out of \"rough\". Something here that pretends to do it, with made-up data or a fake success, still counts.\n\nAn item can be wider than this part: it names five screens and only one of them was asked for here. Try what this part covers, pass it when that works, and say in \"said\" which of it you tried. When an item and what was asked above disagree, what was asked wins.\n"));
    }
    p.push_str(AFTER_YOU);
    p.push_str("\n## What to try\n");
    for a in items {
        p.push_str(&format!("\n### `{}`: {}\n", a.id, a.title));
        if !a.steps.is_empty() {
            p.push_str(&format!("Do: {}\n", a.steps));
        }
        p.push_str(&format!("It works when: {}\n", a.expect));
        if !a.needs.is_empty() {
            p.push_str(&format!("Needs: {}\n", a.needs.join(", ")));
        }
    }
    let short = if task.is_some() {
        "- You have about ten minutes, for all of it. Go straight to the items: one pass through each, then write your answer. Don't run the project's test suites or type checks, don't build the code from before the change to compare with, and don't take pictures of every size and theme: others did that.\n"
    } else {
        ""
    };
    let starting = match start {
        Some(s) => format!("Start it with `{}`{} (with $TESSEL_PORT set to a free port). If that doesn't come up, start it as its README says. Its own demo or mock mode is fine for how things look and work on screen; stand up a real backend only for an item that's about real data.", s.run, if s.at.is_empty() { String::new() } else { format!(" and open {}", s.at) }),
        None => "Build it and start it the quickest way its README gives. Its own demo or mock mode is fine for how things look and work on screen; stand up a real backend only for an item that's about real data.".to_owned(),
    };
    p.push_str(&format!(
        "\n## How\n\
- {starting}\n\
{short}- Read the code only to learn how to start it, or to find out whether something you saw is real.\n\
- {}\n\
- {NOT_YOURS}\n\
- Check each item against the world outside the app. Change something outside with another tool and see that the app follows; do something in the app and see outside that it happened. Use values nobody could have prepared: an odd name, an unusual port, a line you just wrote to a log.\n\
- Save a PNG of every screen you use into {shots}, at two sizes. {}\n\
- Don't edit, commit or delete the project's files: put what you make in $TMPDIR. If an item doesn't work, try it once more from the start, then move on to the next.\n\n\
## What counts\n\
- \"how\": \"real\": the app itself did it, to the real thing, and you confirmed it from outside.\n\
- An item works when a person gets what it's for. If the app does it another way than the words above, or says it in other words, that's a pass: say what it does instead.\n\
- \"how\": \"stand_in\": it only looked that way: sample or hard-coded data, a fake log or shell, a pretend success, a test double. This is never a pass.\n\
- \"result\": \"not_run\": it can't be tried here at all. Say exactly what's missing. Something you could start or install yourself isn't missing.\n\
- \"plain\": what the person who asked for the app reads: what works, or what goes wrong and what they'd have expected. At most 20 words. No commands, process numbers, file names or words about this machine: those go in \"said\".\n\
- \"rough\": what a person would trip over even though it works: they can't find how to do it, two things look the same, a name is cut so it can't be told from another, a wall of text, a control that does nothing. Say which screen. Leave out matters of taste.\n\
- This machine isn't the app. When something only goes wrong because of how this sandbox is set up (cargo builds into $CARGO_TARGET_DIR when it's set, so `target/release/x` is in there), it's neither a failure nor rough: use what's here and carry on.\n",
        how_to_run(screen),
        if screen {
            format!("`tesselctl screen shot {shots}/NAME.png --at 1440x900,1100x800` resizes the app, takes both, names each by the width the window really had, and puts the window back.")
        } else {
            "Name them `NAME@1440.png` at 1440x900 and `NAME@1100.png` at 1100x800, with the same NAME for the same screen.".to_owned()
        }
    ));
    p.push_str(&format!(
        "\n## Answer\nEnd with one ```json block and nothing after it, with every item in it: \
{{\"items\": [{}], \"rough\": [{{\"title\": \"under 80 characters\", \"why\": \"where, and what happens\", \"screen\": \"NAME\"}}]}}\n",
        items.iter().map(|a| format!("{{\"id\": \"{}\", \"result\": \"pass\" | \"fail\" | \"not_run\", \"how\": \"real\" | \"stand_in\", \"plain\": \"one short sentence\", \"said\": \"what you did, what you saw, and how you confirmed it\"}}", a.id)).collect::<Vec<_>>().join(", ")
    ));
    p
}

pub fn result(a: &Accept, result: &str, how: &str, said: &str) -> Tried {
    let how = match (result, how) {
        ("not_run", _) => How::NotRun,
        (_, "stand_in") => How::StandIn,
        (_, "real") => How::Real,
        ("fail", _) => How::Real,
        _ => How::NotRun,
    };
    Tried {
        id: a.id.clone(),
        title: a.title.clone(),
        ok: result == "pass" && how == How::Real,
        said: said.trim().chars().take(2000).collect(),
        plain: String::new(),
        ms: 0,
        cost_usd: 0.0,
        holdout: a.hidden,
        broken: how == How::NotRun,
        how: Some(how),
    }
}

pub fn untold(a: &Accept, why: &str) -> Tried {
    result(a, "not_run", "", why)
}

pub fn parse(items: &[Accept], text: &str) -> (Vec<Tried>, Vec<Finding>) {
    let v = crate::proof::json_tail(text).unwrap_or_default();
    let s = |v: &serde_json::Value, k: &str| v.get(k).and_then(serde_json::Value::as_str).map(str::trim).unwrap_or("").to_owned();
    let told = v.get("items").and_then(serde_json::Value::as_array).cloned().unwrap_or_default();
    let tried = items
        .iter()
        .map(|a| match told.iter().find(|t| s(t, "id") == a.id) {
            Some(t) => Tried { plain: s(t, "plain").chars().take(200).collect(), ..result(a, &s(t, "result"), &s(t, "how"), &s(t, "said")) },
            None => untold(a, "the tester didn't say what happened"),
        })
        .collect();
    (tried, rough(v.get("rough")))
}

pub const MOST_ROUGH: usize = 8;

pub fn sort_prompt(goal: &str, found: &[Finding]) -> String {
    let mut p = format!("Someone used a finished app and others looked at pictures of its screens, one screen each. Below is all they noted. Make it the one list a builder works from.\n\n## What the app is for\n{}\n\n## What they noted\n", goal.trim());
    for (i, f) in found.iter().enumerate() {
        let hard = if f.severity == Severity::Block { " (they call it broken)" } else { "" };
        p.push_str(&format!("{}. {}{}{hard}{}\n", i + 1, f.file.as_deref().map(|s| format!("[{s}] ")).unwrap_or_default(), f.title, if f.why.is_empty() { String::new() } else { format!(". {}", f.why) }));
    }
    p.push_str(&format!(
        "\n## How\n\
- One entry per cause. The same problem seen on two screens, or said in two ways, is one entry that names every screen.\n\
- Most important first: what a person can't do or can't find; then what's wrong or misleading; then what's broken at one size, cut, or wastes room others need; then what's uneven. What several of them noted on their own matters more.\n\
- Leave out what's about this machine or how the pictures were made (which processes or data are in them, how they're named), taste, and what the app is meant to do.\n\
- When two of them ask for opposite things, choose one or leave both out.\n\
- At most {MOST_ROUGH} entries. Fewer is better: leave out what nobody would miss.\n\n\
## Answer\nEnd with a JSON array in a ```json block and nothing after it: [{{\"from\": [the numbers it came from], \"title\": \"under 80 characters\", \"why\": \"on which screens, what happens, and what a person should see instead\"}}]\n"
    ));
    p
}

fn worst(s: &Severity) -> u8 {
    match s {
        Severity::Block => 0,
        Severity::Warn => 1,
        _ => 2,
    }
}

pub fn sorted(found: &[Finding], text: &str) -> Vec<Finding> {
    let Some(serde_json::Value::Array(told)) = crate::proof::json_tail(text) else {
        let mut all = found.to_vec();
        all.sort_by_key(|f| worst(&f.severity));
        all.truncate(MOST_ROUGH);
        return all;
    };
    told.iter()
        .filter_map(|v| {
            let from: Vec<&Finding> = v.get("from")?.as_array()?.iter().filter_map(|n| found.get(usize::try_from(n.as_u64()?).ok()?.checked_sub(1)?)).collect();
            let first = from.iter().min_by_key(|f| worst(&f.severity))?;
            let s = |k: &str| v.get(k).and_then(serde_json::Value::as_str).map(str::trim).filter(|s| !s.is_empty());
            Some(Finding { title: s("title").unwrap_or(&first.title).chars().take(120).collect(), why: s("why").unwrap_or(&first.why).to_owned(), ..(*first).clone() })
        })
        .take(MOST_ROUGH)
        .collect()
}

pub fn rough(v: Option<&serde_json::Value>) -> Vec<Finding> {
    let s = |v: &serde_json::Value, k: &str| v.get(k).and_then(serde_json::Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    v.and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|r| {
            Some(Finding { lens: "use".into(), rule: None, file: s(r, "screen"), line: None, severity: Severity::Warn, title: s(r, "title")?.chars().take(120).collect(), why: s(r, "why").unwrap_or_default(), confirmed: Some(true) })
        })
        .take(8)
        .collect()
}

pub fn visible(ws: &Path, paths: &[String]) -> bool {
    const KINDS: [&str; 16] = ["tsx", "jsx", "vue", "svelte", "css", "scss", "less", "html", "erb", "heex", "astro", "xib", "storyboard", "qml", "slint", "templ"];
    const DRAWS: [&str; 14] = ["use gpui", "use egui", "use eframe", "use iced", "use slint", "use gtk", "use dioxus", "use leptos", "import SwiftUI", "import AppKit", "import UIKit", "import tkinter", "from PyQt", "from PySide"];
    paths.iter().filter(|p| !crate::proof::is_test(p) && !crate::proof::is_doc(p)).any(|p| {
        let ext = Path::new(p).extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        KINDS.contains(&ext.as_str()) || (matches!(ext.as_str(), "rs" | "swift" | "py" | "go") && std::fs::read_to_string(ws.join(p)).is_ok_and(|t| t.lines().any(|l| DRAWS.iter().any(|d| l.trim_start().starts_with(d)))))
    })
}

fn without_size(stem: &str) -> Option<String> {
    let (name, size) = stem.rsplit_once(['-', '_'])?;
    let (w, h) = size.split_once('x')?;
    let digits = |s: &str| (2..=5).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());
    (!name.is_empty() && digits(w) && digits(h)).then(|| name.to_owned())
}

pub fn screens(shots: &[PathBuf]) -> Vec<(String, Vec<PathBuf>)> {
    let mut out: Vec<(String, Vec<PathBuf>)> = Vec::new();
    for s in shots {
        let stem = s.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let name = stem.split_once('@').map(|(n, _)| n.to_owned()).or_else(|| ["-desktop", "-mobile", "-phone"].iter().find_map(|x| stem.strip_suffix(x)).map(str::to_owned)).or_else(|| without_size(&stem)).unwrap_or(stem);
        match out.iter_mut().find(|(n, _)| *n == name) {
            Some((_, all)) => all.push(s.clone()),
            None => out.push((name, vec![s.clone()])),
        }
    }
    out.truncate(MOST_SCREENS);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str) -> Accept {
        Accept { id: id.into(), title: id.into(), expect: "it works".into(), ..Default::default() }
    }

    #[test]
    fn nobody_is_asked_to_check_what_only_happens_once_they_pass() {
        let mut a = item("screens");
        a.expect = "five screens look alike, and the pictures are on the pull request".into();
        let step = prompt(&[a.clone()], true, "/shots", Some("Move the dashboard over. It must look exactly as before."), None);
        assert!(step.contains("come after you") && step.contains("An item can be wider than this part") && step.contains("what was asked wins"), "{step}");
        let whole = prompt(&[a], true, "/shots", None, None);
        assert!(whole.contains("come after you") && !whole.contains("wider than this part"), "a finished goal has no other part to leave to: {whole}");
    }

    #[test]
    fn two_sizes_of_a_screen_are_one_screen() {
        let shots = ["list-dark-960x640.png", "list-dark-720x480.png", "detail@1440.png", "detail@1100.png", "faux-axb.png"].map(PathBuf::from);
        let got: Vec<(String, usize)> = screens(&shots).into_iter().map(|(n, all)| (n, all.len())).collect();
        assert_eq!(got, [("list-dark".into(), 2), ("detail".into(), 2), ("faux-axb".into(), 1)]);
    }

    #[test]
    fn many_notes_become_one_short_list() {
        let note = |title: &str, severity: Severity| Finding { lens: "look".into(), rule: None, file: Some("list@1440.png".into()), line: None, severity, title: title.into(), why: "half the row is empty".into(), confirmed: Some(true) };
        let mut found = vec![note("Columns stop halfway", Severity::Warn), note("Rows don't use the window", Severity::Block), note("It shows this machine's ports", Severity::Warn)];
        assert!(sort_prompt("Ports", &found).contains("2. [list@1440.png] Rows don't use the window (they call it broken)"));
        let got = sorted(&found, "```json\n[{\"from\": [1, 2, 9], \"title\": \"The list stops halfway across a wide window\"}, {\"from\": [40], \"title\": \"made up\"}]\n```");
        assert_eq!(got.len(), 1, "one cause, one entry, and nothing nobody noted");
        assert_eq!((got[0].title.as_str(), got[0].severity.clone(), got[0].why.as_str()), ("The list stops halfway across a wide window", Severity::Block, "half the row is empty"));
        assert!(sorted(&found, "```json\n[]\n```").is_empty());
        found.extend((0..20).map(|i| note(&format!("n{i}"), Severity::Warn)));
        let kept = sorted(&found, "no list");
        assert_eq!((kept.len(), kept[0].severity.clone()), (MOST_ROUGH, Severity::Block), "without an answer the worst ones stay");
    }

    #[test]
    fn only_the_real_thing_counts_as_a_pass() {
        let items = ["logs", "shell", "search", "stop", "odd"].map(item);
        let (tried, rough) = parse(
            &items,
            "Done.\n```json\n{\"items\": [{\"id\": \"logs\", \"result\": \"pass\", \"how\": \"stand_in\", \"plain\": \"Every pod shows the same log\", \"said\": \"the same five lines for every pod\"}, {\"id\": \"shell\", \"result\": \"not_run\", \"said\": \"no cluster\"}, {\"id\": \"search\", \"result\": \"pass\", \"how\": \"real\", \"said\": \"found it\"}, {\"id\": \"odd\", \"result\": \"pass\", \"said\": \"fine\"}], \"rough\": [{\"title\": \"Two pods look the same\", \"why\": \"names cut in the middle\", \"screen\": \"pods\"}, {\"why\": \"no title\"}]}\n```",
        );
        let said: Vec<(bool, bool, Option<How>)> = tried.iter().map(|t| (t.ok, t.broken, t.how)).collect();
        assert_eq!(said[0], (false, false, Some(How::StandIn)), "a fake log is a failure even when the tester calls it a pass");
        assert_eq!(said[1], (false, true, Some(How::NotRun)));
        assert_eq!((tried[0].plain.as_str(), tried[1].plain.as_str()), ("Every pod shows the same log", ""));
        assert_eq!(said[2], (true, false, Some(How::Real)));
        assert_eq!(said[3], (false, true, Some(How::NotRun)), "an item nobody mentions wasn't tried");
        assert_eq!(said[4], (false, true, Some(How::NotRun)), "a pass that doesn't say how isn't one");
        assert_eq!(rough.len(), 1);
        assert_eq!((rough[0].file.as_deref(), rough[0].severity.clone()), (Some("pods"), Severity::Warn));
    }

    #[test]
    fn a_screen_is_judged_once_at_all_its_sizes() {
        let shots: Vec<PathBuf> = ["list@1100.png", "list@1440.png", "home-desktop.png", "home-mobile.png", "about.png"].iter().map(PathBuf::from).collect();
        let got: Vec<(String, usize)> = screens(&shots).into_iter().map(|(n, s)| (n, s.len())).collect();
        assert_eq!(got, [("list".to_owned(), 2), ("home".to_owned(), 2), ("about".to_owned(), 1)]);
    }

    #[test]
    fn a_change_anyone_could_see_is_told_from_one_nobody_could() {
        let ws = std::env::temp_dir().join(format!("tessel-visible-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(ws.join("src")).unwrap();
        std::fs::write(ws.join("src/view.rs"), "use gpui::*;\nfn a() {}\n").unwrap();
        std::fs::write(ws.join("src/parse.rs"), "// use gpui one day\nfn a() {}\n").unwrap();
        let sees = |p: &str| visible(&ws, &[p.to_owned()]);
        assert!(sees("src/view.rs") && sees("web/App.tsx"));
        assert!(!sees("src/parse.rs") && !sees("README.md") && !sees("web/App.test.tsx"));
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn a_tester_never_opens_windows_on_a_persons_own_computer() {
        let here = prompt(&[eyes()], false, "/tmp/s", None, None);
        assert!(here.contains("never open a window") && !here.contains("tesselctl screen"));
        let there = prompt(&[eyes()], true, "/tmp/s", Some("The shell\n\n## Built by other tasks of the same goal\n- Command palette"), tessel_proto::task::Start::new("pnpm dev", "/jobs").as_ref());
        assert!(there.contains("Start it with `pnpm dev` and open /jobs") && there.contains("about ten minutes") && !here.contains("ten minutes"), "only a step's try is kept short");
        assert!(there.contains("tesselctl screen start") && there.contains("shot /tmp/s/NAME.png --at 1440x900,1100x800") && there.contains("- Command palette") && there.contains("Judge only this part"));
    }
}
