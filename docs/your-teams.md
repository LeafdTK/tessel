# Teams of your own

A team is a few agents with one job between them, a folder they work in, and
pieces of work you can run by hand, on a schedule, or from another team. Four
come with tessel: Engineering, General, GDPR requests and Deadlines. Add one on
the Teams page, or with `tesselctl team add gdpr`.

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
  - name: Finder
    model: sonnet
    does: Reads the invoices and works out which ones are late.
  - name: Writer
    model: opus
    does: Drafts a short, friendly reminder for each one.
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
| `light` | `true` starts its agents without your skills, connected tools and own `CLAUDE.md`. Teams with limits always start that way |
| `access` | Its limits. Leave it out and the team works like any other chat |

With `access`, a team's agents get their own folder and nothing else until you
add it. They have no shell, and only a person can change the limits.

| In `access` | |
| --- | --- |
| `folders` | More folders they can work in |
| `servers` | Connected tools: `[linear]`, or only some of them, `{linear: [list_issues]}` |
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
  - id: late
    by: Finder
    enough: Nothing is late
    prompt: |
      List the invoices that are more than 14 days late.
      If there are none, your final message is only: Nothing is late
  - by: Writer
    doc: true
    prompt: |
      Draft a reminder for each of these:

      {{steps.late.text}}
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

## Teams Escher proposes

Tell Escher, your main agent, what you want done. It hands the work to a team
that does that kind of thing, and when something will come back and no team fits,
it proposes one. You see who would be in it, what it could reach and when it
would run, and nothing of it exists until you say yes. Proposals wait on the
Teams page, ten at most, and in the terminal:

```
tesselctl team show invoices
tesselctl team accept invoices
tesselctl team decline invoices
```

What a team buys you over one agent, and what it costs, is measured in
[benchmark.md](benchmark.md).
