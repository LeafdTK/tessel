//! tesselctl: drive the tessel daemon from a terminal.
//!
//! everything the app can do goes through the same socket, so everything the
//! app can do can be done (and tested) from here.
#![recursion_limit = "256"]

mod calendar;
mod connection;
mod machine;
mod mcp;
mod remote;
mod shell;

use anyhow::{Context, bail};
use tessel_client::{Client, ClientError, Events};
use tessel_proto::task::Task;
use tessel_proto::timing::Spent;
use tessel_proto::*;
use std::path::PathBuf;
use uuid::Uuid;

const OLDER: &str = "the daemon is older than tesselctl: `tesselctl daemon restart` runs the new one";

const HELP: &str = "tesselctl: drive the tessel daemon

  tesselctl version                         client and daemon versions
  tesselctl ls [--json]                     list sessions
  tesselctl find WORDS [--json]             the chats where something was said
  tesselctl new [options] [prompt...]       create a session, print its id
      --cwd DIR        where it runs (default: here)
      --worktree       give it a fresh git worktree of the repo at --cwd
      --base REF       branch/ref the worktree starts from
      --name NAME      worktree and branch name
      --branch NAME    work on a branch that's there, in a worktree of its own
      --pr PR          work on a pull request's own branch: its number or link
      --issue ISSUE    a new branch for a GitHub issue; the first message carries the issue
      --goal TEXT      the one-line \"what is this\"
      --model MODEL
  tesselctl starts [DIR] [--json]           what a chat can start from: branches, pull requests and issues
  tesselctl send SESSION [--queue] text...  send a message: a working agent takes it after the step it's on.
                                            --queue: once its turn ends, or the usage limit resets
  tesselctl queue SESSION [--json]          what's queued
  tesselctl queue SESSION now|up|down|rm [N]  send number N now (default: the first), move it, or take it back
  tesselctl events SESSION [--follow] [--json]   show the transcript, then live events
  tesselctl watch [--json]                  live summary of every session
  tesselctl ask [--repo DIR] text...        talk to the factory agent: it answers, files work, builds goals
  tesselctl approve SESSION [REQUEST]       allow a pending request (default: the oldest)
      --always         and stop asking for the commands it offers, in this repository
  tesselctl spent [--json]                  new tokens by day, model and project, without what the cache gave back
  tesselctl allowed [--repo DIR] [--json]   what's always allowed, by repository
  tesselctl allowed rm ID                   ask about it again
  tesselctl seal [DIR] [--accept MARK]      what changed in a sealed repository's settings since you accepted them
  tesselctl deny SESSION [REQUEST] [--message TEXT]
  tesselctl interrupt SESSION
  tesselctl carry-on SESSION on|off         after a usage limit resets, carry on by itself (on unless you turn it off)
  tesselctl seen SESSION                    mark as looked at
  tesselctl goal SESSION text...
  tesselctl model SESSION MODEL             switch model (an alias like sonnet, or a full id)
  tesselctl mode SESSION MODE               default, acceptEdits, auto or plan
  tesselctl effort SESSION LEVEL            low, medium, high, xhigh, max or default
  tesselctl fast SESSION on|off             fast mode, where the model has it
  tesselctl link SESSION DIR                let the agent work in another folder too
  tesselctl visual SESSION on|off           watch the agent work: its Bash commands live in a terminal, browser steps paced
  tesselctl models                          the models the agent offers
  tesselctl ps [--json]                     what agents started that's still running (left behind ones first)
  tesselctl ps stop PID [--force]           stop one, and everything under it
  tesselctl secret vercel [--remove]        keep a key in the keychain: vercel makes dev boxes in vercel sandboxes
  tesselctl task add TITLE… [--spec TEXT] [--after ID]… [--ready] [--plan] [--budget USD] [--repo DIR]
             [--land open|merge|main|keep|branch:NAME]   what happens when it's done
                                            --plan: an agent splits it into small tasks first
                                            a task for the board; ready ones are worked on in workspaces of
                                            their own, proved, and wait for you to land them
  tesselctl task add TITLE… --try FILE [--ready]   someone uses the app as it is on main and says what works:
                                            FILE is a JSON list of {title, steps, expect, needs}
  tesselctl task issues [--repo DIR]         the project's open GitHub issues
  tesselctl task solve ISSUE [--draft] [--repo DIR]   a GitHub issue (42, #42 or its link) becomes a task,
                                            started at once; landing it closes the issue
  tesselctl task slack CHANNEL [--repo DIR] [--since YYYY-MM-DD|7d|24h] [--note TEXT] [--start]
                                            read a Slack channel and file its requests and bugs as tasks
                                            (drafts; --start makes them ready). each read starts where the
                                            last ended, and a message is never filed twice. the token is
                                            a key named slack (Settings, Keys)
  tesselctl slack channels                  the Slack channels the bot is in
  tesselctl task ls [--all]                 the board; --all with what's archived
  tesselctl task ready|draft|land|drop|decide ID | finish ID open|merge|main|keep|branch:NAME
  tesselctl task pr ID URL | change ID TEXT…
  tesselctl task choose ID N                answer a task's question with its option N (as task ls numbers them)
  tesselctl task link ID [PORT] [--app NAME] [--share] [--close]   a page of its app you can change things on; --app picks one of several, --share only shows it
  tesselctl task download ID [--fresh]   what it makes, as a file to open here; --fresh builds it again
  tesselctl task due ID DATE                when it should be done: 2026-12-24, friday, 3d, or none
  tesselctl task clear [ID…]                take finished work off the board (or just these) (it stays in your history)
  tesselctl task events [ID] [--since N] [--limit N] [--follow] [--json]
  tesselctl task time ID [--json]
                                            what happened to the tasks (or one), as tessel logged it: every
                                            move, proof, review, landing, retry and watchdog action
  tesselctl key add NAME [--preset github|github-git] [--for HOST]… [--env VAR] [--method M]… [--path P]…
             [--from 'gh auth token']       a key agents use without ever seeing it: kept in the keychain, added
                                            by tessel on the way out, only for those hosts, methods and paths
                                            (or pipe the secret in). agents get $VAR set to a placeholder
  tesselctl key ls|rm NAME|uses             your keys, and what used them
  tesselctl key add calendar [--email YOU]  pipe in your calendar's private link (https or webcal): read only by
                                            tessel, never given to agents. Slack messages to you wait while
                                            you're in a meeting. your email tells it which ones you declined
  tesselctl calendar [--json]               today's events
  tesselctl learned [rm ID] [--json]        what agents learned from work the checks sent back
  tesselctl design [ls|show NAME] [--json]  how your apps look: colours, type, and the patterns screens are made of
  tesselctl design add FROM                 one from a folder, an https link to a DESIGN.md or a GitHub repository
  tesselctl design use NAME [REPO]          give a project (or this folder's) that design
  tesselctl design default NAME|none        what new apps get
  tesselctl design rm NAME
  tesselctl host run NAME -- COMMAND        run a shell command on a vercel box, and print what it says
  tesselctl host tailscale NAME [--key]     put a vercel box on your tailnet, with kubectl to your cluster
                                            (--key: pipe in a reusable, ephemeral auth key first)
  tesselctl host keys NAME [--off]          share your keys with a vercel box: its firewall adds them, so
                                            they never enter it
  tesselctl metrics [--json]                what the factory has landed, what it cost, what was reverted
  tesselctl factory pause|resume|status     stop the factory spending: agents at work are interrupted, nothing
                                            new starts, nothing lands; resume carries on where it was
  tesselctl factory cap PERCENT|off         start nothing new once this much of the weekly limit is spent;
                                            it carries on by itself when the week resets
  tesselctl factory bother me|agent|ui|full|RULE…   when finished work comes to you: all of it, critical
                                            decisions, only how things look, never, or when your own rule says
  tesselctl checkup [REPO] [--nightly | --every CRON]   run every check, scenario and screenshot on main
                                            now, and file a task for each thing that broke (or every night)
  tesselctl shot URL OUT.png [--size 1280x800] [--wait MS]   a screenshot of a web page, with headless
                                            Chrome: for [proof] look in web projects
  tesselctl tidy REPO [--every CRON]        once a week (or as often as you say), an agent files up to 3 small
                                            cleanups for that repository as drafts on the board
  tesselctl team [ls]                       your teams, and the ones ready to add
  tesselctl team add|show|rm TEAM           add a ready-made one, see who's in it and its limits, take it away
  tesselctl team run TEAM/WORK [name=value…]   start a piece of its work
  tesselctl team say TEAM TEXT…             talk to its lead
  tesselctl team save TEAM FILE.yaml        change it, or make a new one
  tesselctl team accept|decline TEAM        a team your main agent proposed (show it first): set it up, or not
  tesselctl connection [ls]                 the services your agents can use, and the ones ready to add
  tesselctl connection add ID               one tessel comes with, like linear
  tesselctl connection new NAME SERVER      any other: the address of an MCP server, or the command that starts one
  tesselctl connection show|rm ID           its tools and events, or take it away with its key
  tesselctl connection key ID               pipe its key in: it's kept in the keychain, and agents never see it
  tesselctl connection sign-in ID           sign in to it in your browser
  tesselctl connection uses                 what used them last
  tesselctl connection mode ID read|ask|go  only look, ask you before changing something (as it starts), or
                                            don't ask. deleting always asks
  tesselctl fire WORKFLOW [--title T] [--event JSON]   run a workflow as its trigger would (from a webhook,
                                            a script, anything that can run a command)
  tesselctl triggers [--json]               workflows that run by themselves, and when they last did
  tesselctl daemon install|uninstall [--print]   start tesseld at login, so triggers run with the app closed
  tesselctl prove SESSION [--json]          check a chat's change: its verify commands, the house rules
                                            (.tessel/rules), and independent reviewers. exits 1 when it fails
  tesselctl feedback SESSION [--json]       its pull request's failed checks with the end of their logs, unresolved
                                            comments, and whether it conflicts
  tesselctl feedback SESSION send [ID…] [--say TEXT] [--queue]   send them to its agent: all of it, or only these
  tesselctl rules SESSION [--json]          the rules, knowledge and checks that apply where it works
  tesselctl rm SESSION [--worktree]         delete (optionally with its worktree): kept 30 days in recently deleted,
                                            with the worktree's uncommitted work
  tesselctl archive SESSION                 take a chat out of the list, keeping it and its worktree
  tesselctl archived [--json]               what's archived
  tesselctl deleted [--json]                what's in recently deleted
  tesselctl restore SESSION                 bring an archived or deleted chat back (and its worktree, with its work)
  tesselctl purge SESSION                   delete a deleted chat for good
  tesselctl open PATH[:LINE[:COL]]... [--wait]   show files in the window, the caret at LINE;
                                            --wait returns once each is closed (0 saved or
                                            clean, 1 edits thrown away), so EDITOR='tesselctl open --wait'
  tesselctl daemon start|stop
  tesselctl daemon restart [--now] [--wait SECS]   a new daemon (the binary on disk now)
                                            takes over: terminals and agents keep running

  the window: if you can click it, you can script it.
  tesselctl ui ls [--json]                  what the window shows: panes, drawers, theme
  tesselctl ui commands                     every command the window takes
  tesselctl ui COMMAND [key=value...]       run one, e.g. ui pane.show module=git pane=@focused
      (values that read as json are json: worktree=true, hex=null)
  tesselctl ui split [right|down] [PANE]    split a pane (default: the focused one, to the right)
  tesselctl ui close|zoom [PANE]
  tesselctl ui show MODULE [PANE]           show a module in a pane
  tesselctl ui focus PANE
  tesselctl ui theme tessel|orchard
  tesselctl ui events [--filter KIND,...]   what windows do, as json lines
  tesselctl ui windows                      the open windows
  tesselctl ui shot [PATH]                  a picture of the window, as a PNG

  live ui in a session's chat (what agents draw with their tessel_surface tool):
  tesselctl surface SESSION put NAME JSON [--pane]
  tesselctl surface SESSION set NAME ELEMENT JSON
  tesselctl surface SESSION remove NAME
  tesselctl mcp                             tessel as MCP tools, on stdin/stdout (agents get this)

  a session's repository (what the git pane does):
  tesselctl git SESSION log [-n 30]         history across branches, newest first
  tesselctl git SESSION status              staged and not
  tesselctl git SESSION stage|unstage PATH...
  tesselctl git SESSION lines PATH 4-9 [--unstage] [--old]
                                            stage (or unstage) only those lines
  tesselctl git SESSION commit MESSAGE...
  tesselctl git SESSION undo                take back the last thing tessel did here
  tesselctl git SESSION suggest             a commit message for what's staged

  terminals the daemon runs (ghostty's emulator; they outlive windows):
  tesselctl term ls
  tesselctl term open [--cwd DIR] [--session S] [--size 120x32] [-- COMMAND...]
                                            a login shell, or COMMAND run by one; prints its id
  tesselctl term send ID TEXT...            type TEXT (no return)
  tesselctl term run ID COMMAND...          type COMMAND and return
  tesselctl term capture ID [--history] [--ansi|--html]
                                            the text on screen (with --history, all of it), plain,
                                            with its colours as escape sequences, or as HTML
  tesselctl term process ID [--json]        what's running in it now: pid, command, folder
  tesselctl term keep-open ID on|off        stay once its program exits (on, the default), or go
  tesselctl term wait ID [--text T] [--timeout SECS]
                                            until the screen shows T, or until it exits
  tesselctl term attach ID                  its output, raw, as it comes
  tesselctl term close ID

  tesselctl settings [key=value...]         the daemon's settings; with pairs, change them
      e.g. settings agent_tools=false     agents no longer get tessel's tools
      settings notify='{\"finished\":false}'   what a notification comes for: permission, question,
                                            finished, error, blocked; sound; quiet {on, from_min, to_min}
      --window NAME    which window (default: the one opened last)
      PANE is a pane id, @focused, or the module it shows

  other machines (what Settings › Hosts does): a dev box runs its own daemon, reached over quic
  tesselctl host ls [--json]                the hosts, and which one the window shows
  tesselctl host add USER@HOST [--name N] [--key ~/.ssh/KEY]
                                            add one and set it up over ssh: tessel copied there,
      [--port 7731] [--no-claude]           this mac let in, its quic service started, claude installed
  tesselctl host add --vercel NAME [--vcpus 1|2|4|8|16|32] [--image IMAGE] [--fresh]
                                            a dev box in a vercel sandbox (token: `secret vercel`;
                                            team and project: ~/.tessel/vercel.json). it runs while
                                            shown, stops by itself after, and keeps its disk
                                            (--fresh: it starts clean each time)
  tesselctl host stop HOST                  stop a sandbox now
  tesselctl host snapshots HOST [--keep N]  what its old snapshots take up, or delete all but the newest N
  tesselctl host keep HOST on|off           a sandbox that runs with this mac closed (and
                                            comes back by itself after vercel's daily limit)
  tesselctl host ping HOST                  how fast it is: connecting, the path, round trips
  tesselctl host bring HOST [--what a,b,…] [--sign-in | --claude-token TOKEN|-]
                                            bring your claude there: claude-md, settings, skills,
                                            commands, agents, mcp, git, gh (default: what's suggested);
                                            --sign-in makes it a claude token (your browser, once);
                                            --claude-token uses one you have (`claude setup-token`), - reads stdin
  tesselctl host net [via=auto|quic|ws] [relay=n0|none|https://…] [lookup=on|off]
                                            how sandboxes are reached (Settings › Hosts)
  tesselctl host setup|update HOST          again: brings tessel there up to date
  tesselctl host use HOST|mac               which one the window shows
  tesselctl host rm HOST [--keep-sandbox]   a sandbox is deleted from vercel too, its disk
                                            with it; --keep-sandbox removes it from tessel only
  tesselctl host key                        this mac's key, as hosts know it
  on a host:
  tesselctl remote serve [--port 7731]      the quic service: lets in allowed macs, relays to the daemon
  tesselctl remote install [--port 7731]    keep it running (systemd user service); prints the host's key
  tesselctl remote serve-ws [--port 7733]   the same over websockets, for hosts behind an https proxy
  tesselctl remote allow FINGERPRINT [NAME] | revoke FINGERPRINT|NAME | clients | host-key
  tesselctl bridge                          stdin/stdout to the daemon (how ssh reaches it)

SESSION may be any unique prefix of a session id.
global: --no-start   do not start a daemon if none is running
        --host HOST  talk to a host's daemon instead of this machine's (also $TESSEL_HOST)
env:    TESSEL_HOME  which daemon (default ~/.tessel)";

fn state_word(t: &tessel_proto::task::Task) -> String {
    if t.state == tessel_proto::task::TaskState::Landed && t.landed.is_none() && t.pr.is_some() { "pr ready".into() } else { format!("{:?}", t.state).to_lowercase() }
}

fn reaches_the_daemon_for_others(args: &[String]) -> bool {
    let word = |i: usize| args.get(i).map(String::as_str);
    word(0) == Some("bridge") || word(0) == Some("remote") && matches!(word(1), Some("serve" | "serve-ws" | "keep"))
}

fn main() {
    // as a visual-mode agent's shell prefix: before anything else, so the
    // shells it only passes on cost one exec and nothing more.
    let args: Vec<String> = std::env::args().collect();
    if args.first().and_then(|a| a.rsplit('/').next()) == Some(shell::NAME) {
        shell::main(args);
    }
    if args.iter().any(|a| a == "task" || a == "--help") {
        unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
    }
    if reaches_the_daemon_for_others(&std::env::args().skip(1).collect::<Vec<_>>()) {
        tessel_remote::service::be_ordinary();
    }
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("a runtime");
    if let Err(e) = rt.block_on(run()) {
        eprintln!("tesselctl: {e:#}");
        std::process::exit(1);
    }
}

/// talking to a host's daemon (`--host`): its paths are its own, not resolved here.
static ON_HOST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

struct Args {
    rest: Vec<String>,
}

impl Args {
    /// remove `--flag` if present.
    fn flag(&mut self, name: &str) -> bool {
        match self.rest.iter().position(|a| a == name) {
            Some(i) => {
                self.rest.remove(i);
                true
            }
            None => false,
        }
    }

    /// remove `--name VALUE` if present.
    fn opt(&mut self, name: &str) -> anyhow::Result<Option<String>> {
        match self.rest.iter().position(|a| a == name) {
            Some(i) if i + 1 < self.rest.len() => {
                self.rest.remove(i);
                Ok(Some(self.rest.remove(i)))
            }
            Some(_) => bail!("{name} needs a value"),
            None => Ok(None),
        }
    }

    fn next(&mut self, what: &str) -> anyhow::Result<String> {
        if self.rest.is_empty() {
            bail!("missing {what} (see tesselctl --help)");
        }
        Ok(self.rest.remove(0))
    }
}

async fn run() -> anyhow::Result<()> {
    tessel_proto::local::move_from_photon(&tessel_proto::local::home()).map_err(anyhow::Error::msg)?;
    let mut args = Args { rest: std::env::args().skip(1).collect() };
    if args.rest.is_empty() || args.flag("--help") || args.flag("-h") {
        println!("{HELP}\n{}", machine::HELP);
        return Ok(());
    }
    let no_start = args.flag("--no-start");
    let json = args.flag("--json");
    let on_host = args.opt("--host")?.or_else(|| std::env::var("TESSEL_HOST").ok().filter(|h| !h.is_empty()));
    let home = tessel_proto::local::home();
    let cmd = args.next("a command")?;

    // tessel as tools for an agent: connects only when a tool is used.
    if cmd == "mcp" {
        return match args.rest.first() {
            Some(id) => connection::serve(id.clone()).await,
            None => mcp::serve().await,
        };
    }

    if cmd == "too-much" {
        too_much();
        return Ok(());
    }

    if cmd == "shot" {
        let url = args.next("a URL")?;
        let out = std::path::PathBuf::from(args.next("where to save the PNG")?);
        let size = args.opt("--size")?.unwrap_or_else(|| "1280x800".into());
        let wait = args.opt("--wait")?.map(|s| s.parse::<u64>()).transpose()?.unwrap_or(1500);
        return shot(&url, &out, &size, wait);
    }

    if cmd == "daemon" {
        let what = args.next("start, stop or restart")?;
        // a host's daemon can be restarted from here; starting and stopping it is the host's own business.
        if on_host.is_some() && what != "restart" {
            bail!("`daemon {what}` is for this machine's daemon; a host's is started by `tesselctl host setup`, and stopped with its machine");
        }
        return match what.as_str() {
            "restart" => {
                let now = args.flag("--now");
                let wait_secs = args.opt("--wait")?.map(|s| s.parse()).transpose()?;
                let mut _link = None;
                let (c, w) = match &on_host {
                    Some(which) => {
                        let hosts = tessel_remote::hosts::Hosts::load(&home);
                        let host = hosts.find(which).with_context(|| format!("no host {which} (tesselctl host ls)"))?;
                        let r = tessel_remote::connect(&home, host, "tesselctl").await.with_context(|| format!("reaching {}", host.name))?;
                        _link = Some(r.link);
                        (r.client, r.welcome)
                    }
                    None => {
                        let (c, _, w) = Client::connect(&tessel_proto::local::socket(&home), "tesselctl").await?;
                        (c, w)
                    }
                };
                if !w.capabilities.iter().any(|c| c == "handoff") {
                    bail!("this daemon (pid {}) can't hand over to a new one; `tesselctl daemon stop` stops it, and what it runs with it", w.daemon_pid);
                }
                // a daemon that can't carry a turn across waits for it: say so, so a wait isn't a mystery.
                if !now
                    && !w.capabilities.iter().any(|c| c == "carry-turns")
                    && let Ok(Response::Sessions { sessions }) = c.request(Request::SessionList).await
                {
                    let busy = sessions.iter().filter(|s| matches!(s.run_state, tessel_proto::RunState::Working | tessel_proto::RunState::Starting) || s.attention.as_ref().is_some_and(|a| matches!(a.reason, tessel_proto::AttentionReason::NeedsPermission | tessel_proto::AttentionReason::NeedsInput))).count();
                    if busy > 0 {
                        eprintln!("waiting for {busy} agent(s) to finish their turn (--now cuts them short)");
                    }
                }
                // a host's daemon is replaced by its own binary on disk (`host update` puts a new one there).
                let bin = tessel_client::daemon_binary();
                let bin = (on_host.is_none() && bin.is_absolute()).then(|| bin.to_string_lossy().into_owned());
                match c.request(Request::DaemonRestart { now, wait_secs, bin }).await? {
                    Response::Restarted { pid, terminals, agents, cut_short } => {
                        println!("restarted: tesseld pid {} took over from pid {}", pid, w.daemon_pid);
                        println!("  kept running: {terminals} terminal(s), {agents} agent(s)");
                        if cut_short > 0 {
                            println!("  cut short mid-turn: {cut_short} agent(s); they pick up again from their conversations");
                        }
                    }
                    other => bail!("unexpected reply {other:?}"),
                }
                Ok(())
            }
            "install" | "uninstall" => {
                let bin = tessel_client::daemon_binary();
                let print = args.flag("--print");
                let (path, text) = service_file(&home, &bin);
                if print {
                    println!("{text}");
                    return Ok(());
                }
                if what == "uninstall" {
                    let _ = std::fs::remove_file(&path);
                    println!("removed {}: tessel starts with the app again", path.display());
                    return Ok(());
                }
                std::fs::create_dir_all(path.parent().unwrap())?;
                std::fs::write(&path, text)?;
                println!("wrote {}: tesseld starts at login and comes back if it stops, so triggers run with the app closed", path.display());
                if cfg!(target_os = "macos") {
                    println!("load it now: launchctl bootstrap gui/$(id -u) {}", path.display());
                } else {
                    println!("load it now: systemctl --user enable --now tesseld");
                }
                Ok(())
            }
            "start" => {
                let (_, _, w) = tessel_client::connect_or_start(&home, "tesselctl").await?;
                println!("tesseld {} running, pid {}", w.build, w.daemon_pid);
                Ok(())
            }
            "stop" => match Client::connect(&tessel_proto::local::socket(&home), "tesselctl").await {
                Ok((c, _, w)) => {
                    // the daemon may close the connection before the reply lands; either way it's stopping.
                    let _ = c.request(Request::Shutdown).await;
                    println!("stopped tesseld pid {}", w.daemon_pid);
                    Ok(())
                }
                Err(ClientError::Connect { .. }) => {
                    println!("no daemon running");
                    Ok(())
                }
                Err(e) => Err(e.into()),
            },
            other => bail!("unknown daemon command {other}"),
        };
    }

    if cmd == "remote" {
        return remote::remote(&home, &mut args).await;
    }
    if cmd == "bridge" {
        return tessel_remote::service::bridge(&home).await;
    }
    if cmd == "host" {
        return remote::host(&home, &mut args, json).await;
    }

    // a key for a service tessel uses, kept in this Mac's keychain: asked for by
    // macOS itself (hidden as it's typed), so it's in no argument, file or log.
    if args.rest.first().map(String::as_str) == Some("secret") {
        args.rest.remove(0);
        let name = args.next("which: vercel")?;
        anyhow::ensure!(name == "vercel", "the keys tessel keeps: vercel");
        let remove = args.flag("--remove");
        let status = if remove {
            std::process::Command::new("security").args(["delete-generic-password", "-s", "tessel", "-a", &name]).status()?
        } else {
            println!("paste your {name} key and press return (it isn't shown):");
            // -w last, with no value: security asks for it.
            std::process::Command::new("security").args(["add-generic-password", "-U", "-s", "tessel", "-a", &name, "-l", &format!("tessel: {name} key"), "-w"]).status()?
        };
        anyhow::ensure!(status.success(), "the keychain said no");
        let saved = "dev boxes can be made in vercel sandboxes with it";
        println!("{}", if remove { format!("{name} key removed") } else { format!("{name} key saved; {saved}") });
        return Ok(());
    }

    match cmd.as_str() {
        "docker" => return machine::docker(&mut args),
        "cluster" => return machine::cluster(&mut args),
        "screen" => return machine::screen(&mut args),
        _ => {}
    }

    // a host's quic connection: held for as long as the command runs.
    let _link;
    let remote = on_host.is_some();
    ON_HOST.store(remote, std::sync::atomic::Ordering::Relaxed);
    let name = if std::env::var_os("TESSEL_SESSION").is_some() { "tesselctl-agent" } else { "tesselctl" };
    let (client, mut events, welcome) = if let Some(which) = on_host {
        let hosts = tessel_remote::hosts::Hosts::load(&home);
        let host = hosts.find(&which).with_context(|| format!("no host {which} (tesselctl host ls)"))?;
        let c = tessel_remote::connect(&home, host, name).await.with_context(|| format!("reaching {}", host.name))?;
        _link = c.link;
        (c.client, c.events, c.welcome)
    } else if no_start {
        Client::connect(&tessel_proto::local::socket(&home), name).await?
    } else {
        tessel_client::connect_or_start(&home, name).await?
    };
    let client = std::sync::Arc::new(client);

    match cmd.as_str() {
        "version" => {
            println!("tesselctl {} (protocol {PROTO_MAJOR}.{PROTO_MINOR})", env!("CARGO_PKG_VERSION"));
            println!("tesseld   {} (protocol {}.{}) pid {}", welcome.build, welcome.proto_major, welcome.proto_minor, welcome.daemon_pid);
            if daemon_behind(welcome.proto_major, welcome.proto_minor) {
                println!("{OLDER}");
            }
            if client_too_old(welcome.min_client_minor) {
                println!("tesselctl is older than the daemon needs (protocol {}.{} at least)", welcome.proto_major, welcome.min_client_minor);
            }
        }
        "ls" => {
            let Response::Sessions { sessions } = client.request(Request::SessionList).await? else { bail!("unexpected reply") };
            let shown: Vec<_> = sessions.iter().filter(|s| s.archived_ms.is_none()).collect();
            if json {
                println!("{}", serde_json::to_string(&sessions)?);
            } else if shown.is_empty() {
                println!("no sessions");
            } else {
                for s in shown {
                    println!("{}", summary_line(s));
                }
            }
        }
        "new" => {
            // a host's folder is the host's to work out (`~` is its home), not this machine's.
            let cwd = match (args.opt("--cwd")?, remote) {
                (Some(c), true) => PathBuf::from(c),
                (None, true) => PathBuf::from("~"),
                (Some(c), false) => PathBuf::from(c),
                (None, false) => std::env::current_dir()?,
            };
            let cwd = if remote { cwd } else { cwd.canonicalize().with_context(|| format!("{} does not exist", cwd.display()))? };
            let want_worktree = args.flag("--worktree");
            let base = args.opt("--base")?;
            let name = args.opt("--name")?;
            let (branch, pr, issue) = (args.opt("--branch")?, args.opt("--pr")?, args.opt("--issue")?);
            let from = branch.is_some() || pr.is_some() || issue.is_some();
            anyhow::ensure!(!from || welcome.proto_minor >= 58, OLDER);
            let worktree = (want_worktree || from || base.is_some() || name.is_some()).then_some(WorktreeSpec { base, name, branch, pr, issue, ..Default::default() });
            let goal = args.opt("--goal")?;
            let model = args.opt("--model")?;
            let prompt = (!args.rest.is_empty()).then(|| args.rest.join(" "));
            let req = Request::SessionCreate {
                cmd_id: Uuid::new_v4(),
                cwd: cwd.to_string_lossy().into_owned(),
                worktree,
                goal,
                prompt,
                model,
                parent: None, attachments: vec![]
            };
            let Response::Session { summary } = client.request(req).await? else { bail!("unexpected reply") };
            if json {
                println!("{}", serde_json::to_string(&summary)?);
            } else {
                println!("{}", summary.id);
            }
        }
        "starts" => {
            let repo = match args.rest.first() {
                Some(d) if remote => d.clone(),
                Some(d) => std::fs::canonicalize(d).with_context(|| format!("{d} does not exist"))?.to_string_lossy().into_owned(),
                None if remote => "~".into(),
                None => std::env::current_dir()?.to_string_lossy().into_owned(),
            };
            let Response::StartList { starts } = client.request(Request::StartList { repo }).await? else { bail!("unexpected reply") };
            if json {
                println!("{}", serde_json::to_string(&starts)?);
            } else {
                for l in start_lines(&starts) {
                    println!("{l}");
                }
            }
        }
        "ui" => ui(&client, &mut events, &mut args, json).await?,
        "surface" => {
            let session = resolve(&client, &args.next("a session")?).await?;
            let pane = args.flag("--pane");
            let op = match args.next("put, set or remove")?.as_str() {
                "put" => tessel_proto::surface::SurfaceOp::Put {
                    surface: args.next("a surface name")?,
                    node: serde_json::from_str(&args.next("the node, as json")?).context("the node isn't json")?,
                    region: if pane { "pane".into() } else { "inline".into() },
                },
                "set" => tessel_proto::surface::SurfaceOp::Set {
                    surface: args.next("a surface name")?,
                    element: args.next("an element id")?,
                    props: serde_json::from_str(&args.next("the props, as json")?).context("the props aren't json")?,
                },
                "remove" => tessel_proto::surface::SurfaceOp::Remove { surface: args.next("a surface name")? },
                other => bail!("unknown surface op {other}: use put, set or remove"),
            };
            client.request(Request::SurfaceOp { session, op }).await?;
        }
        "term" => term(&client, &mut events, &mut args, json).await?,
        "git" => git(&client, &mut args, json).await?,
        "settings" => {
            let rest: Vec<String> = std::mem::take(&mut args.rest);
            let reply = if rest.is_empty() { client.request(Request::Settings).await? } else { client.request(Request::SetSettings { patch: ui_args(&rest)? }).await? };
            let Response::Settings { settings } = reply else { bail!("unexpected reply") };
            if json {
                println!("{}", serde_json::to_string(&settings)?);
            } else {
                for (k, v) in serde_json::to_value(&settings)?.as_object().into_iter().flatten() {
                    println!("{k} = {v}");
                }
            }
        }
        "open" => {
            let wait = args.flag("--wait");
            if args.rest.is_empty() {
                bail!("open needs a file: tesselctl open PATH[:LINE[:COL]]");
            }
            let Response::Sessions { sessions } = client.request(Request::SessionList).await? else { bail!("unexpected reply") };
            let here = std::env::var("TESSEL_SESSION").ok().and_then(|s| s.parse::<tessel_proto::SessionId>().ok());
            if wait {
                client.request(Request::UiSubscribe { kinds: vec!["file_closed".into()] }).await?;
            }
            let mut code = 0;
            for spec in std::mem::take(&mut args.rest) {
                let (path, line, col) = file_spec(&spec);
                let full = std::fs::canonicalize(&path).map_err(|e| anyhow::anyhow!("{path}: {e}"))?;
                // the session whose folder it's in: this terminal's own first, else the closest.
                let within = |cwd: &str| std::fs::canonicalize(cwd).ok().and_then(|c| full.strip_prefix(&c).ok().map(|r| (c.components().count(), r.to_string_lossy().into_owned())));
                let found = here
                    .and_then(|h| sessions.iter().find(|s| s.id == h))
                    .and_then(|s| within(&s.cwd).map(|(_, rel)| (s.id, rel)))
                    .or_else(|| sessions.iter().filter_map(|s| within(&s.cwd).map(|(depth, rel)| ((depth, s.archived_ms.is_none()), s.id, rel))).max_by_key(|(d, ..)| *d).map(|(_, id, rel)| (id, rel)));
                let Some((session, rel)) = found else {
                    bail!("{} isn't in any session's folder; tessel opens files where its sessions work", full.display());
                };
                let mut a = serde_json::json!({"path": rel, "session": session.to_string()});
                if let Some(l) = line {
                    a["line"] = l.into();
                    a["col"] = col.unwrap_or(1).into();
                }
                ui_exec(&client, &None, "files.open", a).await?;
                if !wait {
                    continue;
                }
                // until it's closed in the window: 1 if edits were thrown away, as editors say.
                loop {
                    let Some(ev) = events.recv().await else { bail!("the daemon went away") };
                    if let Event::Ui { kind, data, .. } = ev
                        && kind == "file_closed"
                        && data["path"] == rel
                        && data["session"] == session.to_string()
                    {
                        if data["discarded"].as_bool() == Some(true) {
                            code = 1;
                        }
                        break;
                    }
                }
            }
            if code != 0 {
                std::process::exit(code);
            }
        }
        "send" => {
            let queue = args.flag("--queue");
            let session = resolve(&client, &args.next("a session")?).await?;
            let text = args.rest.join(" ");
            client.request(Request::SessionSend { cmd_id: Uuid::new_v4(), session, text, attachments: Vec::new(), queue }).await?;
        }
        "queue" => {
            let session = resolve(&client, &args.next("a session")?).await?;
            let Response::Sessions { sessions } = client.request(Request::SessionList).await? else { bail!("unexpected reply") };
            let queued = sessions.into_iter().find(|s| s.id == session).context("that session is gone")?.queued;
            let Some(what) = args.rest.first().cloned() else {
                if json {
                    println!("{}", serde_json::to_string(&queued)?);
                } else {
                    for (n, text) in queued.iter().enumerate() {
                        println!("{}  {}", n + 1, one_line(text, 200));
                    }
                }
                return Ok(());
            };
            let n: usize = args.rest.get(1).map_or(Ok(1), |n| n.parse()).context("which one is a number")?;
            let index = n.checked_sub(1).filter(|i| *i < queued.len()).with_context(|| format!("there's no number {n} in the queue"))?;
            let text = queued[index].clone();
            let (req, said) = match what.as_str() {
                "now" => (Request::SessionSendNow { cmd_id: Uuid::new_v4(), session, index, text: text.clone() }, "sent"),
                "rm" => (Request::SessionUnqueue { session, index, text: text.clone() }, "taken back"),
                "up" => (Request::SessionQueueMove { session, index, text: text.clone(), to: index.saturating_sub(1) }, "moved up"),
                "down" => (Request::SessionQueueMove { session, index, text: text.clone(), to: index + 1 }, "moved down"),
                other => bail!("now, up, down or rm, not {other}"),
            };
            client.request(req).await?;
            println!("{said}: {}", one_line(&text, 200));
        }
        "events" => {
            let follow = args.flag("--follow") || args.flag("-f");
            let session = resolve(&client, &args.next("a session")?).await?;
            let Response::Subscribed { detail: Some(snap), .. } =
                client.request(Request::Subscribe { summary: false, detail: Some(session), tail: 10_000 }).await?
            else {
                bail!("unexpected reply")
            };
            if json {
                println!("{}", serde_json::to_string(&snap)?);
            } else {
                for item in &snap.items {
                    println!("{}", item_line(item));
                }
                for p in &snap.pending {
                    println!("{}", pending_line(p));
                }
                println!("{}", summary_line(&snap.summary));
            }
            if follow {
                follow_events(&mut events, json).await;
            }
        }
        "ask" => {
            let repo = match args.opt("--repo")? {
                Some(r) => r,
                None if remote => String::new(),
                None => std::env::current_dir()?.to_string_lossy().into_owned(),
            };
            let fresh = args.flag("--new");
            let text = std::mem::take(&mut args.rest).join(" ");
            anyhow::ensure!(!text.trim().is_empty(), "say what to ask");
            let Response::Foreman { session: Some(session), .. } = client.request(Request::Foreman { repo, text, session: None, fresh, attachments: Vec::new() }).await? else { bail!("the factory agent didn't start") };
            client.request(Request::Subscribe { summary: true, detail: Some(session), tail: 0 }).await?;
            let mut busy = false;
            while let Some(ev) = events.recv().await {
                match ev {
                    Event::ItemUpserted { item, .. } => match &item.body {
                        tessel_proto::item::ItemBody::Text { text, streaming: false } if item.parent.is_none() && !text.trim().is_empty() => println!("{}\n", text.trim()),
                        tessel_proto::item::ItemBody::Tool { .. } if item.parent.is_none() => println!("{}", item_line(&item)),
                        _ => {}
                    },
                    Event::SessionUpdated { summary } if summary.id == session => {
                        let working = matches!(summary.run_state, RunState::Working | RunState::Starting);
                        if working {
                            busy = true;
                        } else if busy {
                            break;
                        }
                    }
                    _ => {}
                }
            }
        }
        "watch" => {
            let Response::Subscribed { sessions: Some(sessions), .. } =
                client.request(Request::Subscribe { summary: true, detail: None, tail: 0 }).await?
            else {
                bail!("unexpected reply")
            };
            for s in &sessions {
                if json { println!("{}", serde_json::to_string(s)?) } else { println!("{}", summary_line(s)) }
            }
            follow_events(&mut events, json).await;
        }
        "approve" | "deny" => {
            let session = resolve(&client, &args.next("a session")?).await?;
            let message = args.opt("--message")?.unwrap_or_default();
            let always = cmd == "approve" && args.flag("--always");
            let Response::Subscribed { detail: Some(snap), .. } =
                client.request(Request::Subscribe { summary: false, detail: Some(session), tail: 0 }).await?
            else {
                bail!("unexpected reply")
            };
            let request = match args.rest.first() {
                Some(id) => snap.pending.iter().find(|p| p.request_id.0.starts_with(id.as_str())).with_context(|| format!("no pending request {id}"))?,
                None => snap.pending.first().context("nothing is waiting on you in that session")?,
            };
            if always {
                not_from_claude_on_a_host()?;
                if request.always.is_empty() {
                    bail!("this one can only be allowed once: run it again without --always");
                }
                client
                    .request(Request::PermissionAlways { cmd_id: Uuid::new_v4(), session, request_id: request.request_id.clone(), rules: request.always.clone() })
                    .await?;
                println!("always allowed in this repository: {}", rules_line(&request.always));
                return Ok(());
            }
            let decision = if cmd == "approve" { PermissionDecision::Allow { updated_input: None } } else { PermissionDecision::Deny { message: if message.is_empty() { message } else { format!("The person you're working with denied this, so it did not run. They said: {message}") } } };
            client
                .request(Request::PermissionRespond { cmd_id: Uuid::new_v4(), session, request_id: request.request_id.clone(), decision })
                .await?;
            println!("{} {}", if cmd == "approve" { "allowed" } else { "denied" }, pending_line(request));
        }
        "task" | "tasks" => {
            use tessel_proto::task::{Task, TaskAct};
            let line = |t: &Task| {
                let cost = if t.proof_cost_usd > 0.0 { format!("  ${:.2} proving", t.proof_cost_usd) } else { String::new() };
                let after = if t.deps.is_empty() { String::new() } else { format!("  after {}", t.deps.join(", ")) };
                let spent = spent_word(t).map(|w| format!("  {w}")).unwrap_or_default();
                let due = t.due_ms.filter(|_| !t.state.finished()).map(|d| format!("  due {}", due_word(d))).unwrap_or_default();
                format!("{}  {:<8} {}{after}{cost}{spent}{due}", t.id, state_word(t), t.title)
            };
            let sub = if cmd == "tasks" { "ls".to_owned() } else { args.next("ls, add, events, ready, draft, land, walk, change, choose or drop")? };
            let one = |r: Response| match r {
                Response::Task { task } => Ok(task),
                other => Err(anyhow::anyhow!("unexpected reply: {other:?}")),
            };
            match sub.as_str() {
                "ls" => {
                    let Response::Tasks { mut tasks } = client.request(Request::TaskList).await? else { bail!("unexpected reply") };
                    tasks.sort_by_key(|t| (t.state.finished(), t.created_ms));
                    let all = args.flag("--all");
                    if json {
                        println!("{}", serde_json::to_string_pretty(&tasks)?);
                    } else {
                        for t in tasks.iter().filter(|t| all || !t.cleared) {
                            println!("{}", line(t));
                            for o in option_lines(t) {
                                println!("{o}");
                            }
                        }
                    }
                }
                "show" => {
                    let id = args.next("a task")?;
                    let Response::Tasks { tasks } = client.request(Request::TaskList).await? else { bail!("unexpected reply") };
                    let t = tasks.iter().find(|t| t.id == id).or_else(|| tasks.iter().find(|t| t.id.starts_with(&id))).with_context(|| format!("no task {id}"))?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(t)?);
                    } else {
                        for l in task_detail(t) {
                            println!("{l}");
                        }
                    }
                }
                "add" => {
                    let spec = args.opt("--spec")?.unwrap_or_default();
                    let repo = match args.opt("--repo")? {
                        Some(r) => r,
                        None => std::env::current_dir()?.to_string_lossy().into_owned(),
                    };
                    let budget_usd = args.opt("--budget")?.map(|b| b.trim_start_matches('$').parse()).transpose()?;
                    let mut deps = Vec::new();
                    while let Some(d) = args.opt("--after")? {
                        deps.push(d);
                    }
                    let ready = args.flag("--ready");
                    let plan = args.flag("--plan");
                    let land = args.opt("--land")?;
                    let accept = match args.opt("--try")? {
                        Some(f) => things_to_try(&std::fs::read_to_string(&f).with_context(|| format!("reading {f}"))?).with_context(|| f.clone())?,
                        None => Vec::new(),
                    };
                    let walk = !accept.is_empty();
                    let about = args.opt("--about")?.unwrap_or_default();
                    let spec = if walk && spec.trim().is_empty() { TRY_IT.to_owned() } else { spec };
                    let title = args.rest.join(" ");
                    let t = one(client.request(Request::TaskCreate { repo, title, spec, deps, parent: None, ready, budget_usd, plan, from: None, attachments: Vec::new(), land, accept, walk, about }).await?)?;
                    println!("{}", line(&t));
                }
                "issues" => {
                    let repo = match args.opt("--repo")? {
                        Some(r) => r,
                        None => std::env::current_dir()?.to_string_lossy().into_owned(),
                    };
                    let Response::IssueList { issues } = client.request(Request::IssueList { repo }).await? else { bail!("unexpected reply") };
                    for i in issues {
                        println!("#{:<6} {}{}", i.number, i.title, if i.labels.is_empty() { String::new() } else { format!("  [{}]", i.labels.join(", ")) });
                    }
                }
                "solve" => {
                    let repo = match args.opt("--repo")? {
                        Some(r) => r,
                        None => std::env::current_dir()?.to_string_lossy().into_owned(),
                    };
                    let ready = !args.flag("--draft");
                    let issue = args.next("an issue: its number, like 42, or its link")?;
                    let t = one(client.request(Request::TaskFromIssue { repo, issue, ready }).await?)?;
                    println!("{}", line(&t));
                }
                "slack" => {
                    let repo = match args.opt("--repo")? {
                        Some(r) => r,
                        None => std::env::current_dir()?.to_string_lossy().into_owned(),
                    };
                    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs() as i64;
                    let since = args.opt("--since")?.map(|s| since_secs(&s, now)).transpose()?;
                    let note = args.opt("--note")?.unwrap_or_default();
                    let ready = args.flag("--start");
                    let channel = args.next("a channel, like #bugs")?;
                    eprintln!("reading {}…", if channel.starts_with('#') || channel.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()) { channel.clone() } else { format!("#{channel}") });
                    let Response::SlackRead { read, filed, skipped, channel } = client.request(Request::SlackRead { repo, channel, since, note, ready }).await? else { bail!("unexpected reply") };
                    let Response::Tasks { tasks } = client.request(Request::TaskList).await? else { bail!("unexpected reply") };
                    if json {
                        let made: Vec<&Task> = filed.iter().filter_map(|id| tasks.iter().find(|t| &t.id == id)).collect();
                        println!("{}", serde_json::to_string_pretty(&serde_json::json!({"read": read, "skipped": skipped, "channel": channel, "filed": made}))?);
                    } else {
                        println!("{}", slack_summary(read, skipped, filed.len(), &channel));
                        for id in &filed {
                            match tasks.iter().find(|t| &t.id == id) {
                                Some(t) => println!("{}", line(t)),
                                None => println!("{id}"),
                            }
                        }
                    }
                }
                "events" | "log" => {
                    let since = args.opt("--since")?.map(|s| s.parse::<i64>()).transpose().map_err(|_| anyhow::anyhow!("--since is an event's number, as task events prints it"))?;
                    let limit = args.opt("--limit")?.map(|s| s.parse::<u32>()).transpose()?.unwrap_or(500);
                    let follow = args.flag("--follow") || args.flag("-f");
                    let task = args.rest.first().cloned();
                    let Response::TaskEvents { events: logged } = client.request(Request::TaskEvents { since, task: task.clone(), limit }).await? else { bail!("unexpected reply") };
                    let show = |e: &tessel_proto::task::TaskEvent| {
                        if json {
                            println!("{}", serde_json::to_string(e).unwrap_or_default());
                        } else {
                            println!("{}", event_line(e));
                        }
                    };
                    if logged.is_empty() && !follow && !json {
                        println!("nothing logged{}", task.as_ref().map(|t| format!(" for {t}")).unwrap_or_default());
                    }
                    let mut last = since.unwrap_or(0);
                    for e in &logged {
                        show(e);
                        last = last.max(e.id);
                    }
                    if follow {
                        while let Some(ev) = events.recv().await {
                            if let Event::TaskEvent { entry } = ev
                                && entry.id > last
                                && task.as_ref().is_none_or(|t| *t == entry.task_id)
                            {
                                last = entry.id;
                                show(&entry);
                            }
                        }
                    }
                }
                "time" => {
                    let want = args.next("a task or a goal")?;
                    let Response::Tasks { tasks } = client.request(Request::TaskList).await? else { bail!("unexpected reply") };
                    let Some(top) = tasks.iter().find(|t| t.id == want).or_else(|| tasks.iter().find(|t| t.id.starts_with(&want))) else { bail!("no task {want}") };
                    let mut family = vec![top];
                    let mut i = 0;
                    while i < family.len() {
                        let id = family[i].id.as_str();
                        family.extend(tasks.iter().filter(|t| t.parent.as_deref() == Some(id)));
                        i += 1;
                    }
                    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_millis() as u64;
                    let mut asked = tokio::task::JoinSet::new();
                    for (i, t) in family.iter().enumerate() {
                        let (client, task) = (client.clone(), Some(t.id.clone()));
                        asked.spawn(async move { (i, client.request(Request::TaskEvents { since: None, task, limit: 10_000 }).await) });
                    }
                    let mut logs = vec![Vec::new(); family.len()];
                    while let Some(got) = asked.join_next().await {
                        let (i, reply) = got?;
                        let Response::TaskEvents { events } = reply? else { bail!("unexpected reply") };
                        logs[i] = events;
                    }
                    let spent: Vec<Spent> = logs.iter().map(|l| tessel_proto::timing::spent(l, now)).collect();
                    let together = tessel_proto::timing::together(&logs, now);
                    if json {
                        let each: Vec<_> = family.iter().zip(&spent).map(|(t, s)| serde_json::json!({"id": t.id, "title": t.title, "state": t.state, "spent": s})).collect();
                        println!("{}", serde_json::to_string_pretty(&serde_json::json!({"tasks": each, "together": together}))?);
                    } else {
                        print!("{}", time_table(&family, &spent, together));
                    }
                }
                "clear" => {
                    let Response::Tasks { tasks } = client.request(Request::TaskList).await? else { bail!("unexpected reply") };
                    let only: Vec<String> = std::mem::take(&mut args.rest);
                    let mut n = 0;
                    for t in tasks.into_iter().filter(|t| t.state.finished() && !t.cleared && (only.is_empty() || only.iter().any(|o| t.id.starts_with(o.as_str())))) {
                        client.request(Request::TaskAct { id: t.id, act: TaskAct::Clear }).await?;
                        n += 1;
                    }
                    println!("cleared {n} finished task(s) from the board");
                }
                "download" => {
                    let id = args.next("a task")?;
                    let mut fresh = args.flag("--fresh");
                    let Response::Tasks { tasks } = client.request(Request::TaskList).await? else { bail!("unexpected reply") };
                    let mut task = one_task(&tasks, &id)?.id.clone();
                    loop {
                        match client.request(Request::Download { task: task.clone(), fresh, note: String::new() }).await? {
                            Response::Downloads { task: Some(made), .. } => {
                                if made != task {
                                    eprintln!("being built, as task {made}. You can stop waiting: ask again later");
                                }
                                (task, fresh) = (made, false);
                                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                            }
                            Response::Downloads { files, .. } => {
                                println!("{}", downloads(&files));
                                break;
                            }
                            _ => bail!("unexpected reply"),
                        }
                    }
                }
                "link" => {
                    let id = args.next("a task")?;
                    let close = args.flag("--close");
                    let share = args.flag("--share");
                    let see = args.opt("--app")?.unwrap_or_default();
                    let port = args.rest.first().map(|p| p.parse::<u16>().context("which port? a number")).transpose()?;
                    let Response::Tasks { tasks } = client.request(Request::TaskList).await? else { bail!("unexpected reply") };
                    let task = Some(one_task(&tasks, &id)?.id.clone());
                    let mut waits = 0;
                    loop {
                        match client.request(Request::AppLink { task: task.clone(), session: None, port, close, edits: !share, routes: Vec::new(), see: see.clone(), place: None }).await? {
                            Response::AppLink { url: Some(url), port, running, apps, .. } => {
                                println!("{}", linked(&url, port, running));
                                if !apps.is_empty() {
                                    println!("Also here: {} (--app NAME opens it instead)", apps.join(", "));
                                }
                            }
                            Response::AppLink { task: Some(made), .. } if waits < 150 => {
                                if waits == 0 {
                                    eprintln!("coming up in its own sandbox, as task {made}");
                                }
                                waits += 1;
                                tokio::time::sleep(std::time::Duration::from_secs(4)).await;
                                continue;
                            }
                            Response::AppLink { task: Some(made), .. } => bail!("it hasn't come up yet: look at task {made}"),
                            Response::AppLink { .. } => println!("closed"),
                            _ => bail!("unexpected reply"),
                        }
                        break;
                    }
                }
                "restore" => {
                    let id = args.next("a task")?;
                    let Response::Tasks { tasks } = client.request(Request::TaskList).await? else { bail!("unexpected reply") };
                    let t = tasks.iter().find(|t| t.cleared && t.id.starts_with(id.as_str())).with_context(|| format!("no archived task {id}"))?;
                    let t = one(client.request(Request::TaskAct { id: t.id.clone(), act: TaskAct::Restore }).await?)?;
                    println!("{}", line(&t));
                }
                "due" => {
                    let id = args.next("a task")?;
                    let when = args.rest.join(" ");
                    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs() as i64;
                    let due_ms = due_ms(&when, now)?;
                    let t = one(client.request(Request::TaskAct { id, act: TaskAct::Due { due_ms } }).await?)?;
                    println!("{}", line(&t));
                }
                "choose" => {
                    let id = args.next("a task")?;
                    let n: usize = args.next("an option's number")?.parse().map_err(|_| anyhow::anyhow!("an option is picked by its number, like 1"))?;
                    if n == 0 {
                        bail!("options are numbered from 1");
                    }
                    let t = one(client.request(Request::TaskAct { id, act: TaskAct::Choose { index: n - 1 } }).await?)?;
                    println!("{}", line(&t));
                }
                "ready" | "draft" | "land" | "drop" | "change" | "plan" | "decide" | "pr" | "walk" | "finish" => {
                    let id = args.next("a task")?;
                    if matches!(sub.as_str(), "land" | "drop") && std::env::var_os("TESSEL_SESSION").is_some() {
                        let Response::Tasks { tasks } = client.request(Request::TaskList).await? else { bail!("unexpected reply") };
                        if tasks.iter().any(|t| t.id == id && t.plan && !t.accept.is_empty()) {
                            bail!("{}", mcp::GOALS_CLOSE_BY_WALKING);
                        }
                    }
                    let act = match sub.as_str() {
                        "ready" => TaskAct::Ready,
                        "draft" => TaskAct::Draft,
                        "land" => TaskAct::Land,
                        "drop" => TaskAct::Drop { why: args.rest.join(" ") },
                        "walk" => TaskAct::Walk,
                        "plan" => TaskAct::Plan,
                        "decide" => TaskAct::Decide,
                        "finish" => TaskAct::Lands { land: args.next("how it ends: open, merge, main, keep or branch:NAME")? },
                        "pr" => TaskAct::Pr { url: args.next("the pull request link")? },
                        _ => TaskAct::Change { text: args.rest.join(" ") },
                    };
                    let t = one(client.request(Request::TaskAct { id, act }).await?)?;
                    println!("{}", line(&t));
                }
                other => bail!("task {other}? ls, show, add, events, slack, due, ready, draft, land, finish, change, choose or drop"),
            }
        }
        "slack" => {
            let sub = if args.rest.is_empty() { "channels".to_owned() } else { args.next("channels")? };
            if sub != "channels" {
                bail!("slack {sub}? channels (and `tesselctl task slack CHANNEL` reads one)");
            }
            let Response::SlackChannels { channels } = client.request(Request::SlackChannels).await? else { bail!("unexpected reply") };
            if json {
                println!("{}", serde_json::to_string_pretty(&channels)?);
            } else if channels.is_empty() {
                println!("the bot isn't in any channel yet: invite it with /invite @YourApp");
            } else {
                for c in &channels {
                    println!("#{:<24} {}{}", c.name, c.id, if c.private { "  private" } else { "" });
                }
            }
        }
        "key" | "keys" => {
            use tessel_proto::keys::KeyInfo;
            let sub = if cmd == "keys" { "ls".to_owned() } else { args.next("ls, add, rm or uses")? };
            let show = |keys: &[KeyInfo]| {
                for k in keys {
                    let limits = match (k.methods.is_empty(), k.paths.is_empty()) {
                        (true, true) => String::new(),
                        _ => format!("  only {} {}", if k.methods.is_empty() { "any".into() } else { k.methods.join(",") }, if k.paths.is_empty() { "*".into() } else { k.paths.join(" ") }),
                    };
                    let env = k.env.as_deref().map(|e| format!("  ${e}")).unwrap_or_default();
                    println!("{:<14} {}{env}{limits}  {}{}", k.name, k.hosts.join(", "), if k.stored { "stored" } else { "no secret here" }, if k.uses > 0 { format!(", used {}×", k.uses) } else { String::new() });
                }
            };
            match sub.as_str() {
                "ls" => {
                    let Response::Keys { keys, .. } = client.request(Request::Keys).await? else { bail!("unexpected reply") };
                    if json { println!("{}", serde_json::to_string_pretty(&keys)?) } else { show(&keys) }
                }
                "uses" => {
                    let Response::Keys { uses, .. } = client.request(Request::Keys).await? else { bail!("unexpected reply") };
                    for u in uses.iter().take(40) {
                        println!("{} {:<8} {} {} {}{}", if u.allowed { "✓" } else { "✗" }, u.key.as_deref().unwrap_or("-"), u.method, u.host, u.path, u.session.map(|s| format!("  ({})", &s.to_string()[..8])).unwrap_or_default());
                    }
                }
                "rm" => {
                    let name = args.next("which key")?;
                    client.request(Request::KeyRemove { name }).await?;
                }
                "add" => {
                    let name = args.next("a name for the key, like github")?;
                    let preset = args.opt("--preset")?;
                    let mut key = match preset.as_deref() {
                        Some("github") => KeyInfo { name: name.clone(), hosts: vec!["api.github.com".into(), "uploads.github.com".into()], header: "authorization".into(), format: "Bearer {key}".into(), env: Some("GH_TOKEN".into()), ..Default::default() },
                        Some("github-git") => KeyInfo { name: name.clone(), hosts: vec!["github.com".into()], header: "authorization".into(), format: "Basic {basic:x-access-token}".into(), ..Default::default() },
                        Some(other) => bail!("no preset {other}: github or github-git"),
                        None => KeyInfo { name: name.clone(), header: "authorization".into(), format: "Bearer {key}".into(), ..Default::default() },
                    };
                    while let Some(h) = args.opt("--for")? {
                        key.hosts.push(h);
                    }
                    if let Some(h) = args.opt("--header")? {
                        key.header = h;
                    }
                    if let Some(f) = args.opt("--format")? {
                        key.format = f;
                    }
                    key.email = args.opt("--email")?;
                    if let Some(e) = args.opt("--env")? {
                        key.env = Some(e);
                    }
                    while let Some(m) = args.opt("--method")? {
                        key.methods.push(m.to_ascii_uppercase());
                    }
                    while let Some(p) = args.opt("--path")? {
                        key.paths.push(p);
                    }
                    let value = match args.opt("--from")? {
                        Some(cmd) => {
                            let out = std::process::Command::new("sh").args(["-c", &cmd]).output()?;
                            anyhow::ensure!(out.status.success(), "{cmd} failed");
                            Some(String::from_utf8_lossy(&out.stdout).trim().to_owned())
                        }
                        None if !std::io::IsTerminal::is_terminal(&std::io::stdin()) => {
                            let mut v = String::new();
                            std::io::Read::read_to_string(&mut std::io::stdin(), &mut v)?;
                            Some(v.trim().to_owned())
                        }
                        None => None,
                    };
                    let Response::Keys { keys, .. } = client.request(Request::KeySet { key, value }).await? else { bail!("unexpected reply") };
                    show(&keys.into_iter().filter(|k| k.name == name).collect::<Vec<_>>());
                }
                other => bail!("key {other}? ls, add, rm or uses"),
            }
        }
        "find" => {
            let words = args.rest.join(" ");
            anyhow::ensure!(!words.trim().is_empty(), "find WORDS");
            let Response::Found { messages } = client.request(Request::Find { text: words, limit: 0 }).await? else { bail!("unexpected reply") };
            if json {
                println!("{}", serde_json::to_string_pretty(&messages)?);
                return Ok(());
            }
            let Response::Sessions { sessions } = client.request(Request::SessionList).await? else { bail!("unexpected reply") };
            let mut last = None;
            for m in &messages {
                if last.replace(m.session) != Some(m.session) {
                    println!("{}  {}", m.session, sessions.iter().find(|s| s.id == m.session).map_or("", |s| s.goal.as_str()));
                }
                println!("  {} {}", if m.by_you { "you:  " } else { "agent:" }, m.part);
            }
            if messages.is_empty() {
                println!("nobody said that in a chat");
            }
        }
        "learned" => {
            let rest = std::mem::take(&mut args.rest);
            let req = match (rest.first().map(String::as_str), rest.get(1)) {
                (None | Some("ls"), _) => Request::Learned { repo: None },
                (Some("rm"), Some(id)) => Request::LearnedRemove { id: id.clone() },
                _ => bail!("usage: tesselctl learned [rm ID]"),
            };
            let Response::Learned { learned } = client.request(req).await? else { bail!("unexpected reply") };
            if json {
                println!("{}", serde_json::to_string_pretty(&learned)?);
            } else {
                for l in &learned {
                    let at = if l.here { format!("  only in {}", l.repo.rsplit('/').next().unwrap_or(&l.repo)) } else { String::new() };
                    println!("{:<5}when {}: {}\n     seen {}×, from {}{at}", l.id, l.when, l.lesson, l.seen, l.steps.join(", "));
                }
                if learned.is_empty() {
                    println!("nothing learned yet: it comes from what the checks send back while a goal runs");
                }
            }
        }
        "design" | "designs" => {
            let rest = std::mem::take(&mut args.rest);
            let (op, name) = (rest.first().map_or("ls", String::as_str), rest.get(1).cloned());
            let named = || name.clone().ok_or_else(|| anyhow::anyhow!("usage: tesselctl design {op} {}", if op == "add" { "FROM" } else { "NAME" }));
            let req = match op {
                "ls" | "show" => Request::Designs,
                "add" => {
                    let from = named()?;
                    let here = std::path::Path::new(&from).canonicalize().ok().map(|p| p.to_string_lossy().into_owned());
                    Request::DesignAdd { from: here.unwrap_or(from) }
                }
                "use" => {
                    let at = rest.get(2).map_or_else(std::env::current_dir, |r| Ok(std::path::PathBuf::from(r)))?;
                    let at = at.canonicalize().map_err(|e| anyhow::anyhow!("{}: {e}", at.display()))?;
                    Request::DesignUse { repo: at.to_string_lossy().into_owned(), slug: named()? }
                }
                "default" => Request::DesignDefault { slug: Some(named()?).filter(|n| n != "none") },
                "rm" => Request::DesignRemove { slug: named()? },
                other => bail!("design has no {other}: ls, show, add, use, default or rm"),
            };
            let Response::Designs { designs, default, used, added } = client.request(req).await? else { bail!("unexpected reply") };
            if op == "show" {
                let want = named()?.to_lowercase();
                let d = designs.iter().find(|d| d.slug == want || d.name.to_lowercase() == want).ok_or_else(|| anyhow::anyhow!("there's no design called {want}"))?;
                if json {
                    println!("{}", serde_json::to_string_pretty(d)?);
                } else {
                    print!("{}", design_text(d));
                }
            } else if json {
                println!("{}", serde_json::to_string_pretty(&designs)?);
            } else {
                for d in designs.iter().filter(|d| added.as_ref().is_none_or(|a| *a == d.slug)) {
                    let apps = used.iter().filter(|u| u.name == d.name).count();
                    let mark = if default.as_deref() == Some(d.slug.as_str()) { "  new apps get it" } else { "" };
                    println!("{:<16} {} patterns  {} colours  used by {apps}{mark}  {}", d.slug, d.patterns.len(), d.colors.len(), d.about);
                    d.problems.iter().for_each(|p| println!("  {p}"));
                }
            }
        }
        "team" | "teams" => {
            let rest = std::mem::take(&mut args.rest);
            let (op, id) = (rest.first().map_or("ls", String::as_str), rest.get(1).cloned());
            let named = || id.clone().ok_or_else(|| anyhow::anyhow!("usage: tesselctl team {op} {}", if op == "run" { "TEAM/WORK [name=value…]" } else { "TEAM" }));
            let said = || rest.iter().skip(2).cloned().collect::<Vec<_>>().join(" ");
            let req = match op {
                "ls" | "show" => Request::Teams,
                "add" => Request::TeamAdd { id: named()? },
                "rm" => Request::TeamRemove { id: named()? },
                "save" => {
                    let from = rest.get(2).ok_or_else(|| anyhow::anyhow!("usage: tesselctl team save TEAM FILE.yaml"))?;
                    Request::TeamSave { id: named()?, yaml: std::fs::read_to_string(from).map_err(|e| anyhow::anyhow!("{from}: {e}"))? }
                }
                "remember" | "forget" => Request::TeamRemember { id: named()?, text: said(), forget: op == "forget" },
                "accept" | "decline" => Request::TeamDecide { id: named()?, yes: op == "accept" },
                "say" => Request::TeamSay { id: named()?, text: said() },
                "run" => {
                    let picked = rest
                        .iter()
                        .skip(2)
                        .map(|p| p.split_once('=').map(|(k, v)| (k.to_owned(), tessel_proto::Pick { value: v.into(), label: v.to_owned() })).ok_or_else(|| anyhow::anyhow!("{p}: give it as name=value")))
                        .collect::<Result<_, _>>()?;
                    Request::WorkflowRun { workflow: named()?, picked, cwd: None }
                }
                other => bail!("team has no {other}: ls, show, add, accept, decline, run, say, save, remember, forget or rm"),
            };
            match client.request(req).await? {
                Response::Session { summary } => println!("{}  {}", summary.id, summary.goal),
                Response::Said { text } => println!("{text}"),
                Response::Foreman { session, .. } => println!("{}", session.map_or_else(|| "no chat with it yet".to_owned(), |s| s.to_string())),
                Response::Teams { teams, drafts, .. } if op == "show" => {
                    let want = named()?;
                    let found = teams.iter().any(|t| t.id == want || t.name.eq_ignore_ascii_case(&want));
                    if let Some(d) = drafts.iter().find(|d| !found && (d.team.id == want || d.team.name.eq_ignore_ascii_case(&want))) {
                        if json { println!("{}", serde_json::to_string_pretty(d)?) } else { print!("{}", draft_text(d)) }
                        return Ok(());
                    }
                    let t = teams.iter().find(|t| t.id == want || t.name.eq_ignore_ascii_case(&want)).ok_or_else(|| anyhow::anyhow!("there's no team called {want}"))?;
                    if json { println!("{}", serde_json::to_string_pretty(t)?) } else { print!("{}", team_text(t)) }
                }
                Response::Teams { teams, .. } if json => println!("{}", serde_json::to_string_pretty(&teams)?),
                Response::Teams { teams, shelf, added, drafts } => {
                    for t in teams.iter().filter(|t| added.as_ref().is_none_or(|a| *a == t.id)) {
                        println!("{:<14} {} people  {}", t.id, t.members.len(), t.about);
                        t.problems.iter().chain(&t.lacks).for_each(|p| println!("  {p}"));
                    }
                    for d in drafts.iter().filter(|_| op == "ls") {
                        println!("proposed: {:<14} {}  (tesselctl team show {})", d.team.id, d.why, d.team.id);
                    }
                    if op == "ls" && !shelf.is_empty() {
                        println!("ready to add: {}", shelf.iter().map(|t| t.id.as_str()).collect::<Vec<_>>().join(", "));
                    }
                }
                _ => bail!("unexpected reply"),
            }
        }
        "connection" | "connections" => connection::run(&client, std::mem::take(&mut args.rest), json).await?,
        "calendar" => {
            let Response::Calendar { calendar } = client.request(Request::Calendar).await? else { bail!("unexpected reply") };
            let now = calendar::now();
            let (day, from, to) = calendar::today(now)?;
            let today = calendar.on_day(&day, from, to);
            if json {
                println!("{}", serde_json::to_string_pretty(&today)?);
            } else {
                print!("{}", calendar::lines(&calendar, &today, now));
            }
            if let Some(why) = &calendar.error {
                bail!("{why}");
            }
        }
        "metrics" => {
            let Response::Metrics { metrics: m } = client.request(Request::Metrics).await? else { bail!("unexpected reply") };
            if json {
                println!("{}", serde_json::to_string_pretty(&m)?);
            } else {
                println!("landed {}  waiting on you {}  working {}  up next {}  dropped {}", m.landed, m.review, m.working, m.ready, m.dropped);
                println!("${:.3} per landed task  ${:.3} wasted  {} reverted later", m.cost_per_landed, m.waste, m.escaped);
                println!("{}", today_line(&m));
                for g in &m.lenses {
                    println!("  {:<12} found {:<4} refuted {:<4} fixed {:<4} landed anyway {}", g.lens, g.found, g.refuted, g.fixed, g.ignored);
                }
            }
        }
        "factory" => {
            let what = args.next("pause, resume, cap, bother or status")?;
            let patch = match what.as_str() {
                "pause" => Some(serde_json::json!({"paused": true})),
                "resume" => Some(serde_json::json!({"paused": false})),
                "cap" => Some(serde_json::json!({"week_cap": cap_of(&args.next("a percent of the weekly limit, or off")?)?})),
                "bother" => Some(bother_patch(&std::mem::take(&mut args.rest))?),
                "status" => None,
                other => bail!("factory {other}? pause, resume, cap, bother or status"),
            };
            let settings = match patch {
                Some(patch) => match client.request(Request::SetSettings { patch }).await? {
                    Response::Settings { settings } => settings,
                    other => bail!("unexpected reply: {other:?}"),
                },
                None => match client.request(Request::Settings).await? {
                    Response::Settings { settings } => settings,
                    other => bail!("unexpected reply: {other:?}"),
                },
            };
            println!("{}", if settings.paused { "paused: nothing new starts, nothing lands, triggers wait" } else { "running" });
            if let Some(cap) = settings.week_cap {
                println!("nothing new starts past {cap}% of the week");
            }
            println!("{}", bother_line(&settings));
        }
        "checkup" => {
            let every = args.opt("--every")?.or_else(|| args.flag("--nightly").then(|| "0 3 * * *".to_owned()));
            let given = std::path::PathBuf::from(if args.rest.is_empty() { ".".to_owned() } else { args.next("a repository")? });
            let repo = if given.is_absolute() { given } else { std::fs::canonicalize(given)? };
            let name = repo.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if let Some(every) = every {
                let yaml = checkup_workflow(&name, &repo.to_string_lossy(), &every);
                match client.request(Request::WorkflowSave { name: format!("Check {name}"), yaml, cwd: None }).await? {
                    Response::WorkflowSaved { workflow } if workflow.problems.is_empty() => println!("{} runs {}: anything broken on main becomes a task", workflow.name, workflow.on.iter().map(|t| t.describe()).collect::<Vec<_>>().join(", ")),
                    Response::WorkflowSaved { workflow } => bail!("{}", workflow.problems.join("; ")),
                    other => bail!("unexpected reply: {other:?}"),
                }
                return Ok(());
            }
            eprintln!("checking {name}'s main branch…");
            let Response::Checkup { proof, filed } = client.request(Request::Checkup { repo: repo.to_string_lossy().into_owned() }).await? else { bail!("unexpected reply") };
            if json {
                println!("{}", serde_json::to_string_pretty(&serde_json::json!({"proof": proof, "filed": filed}))?);
            } else {
                println!("{}", proof.report());
                for s in &proof.shots {
                    println!("screenshot {s}");
                }
                if !filed.is_empty() {
                    println!("filed {}", filed.join(", "));
                }
            }
            if proof.verdict == tessel_proto::proof::Verdict::Failed {
                std::process::exit(1);
            }
        }
        "tidy" => {
            let given = std::path::PathBuf::from(args.next("a repository")?);
            let repo = if given.is_absolute() { given } else { std::fs::canonicalize(given)? };
            let every = args.opt("--every")?.unwrap_or_else(|| "0 9 * * 1".into());
            let name = repo.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let yaml = tidy_workflow(&name, &repo.to_string_lossy(), &every);
            match client.request(Request::WorkflowSave { name: format!("Tidy {name}"), yaml, cwd: None }).await? {
                Response::WorkflowSaved { workflow } if workflow.problems.is_empty() => println!("{} runs {}: it files up to 3 small cleanups as drafts on the board", workflow.name, workflow.on.iter().map(|t| t.describe()).collect::<Vec<_>>().join(", ")),
                Response::WorkflowSaved { workflow } => bail!("{}", workflow.problems.join("; ")),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        "fire" => {
            let workflow = args.next("a workflow")?;
            let mut event = match args.opt("--event")? {
                Some(j) => serde_json::from_str(&j).context("--event is JSON")?,
                None => serde_json::json!({}),
            };
            if let Some(t) = args.opt("--title")? {
                event["title"] = serde_json::json!(t);
            }
            if event.get("title").is_none() {
                event["title"] = serde_json::json!("by hand");
            }
            let cwd = Some(std::env::current_dir()?.to_string_lossy().into_owned());
            match client.request(Request::TriggerFire { workflow, event, cwd }).await? {
                Response::Session { summary } => println!("{}  {}", &summary.id.to_string()[..8], summary.goal),
                other => println!("{other:?}"),
            }
        }
        "triggers" => {
            let Response::Triggers { triggers } = client.request(Request::Triggers).await? else { bail!("unexpected reply") };
            if json {
                println!("{}", serde_json::to_string_pretty(&triggers)?);
            } else if triggers.is_empty() {
                println!("no workflow runs by itself: give one `on:` (tesselctl help has the format)");
            }
            for t in triggers.iter().filter(|_| !json) {
                println!("{:<24} {}{}", t.name, t.trigger.describe(), t.last.as_deref().map(|l| format!("  (last: {l})")).unwrap_or_default());
            }
        }
        "prove" => {
            let session = resolve(&client, &args.next("a session")?).await?;
            let proof = prove(&client, session).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&proof)?);
            } else {
                println!("{}", proof.report());
            }
            if proof.verdict == tessel_proto::proof::Verdict::Failed {
                std::process::exit(1);
            }
        }
        "feedback" => {
            anyhow::ensure!(welcome.proto_minor >= 58, OLDER);
            let session = resolve(&client, &args.next("a session")?).await?;
            if args.rest.first().is_some_and(|a| a == "send") {
                args.rest.remove(0);
                let text = args.opt("--say")?.unwrap_or_default();
                let queue = args.flag("--queue");
                let ids = std::mem::take(&mut args.rest);
                client.request(Request::PrFeedbackSend { cmd_id: Uuid::new_v4(), session, ids, text, queue }).await?;
                println!("sent to its agent");
            } else {
                let Response::PrFeedback { feedback } = client.request(Request::PrFeedback { session }).await? else { bail!("unexpected reply") };
                if json {
                    println!("{}", serde_json::to_string_pretty(&feedback)?);
                } else {
                    for l in feedback_lines(&feedback) {
                        println!("{l}");
                    }
                }
            }
        }
        "rules" => {
            let session = resolve(&client, &args.next("a session")?).await?;
            let Response::Rules { rulebook } = client.request(Request::Rules { session }).await? else { bail!("unexpected reply") };
            if json {
                println!("{}", serde_json::to_string_pretty(&rulebook)?);
            } else {
                for r in &rulebook.rules {
                    let kind = match &r.check {
                        tessel_proto::proof::Check::Judge => "judge".to_owned(),
                        tessel_proto::proof::Check::Run { command } => format!("run `{command}`"),
                        tessel_proto::proof::Check::Match { .. } => "match".to_owned(),
                        tessel_proto::proof::Check::Look => "look".to_owned(),
                        tessel_proto::proof::Check::Unknown => "?".to_owned(),
                    };
                    let from = if r.builtin { "built in".to_owned() } else { r.path.clone() };
                    println!("{:<28} {:<10} {}  ({from})", r.id, kind, r.title);
                }
                for k in &rulebook.knowledge {
                    println!("knowledge {:<18} {}  ({})", k.id, k.title, k.path);
                }
                for sc in &rulebook.scenarios {
                    let how = sc.run.as_deref().map_or_else(|| "a tester".to_owned(), |r| format!("run `{r}`"));
                    println!("scenario  {:<18} {}  ({how}, {})", sc.id, sc.title, if sc.holdout { "hidden" } else { sc.path.as_str() });
                }
                for v in &rulebook.verify {
                    println!("verify    {v}");
                }
                if !rulebook.guidance.is_empty() {
                    println!("read too  {}", rulebook.guidance.join(", "));
                }
                for p in &rulebook.problems {
                    eprintln!("problem   {p}");
                }
            }
        }
        "spent" => {
            let Response::UsageSpent { spent, today } = client.request(Request::UsageSpent).await? else { bail!("the daemon answered something else") };
            if json {
                println!("{}", serde_json::to_string(&serde_json::json!({"today": today, "spent": spent}))?);
                return Ok(());
            }
            if spent.is_empty() {
                println!("nothing counted yet");
            }
            for s in &spent {
                let model = if s.model.is_empty() { "checks and workers" } else { &s.model };
                println!("{}  {:>8}  {}  {}", s.day, count(s.tokens.weighed()), model, s.project);
            }
        }
        "allowed" => {
            let list = |allowed: Vec<tessel_proto::Allowed>| -> anyhow::Result<()> {
                if json {
                    println!("{}", serde_json::to_string(&allowed)?);
                    return Ok(());
                }
                if allowed.is_empty() {
                    println!("nothing is always allowed");
                }
                for a in &allowed {
                    println!("{}  {}  {}", a.id, a.repo, rules_line(std::slice::from_ref(&a.rule)));
                }
                Ok(())
            };
            if args.rest.first().is_some_and(|a| a == "rm") {
                args.rest.remove(0);
                not_from_claude_on_a_host()?;
                let id = args.next("an id from tesselctl allowed")?;
                let Response::Allowed { allowed } = client.request(Request::AllowedList { repo: None }).await? else { bail!("unexpected reply") };
                if !allowed.iter().any(|a| a.id == id) {
                    bail!("nothing always allowed has the id {id}");
                }
                client.request(Request::AllowedRemove { cmd_id: Uuid::new_v4(), id }).await?;
                return Ok(());
            }
            let repo = match args.opt("--repo")? {
                Some(d) if !ON_HOST.load(std::sync::atomic::Ordering::Relaxed) => Some(PathBuf::from(&d).canonicalize().with_context(|| format!("no folder {d}"))?.to_string_lossy().into_owned()),
                d => d,
            };
            let Response::Allowed { allowed } = client.request(Request::AllowedList { repo }).await? else { bail!("unexpected reply") };
            list(allowed)?;
        }
        "seal" => {
            let accept = args.opt("--accept")?;
            if accept.is_some() {
                not_from_claude_on_a_host()?;
            }
            let folder = args.rest.first().cloned().unwrap_or_else(|| ".".into());
            let folder = if ON_HOST.load(std::sync::atomic::Ordering::Relaxed) { folder } else { PathBuf::from(&folder).canonicalize().with_context(|| format!("no folder {folder}"))?.to_string_lossy().into_owned() };
            let took = accept.is_some();
            let Response::Seal { root, sealed, changes, mark } = client.request(Request::Seal { folder, accept }).await? else { bail!("unexpected reply") };
            if json {
                println!("{}", serde_json::json!({"root": root, "sealed": sealed, "changes": changes, "mark": mark}));
                return Ok(());
            }
            match (mark, sealed) {
                (Some(mark), _) => {
                    println!("{root} is sealed, and these aren't accepted yet:");
                    for c in &changes {
                        println!("  {c}");
                    }
                    println!("to accept them: tesselctl seal {root} --accept {mark}");
                }
                (None, true) if took => println!("accepted: {root} is still sealed, with its new settings"),
                (None, false) if took => println!("accepted: {root} isn't sealed any more"),
                (None, true) => println!("{root} is sealed, and nothing changed since you accepted its settings"),
                (None, false) => println!("{root} isn't sealed"),
            }
        }
        "interrupt" => {
            let session = resolve(&client, &args.next("a session")?).await?;
            client.request(Request::SessionInterrupt { cmd_id: Uuid::new_v4(), session }).await?;
        }
        "carry-on" => {
            let session = resolve(&client, &args.next("a session")?).await?;
            let on = match args.next("on or off")?.as_str() {
                "on" => true,
                "off" => false,
                other => bail!("on or off, not {other}"),
            };
            client.request(Request::SessionCarryOn { cmd_id: Uuid::new_v4(), session, on }).await?;
        }
        "seen" => {
            let session = resolve(&client, &args.next("a session")?).await?;
            client.request(Request::MarkSeen { session, seq: u64::MAX }).await?;
        }
        "goal" => {
            let session = resolve(&client, &args.next("a session")?).await?;
            client.request(Request::SessionSetGoal { cmd_id: Uuid::new_v4(), session, goal: args.rest.join(" ") }).await?;
        }
        "model" => {
            let session = resolve(&client, &args.next("a session")?).await?;
            client.request(Request::SessionSetModel { cmd_id: Uuid::new_v4(), session, model: args.next("a model")? }).await?;
        }
        "mode" => {
            let session = resolve(&client, &args.next("a session")?).await?;
            client.request(Request::SessionSetMode { cmd_id: Uuid::new_v4(), session, mode: args.next("a mode")? }).await?;
        }
        "effort" => {
            let session = resolve(&client, &args.next("a session")?).await?;
            let level = args.next("an effort level")?;
            let effort = (level != "default").then_some(level);
            client.request(Request::SessionSetEffort { cmd_id: Uuid::new_v4(), session, effort }).await?;
        }
        "fast" => {
            let session = resolve(&client, &args.next("a session")?).await?;
            let fast = match args.next("on or off")?.as_str() {
                "on" | "true" => true,
                "off" | "false" => false,
                other => bail!("fast is on or off, not {other}"),
            };
            client.request(Request::SessionSetFast { cmd_id: Uuid::new_v4(), session, fast }).await?;
        }
        "visual" => {
            let session = resolve(&client, &args.next("a session")?).await?;
            let on = |w: &str| match w {
                "on" => Ok(true),
                "off" => Ok(false),
                other => Err(anyhow::anyhow!("on or off, not {other}")),
            };
            let visual = on(&args.next("on or off")?)?;
            client.request(Request::SessionSetVisual { session, visual }).await?;
        }
        "link" => {
            let session = resolve(&client, &args.next("a session")?).await?;
            client.request(Request::SessionLinkDir { cmd_id: Uuid::new_v4(), session, path: args.next("a folder")? }).await?;
        }
        "ps" => {
            if args.rest.first().map(String::as_str) == Some("stop") {
                args.rest.remove(0);
                let force = args.flag("--force");
                let pid: i32 = args.next("a pid (tesselctl ps lists them)")?.parse()?;
                match client.request(Request::ProcessStop { pid, force }).await? {
                    Response::Shipped { said, .. } => println!("{said}"),
                    other => bail!("unexpected reply: {other:?}"),
                }
            } else {
                let json = args.flag("--json");
                match client.request(Request::Processes).await? {
                    Response::Processes { procs } if json => println!("{}", serde_json::to_string_pretty(&procs)?),
                    Response::Processes { procs } => {
                        for p in procs {
                            let ports = p.ports.iter().map(|x| format!(":{x}")).collect::<Vec<_>>().join(" ");
                            let session = p.session.map(|s| s.to_string()[..8].to_owned()).unwrap_or_else(|| "--------".into());
                            println!(
                                "{:<7} {session}  {:<22} {:>5.0}% {:>6}MB {:<12} {}{}",
                                p.pid,
                                p.name,
                                p.cpu,
                                p.rss_bytes / 1_048_576,
                                ports,
                                if p.left_behind { "left behind " } else { "" },
                                if p.children > 0 { format!("(+{})", p.children) } else { String::new() }
                            );
                        }
                    }
                    other => bail!("unexpected reply: {other:?}"),
                }
            }
        }
        "models" => match client.request(Request::ModelList).await? {
            Response::Models { models, .. } => {
                for m in models {
                    let fast = if m.fast { "  fast" } else { "" };
                    println!("{:<28} {}  {}  [{}]{fast}", m.value, m.name, m.description, m.efforts.join(" "));
                }
            }
            other => bail!("unexpected reply: {other:?}"),
        },
        "rm" => {
            let remove_worktree = args.flag("--worktree");
            let session = resolve(&client, &args.next("a session")?).await?;
            client.request(Request::SessionDelete { cmd_id: Uuid::new_v4(), session, remove_worktree }).await?;
        }
        "archive" => {
            anyhow::ensure!(welcome.proto_minor >= 59, OLDER);
            let session = resolve(&client, &args.next("a session")?).await?;
            client.request(Request::SessionArchive { cmd_id: Uuid::new_v4(), session, on: true }).await?;
        }
        "archived" => {
            let Response::Sessions { mut sessions } = client.request(Request::SessionList).await? else { bail!("unexpected reply") };
            sessions.retain(|s| s.archived_ms.is_some());
            sessions.sort_by_key(|s| std::cmp::Reverse(s.archived_ms));
            if json {
                println!("{}", serde_json::to_string(&sessions)?);
            } else if sessions.is_empty() {
                println!("nothing archived");
            }
            for s in sessions.iter().filter(|_| !json) {
                println!("{}", summary_line(s));
            }
        }
        "deleted" => {
            let Response::Deleted { sessions } = client.request(Request::DeletedSessions).await? else { bail!("unexpected reply") };
            if json {
                println!("{}", serde_json::to_string(&sessions)?);
            } else if sessions.is_empty() {
                println!("nothing deleted");
            } else {
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_millis() as u64;
                for d in &sessions {
                    let days = now.saturating_sub(d.deleted_ms) / 86_400_000;
                    let kept = if d.kept_work { ", its changes kept" } else { "" };
                    println!("{}  {}  ({} day(s) ago{kept})", &d.id.to_string()[..8], d.goal, days);
                }
            }
        }
        "restore" | "purge" => {
            let Response::Deleted { sessions } = client.request(Request::DeletedSessions).await? else { bail!("unexpected reply") };
            let prefix = args.next("a session")?;
            let mut hits: Vec<(SessionId, bool)> = sessions.iter().map(|d| (d.id, false)).collect();
            if cmd == "restore" {
                let Response::Sessions { sessions } = client.request(Request::SessionList).await? else { bail!("unexpected reply") };
                hits.extend(sessions.iter().filter(|s| s.archived_ms.is_some()).map(|s| (s.id, true)));
            }
            hits.retain(|(id, _)| id.to_string().starts_with(&prefix));
            let (session, archived) = match hits.as_slice() {
                [one] => *one,
                [] if cmd == "restore" => bail!("nothing archived or deleted starts with {prefix} (tesselctl archived, tesselctl deleted)"),
                [] => bail!("nothing deleted starts with {prefix} (tesselctl deleted)"),
                many => bail!("{prefix} matches {} sessions; use more of the id", many.len()),
            };
            if archived {
                let Response::Session { summary } = client.request(Request::SessionArchive { cmd_id: Uuid::new_v4(), session, on: false }).await? else { bail!("unexpected reply") };
                println!("back: {}  {}", &summary.id.to_string()[..8], summary.goal);
            } else if cmd == "restore" {
                let Response::Session { summary } = client.request(Request::SessionRestore { session }).await? else { bail!("unexpected reply") };
                println!("back: {}  {}", &summary.id.to_string()[..8], summary.goal);
            } else {
                client.request(Request::SessionPurge { session }).await?;
                println!("deleted for good");
            }
        }
        other => bail!("unknown command {other} (see tesselctl --help)"),
    }
    Ok(())
}

/// a full id, or any prefix that names exactly one session.
pub(crate) async fn proof_of(client: &Client, session: SessionId) -> anyhow::Result<Option<tessel_proto::proof::Proof>> {
    let Response::Sessions { sessions } = client.request(Request::SessionList).await? else { bail!("unexpected reply") };
    Ok(sessions.into_iter().find(|s| s.id == session).and_then(|s| s.proof))
}

fn too_much() {
    let mut said = String::new();
    let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut said);
    let asked: serde_json::Value = serde_json::from_str(&said).unwrap_or_default();
    let input = &asked["tool_input"];
    let Some(command) = input["command"].as_str() else { return };
    let pictures: Vec<String> = std::env::var("TESSEL_PICTURES").unwrap_or_default().lines().map(str::to_owned).collect();
    let mine = std::env::var_os("TESSEL_SUITE_MINE").is_some();
    let here = asked["cwd"].as_str().map(std::path::PathBuf::from).or_else(|| std::env::current_dir().ok()).unwrap_or_default();
    let why = tessel_proto::shell::too_much(command, input["run_in_background"].as_bool().unwrap_or(false), &pictures, mine);
    if let Some(why) = why.or_else(|| (!mine && tessel_proto::shell::browser_script_here(command, &here)).then_some(tessel_proto::shell::SUITE)).or_else(|| (!mine && tessel_proto::local::home().join("worker").exists() && tessel_proto::shell::specs_named(command, &here) > tessel_proto::shell::FEW).then_some(tessel_proto::shell::MANY)) {
        println!("{}", serde_json::json!({"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": "deny", "permissionDecisionReason": why}}));
    }
}

