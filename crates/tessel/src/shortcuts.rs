use crate::commands::{COMMANDS, Spec};
use gpui_kit::{Action, App, KeyBinding, Keystroke, OperatingSystem};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::sync::LazyLock;

static NAMES: LazyLock<Vec<String>> = LazyLock::new(|| COMMANDS.iter().map(name_of).collect());
static DEFAULTS: LazyLock<Vec<Option<String>>> = LazyLock::new(|| COMMANDS.iter().map(|s| s.keys.map(from_caps)).collect());

const FIXED: [(&str, &str); 26] = [
    ("cmd-q", "Quit Tessel"),
    ("cmd-enter", "Confirm"),
    ("cmd-a", "Select all"),
    ("cmd-c", "Copy"),
    ("cmd-v", "Paste"),
    ("cmd-x", "Cut"),
    ("cmd-z", "Undo"),
    ("shift-cmd-z", "Redo"),
    ("cmd-f", "Find"),
    ("cmd-[", "Outdent"),
    ("cmd-]", "Indent"),
    ("cmd-left", "Start of the line"),
    ("cmd-right", "End of the line"),
    ("cmd-up", "Start of the text"),
    ("cmd-down", "End of the text"),
    ("shift-cmd-left", "Select to the start of the line"),
    ("shift-cmd-right", "Select to the end of the line"),
    ("shift-cmd-up", "Select to the start"),
    ("shift-cmd-down", "Select to the end"),
    ("cmd-backspace", "Delete to the start of the line"),
    ("cmd-delete", "Delete to the end of the line"),
    ("alt-cmd-up", "Add a cursor above"),
    ("alt-cmd-down", "Add a cursor below"),
    ("ctrl-cmd-space", "Emoji and symbols"),
    ("cmd-tab", "Switch apps"),
    ("cmd-space", "Spotlight"),
];

const SHIFTED: [(char, char); 21] = [
    ('~', '`'),
    ('!', '1'),
    ('@', '2'),
    ('#', '3'),
    ('$', '4'),
    ('%', '5'),
    ('^', '6'),
    ('&', '7'),
    ('*', '8'),
    ('(', '9'),
    (')', '0'),
    ('_', '-'),
    ('+', '='),
    ('{', '['),
    ('}', ']'),
    ('|', '\\'),
    (':', ';'),
    ('"', '\''),
    ('<', ','),
    ('>', '.'),
    ('?', '/'),
];

const NAMED: [(&str, &str); 14] = [
    ("enter", "↩"),
    ("escape", "esc"),
    ("tab", "⇥"),
    ("space", "Space"),
    ("backspace", "⌫"),
    ("delete", "⌦"),
    ("left", "←"),
    ("right", "→"),
    ("up", "↑"),
    ("down", "↓"),
    ("home", "↖"),
    ("end", "↘"),
    ("pageup", "⇞"),
    ("pagedown", "⇟"),
];

fn name_of(s: &Spec) -> String {
    let preset: Map<String, Value> = serde_json::from_str(s.preset).unwrap_or_default();
    match preset.iter().next() {
        None => s.id.to_owned(),
        Some((_, Value::String(v))) => format!("{}:{v}", s.id),
        Some((k, Value::Bool(on))) if k == "on" => format!("{}:{}", s.id, if *on { "on" } else { "off" }),
        Some((k, Value::Bool(on))) => format!("{}:{k}{}", s.id, if *on { "" } else { "-off" }),
        Some((_, v)) => format!("{}:{v}", s.id),
    }
}

fn from_caps(caps: &str) -> String {
    let words: Vec<String> = caps
        .split_whitespace()
        .map(|k| match k {
            "⌃" => "ctrl".into(),
            "⌥" => "alt".into(),
            "⇧" => "shift".into(),
            "⌘" => "cmd".into(),
            k => NAMED.iter().find(|(_, cap)| *cap == k).map_or_else(|| k.to_lowercase(), |(name, _)| (*name).to_owned()),
        })
        .collect();
    words.join("-")
}

fn read(keys: &str) -> Option<Keystroke> {
    let mut parts = keys.split_whitespace();
    let one = parts.next()?;
    parts.next().is_none().then(|| Keystroke::parse_with_os(one, OperatingSystem::Mac).ok()).flatten()
}

