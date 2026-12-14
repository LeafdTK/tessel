# What tessel takes from T3 Code, Agent Orchestrator, Conductor and Tern

Researched 2026-12-14 from each app's code (T3 Code and Agent Orchestrator
are open source), its docs, and how it's set up on this Mac. The full
reports are in `.context/research/<app>/REPORT.md`.

The measure: one app that's the brain of all my agent workflows, which
means giving work, watching it, answering what needs me, and trusting the
results.

## What each does better than tessel

| | T3 Code | Agent Orchestrator | Conductor | Tern |
|---|---|---|---|---|
| Usage limits | resumes or snoozes until the reset | resends the turn after the reset; several accounts | resumes the chat after the reset | |
| After the PR opens | wakes the agent on reviews, comments, conflicts and failed checks, deduped, capped at 10 | sends changes requested, review threads and conflicts to the owning agent, deduped across restarts | | |
| Why the agent needs you | | typed reports: checkpoint, needs input, stuck, done, with a note | `NotifyUser` with a reason, once per turn; "the person sees only your last message" | |
| Sending more while it works | a server-side queue, steer or queue | a queue you can edit and reorder, steer | a durable outbox: queue, edit, reorder, pause, retry (18% of seb's messages were queued) | |
| Waiting on you, without the noise | snooze that wakes early when the agent needs you; settle, then the next one | | | bring to the middle; snooze, later, mute, allow for this session |
| Not losing work | command receipts: a retry does nothing twice | saves uncommitted work to a ref before tearing down; a failed probe isn't proof of death | `.context` per workspace, kept on archive | moving to the cloud and back carries the work |
| Where work runs | remote servers, linked machines, hand-off as a git bundle | local tmux | Vercel sandboxes for cloud workspaces; a Mac bridge; preview URLs | per-tab cloud machines; environments an agent sets up itself |
| Agents | 11 providers through adapters, ACP | 23 adapters, ACP | Claude, Codex, Cursor, OpenCode, ACP | omp plus any ACP agent |
| Reach | web, desktop, iOS and Android; outside agents over MCP | phone over LAN or a tunnel | | phone with push and Live Activities; `tern://` links |
| Prompts | evals that run the real prompts against cases from bad runs | | | |

## What tessel already does better

- **It proves work before it lands, and fails closed.** Checks, house rules, reviewer agents, screenshots and the rubric all have to pass. None of the four gates a merge on proof.
- **It's always on.** The hub and its per-task workers keep going with the Mac closed. T3 and Agent Orchestrator pause when the host sleeps, and Tern's cloud is per tab, started from the desktop.
- **It runs goals and decides while you're away.** It writes a spec, splits it into milestones, checks each against the spec, and records what it decided for you. The others have, at most, a per-chat goal loop.
- **A restart doesn't lose work.** It hands agents and terminals over mid-turn. Tern waits for the turn to end; T3 re-prompts.
- **One protocol** for the window, `tesselctl` and agents.
- **It's native and fast**, on measured budgets, not Electron or a WebView.

## Ranked: what to build

Value first, then cost. Each item names the apps it comes from.

1. **Never lose a worker's work** (Agent Orchestrator, Conductor). A worker that's retired (done, gone silent, or failed to set up) first pushes its branch and its `.context` back to the hub. Today `retire()` deletes the sandbox outright, and since yesterday that includes workers that only stopped answering.
2. **Resume after a usage limit** (T3, Agent Orchestrator, Conductor). A task that hits the limit waits as "waiting for limits, resets 14:05", not stuck, and picks up again on its own at the reset. Without this, nothing tessel does while you're away survives a limit.
3. **Act on PR feedback after the PR opens** (T3, Agent Orchestrator). The hub watches a task's open PR for reviews, comments from people, conflicts and failed checks. It wakes the task's agent with one combined message, deduped and capped, and stops when the PR merges or closes.
4. **Agents say why they need you** (Conductor, Agent Orchestrator). A `notify` tool: ready to review, blocked on X, or done, with a one-line reason, at most once per turn. Needs-you cards show it, plus a rule that the last message is the answer.
5. **A message queue per session** (Conductor, T3, Agent Orchestrator). What you send while the agent works waits in a durable queue you can see, edit and remove from. It's delivered when the turn ends and survives restarts.
6. **Snooze on Needs you** (Tern, T3). Hold an item until a time; it comes back early if the agent asks again.
7. **A `.context` per task that outlives its worker** (Conductor). Plans, screenshots and PR files stay with the task wherever it ran.
8. **Command receipts between hub and workers** (T3). A retried action does nothing the second time.
9. **Worker images an agent sets up** (Tern). Draft the setup scripts, build the snapshot, flag it when it's stale.
10. **Preview links for a worker's dev server** (Conductor).
11. **Evals for the factory's prompts** (T3).
12. **Other agents over ACP** (Tern, T3, Conductor, Agent Orchestrator).
13. **Phone and push from the hub** (Tern, T3, Agent Orchestrator).

## What got built

| | What it does now | Commit |
|---|---|---|
| 1 | A retired worker's branch, uncommitted and new files included, is bundled into `refs/tessel/kept/<task>` on the hub before the sandbox is deleted. | 0e9415c |
| 2 | A task that hits a usage limit waits for the reset plus a minute, shows "back in 2 h 14 min", and carries on. Waiting doesn't count as a try. | aa8b3f8 |
| 3 | Reviews, comments, conflicts and failed checks on an open PR go back to the task's agent as one message, deduped, at most 10 times. If the worker is gone, a follow-up task works on the PR's branch. | 0d79481 |
| 4 | Agents call `notify` with review or blocked and one line. Now shows the line, and the agent is told its last message is the answer. | e1c7641 |
| 5 | A message sent while the agent works waits above the field. You can edit it back or remove it, it's delivered one turn at a time, and it survives a restart. | 4f0fb8e |
| 6 | Later on anything that needs you: 1 hour, tomorrow 9:00 or next week. It comes back early if the agent asks again or the task moves on. | 0037cfc |
| 7 | A worker's screenshots are copied to the hub as they appear, so they still show after the sandbox is deleted. They're dropped 30 days after the task finishes. | 8edb4a8 |
| 8 | An act sent to a worker (land, change, answer) is retried for 5 minutes with one id, and the worker does it once. A refusal isn't retried. | e881b66 |

Not built yet:
- **9, worker images an agent sets up.** One image covers every repo today. This is worth building when a second repo needs its own.
- **10, preview links.** Vercel fixes a sandbox's open ports when it's created, so this belongs with screenshots of the real running app, not on its own.
- **11, evals for the prompts.** These need a set of bad runs to test against. The replay of the factory post-mortem PRs is that set; build them together.
- **12, other agents over ACP.** The reducer speaks Claude's stream only, and that's the only agent in use.
- **13, phone and push.** Slack already reaches the phone. A native app is its own project.

Skipped:
- Tern's workplane, Carly and Luau plugins, and Agent Orchestrator's kanban look: a look, or a feature that doesn't serve the measure.
- Speculative worktrees and side chats: worth it later, not before the above.
- Agent Orchestrator's orchestrator and worker session kinds: tessel has no session types.