async fn prove(client: &Client, session: SessionId) -> anyhow::Result<tessel_proto::proof::Proof> {
    let before = proof_of(client, session).await?.map(|p| p.started_ms);
    client.request(Request::ProofRun { session, anyway: true }).await?;
    let mut said = String::new();
    loop {
        tokio::time::sleep(std::time::Duration::from_millis(800)).await;
        let Some(p) = proof_of(client, session).await? else { continue };
        if Some(p.started_ms) == before {
            continue;
        }
        if p.verdict.done() {
            return Ok(p);
        }
        if p.stage != said {
            eprintln!("{}…", p.stage);
            said = p.stage.clone();
        }
    }
}

async fn resolve(client: &Client, prefix: &str) -> anyhow::Result<SessionId> {
    if let Ok(id) = prefix.parse::<SessionId>() {
        return Ok(id);
    }
    let Response::Sessions { sessions } = client.request(Request::SessionList).await? else { bail!("unexpected reply") };
    let hits: Vec<_> = sessions.iter().filter(|s| s.id.to_string().starts_with(prefix)).collect();
    match hits.as_slice() {
        [one] => Ok(one.id),
        [] => bail!("no session starts with {prefix}"),
        many => bail!("{prefix} matches {} sessions; use more of the id", many.len()),
    }
}

