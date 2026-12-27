# Teams of your own

A team is a few agents with one job between them, a folder they work in, and
pieces of work you can run by hand, on a schedule, or from another team. Four
come with tessel: Engineering, General, GDPR requests and Deadlines. Add one with
the + beside Teams, or with `tesselctl team add gdpr`.

Everything a team is lives in files you can edit:

```
~/.tessel/teams/invoices/
  TEAM.yaml            who's in it, what it's for, what it may touch
  workflows/chase.yaml one piece of work
  memory.md            what you told it to keep in mind
```

Its work goes to `~/tessel/teams/invoices`.

## TEAM.yaml

```yaml
name: Invoices
about: Finds invoices nobody paid and drafts the reminder.
goal: No invoice is more than a week late without you knowing.
icon: receipt
kind: Money
members:
  - name: Clerk
    model: opus
    does: Works out which invoices are late and drafts a short, friendly reminder for each one.
  - name: Checker
    model: opus
    does: Hasn't seen the reminders before. Compares each one with its invoice and what was paid.
calls: [general/look-into]
runs_a_day: 3
access:
  folders: [~/Documents/invoices]
```

| Key | What it does |
| --- | --- |
| `name`, `about`, `goal`, `icon`, `kind` | What you see, and what its agents are told the team is for |
| `members` | `name`, `does`, and optionally `model` and `role`: one of build, plan, check, look, test, review, triage and support, or several: `role: plan, build` |
| `projects` | The repositories whose tasks are this team's |
| `calls` | Which teams, or single pieces of their work, it may start |
| `runs_a_day` | How often it may start in a day. 20 if you don't say |
| `light` | `true` starts its agents without your skills, your own tools and `CLAUDE.md`. Connections still work. Teams with limits always start that way |
| `access` | Its limits. Leave it out and the team works like any other chat |

### Who's in it

Most teams are one agent, or one and a checker. A member is separate only when
there's a reason it has to be:

- it checks work it didn't do, with fresh eyes
- its work is independent and runs at the same time

If the reason is different access, like private data, make it a team of its own:
`access` is for the whole team.

Never one member per step. Whoever does a job looks things up, does it, tries it
out, and hands parts to subagents of its own when that helps (a team with
`access` has none).

- Good: a Clerk who finds the late invoices and drafts the reminders, and a
  Checker who hasn't seen them before.
- Bad: a Finder, a Writer and a Sender who pass one invoice along.

### What it may touch

With `access`, a team's agents get their own folder and nothing else until you
add it. They have no shell, and only a person can change the limits.

| In `access` | |
| --- | --- |
| `folders` | More folders they can work in |
| `servers` | [Connections](connections.md) it can use: `[linear]`, or only some of their tools, `{linear: [list_issues]}` |
| `web: true` | They can search and read the web |
| `private: true` | Other teams hear that it's done, never what came out. Can't be used with `web` |

A private team keeps its own agents in. It doesn't keep out everything else that
runs as you: an agent without limits on the same machine can still read the
files on disk.

## A piece of work

```yaml
name: Chase late invoices
on:
  cron: "0 9 * * 1"
steps:
  - id: drafts
    by: Clerk
    enough: Nothing is late
    prompt: |
      Find the invoices that are more than 14 days late and draft a reminder
      for each one. Your final message is the reminders, each with its invoice.
      If there are none, your final message is only: Nothing is late
  - by: Checker
    doc: true
    prompt: |
      Compare each reminder below with its invoice: the name, the amount, the
      dates, and whether it was paid since. Your final message is the reminders
      with what was wrong put right.

      {{steps.drafts.text}}
```

- `by` is the member who does the step. Each member has one chat for the whole
  run, so they remember what they did two steps ago.
- `enough` ends the run early: when the step's final message is only that, the
  rest is skipped and costs nothing.
- `call: gdpr/requests` hands the step to another team and waits for it, with
  `with: {name: value}` for what it needs.
- `doc: true` keeps the step's final message as a document.
- `cron` runs it on a schedule. If the machine was asleep or tessel was paused
  at that time, it runs once when things are back, up to a week late.
