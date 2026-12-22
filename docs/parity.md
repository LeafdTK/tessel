# Everyday flows: tessel, Conductor, T3 Code and Agently

Checked on 21 December 2026.

- **tessel**: read from the code at `8f14ea6`, and line numbers are for that commit. Nothing was built or run, so "works" here means "the code does this and the window has a way to reach it". Paths are under `crates/` unless they start with `docs/`.
- **Conductor** ([conductor.build](https://www.conductor.build)): public docs and changelog, up to 0.107.1.
- **T3 Code** ([github.com/pingdotgg/t3code](https://github.com/pingdotgg/t3code)): user docs, release notes and a few source files on the main branch, read on the web. Its main branch can be ahead of the version people have installed.
- **Agently** ([agently.dev](https://agently.dev)): public docs and help pages, Mac 0.1.65. Other products share the name. This is the Mac app with the assistant called Linus. It's a general work agent, not mainly a coding tool, so some flows here aren't what it's for.

How to read the marks:

- **Better, equal, worse**: how tessel compares with that product, for that flow.
- **Not checked**: we couldn't confirm what the other product does. It doesn't mean the product lacks it.

tessel has two sides. Ordinary **chats** are always there. The **software factory** (tasks, goals, issues, rules) is a switch in Settings > Agents and is off unless it's turned on (`tessel/src/shell/proof.rs:38`). Several flows are good in the factory and thin in chats, so the tables say which is meant.

## Summary

| Flow | vs Conductor | vs T3 Code | vs Agently |
| --- | --- | --- | --- |
| Start from a prompt | Equal | Equal | Equal |
| Start from a GitHub issue | Worse | Not checked | Equal |
| Start from a branch or PR | Worse | Worse | Not checked |
| Several agents side by side | Equal | Equal | Equal |
| Queue messages | Worse | Worse | Equal |
| Steer a working agent | Worse | Worse | Not checked |
| Stop and resume | Equal | Equal | Not checked |
| Permissions | Worse | Worse | Worse |
| Plan review | Equal | Not checked | Not checked |
| Review a diff | Equal | Equal | Not checked |
| Comment on lines | Worse | Worse | Not checked |
| Open, update and merge a PR | Worse | Worse | Not checked |
| CI checks | Worse | Worse | Not checked |
| Terminal | Equal | Equal | Not checked |
| Setup and run scripts | Equal | Equal | Not checked |
| Search and command palette | Worse | Worse | Not checked |
| Archive and restore | Worse | Worse | Not checked |
| Notifications | Worse | Worse | Worse |
| Usage limits | Worse | Worse | Worse |
| Models and providers | Worse | Worse | Worse |
| MCP and skills | Equal | Worse | Equal |
| Attachments | Not checked | Worse | Equal |
| Keyboard use | Worse | Worse | Equal |
| Work with the laptop closed | Equal | Equal | Equal |
| Phone and web | Worse | Worse | Worse |
| Slack | Not checked | Not checked | Equal |
| Watching agents work | Equal | Equal | Not checked |
| Calendar and other integrations | Worse | Worse | Worse |
| A goal split across a team | Equal | Equal | Equal |
| Checking finished work | Better | Better | Better |

## What's missing for each "worse"

Ordered by how much an everyday user would miss it.

1. **Steer**: the message box can only queue while the agent works. There's no "send now".
2. **Permissions**: a card offers Allow and Deny, with no "always allow this".
3. **Usage limits**: an ordinary chat stops at the limit and nothing picks it up when the limit resets.
4. **Models and providers**: Claude only.
5. **Phone and web**: no phone or web app.
6. **CI checks**: a chat lists checks but can't show a log or send a failure to the agent.
7. **Open, update and merge a PR**: the description is empty, and comments and reviews aren't shown.
8. **Start from a branch or PR**: the window can't choose either one.
9. **Comment on lines**: a comment is only a file and line reference put in the message box. It isn't kept on the line.
10. **Search**: it finds chat titles and file names, not what was said or what's in a file.
11. **Start from a GitHub issue**: only in the factory.
12. **Notifications**: no sounds, quiet hours or choice of which events to hear about.
13. **Archive**: there's only delete, with 30 days to restore.
14. **Queue**: no reordering and no "send this one now".
15. **Keyboard**: shortcuts can't be changed.
16. **Calendar and other integrations**: only GitHub and Slack are built in. The rest is through MCP.
17. **Attachments**: images stop at 5 MB.
18. **MCP and skills**: signing in to some servers means running `/mcp` in Claude Code.

## Starting work

| Flow | tessel | Conductor | T3 Code | Agently |
| --- | --- | --- | --- | --- |
| **From a prompt** | A form with the project, the prompt, attachments, and "In place" or "New worktree" (`tessel/src/shell.rs:2203`). | A workspace per task ([workflow](https://www.conductor.build/docs/concepts/workflow)). | A thread in a project, in no project, or the same prompt sent to several models in separate worktrees ([threads](https://github.com/pingdotgg/t3code/blob/main/docs/user/thread-sidebar.md)). | Ask Linus or an agent from anywhere with ⌘K ([new task](https://agently.dev/help/app/new-task.md)). |
| **From a GitHub issue** | Factory only: the first five open issues each have a Start button (`tessel/src/shell/board.rs:386-397`). A mention of @tessel on an issue also starts work (`tesseld/src/mentions.rs:30`). | Pick a GitHub or Linear issue when making a workspace ([issue to PR](https://www.conductor.build/docs/guides/issue-to-pr)). | Issues can be read and linked to a thread ([source control](https://github.com/pingdotgg/t3code/blob/main/docs/user/source-control.md)). Couldn't confirm starting a thread from one. | Agents can search, open and update issues when asked ([GitHub](https://agently.dev/integrations/github.md)). |
| **From a branch or existing PR** | Not in the window: it always sends the default worktree (`tessel/src/bridge.rs:613`). The daemon accepts a base (`tessel-proto/src/rpc.rs:988`), and `tesselctl` has `--base` (`tesselctl/src/main.rs:26`). | Both, when making a workspace ([workflow](https://www.conductor.build/docs/concepts/workflow)). | A branch picker, and a "Checkout pull request" dialog with Local or Worktree ([source](https://github.com/pingdotgg/t3code/blob/main/apps/web/src/components/PullRequestThreadDialog.tsx)). | Agents can create branches and read PRs ([GitHub](https://agently.dev/integrations/github.md)). Couldn't confirm starting a chat from one. |
| **Several side by side** | Split panes, four layouts, an overview of all sessions and picture in picture (`tessel/src/commands.rs:39,78-82,156-159`). | Parallel workspaces, each its own worktree ([workflow](https://www.conductor.build/docs/concepts/workflow)). | Parallel threads, side-by-side tabs and a pop-out window in beta ([threads](https://github.com/pingdotgg/t3code/blob/main/docs/user/thread-sidebar.md)). | Up to eight chats side by side ([new task](https://agently.dev/help/app/new-task.md)). Couldn't confirm worktrees. |

## Talking to a working agent

| Flow | tessel | Conductor | T3 Code | Agently |
| --- | --- | --- | --- | --- |
| **Queue** | Messages wait in rows above the box. Click one to edit it, or remove it (`tessel/src/shell/composer.rs:360-421`). The queue survives a restart (`tesseld/src/hub_queue.rs:10`). | Send, edit, delete ([0.54](https://www.conductor.build/changelog/0.54.0-new-queue-diff-diffs)) and reorder ([0.106](https://www.conductor.build/changelog/0.106.0-remote-control)). | Send now, edit, remove ([composer](https://github.com/pingdotgg/t3code/blob/main/docs/user/composer.md)). | In cloud chats, up to three messages run at once and the next waits. Rooms and agents on a Mac take one at a time ([runs at once](https://agently.dev/help/app/runs-at-once.md)). |
| **Steer** | The box always queues while the agent works (`tessel/src/shell.rs:1681`). Stopping the agent sends the next queued message (`tesseld/src/hub.rs:2941`), so queue then ⌘. is a way round it. The daemon accepts a message straight away, but only commands sent by scripts use that (`tessel/src/shell/exec.rs:176`). | A steering setting ([0.50](https://www.conductor.build/changelog/0.50.0-steering)). | Queue or steer, with a default for each user ([composer](https://github.com/pingdotgg/t3code/blob/main/docs/user/composer.md)). | Couldn't confirm sending into a run that's under way. |
| **Stop and resume** | ⌘. stops (`tessel/src/commands.rs:52`), and the next message carries on. Retry, fork and rewind are there too (`tessel/src/commands.rs:60-63`, `tessel/src/shell.rs:2695`). | Go back to an earlier turn with checkpoints ([0.44](https://www.conductor.build/changelog/0.44.0-new-sidebar-rebuilt-composer-codex-checkpoints)). | Stop and "Resume thread" ([source](https://github.com/pingdotgg/t3code/blob/main/apps/web/src/components/chat/ComposerPrimaryActions.tsx)). | Stop cancels a waiting message ([runs at once](https://agently.dev/help/app/runs-at-once.md)). Couldn't confirm the rest. |
| **Permissions** | Four modes: Ask First, Accept Edits, Auto, Plan (`tessel/src/shell/composer.rs:15`). Cards have Allow and Deny, and ⌘↩ allows (`tessel/src/shell.rs:2849-2857`). | Approvals, and a permanent allow for MCP and web tools ([security](https://www.conductor.build/docs/reference/security-and-permissions), [0.44](https://www.conductor.build/changelog/0.44.0-new-sidebar-rebuilt-composer-codex-checkpoints)). | Four modes, full access by default. Built-in tools can always be allowed in a project ([modes](https://github.com/pingdotgg/t3code/blob/main/docs/user/permission-modes.md)). | Allow once, in this chat, or always for a project script in a folder ([command cards](https://agently.dev/help/app/mac-command-cards.md)). |
| **Plan review** | The plan shows in the chat with Approve Plan and Keep Planning. Text in the message box goes back as feedback (`tessel/src/shell.rs:1513-1516,2775-2776`). | Approve, or give feedback ([modes](https://www.conductor.build/docs/concepts/agent-modes)). | Its source handles proposed plans ([source](https://github.com/pingdotgg/t3code/blob/main/apps/web/src/proposedPlan.ts)). Couldn't confirm the review steps in its user docs. | Couldn't confirm a plan step. |

## Reviewing and shipping

| Flow | tessel | Conductor | T3 Code | Agently |
| --- | --- | --- | --- | --- |
| **Review a diff** | Uncommitted, this session or last turn, with a file filter (`tessel/src/shell/panel.rs:851-885`). Stage single lines, commit and undo in the Git pane (`tessel/src/shell/git.rs:587-589`). | Diff viewer with editing ([diff viewer](https://www.conductor.build/docs/reference/diff-viewer)). | Diff panel ([diffs](https://github.com/pingdotgg/t3code/blob/main/docs/user/diffs.md)). | Agents can read a PR's changed files ([GitHub](https://agently.dev/integrations/github.md)). Couldn't confirm a diff view. |
| **Comment on lines and send** | Clicking a line puts its file and line number in the message box (`tessel/src/shell/panel.rs:708-716`). Several can go in one message, but nothing stays on the diff. | Comments sit on lines and go to the agent. GitHub comments show too ([review and merge](https://www.conductor.build/docs/guides/review-and-merge)). | Comments from several files go in one message ([diffs](https://github.com/pingdotgg/t3code/blob/main/docs/user/diffs.md)). | Couldn't confirm. |
| **PR: open, update, merge** | A menu to create, draft, push, update from main, and squash or rebase, plus merging straight into main (`tessel/src/shell/ship.rs:142-163`). The title is the chat's name and the description is empty (`tessel/src/shell/exec.rs:43`). On a conflict, one button hands it to the agent (`tessel/src/shell/ship.rs:102`). | A PR page with comments, checks, title editing and merge ([0.73](https://www.conductor.build/changelog/0.73.0-pr-page)). "Ship it" opens the PR, fixes CI and conflicts, and merges ([0.106](https://www.conductor.build/changelog/0.106.0-remote-control)). | A PR page with reviews, checks, auto-merge and stacks ([source control](https://github.com/pingdotgg/t3code/blob/main/docs/user/source-control.md)). | Agents commit, push and open PRs ([command-line tools](https://agently.dev/help/app/agent-command-line-tools.md)). Merging asks first ([approvals](https://agently.dev/docs/approvals.md)). Couldn't confirm PR controls in the app. |
| **CI checks** | Chats list each check. A click opens it in the browser (`tessel/src/shell/panel.rs:1162-1260`). In the factory, failed checks, reviews and conflicts go back to the agent, up to 10 times (`tesseld/src/prwatch.rs:5`, `tesseld/src/hub_tasks.rs:1808`). | A Checks tab with CI, deployments and review threads ([checks](https://www.conductor.build/docs/reference/checks)). The changelog mentions check logs ([0.107](https://www.conductor.build/changelog/0.107.0-introducing-conductors)). | Checks on the PR page. Watched PRs are read every two minutes and a failed check wakes the agent ([source control](https://github.com/pingdotgg/t3code/blob/main/docs/user/source-control.md)). | Agents can read CI results ([GitHub](https://agently.dev/integrations/github.md)). Couldn't confirm a checks view. |
| **Checking finished work** | Prove runs the checks, house rules and reviewers on any chat (`tessel/src/commands.rs:151`), and problems can be sent to the agent or made into a rule (`tessel/src/shell/proof.rs:407,431`). Shipping a change that fails takes "Ship Anyway" (`tessel/src/shell/ship.rs:99`). Factory tasks add screenshots, checks and a review, then Land or Ask for Changes (`tessel/src/shell/stage.rs:584,657,692,811-813`). | Spotlight testing ([testing](https://www.conductor.build/docs/concepts/testing)) and artifacts ([0.97](https://www.conductor.build/changelog/0.97.0-first-class-artifacts)). | Agents use a built-in browser and can take screenshots and recordings ([browser](https://github.com/pingdotgg/t3code/blob/main/docs/user/browser.md)). | Cards to check before anything is sent ([approvals](https://agently.dev/docs/approvals.md)). |

"Better" for checking finished work means better than what the others describe in public. None of the pages read describes one step that runs checks, rules and reviewers before a merge, but we couldn't confirm that none of them has it.

## The workspace

| Flow | tessel | Conductor | T3 Code | Agently |
| --- | --- | --- | --- | --- |
| **Terminal** | Terminal panes, ⌃\` for a new one (`tessel/src/commands.rs:98`). The daemon owns them, so closing the window doesn't end them (`tesseld/src/term.rs`). | A terminal panel, and a full-size terminal ([big terminal mode](https://www.conductor.build/docs/reference/big-terminal-mode)). | Built in ([terminal](https://github.com/pingdotgg/t3code/blob/main/docs/user/terminal.md)). | The cloud computer has a shell for agents ([pricing](https://agently.dev/pricing.md)). Couldn't confirm a terminal for people. |
| **Setup and run scripts** | Setup, run and archive scripts, files to copy, a run mode, and ten ports per workspace (`tessel/src/shell/scripts.rs:32-40,380-396`). | Setup, run and archive scripts, ports and run mode ([scripts](https://www.conductor.build/docs/reference/scripts)). | Up to 50 actions per project, run by hand, on a new worktree or when a thread settles ([t3.json](https://github.com/pingdotgg/t3code/blob/main/docs/user/t3-json.md)). | Couldn't confirm. |
| **Search and palette** | ⌘K for commands, sessions, files and looks. It matches names only (`tessel/src/shell/palette.rs:21,196-228`). | Searches messages ([0.39](https://www.conductor.build/changelog/0.39.0-insta-summarize-command-palette-opus-4-6)) and file contents ([0.87](https://www.conductor.build/changelog/0.87.0-search-across-files-opencode-2-0)). | Searches title, branch, PR, project and messages ([threads](https://github.com/pingdotgg/t3code/blob/main/docs/user/thread-sidebar.md)). | ⌘K asks Linus or jumps to a page or chat ([shortcuts](https://agently.dev/help/app/keyboard-shortcuts.md)). Couldn't confirm message search. |
| **Archive and restore** | No archive. Deleted chats can be restored for 30 days (`tessel/src/shell/sidebar.rs:338-400`). Deleting from the window leaves the worktree on disk (`tessel/src/shell.rs:1666`). Chats can be put off for an hour, a day or until next week (`tessel/src/shell/later.rs:33`). | Archive, then restore from History with the chats ([workflow](https://www.conductor.build/docs/concepts/workflow)). | Settle, snooze and archive ([threads](https://github.com/pingdotgg/t3code/blob/main/docs/user/thread-sidebar.md)). | Agents can be archived and restored ([manage agents](https://agently.dev/help/app/manage-agents.md)). Couldn't confirm it for chats. |
| **Notifications** | A Mac notification for a permission, a question, finished, an error or blocked, when tessel isn't in front (`tessel/src/shell.rs:3687-3702`). ⌘J goes to the next chat that needs you (`tessel/src/commands.rs:51`). | Completion notifications ([0.106](https://www.conductor.build/changelog/0.106.0-remote-control)) and sounds ([0.52](https://www.conductor.build/changelog/0.52.0-sounds-colors)). | Desktop alerts for every finished turn or only when needed ([releases](https://github.com/pingdotgg/t3code/releases)). Phone push and Live Activities ([mobile](https://github.com/pingdotgg/t3code/blob/main/docs/user/mobile-notifications.md)). | Pause, quiet hours, sounds, a choice per agent, and hand-over to the phone ([notifications](https://agently.dev/help/app/notifications.md)). |
| **Keyboard** | 39 fixed shortcuts (`tessel/src/lib.rs:75-115`). Everything in the palette can be reached from the keyboard. | Custom shortcuts ([0.95](https://www.conductor.build/changelog/0.95.0-agents-that-manage-your-local-workspaces)). | Custom shortcuts ([keybindings](https://github.com/pingdotgg/t3code/blob/main/docs/user/keybindings.md)). | The system-wide keys can be changed. The rest are fixed ([shortcuts](https://agently.dev/help/app/keyboard-shortcuts.md)). |
| **Attachments** | Images up to 5 MB and PDFs are attached. Other files are passed by path, or sent to a remote box up to 64 MB (`tessel/src/shell/composer.rs:56-62,129-140`). | A changelog entry mentions images over 5 MB. Couldn't confirm the current limits. | 100 files a message, up to 2 GiB on the same machine ([composer](https://github.com/pingdotgg/t3code/blob/main/docs/user/composer.md)). | Documents up to 10 MB, images up to 5 MB ([chatting](https://agently.dev/docs/chatting-with-agents.md)). |

## Models, limits and tools

| Flow | tessel | Conductor | T3 Code | Agently |
| --- | --- | --- | --- | --- |
| **Usage limits** | A meter shows what's used and when it resets (`tessel/src/shell/composer.rs:532-566`). Factory tasks wait and carry on by themselves (`tesseld/src/hub_flow.rs:184`), and a weekly cap can be set. An ordinary chat shows "Usage limit reached" and stays there (`tessel/src/shell.rs:3248`). | Claude Code and Codex chats resume by themselves ([0.99](https://www.conductor.build/changelog/0.99.0-auto-resume-for-claude-code-and-codex)). Usage by model and workspace ([0.98](https://www.conductor.build/changelog/0.98.0-see-where-your-usage-goes)). | A thread can resume at the reset time ([threads](https://github.com/pingdotgg/t3code/blob/main/docs/user/thread-sidebar.md)). Limits are shown together ([usage](https://github.com/pingdotgg/t3code/blob/main/docs/user/usage.md)). | Choose what happens: ask, use credits, or use an API key ([where agents run](https://agently.dev/guides/where-agents-run.md)). |
| **Models and providers** | Claude only, through Claude Code (`tessel-proto/src/agent.rs:3`). Five favorites, effort and fast mode (`tessel/src/commands.rs:64-70`). | Claude Code, Codex, Cursor, OpenCode, Muse Code and Antigravity ([harnesses](https://www.conductor.build/docs/reference/harnesses)). | Those plus Grok Build, Kiro, Pi, fx and other ACP agents ([README](https://github.com/pingdotgg/t3code/blob/main/README.md)). | Your Claude, ChatGPT or OpenCode plan, credits, or a key ([where agents run](https://agently.dev/guides/where-agents-run.md)). |
| **MCP and skills** | Add servers in Settings > You, or use the ones from Claude Code (`tessel/src/shell/profile.rs:333-384`). `/` lists commands and skills (`tessel/src/shell/mentions.rs:49-54`). | MCP servers ([MCP](https://www.conductor.build/docs/reference/mcp)). | Manage servers and sign in to them in the app ([tools](https://github.com/pingdotgg/t3code/blob/main/docs/user/tools.md)). Skills with `$` ([composer](https://github.com/pingdotgg/t3code/blob/main/docs/user/composer.md)). | Custom MCP servers ([integrations](https://agently.dev/docs/integrations.md)) and skill import ([skills](https://agently.dev/docs/skills.md)). |
| **Calendar and others** | GitHub and Slack. No calendar, Linear or Jira found in the code, so those go through MCP. | Linear issues ([issue to PR](https://www.conductor.build/docs/guides/issue-to-pr)). Couldn't confirm a calendar. | GitLab, Azure DevOps, Forgejo, Linear and Jira ([source control](https://github.com/pingdotgg/t3code/blob/main/docs/user/source-control.md)). Couldn't confirm a calendar. | 83 apps, with Google Calendar and Outlook. Google Calendar is limited to 100 test users for now ([integrations](https://agently.dev/docs/integrations.md)). |

## Away from the desk, and teams

| Flow | tessel | Conductor | T3 Code | Agently |
| --- | --- | --- | --- | --- |
| **Laptop closed** | A hub sandbox that stays on gives each task its own worker (`docs/cloud.md:3-4,47-53`). ssh machines and sandboxes can be added in the window (`tessel/src/shell/setup_flow.rs`). Keeping a sandbox on without the Mac was only found as a terminal command (`docs/cloud.md:109`). | Hosted cloud workspaces ([cloud](https://www.conductor.build/docs/cloud)). They sleep after 20 idle minutes ([details](https://www.conductor.build/docs/cloud/working-with-cloud-workspaces)). | Runs on any server of yours that stays on ([remote access](https://github.com/pingdotgg/t3code/blob/main/docs/user/remote-access.md)). | A cloud computer on the Pro plan ([pricing](https://agently.dev/pricing.md)). |
| **Phone and web** | Neither. `docs/research.md:71` calls a phone app its own project. | An iPhone app ([0.90](https://www.conductor.build/changelog/0.90.0-conductor-for-ios)) and remote control of a Mac that's awake ([remote control](https://www.conductor.build/docs/reference/remote-control)). | Web, iOS and Android ([README](https://github.com/pingdotgg/t3code/blob/main/README.md)). | Works in a browser, with an iPhone app on Pro ([iPhone](https://agently.dev/help/app/iphone-app.md)). |
| **Slack** | Mention @tessel and it answers in the thread. You choose who can ask (`tesseld/src/hub_support.rs:80`, `tessel/src/shell/profile.rs:386`), and approvals work from Slack (`tesseld/src/hub_support.rs:196-209`). | Cloud agents can read and post ([Slack](https://www.conductor.build/markdown/slack)), and you can build a bot on its API. Couldn't confirm a built-in way to start work from Slack. | Couldn't confirm. | Direct messages, mentions and approval buttons, on Pro ([Slack](https://agently.dev/help/jarvis-in-slack.md)). |
| **Watching agents work** | One button shows the agent's commands and browser live (`tessel/src/shell/visual.rs:17-38`). Parts of a page can be picked and put in the next message (`tessel/src/shell/browser.rs:121`). The factory has Now, Runs and Map. | Browser preview with notes on elements ([0.62](https://www.conductor.build/changelog/0.62.0-repo-settings-browser-preview)). | Live tool output ([activity log](https://github.com/pingdotgg/t3code/blob/main/docs/user/activity-log.md)), a shared browser, and simulators ([devices](https://github.com/pingdotgg/t3code/blob/main/docs/user/devices.md)). | A canvas and a "Needs you" list ([work](https://agently.dev/docs/work.md)). Couldn't confirm live command output. |
| **A goal split across a team** | Factory only. A goal becomes a plan of tasks, at most five of one plan at once (`docs/teams.md:68`). You start the plan, then keep or change the decisions made for you (`tessel/src/shell/now.rs:303,383-386`). | Conductors: a chat that starts and tracks other agents and asks when it needs a decision ([0.107](https://www.conductor.build/changelog/0.107.0-introducing-conductors)). | Agents delegate to other models or machines ([subagents](https://github.com/pingdotgg/t3code/blob/main/docs/user/subagents.md)). Written workflows are in Labs ([workflows](https://github.com/pingdotgg/t3code/blob/main/docs/user/workflows.md)). | Rooms of up to 12 agents with a lead who splits the job ([rooms](https://agently.dev/guides/agents-in-a-room.md)). |

"Equal" for the last row compares what each product says it does. No two were given the same goal.

## What we couldn't confirm

- **Conductor**: starting work from Slack, attachment limits, a calendar. Its cloud FAQ still says mobile is coming, though the changelog has an iPhone app.
- **T3 Code**: starting a thread from an issue, the steps for reviewing a plan, Slack, a calendar. The branch and PR pickers were seen in its source, not in its user docs for desktop.
- **Agently**: worktrees, a diff view, line comments, a terminal for people, setup scripts, a checks view, steering, plan review, archiving chats, searching messages. Its homepage says the iPhone app is coming, but a help page explains how to pair it.
- **tessel**: nothing was run. One thing to test: when a chat hits its limit with messages queued, the code looks like it sends them one after another into the limit (`tesseld/src/hub.rs:2941`, `tesseld/src/hub_queue.rs:42`).

## The ten gaps most worth closing

Highest impact first. Where the impact is similar, the smaller job comes first. Sizes are a judgement from reading the code.

| | Gap | Size | What's already there |
| --- | --- | --- | --- |
| 1 | Send now, to steer a working agent | Small | The daemon takes messages mid-turn. The window needs a button and a key. |
| 2 | "Always allow" on permission cards | Small to medium | The cards. It needs a saved rule per project and a place to remove it. |
| 3 | Chats that carry on after a usage limit, with the queue held until then | Small to medium | The reset time is known, and factory tasks already wait and resume. |
| 4 | Failed checks and PR comments sent to the agent from a chat | Medium | The factory reads and sends them. Chats need the same, and a button. |
| 5 | A written PR title and description | Small | The daemon takes both. The window sends an empty description. |
| 6 | Start a chat from a branch, a PR or an issue | Medium | The daemon takes a base branch, and the factory lists issues. |
| 7 | Search what was said in chats | Medium | The palette. It needs an index of messages in the daemon. |
| 8 | Line comments that stay on the diff and go together | Medium | Clicking a line already gives the file and line. |
| 9 | A phone or web view to answer, approve and steer | Large | The hub is always on, and Slack covers part of this. |
| 10 | A second agent, Codex first | Large | The protocol was written with other agents in mind. |

Next after these: check logs in the app, notification choices, archive, and shortcuts you can change.