/// `key=value` to json: a value that reads as json is json, anything else is text.
fn ui_args(pairs: &[String]) -> anyhow::Result<serde_json::Value> {
    let mut map = serde_json::Map::new();
    for p in pairs {
        let Some((k, v)) = p.split_once('=') else { bail!("\"{p}\" should be key=value") };
        let value = serde_json::from_str::<serde_json::Value>(v).unwrap_or_else(|_| serde_json::Value::String(v.to_owned()));
        map.insert(k.to_owned(), value);
    }
    Ok(serde_json::Value::Object(map))
}

/// `PATH[:LINE[:COL]]`, where a path that exists as written wins (colons and all).
fn file_spec(spec: &str) -> (String, Option<u32>, Option<u32>) {
    if std::path::Path::new(spec).exists() {
        return (spec.to_owned(), None, None);
    }
    let mut parts = spec.rsplitn(3, ':').collect::<Vec<_>>();
    parts.reverse();
    match parts.as_slice() {
        [p, l, c] if l.parse::<u32>().is_ok() && c.parse::<u32>().is_ok() => ((*p).to_owned(), l.parse().ok(), c.parse().ok()),
        [p, l, c] if c.parse::<u32>().is_ok() => (format!("{p}:{l}"), c.parse().ok(), None),
        [p, l] if l.parse::<u32>().is_ok() => ((*p).to_owned(), l.parse().ok(), None),
        _ => (spec.to_owned(), None, None),
    }
}

