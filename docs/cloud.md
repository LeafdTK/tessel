# tessel in the cloud

The app on your Mac is a control plane. Everything that does work runs in
Vercel sandboxes, so closing the laptop changes nothing: tasks keep
running, Slack and GitHub keep being answered, and long builds keep going.

## What we know about Vercel Sandbox (checked 2026-12-12)

- A session runs up to 24 hours on Pro and Enterprise. A persistent
  sandbox resumes from its snapshot with a fresh session, so its lifetime
  has no limit.
- Our project accepted a 24-hour timeout, and orcharddev runs 16 vCPUs,
  which only Enterprise allows (Pro stops at 8).
- Memory is billed for every running minute at $0.0212 per GB-hour; CPU
  only while it's busy, at $0.128 per hour. A stopped sandbox costs only
  its snapshot, $0.08 per GB-month.
- Our token is scoped to the `orchard-sandbox` project: it can create,
  wake, extend, stop and delete sandboxes there, and nothing else.

What that costs, always on (memory only, 30 days):

| size | memory | per month |
|---|---|---|
| 1 vCPU | 2 GB | ~$31 |
| 2 vCPU | 4 GB | ~$61 |
| 16 vCPU (orcharddev today) | 32 GB | ~$490 |

So the box that is always on is small, and the big ones exist only while
work runs.

## Shape

```
Mac app (control plane UI)          Slack, GitHub
        |  websocket                      |
        v                                 v
   hub sandbox  -- always on, small (1-2 vCPU)
     tesseld: tasks, goals, decisions, schedules, Slack and GitHub
     listeners, the factory agent, the scheduler
        |  creates, drives, deletes
        v
   worker sandboxes  -- one per running task, sized to it
     tesseld + claude in a checkout of the repo; proofs, screenshots,
     the dev server; deleted (or stopped) when the task lands
```

- **Hub.** One persistent sandbox that never needs the Mac. It keeps its
  own session alive (it holds the Vercel token), and is restarted by a
  supervisor loop inside it if tesseld exits.
- **Rollover.** At the 24-hour limit the session ends. Before it does,
  the hub starts a tiny relay sandbox that waits for the hub to stop,
  resumes it from its snapshot, starts its service, and deletes itself.
- **Workers.** The hub's scheduler places each task in its own worker,
  started from a per-repo snapshot that already has the checkout,
  dependencies, the claude sign-in, gh and tailscale. The hub drives a
  worker's tesseld over the same remote protocol the Mac uses for hosts
  today, so tasks, sessions and events look the same wherever they run.
- **The app.** Connects to the hub by default. Home, projects and teams show
  the hub's world. The Mac's own daemon is optional: local chats still work.

## The factory's pages

| Page | What it's for |
| --- | --- |
| Home | What needs you, what's being worked on, what finished. All tasks is at the bottom |
| Escher | Asking for work. Each chat shows a live card for every task it started |
| Project | Its board, issues and rules |
| Task | How it's going, and a box to change it while it runs |
| Team | Work that repeats: its board, and what the team is about |

Work starts by asking Escher, from a project's issues, or from a team.

## Goals: "build me an app"

1. **Shape it together.** You tell Escher what you want. It asks
   one question at a time and writes a spec into the repo
   (`.tessel/goals/<name>.md`): what it does, screens, data, how we check
   it works (acceptance criteria written as things a browser can verify),
   stack, where it deploys.
2. **Build it.** "Build it" turns the spec into milestones and tasks.
   Workers run them in parallel; each lands only through tests,
   screenshots and the review rubric.
3. **Check against the spec.** After each milestone an acceptance run
   drives the real app in a browser against the spec and files tasks for
   what doesn't match.
4. **Questions.** While you're here (the app is open and you've used it
   recently) the agent asks. While you're away it picks the best answer
   from what it knows, writes it down as a decision, and keeps going.
   Only a true blocker (a credential it can't get) waits, and it works on
   something else meanwhile.
5. **Coming back.** Home shows what works (screenshots and a live preview
   link), each decision it made for you with keep or change, open
   questions, and what it spent.

## Decisions

Answered by seb on 2026-12-12:

- **The hub is a new small sandbox** (`tessel-hub`, 2 vCPU). orcharddev
  stops when idle and becomes the first worker image for orchard work.
- **A new app gets a private repo under seb's GitHub account**, unless he
  names an org or repo; then it goes there, refusing only when tessel has
  no access.
- **Rollover by relay sandbox.**

## Running now

- `tessel-hub` was forked from orcharddev's disk (task history, Slack and
  support setup, the claude sign-in, gh, kube, tailscale) and runs
  `tesselctl remote keep`: it restarts its service when it dies, keeps
  its daemon up, pushes its own session out 40 minutes ahead, and 25
  minutes before Vercel's 24-hour limit starts `tessel-hub-relay`, stops
  itself, and is resumed by the relay (about 15 seconds down), which then
  deletes itself. Tested end to end on a throwaway box.
- Slack keys reach it through the sandbox firewall (`tesselctl host keys
  tessel-hub`); the secrets never enter it.
- orcharddev's control-plane files were moved to
  `~/.tessel/moved-to-hub/` there (task database, Slack threads, GitHub
  mention state, its claude sign-in) and its Slack listening is off, so
  nothing is answered or acted on twice.
- `tesselctl host keep NAME on|off` makes any sandbox host run without
  the Mac; `tesselctl remote handoff` on a kept box rolls it over now.

## What it costs

- A running sandbox costs $0.0212 per GB of memory per hour (2 GB per vCPU),
  busy or not, and $0.128 per hour of processor time really used.