pub fn written(k: &Keystroke) -> String {
    let m = k.modifiers;
    let mut out = String::new();
    for (on, name) in [(m.control, "ctrl-"), (m.alt, "alt-"), (m.shift, "shift-"), (m.platform, "cmd-"), (m.function, "fn-")] {
        if on {
            out += name;
        }
    }
    out + &k.key
}

pub fn only_modifiers(k: &Keystroke) -> bool {
    k.key.is_empty() || matches!(k.key.as_str(), "shift" | "control" | "alt" | "platform" | "function")
}

fn one_char(key: &str) -> Option<char> {
    let mut chars = key.chars();
    chars.next().filter(|_| chars.next().is_none())
}

fn unshifted(keys: &str) -> String {
    let Some(mut k) = read(keys) else { return keys.to_owned() };
    if let Some((_, base)) = one_char(&k.key).and_then(|c| SHIFTED.iter().find(|(up, _)| *up == c)) {
        k.key = base.to_string();
        k.modifiers.shift = true;
    }
    written(&k)
}

fn as_reported(keys: &str) -> Option<String> {
    let mut k = read(keys).filter(|k| k.modifiers.shift)?;
    let (up, _) = SHIFTED.iter().find(|(_, base)| one_char(&k.key) == Some(*base))?;
    k.key = up.to_string();
    k.modifiers.shift = false;
    Some(written(&k))
}

fn same(a: &str, b: &str) -> bool {
    a == b || unshifted(a) == unshifted(b)
}

pub fn caps(keys: &str) -> String {
    let Some(k) = read(keys) else { return keys.to_owned() };
    let m = k.modifiers;
    let mut out: Vec<String> = [(m.function, "fn"), (m.control, "⌃"), (m.alt, "⌥"), (m.shift, "⇧"), (m.platform, "⌘")].into_iter().filter(|(on, _)| *on).map(|(_, cap)| cap.to_owned()).collect();
    out.push(NAMED.iter().find(|(name, _)| *name == k.key).map_or_else(|| k.key.to_uppercase(), |(_, cap)| (*cap).to_owned()));
    out.join(" ")
}

fn unusable(keys: &str) -> Option<String> {
    let Some(k) = read(keys) else { return Some(format!("\"{keys}\" isn't a shortcut. Write one like \"shift-cmd-n\"")) };
    if only_modifiers(&k) || !(k.modifiers.platform || k.modifiers.control) {
        return Some("A shortcut needs ⌘ or ⌃ and a key".into());
    }
    if let Some((_, what)) = FIXED.iter().find(|(fixed, _)| same(fixed, keys)) {
        return Some(format!("{} is {what}", caps(keys)));
    }
    let typed = one_char(&k.key).is_some_and(|c| c.is_ascii_alphabetic() || "[]\\-/@^_".contains(c));
    let moves = matches!(k.key.as_str(), "space" | "enter" | "backspace" | "delete" | "left" | "right" | "up" | "down" | "home" | "end" | "escape");
    (!k.modifiers.platform && (typed || moves)).then(|| format!("{} belongs to text and terminals", caps(keys)))
}

pub fn name(at: usize) -> &'static str {
    &NAMES[at]
}