async fn ui_exec(client: &Client, window: &Option<String>, cmd: &str, args: serde_json::Value) -> anyhow::Result<serde_json::Value> {
    match client.request(Request::UiExec { window: window.clone(), cmd: cmd.to_owned(), args }).await? {
        Response::UiResult { value } => Ok(value),
        other => bail!("unexpected reply: {other:?}"),
    }
}

async fn ui(client: &Client, events: &mut tessel_client::Events, args: &mut Args, json: bool) -> anyhow::Result<()> {
    let window = args.opt("--window")?;
    let verb = args.next("a window command (see tesselctl --help)")?;
    let print = |v: &serde_json::Value| {
        if !v.is_null() {
            println!("{}", if json { v.to_string() } else { serde_json::to_string_pretty(v).unwrap_or_default() });
        }
    };
    let rest = std::mem::take(&mut args.rest);
    let positional = |i: usize| rest.get(i).cloned();
    let pane = |i: usize| positional(i).map(|p| serde_json::json!({"pane": p})).unwrap_or(serde_json::json!({}));
    let with = |mut base: serde_json::Value, key: &str, value: Option<String>| {
        if let (Some(v), Some(o)) = (value, base.as_object_mut()) {
            o.insert(key.to_owned(), serde_json::Value::String(v));
        }
        base
    };
    match verb.as_str() {
        "shot" => {
            let mut a = serde_json::json!({});
            if let Some(p) = positional(0) {
                let p = std::path::absolute(&p)?;
                a["path"] = serde_json::Value::String(p.to_string_lossy().into_owned());
            }
            let v = ui_exec(client, &window, "ui.shot", a).await?;
            println!("{}", v["path"].as_str().unwrap_or_default());
        }
        "windows" => match client.request(Request::UiWindows).await? {
            Response::UiWindows { windows } if windows.is_empty() => println!("no windows open"),
            Response::UiWindows { windows } => windows.iter().for_each(|w| println!("{w}")),
            other => bail!("unexpected reply: {other:?}"),
        },
        "events" => {
            let kinds = args.opt("--filter")?.map(|f| f.split(',').map(|k| k.trim().to_owned()).collect()).unwrap_or_default();
            client.request(Request::UiSubscribe { kinds }).await?;
            while let Some(ev) = events.recv().await {
                if let Event::Ui { window, kind, data } = ev {
                    println!("{}", serde_json::json!({"window": window, "kind": kind, "data": data}));
                }
            }
        }
        "ls" => {
            let v = ui_exec(client, &window, "ui.ls", serde_json::json!({})).await?;
            if json {
                println!("{v}");
            } else {
                match v.get("session").filter(|s| !s.is_null()) {
                    Some(s) => println!("session  {}  {}", s["goal"].as_str().unwrap_or(""), s["id"].as_str().unwrap_or("").get(..8).unwrap_or("")),
                    None => println!("session  (none open)"),
                }
                for p in v["panes"].as_array().into_iter().flatten() {
                    let flags = [("focused", "*"), ("zoomed", "maximized"), ("open", "")]
                        .iter()
                        .filter(|(k, _)| p[*k].as_bool() == Some(true) && !(*k == "open"))
                        .map(|(_, f)| *f)
                        .collect::<Vec<_>>()
                        .join(" ");
                    let shown = if p["open"].as_bool() == Some(false) { "folded" } else { "" };
                    println!("pane     {:<14} {:<12} {} {}", p["id"].as_str().unwrap_or(""), p["module"].as_str().unwrap_or("(empty)"), flags, shown);
                }
                for d in v["drawers"].as_array().into_iter().flatten() {
                    println!("drawer   {:<14} {}", d["id"].as_str().unwrap_or(""), if d["open"].as_bool() == Some(true) { "open" } else { "shut" });
                }
                println!("theme    {} {}", v["theme"]["base"].as_str().unwrap_or(""), if v["theme"]["dark"].as_bool() == Some(true) { "dark" } else { "light" });
            }
        }
        "commands" => {
            let v = ui_exec(client, &window, "commands.list", serde_json::json!({})).await?;
            if json {
                println!("{v}");
            } else {
                let mut seen = std::collections::HashSet::new();
                for c in v.as_array().into_iter().flatten() {
                    let id = c["id"].as_str().unwrap_or("");
                    if seen.insert(id.to_owned()) {
                        println!("{id:<18} {}", c["args"].as_str().filter(|a| !a.is_empty()).unwrap_or("-"));
                    }
                }
            }
        }
        "split" => {
            let (dir, at) = match positional(0).as_deref() {
                Some("right" | "down") => (positional(0), 1),
                _ => (Some("right".into()), 0),
            };
            print(&ui_exec(client, &window, "pane.split", with(pane(at), "dir", dir)).await?);
        }
        "close" => print(&ui_exec(client, &window, "pane.close", pane(0)).await?),
        "zoom" => print(&ui_exec(client, &window, "pane.zoom", pane(0)).await?),
        "focus" => print(&ui_exec(client, &window, "pane.focus", pane(0)).await?),
        "show" => print(&ui_exec(client, &window, "pane.show", with(pane(1), "module", positional(0))).await?),
        "theme" => print(&ui_exec(client, &window, "theme.set", with(serde_json::json!({}), "base", positional(0))).await?),
        cmd => print(&ui_exec(client, &window, cmd, ui_args(&rest)?).await?),
    }
    Ok(())
}

