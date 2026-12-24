use anyhow::bail;
use std::time::Duration;
use tessel_client::Client;
use tessel_proto::connection::{Connection, Does, Mode, SignIn, Status};
use tessel_proto::{Request, Response};

const OPS: &str = "ls, show, add, new, key, mode or rm";
const LOOKS: usize = 80;
const BETWEEN: Duration = Duration::from_millis(500);

struct All {
    connections: Vec<Connection>,
    shelf: Vec<Connection>,
    added: Option<String>,
}

async fn ask(client: &Client, req: Request) -> anyhow::Result<All> {
    match client.request(req).await? {
        Response::Connections { connections, shelf, added, .. } => Ok(All { connections, shelf, added }),
        _ => bail!("unexpected reply"),
    }
}

async fn settled(client: &Client, id: &str) -> anyhow::Result<Connection> {
    let mut looks = 0;
    loop {
        let all = ask(client, Request::Connections).await?;
        let Some(c) = all.connections.into_iter().find(|c| c.id == id) else { bail!("there's no connection {id}") };
        looks += 1;
        if c.status != Status::Checking || looks > LOOKS {
            return Ok(c);
        }
        tokio::time::sleep(BETWEEN).await;
    }
}

fn mode_word(mode: Mode) -> &'static str {
    match mode {
        Mode::Read => "read",
        Mode::Ask => "ask",
        Mode::Go => "go",
        Mode::Unknown => "?",
    }
}

fn status_words(c: &Connection) -> String {
    match &c.status {
        Status::On => format!("on, {} tools", c.tools.len()),
        Status::SignIn if c.sign_in == SignIn::Key => format!("needs a key: pipe it to `tesselctl connection key {}`{}", c.id, c.key_from.as_deref().map(|f| format!(" (get one at {f})")).unwrap_or_default()),
        Status::SignIn => "needs you to sign in".to_owned(),
        Status::Checking => "checking".into(),
        Status::Failed { why } => format!("not working: {why}"),
        Status::Off if c.path.is_empty() => "not added".into(),
        Status::Off => format!("off until you've looked its file over: `tesselctl connection mode {} ask` turns it on", c.id),
        Status::Unknown => "?".into(),
    }
}

fn line(c: &Connection) -> String {
    let mut out = format!("{:<14} {:<5} {}\n", c.id, mode_word(c.mode), status_words(c));
    c.problems.iter().for_each(|p| out.push_str(&format!("  {p}\n")));
    out
}

fn whole(c: &Connection) -> String {
    let mut out = format!("{}{}\n{}\n{}, mode {}\n", c.name, if c.about.is_empty() { String::new() } else { format!(": {}", c.about) }, c.server, status_words(c), mode_word(c.mode));
    for (does, head) in [(Does::Read, "looks"), (Does::Write, "changes"), (Does::Destroy, "always asks")] {
        let names: Vec<&str> = c.tools.iter().filter(|t| t.does == does).map(|t| t.name.as_str()).collect();
        if !names.is_empty() {
            out.push_str(&format!("{head}: {}\n", names.join(", ")));
        }
    }
    for e in &c.events {
        let starts = if e.starts.is_empty() { String::new() } else { format!(", starts {}", e.starts.join(", ")) };
        out.push_str(&format!("event {}/{}: {}{starts}{}\n", c.id, e.id, e.name, e.problem.as_deref().map(|p| format!(" ({p})")).unwrap_or_default()));
    }
    if !c.teams.is_empty() {
        out.push_str(&format!("teams: {}\n", c.teams.join(", ")));
    }
    c.problems.iter().for_each(|p| out.push_str(&format!("to fix: {p}\n")));
    if !c.path.is_empty() {
        out.push_str(&format!("{}\n", c.path));
    }
    out
}

fn command_line(words: &[String]) -> String {
    match words {
        [one] => one.clone(),
        many => many.iter().map(|w| if w.is_empty() || w.contains(|c: char| c.is_whitespace() || "\"'\\".contains(c)) { format!("\"{}\"", w.replace('\\', "\\\\").replace('"', "\\\"")) } else { w.clone() }).collect::<Vec<_>>().join(" "),
    }
}