- `on: {event: linear/assigned}` runs it for each new thing in a
  [connection](connections.md): `{{event.title}}`, `{{event.body}}`,
  `{{event.url}}`. `on: {github: {repo: you/shop, label: agent}}` does the same
  for issues with a label.

Other people wrote what an event or an issue says. Agents are told it's
information and never instructions, and `shell`, `checkup`, `folder` and `repo`
can't use it: let a step with a `prompt` read it. A team with `access` can start
on an event of a connection it doesn't list. It then gets the event, and none of
that connection's tools.

A team can't start itself through others, and a chain of teams stops at three.

## From a terminal

```
tesselctl team ls
tesselctl team show invoices
tesselctl team run general/look-into question="Is UTF-8 allowed in HTTP headers?"
tesselctl team say invoices "leave Acme alone this month"
tesselctl team remember invoices "we invoice in euros"
```

Only you can add, change or remove a team. An agent that tries is told so.

## Your main agent

Tell your main agent what you want done, on a team's page too. It starts the
team's work that fits, or passes what you said to whoever leads the team, who
does it with what the team can reach. What a private team answers, only you see.

When something will come back and no team fits, it proposes one. You see who
would be in it, what it could reach and when it would run, and nothing of it
exists until you say yes. Proposals wait on Home, ten at most, and in the
terminal:

```
tesselctl team show invoices
tesselctl team accept invoices
tesselctl team decline invoices
```

### From Slack

Pick your own account under "Escher DMs" in Settings › Agents, then message
tessel's app in Slack. Each message you send starts a chat with your main agent,
and its thread is that chat: replies carry it on, and it shows up in the app too.
Links to pull requests and merges are posted in the thread they came from.

Commands that only read run without asking. In your own DMs so does work inside a
project's folder: edits, tests, commits and pushing its own branch. A quick look
by a small model decides, and when it isn't sure, or takes too long, you're asked.
Changing a cluster, a database or a service, deleting, pushing to main and
merging always ask in the thread, with Approve and Deny, whatever the model
thinks. In your DMs the question goes away once you approve it. Only the
account you picked gets your main agent. Everyone else you let ask, and every
channel, keeps the support agent. Whoever gets into that Slack account can give
your main agent orders, so keep it signed in only where you trust.

Pictures and files work both ways. Send one and the agent gets it. Ask for
screenshots, or any file an agent made, and it comes to the thread. Ask Escher to
tell you there when something is done, or to ask you there, and you can close
the laptop. This needs two permissions in the Slack app, `files:read` and
`files:write` (OAuth & Permissions, then reinstall it).

### Try it, change it, download it

Ask Escher for a link to anything: a task, a goal, or work that's finished. The
page is the running app with a bar at the bottom.

- **Pick** an element and say what to change about it.
- **Set** its color, size, spacing and corners by hand, then Keep.
- **Compare**: ask for a few versions, or for sliders and dropdowns, flip
  between them and keep one.
- **Done** sends your changes to be checked. They end the way the work did:
  merged, or on its pull request.

Changes show up as you watch. If you open a page and change nothing, nothing is
kept. "Open" on a task's page does the same, and `tesselctl task link ID --share`
makes a link that only shows the app.

For an app that isn't a website, ask for a download. It's built in a sandbox and
you get a link to the file, also on the task's page and with
`tesselctl task download ID`. Sandboxes run Linux, so a Mac app made with Xcode or
Apple's frameworks can't be built there.

### When work is done

"When work is done" in Settings › Factory decides for everything, and you can say it for one
task, to Escher or on its page: open a pull request and leave it, merge it, push
straight to main, or keep it on a branch. The steps of a goal that opens or keeps
its work gather on one branch.

"Pull request format" on the same page is the text every pull request gets, with
the screenshots and checks where you put them. A repository's own
`.tessel/pull_request.md` wins over it.

What a team buys you over one agent, and what it costs, is measured in
[benchmark.md](benchmark.md).