async fn follow_events(events: &mut Events, json: bool) {
    while let Some(ev) = events.recv().await {
        if json {
            if let Ok(line) = serde_json::to_string(&ev) {
                println!("{line}");
            }
            continue;
        }
        match ev {
            Event::SessionUpdated { summary } => println!("{}", summary_line(&summary)),
            Event::SessionRemoved { session } => println!("removed {session}"),
            Event::TaskUpdated { task } => println!("task {} {} {}", task.id, state_word(&task), task.title),
            Event::TaskEvent { entry } => println!("{}", event_line(&entry)),
            Event::ItemUpserted { item, .. } => println!("{}", item_line(&item)),
            Event::ItemDelta { text, .. } => println!("  + {}", one_line(&text, 100)),
            Event::PendingChanged { pending, .. } => {
                if pending.is_empty() {
                    println!("  (nothing pending)");
                }
                for p in &pending {
                    println!("{}", pending_line(p));
                }
            }
            Event::Teams => println!("teams changed"),
            Event::Connections => println!("connections changed"),
            Event::Lagged => println!("!! fell behind; events were dropped. run again for a fresh view."),
            Event::Ui { window, kind, .. } => println!("window {window}: {kind}"),
            Event::Settings { settings } => println!("settings: {}", serde_json::to_string(&settings).unwrap_or_default()),
            Event::TermUpdated { info } => println!("{}", term_line(&info)),
            Event::TermRemoved { term } => println!("terminal {term} closed"),
            Event::TermOutput { .. } => {}
            Event::BrowserActivity { session, what, .. } => println!("{session} browser: {what}"),
            Event::BrowserPicked { session, picked } => println!("{session} browser: picked {} on {}", picked.selector, picked.url),
            Event::Usage { windows, .. } => {
                for w in windows {
                    println!("usage: {} {:.0}% ({})", w.name, w.used * 100.0, w.status);
                }
            }
            Event::Calendar { calendar } => println!("calendar: {}", calendar.error.unwrap_or_else(|| format!("{} events", calendar.events.len()))),
            Event::BrowserState { .. } | Event::BrowserFrame { .. } | Event::BrowserEngine { .. } => {}
            Event::UiCall { .. } | Event::BrowserCall { .. } | Event::UiWatched { .. } | Event::ChecksWanted { .. } | Event::ChecksOver { .. } | Event::Unknown => {}
        }
    }
    println!("connection closed");
}

