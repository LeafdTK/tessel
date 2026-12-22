# Everyday flows: tessel, Conductor, T3 Code and Agently

Checked on 22 December 2026.

- **tessel**: read from the code at `4ebaefe`, and line numbers are for that commit. Nothing was built or run, so "works" here means "the code does this and the window has a way to reach it". Paths are under `crates/` unless they start with `docs/`.
- **The other three**: public docs, changelogs and some source, read on 21 December 2026 and not read again since.
  - **Conductor** ([conductor.build](https://www.conductor.build)): up to 0.107.1.
  - **T3 Code** ([github.com/pingdotgg/t3code](https://github.com/pingdotgg/t3code)): the main branch, which can be ahead of the version people have installed.
  - **Agently** ([agently.dev](https://agently.dev)): Mac 0.1.65, the app with the assistant called Linus. It's a general work agent, not mainly a coding tool.

**Better, equal, worse** is how tessel compares for that flow. **Not checked** means we couldn't confirm what the other product does, not that it lacks it.

tessel has ordinary **chats**, and a **software factory** (tasks, goals, issues, rules) that's off until it's turned on in Settings > Agents (`tessel/src/shell/settings.rs:405`). The marks are for chats unless a row says factory.

## Summary

| Flow | vs Conductor | vs T3 Code | vs Agently |
| --- | --- | --- | --- |
| Start from a prompt | Equal | Equal | Equal |
| Start from a GitHub issue | Equal | Not checked | Equal |
| Start from a branch or PR | Equal | Equal | Not checked |
| Several agents side by side | Equal | Equal | Equal |
| Queue messages | Worse | Equal | Equal |
| Steer a working agent | Equal | Equal | Not checked |
| Stop and resume | Equal | Equal | Not checked |
| Permissions | Worse | Worse | Equal |
| Plan review | Equal | Not checked | Not checked |
| Review a diff | Equal | Equal | Not checked |
| Comment on lines | Equal | Equal | Not checked |
| Open, update and merge a PR | Worse | Worse | Not checked |
| CI checks | Equal | Worse | Not checked |
| Checking finished work | Better | Better | Better |
| Terminal | Equal | Equal | Not checked |
| Setup and run scripts | Equal | Equal | Not checked |
| Search and command palette | Worse | Equal | Not checked |
| Archive and restore | Equal | Equal | Not checked |
| Notifications | Equal | Equal | Worse |
| Keyboard use | Equal | Equal | Equal |
| Attachments | Not checked | Worse | Equal |
| Usage limits | Worse | Equal | Worse |
| Models and providers | Worse | Worse | Worse |
| MCP and skills | Equal | Worse | Equal |
| Calendar and other integrations | Worse | Worse | Worse |
| Work with the laptop closed | Equal | Equal | Equal |
| Phone and web | Worse | Worse | Worse |
| Slack | Not checked | Not checked | Equal |
| Watching agents work | Equal | Equal | Not checked |
| A goal split across a team | Equal | Equal | Equal |

## What's missing

Each of these is behind at least one "worse". Ordered by how much an everyday user would miss it.

1. **Pull requests**: no written description, no page for the PR, and no "merge when the checks pass" in a chat.
2. **CI checks**: a chat doesn't notice a failed check by itself. You open Checks and press Send.
3. **Permissions**: "Always allow" covers shell commands only, not MCP or web tools.
4. **Search**: nothing searches inside files.
5. **Queue**: messages can't be reordered.
6. **Other integrations**: no Linear, Jira or GitLab, except through MCP.
7. **MCP**: some servers need `/mcp` in Claude Code to sign in.
8. **Usage limits**: no usage by model or workspace, and no choice to go on with credits or an API key.
9. **Notifications**: no pause, and no choice for a single chat.
10. **Attachments**: images stop at 5 MB.

Not planned for now, by the owner's decision:

- **Codex or other model providers.** tessel runs Claude only.
- **A phone or web app.**

Smaller problems seen in the code, which don't change a mark:

- Worktrees stay on disk after a chat is archived or deleted in the window, so archive scripts don't run from there either. `tesselctl` can remove them (`tesselctl/src/main.rs:1411`).
- Clicking a notification doesn't open its chat.
- Line comments that haven't been sent are lost when you quit tessel.
- Editing a queued message drops its attachments.
- "Create a pull request" in the palette uses the chat's name as the title (`tessel/src/shell/exec.rs:43`). The Ship menu writes one from the work.

## Starting work

| Flow | tessel | Conductor | T3 Code | Agently |
| --- | --- | --- | --- | --- |
| **From a prompt** | A form with the project, the prompt, attachments, the model, and "In place" or "New workspace" (`tessel/src/shell.rs:2329`, `tessel/src/shell/models.rs:257`). | A workspace per task ([workflow](https://www.conductor.build/docs/concepts/workflow)). | A thread in a project, in no project, or the same prompt sent to several models in separate worktrees ([threads](https://github.com/pingdotgg/t3code/blob/main/docs/user/thread-sidebar.md)). | Ask Linus or an agent from anywhere with ⌘K ([new task](https://agently.dev/help/app/new-task.md)). |
| **From a GitHub issue** | Pick one of the 100 newest open issues for a new chat. It starts with the issue's text, and merging closes it (`tessel/src/shell/starts.rs:56`, `tesseld/src/start.rs:10`, `tesseld/src/issues.rs:110`). The factory can also start one, from its board or a mention of @tessel (`tessel/src/shell/board.rs:574`, `tesseld/src/mentions.rs:30`). | Pick a GitHub or Linear issue when making a workspace ([issue to PR](https://www.conductor.build/docs/guides/issue-to-pr)). | Issues can be read and linked to a thread ([source control](https://github.com/pingdotgg/t3code/blob/main/docs/user/source-control.md)). Couldn't confirm starting a thread from one. | Agents can search, open and update issues when asked ([GitHub](https://agently.dev/integrations/github.md)). |
| **From a branch or existing PR** | Pick either for a new chat. Work on a PR pushes back to it (`tessel/src/shell/starts.rs:55,270`). Always in its own workspace, and not if it's open somewhere else (`tessel/src/shell/starts.rs:109`). | Both, when making a workspace ([workflow](https://www.conductor.build/docs/concepts/workflow)). | A branch picker, and a "Checkout pull request" dialog with Local or Worktree ([source](https://github.com/pingdotgg/t3code/blob/main/apps/web/src/components/PullRequestThreadDialog.tsx)). | Agents can create branches and read PRs ([GitHub](https://agently.dev/integrations/github.md)). Couldn't confirm starting a chat from one. |
| **Several side by side** | Split panes, four layouts, picture in picture, and an overview of all chats where you can allow, deny or answer (`tessel/src/commands.rs:80,84,158`, `tessel/src/shell.rs:1822`). | Parallel workspaces, each its own worktree ([workflow](https://www.conductor.build/docs/concepts/workflow)). | Parallel threads, side-by-side tabs and a pop-out window in beta ([threads](https://github.com/pingdotgg/t3code/blob/main/docs/user/thread-sidebar.md)). | Up to eight chats side by side ([new task](https://agently.dev/help/app/new-task.md)). Couldn't confirm worktrees. |

## Talking to a working agent

| Flow | tessel | Conductor | T3 Code | Agently |
| --- | --- | --- | --- | --- |
| **Queue** | Messages wait in rows above the box. Click one to edit it, send it now, or remove it (`tessel/src/shell/composer.rs:383,403,417`). The queue survives a restart and waits out a usage limit (`tesseld/src/hub_queue.rs:21`, `tesseld/src/hub.rs:3072`). No reordering, and editing a message drops its attachments (`tesseld/src/hub_queue.rs:35`). | Send, edit, delete ([0.54](https://www.conductor.build/changelog/0.54.0-new-queue-diff-diffs)) and reorder ([0.106](https://www.conductor.build/changelog/0.106.0-remote-control)). | Send now, edit, remove ([composer](https://github.com/pingdotgg/t3code/blob/main/docs/user/composer.md)). | In cloud chats, up to three messages run at once and the next waits. Rooms and agents on a Mac take one at a time ([runs at once](https://agently.dev/help/app/runs-at-once.md)). |
| **Steer** | Return queues. ⌘↩ sends what you've typed into the running turn, and each queued message has "Send now" (`tessel/src/shell/standing.rs:29,34`, `tessel/src/shell.rs:1755`). No setting to steer by default. | A steering setting ([0.50](https://www.conductor.build/changelog/0.50.0-steering)). | Queue or steer, with a default for each user ([composer](https://github.com/pingdotgg/t3code/blob/main/docs/user/composer.md)). | Couldn't confirm sending into a run that's under way. |
| **Stop and resume** | ⌘. stops, and the next message carries on (`tessel/src/commands.rs:52`). Retry, fork and rewind (`tessel/src/commands.rs:62,63`, `tessel/src/shell/ship.rs:44`). A stuck chat offers Restart and Nudge (`tessel/src/shell/panes.rs:848`). | Go back to an earlier turn with checkpoints ([0.44](https://www.conductor.build/changelog/0.44.0-new-sidebar-rebuilt-composer-codex-checkpoints)). | Stop and "Resume thread" ([source](https://github.com/pingdotgg/t3code/blob/main/apps/web/src/components/chat/ComposerPrimaryActions.tsx)). | Stop cancels a waiting message ([runs at once](https://agently.dev/help/app/runs-at-once.md)). Couldn't confirm the rest. |
| **Permissions** | Four modes: Ask first, Accept edits, Auto, Plan (`tessel/src/shell/composer.rs:14`). Cards have Allow, Deny and "Always allow", which holds for that repository and can be removed in Settings > Agents (`tessel/src/shell/standing.rs:98,108`). "Always" is for shell commands only, and only narrow ones (`tessel-agent/src/claude/always.rs:10`). | Approvals, and a permanent allow for MCP and web tools ([security](https://www.conductor.build/docs/reference/security-and-permissions), [0.44](https://www.conductor.build/changelog/0.44.0-new-sidebar-rebuilt-composer-codex-checkpoints)). | Four modes, full access by default. Built-in tools can always be allowed in a project ([modes](https://github.com/pingdotgg/t3code/blob/main/docs/user/permission-modes.md)). | Allow once, in this chat, or always for a project script in a folder ([command cards](https://agently.dev/help/app/mac-command-cards.md)). |
| **Plan review** | The plan shows in the chat with "Approve plan" and "Keep planning". Text in the message box goes back as feedback (`tessel/src/shell.rs:1602,3436`). | Approve, or give feedback ([modes](https://www.conductor.build/docs/concepts/agent-modes)). | Its source handles proposed plans ([source](https://github.com/pingdotgg/t3code/blob/main/apps/web/src/proposedPlan.ts)). Couldn't confirm the review steps in its user docs. | Couldn't confirm a plan step. |

## Reviewing and shipping

| Flow | tessel | Conductor | T3 Code | Agently |
| --- | --- | --- | --- | --- |
| **Review a diff** | The whole branch, this chat or the last turn, with a file filter, in one column or two (`tessel/src/shell/panel.rs:855,879`). Stage single lines, commit and undo in the Git pane (`tessel/src/shell/git.rs:236,424,446`). | Diff viewer with editing ([diff viewer](https://www.conductor.build/docs/reference/diff-viewer)). | Diff panel ([diffs](https://github.com/pingdotgg/t3code/blob/main/docs/user/diffs.md)). | Agents can read a PR's changed files ([GitHub](https://agently.dev/integrations/github.md)). Couldn't confirm a diff view. |
| **Comment on lines and send** | Comments stay on the lines, can be edited, and are sent together, from several files (`tessel/src/shell/remarks.rs:121,138`). Unsent ones are lost when you quit tessel (`tessel/src/shell/remarks.rs:26`). GitHub's comments show in Checks, not on the diff (`tessel/src/shell/to_fix.rs:33`). | Comments sit on lines and go to the agent. GitHub comments show too ([review and merge](https://www.conductor.build/docs/guides/review-and-merge)). | Comments from several files go in one message ([diffs](https://github.com/pingdotgg/t3code/blob/main/docs/user/diffs.md)). | Couldn't confirm. |
| **PR: open, update, merge** | A menu to create, draft, push, update from main, and squash or rebase, plus merging straight into main (`tessel/src/shell/ship.rs:144-160`). The title is written from the work (`tesseld/src/ship.rs:125`). The description is empty, apart from "Closes #…" for an issue (`tessel/src/shell/ship.rs:149`, `tesseld/src/ship.rs:152`). A conflict can be handed to the agent (`tessel/src/shell/ship.rs:102`). No PR page, and no "merge when the checks pass" outside the factory. | A PR page with comments, checks, title editing and merge ([0.73](https://www.conductor.build/changelog/0.73.0-pr-page)). "Ship it" opens the PR, fixes CI and conflicts, and merges ([0.106](https://www.conductor.build/changelog/0.106.0-remote-control)). | A PR page with reviews, checks, auto-merge and stacks ([source control](https://github.com/pingdotgg/t3code/blob/main/docs/user/source-control.md)). | Agents commit, push and open PRs ([command-line tools](https://agently.dev/help/app/agent-command-line-tools.md)). Merging asks first ([approvals](https://agently.dev/docs/approvals.md)). Couldn't confirm PR controls in the app. |
| **CI checks** | The Checks tab shows failed checks with their logs, unresolved comments and conflicts. Tick the ones to send to the agent (`tessel/src/shell/panel.rs:1168`, `tessel/src/shell/to_fix.rs:102`, `tesseld/src/ci.rs:111`, `tesseld/src/prwatch.rs:92`). A chat doesn't watch its PR. The factory does, and sends problems back up to 10 times (`tesseld/src/hub_tasks.rs:1857`, `tesseld/src/prwatch.rs:6`). | A Checks tab with CI, deployments and review threads ([checks](https://www.conductor.build/docs/reference/checks)). The changelog mentions check logs ([0.107](https://www.conductor.build/changelog/0.107.0-introducing-conductors)). | Checks on the PR page. Watched PRs are read every two minutes and a failed check wakes the agent ([source control](https://github.com/pingdotgg/t3code/blob/main/docs/user/source-control.md)). | Agents can read CI results ([GitHub](https://agently.dev/integrations/github.md)). Couldn't confirm a checks view. |
| **Checking finished work** | Prove runs the checks, house rules and reviewers on any chat (`tessel/src/commands.rs:153`). Problems can be sent to the agent or made into a rule (`tessel/src/shell/proof.rs:307,383`). Shipping a change that fails takes "Ship anyway" (`tessel/src/shell/ship.rs:99`). Factory tasks add screenshots and a review, then Land or "Ask for changes" (`tessel/src/shell/stage.rs:721`). | Spotlight testing ([testing](https://www.conductor.build/docs/concepts/testing)) and artifacts ([0.97](https://www.conductor.build/changelog/0.97.0-first-class-artifacts)). | Agents use a built-in browser and can take screenshots and recordings ([browser](https://github.com/pingdotgg/t3code/blob/main/docs/user/browser.md)). | Cards to check before anything is sent ([approvals](https://agently.dev/docs/approvals.md)). |

"Better" for checking finished work means better than what the others describe in public. None of the pages read describes one step that runs checks, rules and reviewers before a merge, but we couldn't confirm that none of them has it.

## The workspace

| Flow | tessel | Conductor | T3 Code | Agently |
| --- | --- | --- | --- | --- |
| **Terminal** | Terminal panes, ⌃\` for a new one (`tessel/src/commands.rs:100`). The daemon owns them, so closing the window doesn't end them (`tesseld/src/term.rs`). | A terminal panel, and a full-size terminal ([big terminal mode](https://www.conductor.build/docs/reference/big-terminal-mode)). | Built in ([terminal](https://github.com/pingdotgg/t3code/blob/main/docs/user/terminal.md)). | The cloud computer has a shell for agents ([pricing](https://agently.dev/pricing.md)). Couldn't confirm a terminal for people. |
| **Setup and run scripts** | Setup, run and archive scripts, files to copy, a run mode, and ten ports per workspace (`tessel/src/shell/scripts.rs:391-406`). The archive script never runs from the window, which doesn't remove workspaces. | Setup, run and archive scripts, ports and run mode ([scripts](https://www.conductor.build/docs/reference/scripts)). | Up to 50 actions per project, run by hand, on a new worktree or when a thread settles ([t3.json](https://github.com/pingdotgg/t3code/blob/main/docs/user/t3-json.md)). | Couldn't confirm. |
| **Search and palette** | ⌘K for commands, chats, files and looks (`tessel/src/shell/palette.rs:21`). Finds what was said, in archived chats too, and goes to the message (`tessel/src/shell/palette.rs:251,281`, `tesseld/src/store.rs:687`). Files by name only (`tessel/src/shell/palette.rs:303`). | Searches messages ([0.39](https://www.conductor.build/changelog/0.39.0-insta-summarize-command-palette-opus-4-6)) and file contents ([0.87](https://www.conductor.build/changelog/0.87.0-search-across-files-opencode-2-0)). | Searches title, branch, PR, project and messages ([threads](https://github.com/pingdotgg/t3code/blob/main/docs/user/thread-sidebar.md)). | ⌘K asks Linus or jumps to a page or chat ([shortcuts](https://agently.dev/help/app/keyboard-shortcuts.md)). Couldn't confirm message search. |
| **Archive and restore** | Archive from a chat's menu, and restore it from "Archived" in the sidebar (`tessel/src/shell/sidebar.rs:263`, `tessel/src/shell/archive.rs:106`). Deleted chats can be restored for 30 days (`tessel/src/shell/sidebar.rs:339`). Chats can be snoozed (`tessel/src/shell/later.rs:33`). Worktrees stay on disk either way (`tesseld/src/hub_archive.rs:43`, `tessel/src/shell.rs:1764`). | Archive, then restore from History with the chats ([workflow](https://www.conductor.build/docs/concepts/workflow)). | Settle, snooze and archive ([threads](https://github.com/pingdotgg/t3code/blob/main/docs/user/thread-sidebar.md)). | Agents can be archived and restored ([manage agents](https://agently.dev/help/app/manage-agents.md)). Couldn't confirm it for chats. |
| **Notifications** | A Mac notification for any chat you're not looking at. Choose from five events, a sound, and quiet hours (`tessel/src/shell.rs:1235`, `tessel/src/shell/notify.rs:13,105`). No pause and no choice for one chat. Clicking one doesn't open the chat (`tessel/src/shell/notify.rs:49`). ⌘J goes to the next chat that needs you (`tessel/src/commands.rs:51`). | Completion notifications ([0.106](https://www.conductor.build/changelog/0.106.0-remote-control)) and sounds ([0.52](https://www.conductor.build/changelog/0.52.0-sounds-colors)). | Desktop alerts for every finished turn or only when needed ([releases](https://github.com/pingdotgg/t3code/releases)). Phone push and Live Activities ([mobile](https://github.com/pingdotgg/t3code/blob/main/docs/user/mobile-notifications.md)). | Pause, quiet hours, sounds, a choice per agent, and hand-over to the phone ([notifications](https://agently.dev/help/app/notifications.md)). |
| **Keyboard** | Every command in the palette can have a shortcut, set in Settings > Shortcuts. Clashes are refused (`tessel/src/shell/shortcuts.rs:124`, `tessel/src/shortcuts.rs:226`). No system-wide keys. | Custom shortcuts ([0.95](https://www.conductor.build/changelog/0.95.0-agents-that-manage-your-local-workspaces)). | Custom shortcuts ([keybindings](https://github.com/pingdotgg/t3code/blob/main/docs/user/keybindings.md)). | The system-wide keys can be changed. The rest are fixed ([shortcuts](https://agently.dev/help/app/keyboard-shortcuts.md)). |
| **Attachments** | Images up to 5 MB and PDFs up to 20 MB are attached. Other files are passed by path, or sent to a remote box up to 64 MB (`tessel/src/shell/composer.rs:56,57,62`). | A changelog entry mentions images over 5 MB. Couldn't confirm the current limits. | 100 files a message, up to 2 GiB on the same machine ([composer](https://github.com/pingdotgg/t3code/blob/main/docs/user/composer.md)). | Documents up to 10 MB, images up to 5 MB ([chatting](https://agently.dev/docs/chatting-with-agents.md)). |

T3 Code's phone notifications count under "Phone and web", not here.

## Models, limits and tools

| Flow | tessel | Conductor | T3 Code | Agently |
| --- | --- | --- | --- | --- |
| **Usage limits** | A meter shows what's used and when it resets (`tessel/src/shell/composer.rs:550`). A chat that hits the limit carries on by itself after the reset, unless you cancel (`tessel/src/shell/standing.rs:56`, `tesseld/src/hub_limit.rs:130`). Factory tasks wait too, and can be held to a share of the weekly limit (`tesseld/src/hub_flow.rs:198`, `tessel/src/shell/settings.rs:684`). No view by model or workspace, and no choice to go on with credits or an API key. | Claude Code and Codex chats resume by themselves ([0.99](https://www.conductor.build/changelog/0.99.0-auto-resume-for-claude-code-and-codex)). Usage by model and workspace ([0.98](https://www.conductor.build/changelog/0.98.0-see-where-your-usage-goes)). | A thread can resume at the reset time ([threads](https://github.com/pingdotgg/t3code/blob/main/docs/user/thread-sidebar.md)). Limits are shown together ([usage](https://github.com/pingdotgg/t3code/blob/main/docs/user/usage.md)). | Choose what happens: ask, use credits, or use an API key ([where agents run](https://agently.dev/guides/where-agents-run.md)). |
| **Models and providers** | Claude only, through Claude Code (`tessel-proto/src/agent.rs:3`). The model can be picked before a chat starts. Five favorites, effort and fast mode (`tessel/src/commands.rs:66-72`). | Claude Code, Codex, Cursor, OpenCode, Muse Code and Antigravity ([harnesses](https://www.conductor.build/docs/reference/harnesses)). | Those plus Grok Build, Kiro, Pi, fx and other ACP agents ([README](https://github.com/pingdotgg/t3code/blob/main/README.md)). | Your Claude, ChatGPT or OpenCode plan, credits, or a key ([where agents run](https://agently.dev/guides/where-agents-run.md)). |
| **MCP and skills** | Add servers in Settings > Agents, or use the ones from Claude Code (`tessel/src/shell/profile.rs:353,383`). Some servers still need `/mcp` in Claude Code to sign in (`tessel/src/shell/profile.rs:373`). `/` lists commands and skills (`tessel/src/shell/mentions.rs:48`). | MCP servers ([MCP](https://www.conductor.build/docs/reference/mcp)). | Manage servers and sign in to them in the app ([tools](https://github.com/pingdotgg/t3code/blob/main/docs/user/tools.md)). Skills with `$` ([composer](https://github.com/pingdotgg/t3code/blob/main/docs/user/composer.md)). | Custom MCP servers ([integrations](https://agently.dev/docs/integrations.md)) and skill import ([skills](https://agently.dev/docs/skills.md)). |
| **Calendar and others** | GitHub, Slack, and a calendar read from its private link (`tessel/src/shell/calendar.rs:134`). Today's events show on Now in the factory, and tessel's Slack messages to you wait until a meeting ends (`tessel/src/shell/now.rs:527`, `tesseld/src/hub_calendar.rs:87`). Linear, Jira and GitLab only through MCP. | Linear issues ([issue to PR](https://www.conductor.build/docs/guides/issue-to-pr)). Couldn't confirm a calendar. | GitLab, Azure DevOps, Forgejo, Linear and Jira ([source control](https://github.com/pingdotgg/t3code/blob/main/docs/user/source-control.md)). Couldn't confirm a calendar. | 83 apps, with Google Calendar and Outlook. Google Calendar is limited to 100 test users for now ([integrations](https://agently.dev/docs/integrations.md)). |

## Away from the desk, and teams

| Flow | tessel | Conductor | T3 Code | Agently |
| --- | --- | --- | --- | --- |
| **Laptop closed** | A hub sandbox that stays on gives each task its own worker (`docs/cloud.md:3,47`). ssh machines and sandboxes can be added in the window (`tessel/src/shell/setup_flow.rs`). Keeping a sandbox on is a terminal command (`tesselctl/src/remote.rs:255`). | Hosted cloud workspaces ([cloud](https://www.conductor.build/docs/cloud)). They sleep after 20 idle minutes ([details](https://www.conductor.build/docs/cloud/working-with-cloud-workspaces)). | Runs on any server of yours that stays on ([remote access](https://github.com/pingdotgg/t3code/blob/main/docs/user/remote-access.md)). | A cloud computer on the Pro plan ([pricing](https://agently.dev/pricing.md)). |
| **Phone and web** | Neither, and not planned for now. Slack reaches the phone (`docs/research.md:71`). | An iPhone app ([0.90](https://www.conductor.build/changelog/0.90.0-conductor-for-ios)) and remote control of a Mac that's awake ([remote control](https://www.conductor.build/docs/reference/remote-control)). | Web, iOS and Android ([README](https://github.com/pingdotgg/t3code/blob/main/README.md)). | Works in a browser, with an iPhone app on Pro ([iPhone](https://agently.dev/help/app/iphone-app.md)). |
| **Slack** | Mention @tessel and it answers in the thread. You choose who can ask, and approvals work from Slack (`tesseld/src/hub_support.rs:58,190`, `tessel/src/shell/profile.rs:385`). | Cloud agents can read and post ([Slack](https://www.conductor.build/markdown/slack)), and you can build a bot on its API. Couldn't confirm a built-in way to start work from Slack. | Couldn't confirm. | Direct messages, mentions and approval buttons, on Pro ([Slack](https://agently.dev/help/jarvis-in-slack.md)). |
| **Watching agents work** | One button shows the agent's commands and browser live (`tessel/src/shell/visual.rs:38`). Parts of a page can be picked and put in the next message (`tessel/src/shell/browser.rs:121`). The factory has Now, Runs and Map, and the map opens into each project's team (`tessel/src/shell/stage.rs:279`, `tessel/src/shell/map.rs:219`, `tessel/src/shell/team.rs:333`). | Browser preview with notes on elements ([0.62](https://www.conductor.build/changelog/0.62.0-repo-settings-browser-preview)). | Live tool output ([activity log](https://github.com/pingdotgg/t3code/blob/main/docs/user/activity-log.md)), a shared browser, and simulators ([devices](https://github.com/pingdotgg/t3code/blob/main/docs/user/devices.md)). | A canvas and a "Needs you" list ([work](https://agently.dev/docs/work.md)). Couldn't confirm live command output. |
| **A goal split across a team** | Factory only. A goal becomes a plan of tasks, at most five of one plan at once (`docs/teams.md:68`). You start the plan, then keep or change the decisions made for you (`tessel/src/shell/now.rs:299,383`). A page for each goal shows its machines, board, timeline and what it learned (`tessel/src/shell/goal.rs:445`). | Conductors: a chat that starts and tracks other agents and asks when it needs a decision ([0.107](https://www.conductor.build/changelog/0.107.0-introducing-conductors)). | Agents delegate to other models or machines ([subagents](https://github.com/pingdotgg/t3code/blob/main/docs/user/subagents.md)). Written workflows are in Labs ([workflows](https://github.com/pingdotgg/t3code/blob/main/docs/user/workflows.md)). | Rooms of up to 12 agents with a lead who splits the job ([rooms](https://agently.dev/guides/agents-in-a-room.md)). |

"Equal" for the last row compares what each product says it does. No two were given the same goal.

## What we couldn't confirm

The rows say what couldn't be confirmed for each product. Three more things to know:

- Conductor's cloud FAQ says mobile is coming, but its changelog has an iPhone app.
- Agently's homepage says its iPhone app is coming, but a help page explains how to pair it.
- T3 Code's branch and PR pickers were seen in its source, not in its user docs for desktop.