pub fn find(name: &str) -> Option<usize> {
    NAMES.iter().position(|n| n == name).filter(|at| COMMANDS[*at].palette)
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shortcuts {
    changed: BTreeMap<usize, String>,
}

impl Shortcuts {
    pub fn parse(v: &Value) -> Result<Self, String> {
        let given = v.as_object().ok_or("keys: expected an object, like {\"session.new\": \"shift-cmd-n\"}")?;
        let mut changed: BTreeMap<usize, String> = BTreeMap::new();
        for (command, keys) in given {
            let at = find(command).ok_or_else(|| unknown(command))?;
            let keys = keys.as_str().ok_or_else(|| format!("keys.{command}: expected a shortcut, like \"shift-cmd-n\""))?;
            let keys = read(keys).map_or_else(|| keys.to_owned(), |k| written(&k));
            if !is_default(at, &keys)
                && let Some(why) = unusable(&keys)
            {
                return Err(format!("keys.{command}: {why}"));
            }
            if let Some((other, _)) = changed.iter().find(|(_, k)| same(k, &keys)) {
                return Err(format!("keys: {} and {command} are both {}", name(*other), caps(&keys)));
            }
            changed.insert(at, keys);
        }
        Ok(Self { changed })
    }

    pub fn keys(&self, at: usize) -> Option<&str> {
        if let Some(k) = self.changed.get(&at) {
            return Some(k);
        }
        let default = DEFAULTS[at].as_deref()?;
        (!self.changed.values().any(|k| same(k, default))).then_some(default)
    }

    pub fn caps(&self, at: usize) -> Option<String> {
        match self.changed.get(&at) {
            Some(k) if !is_default(at, k) => Some(caps(k)),
            _ => self.keys(at).and(COMMANDS[at].keys).map(str::to_owned),
        }
    }

    pub fn is_changed(&self, at: usize) -> bool {
        self.changed.get(&at).is_some_and(|k| !is_default(at, k))
    }

    pub fn refusal(&self, at: usize, keys: &str) -> Option<String> {
        if !is_default(at, keys)
            && let Some(why) = unusable(keys)
        {
            return Some(why);
        }
        let holder = (0..COMMANDS.len()).find(|other| *other != at && self.keys(*other).is_some_and(|k| same(k, keys)))?;
        Some(format!("{} is used by {}", if is_default(at, keys) { COMMANDS[at].keys.map(str::to_owned).unwrap_or_default() } else { caps(keys) }, COMMANDS[holder].title))
    }

    pub fn why_not_default(&self, at: usize) -> Option<String> {
        DEFAULTS[at].as_deref().and_then(|k| self.refusal(at, k))
    }
}

pub fn is_default(at: usize, keys: &str) -> bool {
    DEFAULTS[at].as_deref().is_some_and(|d| same(d, keys))
}

pub fn unknown(command: &str) -> String {
    let id = command.split(':').next().unwrap_or(command);
    let near: Vec<&str> = NAMES.iter().enumerate().filter(|(at, n)| COMMANDS[*at].palette && n.split('.').next() == id.split('.').next()).map(|(_, n)| n.as_str()).collect();
    match near.is_empty() {
        true => format!("keys: there's no command \"{command}\". `commands.list` has them all"),
        false => format!("keys: there's no command \"{command}\". did you mean one of: {}", near.join(", ")),
    }
}

fn action(at: usize) -> Box<dyn Action> {
    use crate::*;
    match name(at) {
        "app.palette" => Box::new(OpenPalette),
        "app.settings" => Box::new(OpenSettings),
        "app.overview" => Box::new(ToggleOverview),
        "app.sidebar" => Box::new(ToggleSidebar),
        "app.workspace" => Box::new(ToggleInspector),
        "app.focus" => Box::new(ToggleFocusMode),
        "session.new" => Box::new(NewSession),
        "session.next" => Box::new(NextAttention),
        "session.stop" => Box::new(StopAgent),
        "session.allow" => Box::new(AllowPending),
        "composer.attach" => Box::new(AttachFiles),
        "model.favorite:1" => Box::new(Favorite1),
        "model.favorite:2" => Box::new(Favorite2),
        "model.favorite:3" => Box::new(Favorite3),
        "model.favorite:4" => Box::new(Favorite4),
        "model.favorite:5" => Box::new(Favorite5),
        "model.effort" => Box::new(NextEffort),
        "model.fast" => Box::new(ToggleFast),
        "pane.split:right" => Box::new(SplitRight),
        "pane.split:down" => Box::new(SplitDown),
        "pane.zoom" => Box::new(MaximizePane),
        "pane.close" => Box::new(ClosePane),
        "terminal.new" => Box::new(NewTerminal),
        _ => Box::new(RunCommand(at)),
    }
}

pub fn bindings(shortcuts: &Shortcuts, cx: &App) -> Vec<KeyBinding> {
    let mut out = Vec::new();
    for at in 0..COMMANDS.len() {
        let Some(keys) = shortcuts.keys(at) else { continue };
        for keys in as_reported(keys).into_iter().chain([keys.to_owned()]) {
            out.extend(KeyBinding::load(&keys, action(at), None, false, None, cx));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use serde_json::json;

    fn at(name: &str) -> usize {
        find(name).unwrap_or_else(|| panic!("no {name}"))
    }

    #[test]
    fn every_command_has_its_own_name_and_every_default_reads_back_as_shown() {
        let mut names = NAMES.clone();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), COMMANDS.len());
        for name in ["pane.split:down", "model.favorite:3", "session.fork:workspace", "session.archive:off", "app.factory", "daemon.set:agent_tools-off"] {
            at(name);
        }
        for (i, s) in COMMANDS.iter().enumerate() {
            let Some(shown) = s.keys else { continue };
            let keys = DEFAULTS[i].as_deref().unwrap();
            assert_eq!(written(&read(keys).unwrap()), keys, "{}", s.id);
            assert_eq!(caps(keys), shown, "{}", s.id);
        }
    }

    #[test]
    fn a_changed_shortcut_replaces_the_default_and_nothing_else() {
        let s = Shortcuts::parse(&json!({"session.new": "cmd-shift-n", "session.archive": "cmd-e"})).unwrap();
        assert_eq!(s.keys(at("session.new")), Some("shift-cmd-n"));
        assert_eq!(s.caps(at("session.new")).as_deref(), Some("⇧ ⌘ N"));
        assert_eq!(s.caps(at("session.archive")).as_deref(), Some("⌘ E"));
        assert_eq!(s.caps(at("session.next")).as_deref(), Some("⌘ J"));
        assert!(s.is_changed(at("session.new")) && !s.is_changed(at("session.next")));
    }

    #[test]
    fn your_choice_wins_over_a_default_that_wants_the_same_keys() {
        let s = Shortcuts::parse(&json!({"session.archive": "cmd-j"})).unwrap();
        assert_eq!(s.keys(at("session.archive")), Some("cmd-j"));
        assert_eq!(s.keys(at("session.next")), None);
        assert_eq!(s.why_not_default(at("session.next")).as_deref(), Some("⌘ J is used by Archive this chat"));
    }

    #[test]
    fn a_clash_is_named_whatever_holds_the_keys() {
        let s = Shortcuts::default();
        let no = |keys: &str| s.refusal(at("session.new"), keys);
        assert_eq!(no("cmd-j").as_deref(), Some("⌘ J is used by Next chat that needs you"));
        assert_eq!(no("cmd-c").as_deref(), Some("⌘ C is Copy"));
        assert_eq!(no("cmd-q").as_deref(), Some("⌘ Q is Quit Tessel"));
        assert_eq!(no("cmd-|").as_deref(), Some("⌘ | is used by All chats"), "shift and backslash, as the mac reports it");
        assert_eq!(no("ctrl-c").as_deref(), Some("⌃ C belongs to text and terminals"));
        for keys in ["n", "shift-n", "alt-n", "f5"] {
            assert_eq!(no(keys).as_deref(), Some("A shortcut needs ⌘ or ⌃ and a key"), "{keys}");
        }
        assert_eq!(no("cmd-n"), None, "its own");
        assert_eq!(no("shift-cmd-n"), None);
        assert_eq!(no("ctrl-1"), None);
        assert_eq!(s.refusal(at("session.allow"), "cmd-enter"), None);
        assert!(no("cmd-enter").is_some());
    }

    #[test]
    fn a_file_that_makes_no_sense_says_where() {
        let wrong = |v: Value| Shortcuts::parse(&v).unwrap_err();
        assert!(wrong(json!({"session.nwe": "cmd-e"})).contains("session.new"));
        assert!(wrong(json!({"session.new": 3})).starts_with("keys.session.new:"));
        assert!(wrong(json!({"session.new": "cmd-e-x"})).contains("isn't a shortcut"));
        assert!(wrong(json!({"session.new": "cmd-v"})).contains("Paste"));
        assert!(wrong(json!({"session.new": "cmd-e", "session.next": "cmd-e"})).contains("both ⌘ E"));
        assert!(wrong(json!({"session.send": "cmd-e"})).contains("no command"));
        assert!(wrong(json!([])).starts_with("keys: expected an object"));
    }

    #[test]
    fn a_shifted_symbol_is_bound_the_way_the_mac_reports_it_too() {
        assert_eq!(as_reported("shift-cmd-\\").as_deref(), Some("cmd-|"));
        assert_eq!(as_reported("shift-cmd-2").as_deref(), Some("cmd-@"));
        assert_eq!(as_reported("shift-cmd-n"), None);
        assert_eq!(as_reported("cmd-2"), None);
        assert!(same("cmd-|", "shift-cmd-\\"));
    }
}