fn tree_lines(t: &tessel_proto::WorkTree) {
    let mark = |s: &ChangeStatus| match s {
        ChangeStatus::Added => "A",
        ChangeStatus::Modified => "M",
        ChangeStatus::Deleted => "D",
        ChangeStatus::Untracked => "U",
        ChangeStatus::Unknown => "?",
    };
    println!("staged:");
    for f in &t.staged {
        println!("  {} {}  +{} -{}", mark(&f.status), f.path, f.added, f.removed);
    }
    println!("not staged:");
    for f in &t.unstaged {
        println!("  {} {}  +{} -{}", mark(&f.status), f.path, f.added, f.removed);
    }
    if let Some(u) = &t.undo {
        println!("undo would take back: {u}");
    }
}

async fn git(client: &Client, args: &mut Args, json: bool) -> anyhow::Result<()> {
    let session = resolve(client, &args.next("a session")?).await?;
    let tree = |r: Response, json: bool| -> anyhow::Result<()> {
        let Response::WorkTree { tree } = r else { bail!("unexpected reply") };
        if json {
            println!("{}", serde_json::to_string(&tree)?);
        } else {
            tree_lines(&tree);
        }
        Ok(())
    };
    match args.next("log, status, stage, unstage, lines, commit, undo or suggest")?.as_str() {
        "log" => {
            let limit = args.opt("-n")?.map(|n| n.parse()).transpose().context("-n is a number")?.unwrap_or(30);
            let Response::GitLog { log } = client.request(Request::GitLog { session, skip: 0, limit }).await? else { bail!("unexpected reply") };
            if json {
                println!("{}", serde_json::to_string(&log)?);
            } else {
                for c in &log.commits {
                    let refs = if c.refs.is_empty() { String::new() } else { format!(" ({})", c.refs.join(", ")) };
                    println!("{} {}{refs}", &c.sha[..c.sha.len().min(8)], c.subject);
                }
            }
        }
        "status" => tree(client.request(Request::GitWorkTree { session }).await?, json)?,
        verb @ ("stage" | "unstage") => {
            let paths = std::mem::take(&mut args.rest);
            let req = if verb == "stage" { Request::GitStage { session, paths } } else { Request::GitUnstage { session, paths } };
            tree(client.request(req).await?, json)?;
        }
        "lines" => {
            // tesselctl git S lines PATH 4-9 [--unstage]
            let unstage = args.flag("--unstage");
            let old = args.flag("--old");
            let path = args.next("a file")?;
            let range = args.next("lines, like 4-9")?;
            let (start, end) = match range.split_once('-') {
                Some((a, b)) => (a.parse()?, b.parse()?),
                None => (range.parse()?, range.parse()?),
            };
            tree(client.request(Request::GitStageLines { session, path, start, end, unstage, old }).await?, json)?;
        }
        "commit" => {
            let message = std::mem::take(&mut args.rest).join(" ");
            let Response::Committed { sha } = client.request(Request::GitCommit { session, message }).await? else { bail!("unexpected reply") };
            println!("{sha}");
        }
        "undo" => tree(client.request(Request::GitUndo { session }).await?, json)?,
        "suggest" => {
            let Response::Suggested { message } = client.request(Request::GitSuggestMessage { session }).await? else { bail!("unexpected reply") };
            println!("{message}");
        }
        other => bail!("unknown git command {other}: use log, status, stage, unstage, lines, commit, undo or suggest"),
    }
    Ok(())
}

fn term_line(t: &tessel_proto::term::TermInfo) -> String {
    let what = if t.command.is_empty() { "shell".to_owned() } else { t.command.join(" ") };
    let state = t.exited.map_or_else(|| "running".to_owned(), |c| format!("exited {c}"));
    let title = if t.title.is_empty() { String::new() } else { format!("  {}", t.title) };
    format!("{:<4} {:<10} {:>3}x{:<3} {}  {}{title}", t.id, state, t.cols, t.rows, t.cwd, what)
}