fn piped(id: &str) -> anyhow::Result<String> {
    if std::io::IsTerminal::is_terminal(&std::io::stdin()) {
        bail!("pipe the key in, so it's never on screen or in your shell's history: pbpaste | tesselctl connection key {id}");
    }
    let mut key = String::new();
    std::io::Read::read_to_string(&mut std::io::stdin(), &mut key)?;
    Ok(key.trim().to_owned())
}

pub async fn run(client: &Client, rest: Vec<String>, json: bool) -> anyhow::Result<()> {
    let op = rest.first().map_or("ls", String::as_str);
    let id = || rest.get(1).cloned().ok_or_else(|| anyhow::anyhow!("which connection? tesselctl connection ls has them"));
    let show = |c: &Connection| -> anyhow::Result<()> {
        if json { println!("{}", serde_json::to_string_pretty(c)?) } else { print!("{}", whole(c)) }
        Ok(())
    };
    match op {
        "ls" => {
            let all = ask(client, Request::Connections).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&serde_json::json!({"connections": all.connections, "shelf": all.shelf}))?);
                return Ok(());
            }
            all.connections.iter().for_each(|c| print!("{}", line(c)));
            if !all.shelf.is_empty() {
                println!("ready to add: {}", all.shelf.iter().map(|c| c.id.as_str()).collect::<Vec<_>>().join(", "));
            }
        }
        "show" => {
            let id = id()?;
            let all = ask(client, Request::Connections).await?;
            let found = all.connections.iter().chain(&all.shelf).find(|c| c.id == id || c.name.eq_ignore_ascii_case(&id));
            show(found.ok_or_else(|| anyhow::anyhow!("there's no connection {id}"))?)?;
        }
        "add" | "new" => {
            let req = if op == "add" {
                Request::ConnectionAdd { id: id()? }
            } else {
                let (Some(name), Some(server)) = (rest.get(1), rest.get(2..).filter(|s| !s.is_empty())) else { bail!("usage: tesselctl connection new NAME https://… (or the command that starts it)") };
                Request::ConnectionNew { name: name.clone(), server: command_line(server) }
            };
            let Some(added) = ask(client, req).await?.added else { bail!("unexpected reply") };
            show(&settled(client, &added).await?)?;
        }
        "key" => {
            let id = id()?;
            let key = piped(&id)?;
            ask(client, Request::Connections).await?;
            ask(client, Request::ConnectionKey { id: id.clone(), key }).await?;
            show(&settled(client, &id).await?)?;
        }
        "mode" => {
            let id = id()?;
            let mode = match rest.get(2).map(String::as_str) {
                Some("read") => Mode::Read,
                Some("ask") => Mode::Ask,
                Some("go") => Mode::Go,
                _ => bail!("usage: tesselctl connection mode {id} read|ask|go"),
            };
            ask(client, Request::Connections).await?;
            ask(client, Request::ConnectionMode { id: id.clone(), mode }).await?;
            show(&settled(client, &id).await?)?;
        }
        "rm" => {
            ask(client, Request::ConnectionRemove { id: id()? }).await?;
        }
        other => bail!("connection has no {other}: {OPS}"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connection_says_what_it_needs_and_what_its_tools_do() {
        let mut c = Connection { id: "work".into(), name: "Work".into(), server: "https://work.example/mcp".into(), sign_in: SignIn::Key, key_from: Some("https://work.example/keys".into()), status: Status::SignIn, ..Default::default() };
        assert!(line(&c).contains("connection key work` (get one at https://work.example/keys)"), "{}", line(&c));
        c.status = Status::On;
        c.tools = [("list", Does::Read), ("save", Does::Write), ("delete", Does::Destroy)].map(|(n, does)| tessel_proto::connection::Tool { name: n.into(), does, ..Default::default() }).to_vec();
        let said = whole(&c);
        assert!(said.contains("on, 3 tools, mode ask") && said.contains("looks: list\nchanges: save\nalways asks: delete\n"), "{said}");
    }

    #[test]
    fn a_command_keeps_its_words() {
        let words = |w: &[&str]| command_line(&w.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>());
        assert_eq!(words(&["npx -y thing"]), "npx -y thing");
        assert_eq!(words(&["npx", "-y", "my notes", ""]), "npx -y \"my notes\" \"\"");
    }
}