- A sandbox that stops saves its whole disk: $0.08 per GB a month, for 30 days.
  New ones keep the newest 2. `tesselctl host snapshots HOST` says what one
  takes up, and `--keep N` deletes the older ones.
- What each worker cost is added to `~/.tessel/boxes.jsonl` on the hub before
  it's deleted. Vercel forgets a sandbox once it's gone.

## What a worker can run (checked 2026-12-21)

Tried on throwaway sandboxes, 4 vCPUs, kernel 6.18.67:

| | works | how |
|---|---|---|
| Docker | yes | `tesselctl docker up`, about 2 s |
| Kubernetes (k3s) | yes: real pods, logs and exec | `tesselctl cluster up`, about 8 s |
| A native app's window, software Vulkan | yes: Zed opened, typed in, clicked, resized | `tesselctl screen …` |
| Chrome, with its own sandbox on | yes | `chromium` |
| Virtual machines | no: there's no `/dev/kvm` | |

Vercel documents only Docker. What k3s needs, which `cluster up` does:

- The root cgroup holds processes, so it can't hand out memory limits.
  They move into a child cgroup first, then every controller is turned on.
- The box's own address is link-local, which k3s refuses, and the kernel
  has no VXLAN and no dummy devices. The node gets its address on a
  bridge, and flannel runs as `host-gw`.

Workers start from `base-<hash>`: Vercel's `universal` Ubuntu image plus
`crates/tesseld/src/base.sh` (compilers, Rust, Docker, k3s, helm, Chrome,
a virtual screen, fonts). The hub builds it itself in about a minute when
`workers.json` has `"images": {"*": "base"}`, and again when the script
changes; warm images made from an older base are left behind. Workers used
to be copies of orcharddev, which also gave each one its kubeconfig, MCP
sign-ins and Claude history. Now they bring only instructions, skills,
commands, agents and the git identity.

## Workers (running)

- `~/.tessel/workers.json` on the hub turns them on: `{"vcpus": 4,
  "images": {"*": "base"}}` (an image is a sandbox whose latest
  snapshot workers start from; a repo path can have its own).
- Each ready task gets `w-<task>`: forked from the image, given its own
  identity (forks otherwise share a key), the hub's binaries,
  the claude and gh tokens, and a clone of the repo if it isn't there.
  It's marked a worker, so it never listens to Slack or answers GitHub.
- The hub files the task there, follows it live, mirrors its state,
  notes, pull request, changes, questions and cost, and passes your land,
  change, drop, choose and decide on to it. Slack and GitHub hear about
  it from the hub.
- A worker is deleted once its task has a pull request, has landed or is
  dropped (the hub's pull request watcher takes it from there), when
  making it fails, and a task whose worker vanished is held saying so.
- Planning stays on the hub: it's cheap.

## Links to a dev server (running)

"Open" and "Copy link" on a task's page, `tesselctl task link ID [PORT]`, or asking Escher (Slack DMs too).

- A sandbox publishes ports 7734 to 7737 when it's made. One made before that gets them added while it runs (`PATCH /v2/sandboxes/NAME`, about 0.2 s, no restart). Each has its own `https://sb-….vercel.run`.
- Nothing listens on them until a link is asked for. Then `door.rs` does, and passes on to one port on localhost: web pages, websockets, IPv4 or IPv6.
- The link carries a key, kept in a cookie after the first visit. Without it: 401. The app never sees the key, and gets localhost as its host and origin, so dev servers that refuse unknown hosts work.
- With no port given: whatever answers on `$TESSEL_PORT` to `+9`, then any other web server the workspace started. With nothing running, `[scripts.run.dev]` (or `[proof] serve`) is started in a terminal, and the page waits for it.
- Four at a time in a sandbox; a fifth takes the oldest one's address. They last until closed (`--close`) or until the sandbox goes, when its task lands or is dropped.
- On a computer that isn't a sandbox the link is `http://localhost:PORT`.
- There are two keys: one only shows the app, the other also adds the bar that changes it (`bar.js`). Only you and Escher get the second. What's said in the bar goes to `POST /__tessel/page` and on to the task's agent (`hub_page.rs`). The app's own server never sees either.
- While its page is in use a task waits to be checked, until Done or ten minutes after it was last open. Finished work opens as a new task, "Changes to …".
- An agent describes versions and controls in `~/.tessel/knobs/SESSION.json`; the bar sets them on `<html>` as `data-tessel-…` and `--tessel-…`.
- An app whose content security policy refuses scripts shows no bar.

## Downloads (running)

- An agent puts a build in `$TESSEL_FILES`. The hub copies it home in 2 MB parts and keeps it for 30 days after its task ends: up to 10 files, 500 MB each. Hidden files and anything that looks like a key are left out.
- The hub hands them out on one of its own addresses, each file behind a key of its own, so a link outlives the sandbox that built it.

## Goals (running)

- `tesselctl ask "…"` (or a chat in the app) talks to Escher. It
  checks presence (`presence`: you count as here for 20 minutes after
  anything you do in a window), shapes the goal with you, makes a repo
  (`repo`), files one plan task with the whole spec, and records what it
  decides without you (`decide`).
- While you're away, a task that waits on a question for 10 minutes is
  decided by its agent, and the decision is recorded. Turn it off with
  `decide_when_away: false` in the profile.
- Home shows each recorded decision under Decided for you, with Keep and
  Change.

## Order of work

1. Always-on hub: self-extending session, supervisor, relay rollover,
   the Vercel token and the other secrets moved onto it, the app pointed
   at it by default.
2. Workers: per-repo snapshot images, the scheduler placing tasks in
   workers and deleting them after, costs per task.
3. Goals: spec conversation, milestones, acceptance runs, the decisions
   list, presence-aware questions, the "while you were away" summary.