async fn term(client: &Client, events: &mut Events, args: &mut Args, json: bool) -> anyhow::Result<()> {
    let id = |s: String| s.parse::<tessel_proto::term::TermId>().with_context(|| format!("{s} isn't a terminal id (tesselctl term ls lists them)"));
    match args.next("ls, open, send, run, capture, wait, attach or close")?.as_str() {
        "ls" => {
            let Response::Terms { terms } = client.request(Request::TermList).await? else { bail!("unexpected reply") };
            if json {
                println!("{}", serde_json::to_string(&terms)?);
            }
            for t in terms.iter().filter(|_| !json) {
                println!("{}", term_line(t));
            }
        }
        "open" => {
            let cwd = match args.opt("--cwd")? {
                Some(c) if ON_HOST.load(std::sync::atomic::Ordering::Relaxed) => Some(c),
                c => c.map(|c| PathBuf::from(c).canonicalize().map(|p| p.to_string_lossy().into_owned())).transpose()?,
            };
            let session = match args.opt("--session")? {
                Some(s) => Some(resolve(client, &s).await?),
                None => None,
            };
            let size = args.opt("--size")?.unwrap_or_else(|| "120x32".into());
            let (cols, rows) = size.split_once('x').and_then(|(c, r)| Some((c.parse().ok()?, r.parse().ok()?))).context("--size is COLSxROWS, like 120x32")?;
            if args.rest.first().is_some_and(|a| a == "--") {
                args.rest.remove(0);
            }
            let command = std::mem::take(&mut args.rest);
            let Response::Term { info } = client.request(Request::TermOpen { session, cwd, command, cols, rows, agent: false }).await? else { bail!("unexpected reply") };
            if json {
                println!("{}", serde_json::to_string(&info)?);
            } else {
                println!("{}", info.id);
            }
        }
        verb @ ("send" | "run") => {
            let term = id(args.next("a terminal")?)?;
            let mut text = std::mem::take(&mut args.rest).join(" ");
            if verb == "run" {
                text.push('\r');
            }
            client.request(Request::TermInput { term, text }).await?;
        }
        "capture" => {
            let term = id(args.next("a terminal")?)?;
            let history = args.flag("--history");
            let format = if args.flag("--html") {
                Some("html".to_owned())
            } else if args.flag("--ansi") {
                Some("ansi".to_owned())
            } else {
                None
            };
            let Response::TermText { text } = client.request(Request::TermCapture { term, history, format }).await? else { bail!("unexpected reply") };
            println!("{text}");
        }
        "process" => {
            let term = id(args.next("a terminal")?)?;
            match client.request(Request::TermProcess { term }).await? {
                Response::TermProcess { pid: Some(pid), command, cwd } if json => println!("{}", serde_json::json!({"pid": pid, "command": command, "cwd": cwd})),
                Response::TermProcess { pid: Some(pid), command, cwd } => println!("{pid}  {command}{}", cwd.map(|c| format!("  (in {c})")).unwrap_or_default()),
                Response::TermProcess { pid: None, .. } => println!("nothing: it has exited"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        "keep-open" => {
            let term = id(args.next("a terminal")?)?;
            let on = match args.next("on or off")?.as_str() {
                "on" => true,
                "off" => false,
                other => bail!("keep-open is on or off, not {other}"),
            };
            client.request(Request::TermKeepOpen { term, on }).await?;
            println!("terminal {term} {}", if on { "stays once its program exits" } else { "goes once its program exits" });
        }
        "wait" => {
            let term = id(args.next("a terminal")?)?;
            let text = args.opt("--text")?;
            let secs: f64 = args.opt("--timeout")?.map(|t| t.parse()).transpose().context("--timeout is seconds")?.unwrap_or(30.0);
            match client.request(Request::TermWait { term, text, timeout_ms: (secs * 1000.0) as u64 }).await? {
                Response::TermText { text } => println!("{text}"),
                Response::Term { info } => {
                    println!("{}", term_line(&info));
                    if let Some(code) = info.exited.filter(|c| *c != 0) {
                        std::process::exit(code.clamp(1, 255));
                    }
                }
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        "attach" => {
            // what it shows and then what it writes, raw, until it closes. read-only.
            let term = id(args.next("a terminal")?)?;
            client.request(Request::TermAttach { term }).await?;
            use std::io::Write as _;
            let mut out = std::io::stdout();
            while let Some(ev) = events.recv().await {
                match ev {
                    Event::TermOutput { term: t, bytes } if t == term => {
                        out.write_all(&bytes)?;
                        out.flush()?;
                    }
                    Event::TermRemoved { term: t } if t == term => break,
                    _ => {}
                }
            }
        }
        "close" => {
            let term = id(args.next("a terminal")?)?;
            client.request(Request::TermClose { term }).await?;
        }
        other => bail!("unknown term command {other}: use ls, open, send, run, capture, wait, attach or close"),
    }
    Ok(())
}

fn run_state_word(s: &RunState) -> &'static str {
    match s {
        RunState::Starting => "starting",
        RunState::Working => "working",
        RunState::NeedsPermission => "NEEDS PERMISSION",
        RunState::NeedsInput => "NEEDS INPUT",
        RunState::Idle => "idle",
        RunState::Stalled => "STALLED",
        RunState::Limited { .. } => "usage limit",
        RunState::Errored => "ERRORED",
        RunState::Unknown => "?",
    }
}

fn feedback_lines(f: &PrFeedback) -> Vec<String> {
    let mut out = vec![format!("#{} {}  {}", f.number, f.title, f.url)];
    if f.conflicts {
        out.push(format!("{CONFLICT}  it conflicts with {}", f.base));
    }
    for c in &f.checks {
        out.push(format!("{}  {} failed{}", c.id, c.name, c.url.as_ref().map(|u| format!("  {u}")).unwrap_or_default()));
        out.extend(c.log.lines().map(|l| format!("    {l}")));
    }
    for c in &f.comments {
        let at = c.path.as_ref().map(|p| format!(" on {p}{}", c.line.map(|l| format!(":{l}")).unwrap_or_default())).unwrap_or_default();
        let review = c.review.as_ref().map(|r| format!(" ({r})")).unwrap_or_default();
        out.push(format!("{}  {}{review}{at}", c.id, c.author));
        out.extend(c.text.lines().map(|l| format!("    {l}")));
    }
    if f.running > 0 {
        out.push(format!("{} still running", if f.running == 1 { "1 check".to_owned() } else { format!("{} checks", f.running) }));
    }
    if f.ids().is_empty() {
        out.push("no failed checks, comments or conflicts".into());
    }
    out.extend(f.note.clone());
    out
}

fn start_lines(s: &Starts) -> Vec<String> {
    let mut out = vec!["branches".to_owned()];
    for b in &s.branches {
        let place = match (b.local, &b.remote) {
            (true, Some(r)) => format!("here and on {r}"),
            (true, None) => "here".into(),
            (false, r) => format!("on {}", r.as_deref().unwrap_or("the remote")),
        };
        let default = if b.default { ", default" } else { "" };
        let out_in = b.checked_out.as_ref().map(|p| format!("  checked out in {p}")).unwrap_or_default();
        out.push(format!("  {}  ({place}{default}){out_in}", b.name));
    }
    if s.more {
        out.push("  and older ones".into());
    }
    if !s.prs.is_empty() {
        out.push("pull requests".into());
    }
    for p in &s.prs {
        let fork = p.fork.as_ref().map(|f| if p.edits_off { format!("  from {f}'s fork, which only they can push to") } else { format!("  from {f}'s fork") }).unwrap_or_default();
        out.push(format!("  #{:<6} {}  {} by {}{}{fork}", p.number, p.title, p.branch, p.author, if p.draft { ", draft" } else { "" }));
    }
    if !s.issues.is_empty() {
        out.push("issues".into());
    }
    for i in &s.issues {
        out.push(format!("  #{:<6} {}", i.number, i.title));
    }
    out.extend(s.note.clone());
    out
}

fn summary_line(s: &SessionSummary) -> String {
    let id = &s.id.to_string()[..8];
    let attention = match &s.attention {
        Some(a) => format!(" [wants you: {}]", serde_json::to_value(a.reason).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default()),
        None => String::new(),
    };
    let activity = s.activity.as_deref().map(|a| format!(" · {a}")).unwrap_or_default();
    let place = match &s.worktree {
        Some(w) => format!("{} ({})", s.cwd, w.branch),
        None => s.cwd.clone(),
    };
    let waiting = wait_words(s, calendar::now());
    format!("{id}  {:<16} {}{activity}{attention}\n          {place}  ${:.4}{waiting}", run_state_word(&s.run_state), s.goal, s.cost_usd)
}

fn wait_words(s: &SessionSummary, now_ms: u64) -> String {
    let queued = if s.queued.is_empty() { String::new() } else { format!("  {} queued", s.queued.len()) };
    let Some(w) = &s.waiting else { return queued };
    let mins = w.until_ms.saturating_sub(now_ms).div_ceil(60_000);
    let left = if mins < 60 { format!("{mins} min") } else { format!("{} h {} min", mins / 60, mins % 60) };
    let then = match (w.carries_on, s.queued.is_empty()) {
        (true, _) => "carries on",
        (false, false) => "sends what's queued",
        (false, true) => "waits for you",
    };
    format!("{queued}  {then} in {left}")
}

fn item_line(item: &Item) -> String {
    let indent = if item.parent.is_some() { "    " } else { "" };
    match &item.body {
        ItemBody::User { text, .. } => format!("{indent}you: {}", one_line(text, 200)),
        ItemBody::Text { text, streaming } => format!("{indent}agent{}: {}", if *streaming { " (writing)" } else { "" }, one_line(text, 200)),
        ItemBody::Thinking { streaming, .. } => format!("{indent}(thinking{})", if *streaming { "…" } else { "" }),
        ItemBody::Tool { tool, input, status, output, .. } => {
            let status = serde_json::to_value(status).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default();
            let out = output.as_deref().map(|o| format!(" -> {}", one_line(o, 120))).unwrap_or_default();
            format!("{indent}tool {tool} [{status}] {}{out}", one_line(&input.to_string(), 120))
        }
        ItemBody::Surface { surface, node, .. } => format!("  ▣ surface {surface}{}", if node.is_null() { " (removed)" } else { "" }),
        ItemBody::Turn { duration_ms, cost_usd, usage, files, .. } => {
            let took = duration_ms.map(|d| format!("{:.1}s", d as f64 / 1000.0)).unwrap_or_default();
            let cost = cost_usd.map(|c| format!(" ${c:.2}")).unwrap_or_default();
            let tokens = usage.map(|u| format!(" {} in, {} out, {} cached", u.input, u.output, u.cache_read)).unwrap_or_default();
            let changed = if files.is_empty() { String::new() } else { format!(" · {} file{} changed", files.len(), if files.len() == 1 { "" } else { "s" }) };
            format!("{indent}-- turn {took}{cost}{tokens}{changed} --")
        }
        ItemBody::Notice { text, .. } => format!("{indent}-- {text} --"),
        ItemBody::Unknown => format!("{indent}(something this build does not know how to show)"),
    }
}

fn pending_line(p: &PermissionRequest) -> String {
    let what = if p.is_question { "question" } else { "permission" };
    let always = if p.always.is_empty() { String::new() } else { format!("  --always allows: {}", rules_line(&p.always)) };
    format!("  ?? {what} {} {} {}{always}", &p.request_id.0[..p.request_id.0.len().min(8)], p.tool, one_line(&p.input.to_string(), 160))
}

fn not_from_claude_on_a_host() -> anyhow::Result<()> {
    if ON_HOST.load(std::sync::atomic::Ordering::Relaxed) && std::env::var_os("CLAUDECODE").is_some() {
        bail!("only a person can change this: use the app, or a terminal of your own");
    }
    Ok(())
}

fn rules_line(rules: &[tessel_proto::AllowRule]) -> String {
    rules.iter().map(tessel_proto::AllowRule::said).collect::<Vec<_>>().join(", ")
}

fn one_line(s: &str, max: usize) -> String {
    let flat: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        return flat;
    }
    flat.chars().take(max).collect::<String>() + "…"
}

pub(crate) fn since_secs(s: &str, now: i64) -> anyhow::Result<i64> {
    let s = s.trim();
    let bad = || anyhow::anyhow!("--since is a date like 2026-11-20, or a while ago like 7d or 24h");
    if let Some((n, unit)) = s.char_indices().last().map(|(i, c)| (&s[..i], c))
        && unit.is_ascii_alphabetic()
    {
        let n: i64 = n.parse().map_err(|_| bad())?;
        let per = match unit {
            'd' => 86_400,
            'h' => 3_600,
            'w' => 7 * 86_400,
            'm' => 60,
            _ => return Err(bad()),
        };
        return Ok(now - n * per);
    }
    let parts: Vec<&str> = s.split('-').collect();
    let [y, m, d] = parts.as_slice() else { return Err(bad()) };
    let (y, m, d): (i32, i32, i32) = (y.parse().map_err(|_| bad())?, m.parse().map_err(|_| bad())?, d.parse().map_err(|_| bad())?);
    if y < 1970 || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return Err(bad());
    }
    local_secs(y, m, d, 0, 0, 0).ok_or_else(bad)
}

fn local_secs(y: i32, m: i32, d: i32, hour: i32, min: i32, sec: i32) -> Option<i64> {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    (tm.tm_year, tm.tm_mon, tm.tm_mday) = (y - 1900, m - 1, d);
    (tm.tm_hour, tm.tm_min, tm.tm_sec) = (hour, min, sec);
    tm.tm_isdst = -1;
    let t = unsafe { libc::mktime(&mut tm) };
    (t != -1).then_some(t as i64)
}

pub(crate) fn due_ms(s: &str, now: i64) -> anyhow::Result<Option<u64>> {
    let s = s.trim().to_lowercase();
    let bad = || anyhow::anyhow!("a due date is 2026-12-24, 2026-12-24 17:00, today, tomorrow, a weekday, 3d or 5h, or none to take it off");
    let at = |secs: i64| u64::try_from(secs).ok().filter(|s| *s > 0).map(|s| Some(s * 1000));
    if matches!(s.as_str(), "none" | "never" | "off") {
        return Ok(None);
    }
    let mut today: libc::tm = unsafe { std::mem::zeroed() };
    let clock = now as libc::time_t;
    if unsafe { libc::localtime_r(&clock, &mut today) }.is_null() {
        return Err(bad());
    }
    let end_of = |days: i32| local_secs(today.tm_year + 1900, today.tm_mon + 1, today.tm_mday + days, 23, 59, 59).and_then(at).ok_or_else(bad);
    let week = ["sunday", "monday", "tuesday", "wednesday", "thursday", "friday", "saturday"];
    match s.as_str() {
        "today" => return end_of(0),
        "tomorrow" => return end_of(1),
        day if day.len() >= 3 => {
            if let Some(i) = week.iter().position(|w| w.starts_with(day)) {
                return end_of((i as i32 - today.tm_wday).rem_euclid(7));
            }
        }
        _ => {}
    }
    if let Some((n, unit)) = s.char_indices().last().map(|(i, c)| (&s[..i], c))
        && let Ok(n) = n.parse::<u16>()
    {
        match unit {
            'h' => return at(now + i64::from(n) * 3_600).ok_or_else(bad),
            'd' => return end_of(i32::from(n)),
            'w' => return end_of(i32::from(n) * 7),
            _ => {}
        }
    }
    let (date, time) = s.split_once([' ', 't']).map_or((s.as_str(), None), |(d, t)| (d, Some(t)));
    let nums = |s: &str, by: char| s.split(by).map(|p| p.parse::<i32>()).collect::<Result<Vec<_>, _>>().map_err(|_| bad());
    let [y, m, d] = nums(date, '-')?[..] else { return Err(bad()) };
    let longest = match m {
        2 if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    let (h, min, sec) = match time {
        None => (23, 59, 59),
        Some(t) => match nums(t, ':')?[..] {
            [h, min] | [h, min, _] => (h, min, 0),
            _ => return Err(bad()),
        },
    };
    if y < 1970 || !(1..=12).contains(&m) || !(1..=longest).contains(&d) || !(0..24).contains(&h) || !(0..60).contains(&min) {
        return Err(bad());
    }
    local_secs(y, m, d, h, min, sec).and_then(at).ok_or_else(bad)
}

pub(crate) fn due_word(ms: u64) -> String {
    clock(ms).rsplit_once(':').map_or_else(|| ms.to_string(), |(minute, _)| minute.to_owned())
}

fn clock(ms: u64) -> String {
    let t = (ms / 1000) as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
        return ms.to_string();
    }
    format!("{:02}-{:02} {:02}:{:02}:{:02}", tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec)
}

fn span(ms: u64) -> String {
    match ms / 60_000 {
        0 if ms == 0 => "-".into(),
        0 => "<1m".into(),
        m if m < 60 => format!("{m}m"),
        m => format!("{}h{:02}", m / 60, m % 60),
    }
}

fn time_table(family: &[&Task], spent: &[Spent], together: tessel_proto::timing::Together) -> String {
    let row = |id: &str, s: &Spent, title: &str| format!("{id:<8}{:>9}{:>9}{:>9}{:>9}{:>9}{:>8}  {title}\n", span(s.working_ms - s.proving_ms), span(s.proving_ms + s.checks_ms), span(s.queued_ms), span(s.review_ms), span(s.lost_ms), s.starts);
    let mut out = format!("{:<8}{:>9}{:>9}{:>9}{:>9}{:>9}{:>8}\n", "task", "building", "checking", "waiting", "on you", "lost", "starts");
    let mut all = Spent::default();
    for (t, s) in family.iter().zip(spent) {
        out += &row(&t.id, s, &t.title);
        all.working_ms += s.working_ms;
        all.lost_ms += s.lost_ms;
        all.queued_ms += s.queued_ms;
        all.review_ms += s.review_ms;
        all.checks_ms += s.checks_ms;
        all.proving_ms += s.proving_ms;
        all.starts += s.starts;
    }
    if family.len() > 1 {
        out += &row("all", &all, "");
    }
    out += &format!("\n{} start to finish, {} of it with nothing running, {} at once at most\n", span(together.wall_ms), span(together.idle_ms), together.most);
    out
}

fn event_line(e: &tessel_proto::task::TaskEvent) -> String {
    let moved = match e.from {
        Some(from) if from != e.to => format!("{} → {}", from.word(), e.to.word()),
        Some(_) => e.to.word().to_owned(),
        None => format!("→ {}", e.to.word()),
    };
    let cost = e.cost_usd.map(|c| format!("  ${c:.2}")).unwrap_or_default();
    let failure = e.failure.map(|f| format!("  [{}]", f.word())).unwrap_or_default();
    format!("{:>6}  {} {}#{:<3} {:<10} {:<20} {}{cost}{failure}", e.id, clock(e.at_ms), e.task_id, e.seq, e.kind.word(), moved, e.detail)
}

fn slack_summary(read: u32, skipped: u32, filed: usize, channel: &str) -> String {
    let n = |k: u64, one: &str, many: &str| format!("{k} {}", if k == 1 { one } else { many });
    format!(
        "Read {} in {channel}, skipped {skipped} already filed, filed {}{}",
        n(read.into(), "message", "messages"),
        n(filed as u64, "task", "tasks"),
        if filed == 0 { "." } else { ":" }
    )
}

const TRY_IT: &str = "Someone who hasn't seen the code uses this app the way a person would. That's you. Build what's on the main branch, then try every item.";

fn things_to_try(raw: &str) -> anyhow::Result<Vec<tessel_proto::task::Accept>> {
    let mut items: Vec<serde_json::Value> = serde_json::from_str(raw).context("it isn't a list of {title, steps, expect, needs}")?;
    for (i, item) in items.iter_mut().enumerate() {
        if let Some(o) = item.as_object_mut() {
            o.entry("id").or_insert_with(|| format!("item-{}", i + 1).into());
        }
    }
    let items: Vec<tessel_proto::task::Accept> = serde_json::from_value(serde_json::Value::Array(items))?;
    if let Some(bad) = items.iter().find(|a| a.title.trim().is_empty() || a.expect.trim().is_empty()) {
        bail!("{} needs a title (what the person does) and expect (what they see when it works)", bad.id);
    }
    if items.is_empty() {
        bail!("nothing to try");
    }
    Ok(items)
}

fn cap_of(word: &str) -> anyhow::Result<Option<u32>> {
    if matches!(word, "off" | "none") {
        return Ok(None);
    }
    let n: u32 = word.trim_end_matches('%').parse().with_context(|| format!("{word} isn't a percent"))?;
    if !(1..=100).contains(&n) {
        bail!("{n} is out of range: 1 to 100, or off");
    }
    Ok(Some(n))
}

fn bother_patch(words: &[String]) -> anyhow::Result<serde_json::Value> {
    let rule = words.join(" ").trim().to_owned();
    Ok(match rule.as_str() {
        "" => bail!("bother me, agent, ui, full, or a rule of your own, like: it changes billing"),
        "me" | "agent" | "ui" | "full" => serde_json::json!({"autonomy": rule, "bother": ""}),
        _ => serde_json::json!({"autonomy": "custom", "bother": rule}),
    })
}

fn bother_line(s: &tessel_proto::DaemonSettings) -> String {
    match s.autonomy.as_str() {
        "me" => "brings you everything it finishes".to_owned(),
        "ui" => "asks you only how things look".to_owned(),
        "full" => "hands-off: never asks you".to_owned(),
        "custom" if !s.bother.trim().is_empty() => format!("asks you only when {}", s.bother.trim()),
        _ => "asks you about critical decisions".to_owned(),
    }
}

fn count(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => format!("{:.1}k", n as f64 / 1e3).replace(".0k", "k"),
        _ => format!("{:.1}M", n as f64 / 1e6).replace(".0M", "M"),
    }
}

fn share(f: f64) -> String {
    let pct = f * 100.0;
    if pct >= 10.0 { format!("{pct:.0}%") } else if pct >= 0.1 { format!("{pct:.1}%") } else { format!("{pct:.2}%") }
}

fn spent_word(t: &tessel_proto::task::Task) -> Option<String> {
    let tokens = t.tokens.filter(|u| !u.is_zero())?;
    let week = t.week_share.filter(|w| *w > 0.0).map(|w| format!(" · {} of the week", share(w))).unwrap_or_default();
    Some(format!("{} tokens{week}", count(tokens.total())))
}

fn task_detail(t: &tessel_proto::task::Task) -> Vec<String> {
    let mut out = vec![format!("{}  {}  {}", t.id, t.state.word(), t.title), format!("repo     {}", t.repo)];
    if !t.spec.trim().is_empty() {
        out.push(format!("spec     {}", t.spec.trim().replace('\n', "\n         ")));
    }
    if let Some(d) = t.due_ms {
        out.push(format!("due      {}", due_word(d)));
    }
    if let Some(u) = t.tokens {
        out.push(format!("tokens   {} in  {} out  {} cache read  {} cache write  ({} total)", count(u.input), count(u.output), count(u.cache_read), count(u.cache_write), count(u.total())));
    }
    if let Some(w) = t.week_share {
        out.push(format!("week     about {} of the weekly limit", share(w)));
    }
    if t.proof_cost_usd > 0.0 {
        out.push(format!("proving  ${:.2}", t.proof_cost_usd));
    }
    if let Some(s) = &t.summary {
        out.push(format!("said     {}", s.lines().next().unwrap_or_default()));
    }
    if let Some(f) = t.failure {
        out.push(format!("failure  {}", f.word()));
    }
    out
}

fn team_text(t: &tessel_proto::team::Team) -> String {
    let mut out = format!("{}: {}\n{}\n", t.name, t.goal, t.about);
    for m in &t.members {
        out.push_str(&format!("  {}: {}\n", m.name, m.does));
    }
    for w in &t.workflows {
        let on = w.on.iter().map(|t| format!(", {}", t.describe())).collect::<String>();
        let with = w.inputs.iter().map(|i| format!(" {}=", i.id)).collect::<String>();
        out.push_str(&format!("{}{with}  {}{on}\n", w.id, w.name));
    }
    if let Some(a) = &t.access {
        let tools: Vec<String> = a.servers.iter().map(|(s, only)| if only.is_empty() { s.clone() } else { format!("{s} ({})", only.join(", ")) }).collect();
        out.push_str(&format!(
            "limits: no commands{}, tools: {}{}\n",
            if a.web { "" } else { ", no web" },
            if tools.is_empty() { "none".to_owned() } else { tools.join(", ") },
            if a.private { ", private: anything else asks you first" } else { "" }
        ));
    }
    if !t.calls.is_empty() {
        out.push_str(&format!("can call: {}\n", t.calls.join(", ")));
    }
    t.memory.iter().for_each(|m| out.push_str(&format!("remembers: {m}\n")));
    out.push_str(&format!("works in {}\n", t.folder));
    t.problems.iter().for_each(|p| out.push_str(&format!("to fix: {p}\n")));
    t.lacks.iter().for_each(|l| out.push_str(&format!("waits for: {l}\n")));
    out
}

fn draft_text(d: &tessel_proto::team::TeamDraft) -> String {
    let mut out = format!("proposed, and not set up yet. why: {}\n\n{}\nTEAM.yaml\n{}\n", d.why, team_text(&d.team), d.yaml.trim_end());
    for (name, yaml) in &d.workflows {
        out.push_str(&format!("\nworkflows/{name}.yaml\n{}\n", yaml.trim_end()));
    }
    out.push_str(&format!("\ntesselctl team accept {0}, or decline {0}\n", d.team.id));
    out
}

fn design_text(d: &tessel_proto::design::Design) -> String {
    let mut out = format!("{}  {}\n", d.name, d.about);
    let tokens = |t: &[tessel_proto::design::Token]| t.iter().map(|t| format!("{} {}", t.name, t.value)).collect::<Vec<_>>().join("  ");
    for (head, line) in [("colours", tokens(&d.colors)), ("corners", tokens(&d.rounded)), ("spacing", tokens(&d.spacing)), ("type", d.faces.iter().map(|f| format!("{} {} {} {}", f.name, f.family, f.size, f.weight)).collect::<Vec<_>>().join("  "))] {
        if !line.is_empty() {
            out.push_str(&format!("{head:<9}{line}\n"));
        }
    }
    for p in &d.patterns {
        out.push_str(&format!("\n{} ({}): {}\n", p.name, p.id, p.when));
        for (head, lines) in [("holds", &p.holds), ("free", &p.free), ("never", &p.never)] {
            lines.iter().for_each(|l| out.push_str(&format!("  {head:<6}{l}\n")));
        }
    }
    out
}

fn today_line(m: &tessel_proto::views::Metrics) -> String {
    let week = m.week_today.map(|w| format!(", {} of the weekly limit", share(w))).unwrap_or_default();
    format!("today: {} tokens of factory work{week}", count(m.tokens_today.total()))
}

pub(crate) fn one_task<'a>(tasks: &'a [tessel_proto::task::Task], want: &str) -> anyhow::Result<&'a tessel_proto::task::Task> {
    let hits: Vec<_> = tasks.iter().filter(|t| !want.is_empty() && t.id.to_lowercase().starts_with(&want.to_lowercase())).collect();
    match hits.as_slice() {
        [t] => Ok(t),
        [] => bail!("no task {want}"),
        _ => bail!("{want} matches {} tasks: give more of its id", hits.len()),
    }
}

pub(crate) fn downloads(files: &[tessel_proto::Download]) -> String {
    files.iter().map(|f| format!("{}\n{}, {:.1} MB, built {}", f.url, f.name, f.size as f64 / 1048576., ago(f.at_ms))).collect::<Vec<_>>().join("\n\n")
}

fn ago(at_ms: u64) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    match now.saturating_sub(at_ms) / 60_000 {
        0 => "just now".into(),
        m if m < 60 => format!("{m} min ago"),
        m if m < 48 * 60 => format!("{} h ago", m / 60),
        m => format!("{} days ago", m / 1440),
    }
}

pub(crate) fn linked(url: &str, port: u16, running: bool) -> String {
    let now = if running { "" } else { "\nNothing answers there yet: the page opens the app as soon as it does." };
    let here = if url.starts_with("http://localhost") { "it only opens on this computer" } else { "whoever has the whole link can open it, until its sandbox goes" };
    format!("{url}\nPort {port}; {here}.{now}")
}

fn option_lines(t: &tessel_proto::task::Task) -> Vec<String> {
    t.options
        .iter()
        .enumerate()
        .map(|(i, o)| {
            let what = if o.what.is_empty() { String::new() } else { format!(" — {}", o.what) };
            let shots = match o.shots.len() {
                0 => String::new(),
                1 => "  (1 shot)".to_owned(),
                n => format!("  ({n} shots)"),
            };
            let trying = if t.building == Some(i) { "  trying it now" } else { "" };
            format!("    {}. {}{what}{shots}{trying}", i + 1, o.label)
        })
        .collect()
}

pub(crate) fn secret(name: &str) -> Option<String> {
    let out = std::process::Command::new("security").args(["find-generic-password", "-s", "tessel", "-a", &format!("secret:{name}"), "-w"]).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim_end_matches('\n').to_owned()).filter(|s| !s.is_empty())
}

pub(crate) fn keep_secret(name: &str, value: &str) -> anyhow::Result<()> {
    use std::io::Write as _;
    let quote = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""));
    let mut child = std::process::Command::new("security").arg("-i").stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped()).spawn()?;
    let line = format!("add-generic-password -U -s tessel -a {} -l {} -w {}\n", quote(&format!("secret:{name}")), quote(&format!("tessel: {name}")), quote(value));
    child.stdin.take().context("no stdin")?.write_all(line.as_bytes())?;
    let out = child.wait_with_output()?;
    anyhow::ensure!(out.status.success() && out.stderr.is_empty(), "the keychain refused it: {}", String::from_utf8_lossy(&out.stderr).trim());
    Ok(())
}

pub(crate) fn key_secret(name: &str) -> Option<String> {
    let out = std::process::Command::new("security").args(["find-generic-password", "-s", "tessel", "-a", &format!("key:{name}"), "-w"]).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim_end_matches('\n').to_owned()).filter(|s| !s.is_empty())
}

pub(crate) fn service_file(home: &std::path::Path, bin: &std::path::Path) -> (std::path::PathBuf, String) {
    let user = std::env::var("HOME").map(std::path::PathBuf::from).unwrap_or_default();
    let (bin, home) = (bin.to_string_lossy(), home.to_string_lossy());
    if cfg!(target_os = "macos") {
        let path = user.join("Library/LaunchAgents/dev.tessel.tesseld.plist");
        let text = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n<dict>\n  <key>Label</key><string>dev.tessel.tesseld</string>\n  <key>ProgramArguments</key><array><string>{bin}</string></array>\n  <key>EnvironmentVariables</key><dict><key>TESSEL_HOME</key><string>{home}</string></dict>\n  <key>RunAtLoad</key><true/>\n  <key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>\n  <key>ProcessType</key><string>Background</string>\n</dict>\n</plist>\n"
        );
        (path, text)
    } else {
        let path = user.join(".config/systemd/user/tesseld.service");
        let text = format!("[Unit]\nDescription=tessel daemon\n\n[Service]\nExecStart={bin}\nEnvironment=TESSEL_HOME={home}\nRestart=on-failure\n\n[Install]\nWantedBy=default.target\n");
        (path, text)
    }
}

pub(crate) fn checkup_workflow(name: &str, repo: &str, every: &str) -> String {
    let q = |s: &str| serde_json::to_string(s).unwrap_or_default();
    format!(
        "name: {}\nicon: stethoscope\ndescription: {}\nfolder: {}\non:\n  cron: {}\nsteps:\n  - checkup: {}\n",
        q(&format!("Check {name}")),
        q(&format!("Runs {name}'s checks, scenarios and screenshots on main, and files a task for each thing that broke")),
        q(repo),
        q(every),
        q(repo)
    )
}

fn chrome() -> Option<std::path::PathBuf> {
    let mut found: Vec<std::path::PathBuf> = [
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
        "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
        "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
    ]
    .iter()
    .map(std::path::PathBuf::from)
    .collect();
    found.push(tessel_proto::local::home().join("browser/chrome-linux64/chrome"));
    for name in ["google-chrome", "google-chrome-stable", "chromium", "chromium-browser"] {
        if let Some(dir) = std::env::var_os("PATH") {
            found.extend(std::env::split_paths(&dir).map(|d| d.join(name)));
        }
    }
    found.into_iter().find(|p| p.is_file())
}

fn shot(url: &str, out: &std::path::Path, size: &str, wait_ms: u64) -> anyhow::Result<()> {
    let browser = chrome().context("no Chrome, Chromium, Brave or Edge here to take it with")?;
    let (w, h) = size.split_once('x').context("--size is WIDTHxHEIGHT")?;
    let out = if out.is_absolute() { out.to_path_buf() } else { std::env::current_dir()?.join(out) };
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let profile = std::env::temp_dir().join(format!("tessel-shot-{}", std::process::id()));
    std::fs::create_dir_all(&profile)?;
    let status = std::process::Command::new(browser)
        .args(["--headless=new", "--disable-gpu", "--hide-scrollbars", "--no-first-run", "--no-default-browser-check", "--force-device-scale-factor=2"])
        .arg(format!("--user-data-dir={}", profile.display()))
        .arg(format!("--window-size={w},{h}"))
        .arg(format!("--virtual-time-budget={wait_ms}"))
        .arg(format!("--screenshot={}", out.display()))
        .arg(url)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    let _ = std::fs::remove_dir_all(&profile);
    anyhow::ensure!(status?.success() && out.is_file(), "the browser couldn't take it");
    println!("{}", out.display());
    Ok(())
}

pub(crate) fn tidy_workflow(name: &str, repo: &str, every: &str) -> String {
    let q = |s: &str| serde_json::to_string(s).unwrap_or_default();
    format!(
        "name: {}\nicon: sparkles\ndescription: {}\nfolder: {}\nmodel: sonnet\non:\n  cron: {}\nsteps:\n  - {}\n",
        q(&format!("Tidy {name}")),
        q(&format!("A few small cleanups for {name}, filed as drafts for you to approve")),
        q(repo),
        q(every),
        q("Look over this repository for what's piling up: dead code, duplicated helpers, stale TODOs, skipped or flaky tests, docs that no longer match the code. File at most 3 small tasks with tessel_task (op add, ready: false), the most worthwhile first, each with a spec that says what done looks like. Change nothing yourself. Then stop with one line listing what you filed.")
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_list_of_things_to_try_says_what_to_expect() {
        let two = super::things_to_try(r#"[{"title": "Read a pod's logs", "expect": "its last lines", "needs": ["cluster"]}, {"title": "Find a pod", "expect": "it"}]"#).unwrap();
        assert_eq!((two[0].id.as_str(), two[1].id.as_str(), two[0].needs.len()), ("item-1", "item-2", 1));
        for bad in ["[]", "{}", r#"[{"title": "Read"}]"#, r#"[{"expect": "it"}]"#] {
            assert!(super::things_to_try(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_task_says_what_it_took_in_tokens_and_of_the_week() {
        let mut t: tessel_proto::task::Task = serde_json::from_value(serde_json::json!({"id": "t1", "title": "x", "repo": "/r", "created_ms": 0, "updated_ms": 0})).unwrap();
        assert_eq!(super::spent_word(&t), None);
        t.tokens = Some(tessel_proto::TurnUsage { input: 1_200, output: 8_000, cache_read: 400_000, cache_write: 30_000 });
        assert_eq!(super::spent_word(&t).as_deref(), Some("439.2k tokens"));
        t.week_share = Some(0.0042);
        assert_eq!(super::spent_word(&t).as_deref(), Some("439.2k tokens · 0.4% of the week"));
        let detail = super::task_detail(&t).join("\n");
        assert!(detail.contains("8k out") && detail.contains("400k cache read") && detail.contains("about 0.4% of the weekly limit"), "{detail}");
        let m = tessel_proto::views::Metrics { tokens_today: tessel_proto::TurnUsage { input: 0, output: 2_000_000, cache_read: 0, cache_write: 0 }, week_today: Some(0.031), ..Default::default() };
        assert_eq!(super::today_line(&m), "today: 2M tokens of factory work, 3.1% of the weekly limit");
    }

    #[test]
    fn a_task_s_options_are_numbered_from_one_with_their_screenshots() {
        use tessel_proto::task::{Task, TaskOption, TaskState};
        let mut t: Task = serde_json::from_value(serde_json::json!({"id": "t1", "title": "Badge", "repo": "/r", "created_ms": 0, "updated_ms": 0})).unwrap();
        t.state = TaskState::Review;
        t.options = vec![
            TaskOption { label: "Green".into(), what: "a green badge".into(), sha: Some("abc".into()), shots: vec!["/s/a.png".into(), "/s/b.png".into()] },
            TaskOption { label: "Blue".into(), ..Default::default() },
        ];
        assert_eq!(super::option_lines(&t), vec!["    1. Green — a green badge  (2 shots)", "    2. Blue"]);
        t.building = Some(1);
        assert!(super::option_lines(&t)[1].ends_with("trying it now"));
    }

    #[test]
    fn a_logged_event_reads_as_one_line_with_its_move_cost_and_failure() {
        use tessel_proto::task::{FailureClass, TaskEvent, TaskEventKind, TaskState};
        let e = TaskEvent { id: 42, task_id: "t7".into(), seq: 3, at_ms: 0, kind: TaskEventKind::Held, from: Some(TaskState::Proving), to: TaskState::Review, detail: "its checks failed".into(), cost_usd: Some(0.5), failure: Some(FailureClass::VerifyFailed) };
        let line = super::event_line(&e);
        assert!(line.trim_start().starts_with("42 "), "{line}");
        assert!(line.contains("t7#3") && line.contains("held") && line.contains("proving → review") && line.contains("its checks failed  $0.50  [verify_failed]"), "{line}");
        let made = TaskEvent { from: None, kind: TaskEventKind::Created, to: TaskState::Draft, cost_usd: None, failure: None, ..e };
        assert!(super::event_line(&made).contains("→ draft"));
    }

    #[test]
    fn a_due_date_is_the_end_of_its_day_unless_it_names_a_time() {
        let now = super::since_secs("2026-12-21", 0).unwrap() + 10 * 3_600;
        let at = |s: &str| super::due_ms(s, now).unwrap().map(super::due_word);
        assert_eq!(at("2026-12-24").as_deref(), Some("12-24 23:59"));
        assert_eq!(at("2026-12-24 17:30").as_deref(), Some("12-24 17:30"));
        assert_eq!(at("today").as_deref(), Some("12-21 23:59"));
        assert_eq!(at("tomorrow").as_deref(), Some("12-22 23:59"));
        assert_eq!(at("Friday").as_deref(), Some("12-25 23:59"));
        assert_eq!(at("mon").as_deref(), Some("12-21 23:59"), "its own weekday is today");
        assert_eq!(at("2w").as_deref(), Some("01-04 23:59"));
        assert_eq!(at("5h").as_deref(), Some("12-21 15:00"));
        assert_eq!(at("none"), None);
        for bad in ["", "soon", "2026-02-30", "2026-12-24 25:00", "24-12", "x"] {
            assert!(super::due_ms(bad, now).is_err(), "{bad}");
        }
    }

    #[test]
    fn since_is_a_date_or_a_while_ago() {
        let now = 1_000_000_000;
        assert_eq!(super::since_secs("7d", now).unwrap(), now - 7 * 86_400);
        assert_eq!(super::since_secs("24h", now).unwrap(), now - 86_400);
        assert_eq!(super::since_secs("2w", now).unwrap(), now - 14 * 86_400);
        let day = super::since_secs("2026-11-20", now).unwrap() - super::since_secs("2026-11-19", now).unwrap();
        assert_eq!(day, 86_400);
        for bad in ["yesterday", "7x", "d", "2026-13-01", "2026-11", ""] {
            assert!(super::since_secs(bad, now).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_slack_read_says_what_it_read_and_filed() {
        assert_eq!(super::slack_summary(12, 3, 2, "#shop-bugs"), "Read 12 messages in #shop-bugs, skipped 3 already filed, filed 2 tasks:");
        assert_eq!(super::slack_summary(1, 0, 0, "#shop-bugs"), "Read 1 message in #shop-bugs, skipped 0 already filed, filed 0 tasks.");
    }

    #[test]
    fn bother_takes_a_level_or_a_rule_of_your_own() {
        let words = |s: &str| s.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
        assert_eq!(super::bother_patch(&words("ui")).unwrap(), serde_json::json!({"autonomy": "ui", "bother": ""}));
        assert_eq!(super::bother_patch(&words("it changes billing")).unwrap(), serde_json::json!({"autonomy": "custom", "bother": "it changes billing"}));
        assert!(super::bother_patch(&[]).is_err());
        let s = tessel_proto::DaemonSettings { autonomy: "custom".into(), bother: "it changes billing".into(), ..Default::default() };
        assert_eq!(super::bother_line(&s), "asks you only when it changes billing");
    }

    #[test]
    fn a_file_is_named_with_its_line_and_column_after_colons() {
        assert_eq!(super::file_spec("/nowhere/src/main.rs:12:4"), ("/nowhere/src/main.rs".into(), Some(12), Some(4)));
        assert_eq!(super::file_spec("/nowhere/a.rs:7"), ("/nowhere/a.rs".into(), Some(7), None));
        assert_eq!(super::file_spec("/nowhere/notes"), ("/nowhere/notes".into(), None, None));
        assert_eq!(super::file_spec("/nowhere/a:b.rs:3"), ("/nowhere/a:b.rs".into(), Some(3), None), "a colon in the name stays in the name");
    }
}

#[cfg(test)]
mod state_words {
    #[test]
    fn a_pull_request_that_waits_is_not_landed() {
        let mut t: tessel_proto::task::Task = serde_json::from_value(serde_json::json!({"id": "t1", "title": "x", "repo": "/r", "state": "landed", "pr": "https://github.com/a/b/pull/1", "created_ms": 0, "updated_ms": 0})).unwrap();
        assert_eq!(super::state_word(&t), "pr ready");
        t.landed = Some("abc".into());
        assert_eq!(super::state_word(&t), "landed");
    }
}
