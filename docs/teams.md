# How tessel plans work for many agents at once

Researched 2026-12-14, after the first Mooring plan ran as a queue: 15 tasks,
a longest chain of 7, and 1 or 2 in flight most of the time.

## The one number

On average, a plan can keep busy about **its task count ÷ its longest chain**
agents (the work/span bound). Mooring's first plan: 15 ÷ 7 ≈ 2. Workers weren't
the limit; the shape was. And every step in the chain pays about 40 minutes
before any work: a fresh sandbox, a cold build, review, CI and merge. So 7 steps
is about 5 hours whatever the work is.

## What human teams do

- **A walking skeleton first.** One small end-to-end build that links the parts
  and lays down the interfaces, then everyone fans out.
  ([Cockburn, via Codolfing](https://henricodolfing.com/2018/04/start-your-project-with-walking-skeleton.html))
- **Depend on the interface, not the code.** Consumers build against a contract
  and a fake until the real thing exists.
  ([Fowler](https://www.martinfowler.com/articles/consumerDrivenContracts.html))
- **Slices, not layers.** Layers make chains; features make width. Give each
  slice its own files: in four open-source projects, 7.6–19.3% of merges
  conflicted, and scheduling around overlapping files would have avoided most.
  ([Cassandra](https://web.engr.oregonstate.edu/~sarmaa/wp-content/uploads/2020/08/2486788.2486884.pdf))
- **Stacked changes.** Start the next change on the unmerged one, and land them
  in order. ([Sapling](https://engineering.fb.com/2022/11/15/developer-tools/sapling-source-control-scalable/))
- **Batch size has a floor.** With a high fixed cost per change, tiny changes are
  mostly overhead. (Reinertsen, *Principles of Product Development Flow*)

## What AI teams do

- **Workers in their own copy, never talking to each other.** They hand one
  report back up.
  ([Cursor](https://cursor.com/blog/self-driving-codebases))
  - CAID: a manager with workers in their own worktrees beat a single agent.
  - The same setup in a shared workspace did worse than a single agent.
  ([CAID](https://arxiv.org/html/2603.21489v1))
- **The contract before the plan.** Write testable acceptance checks first, and
  have each feature claim its checks.
  ([Factory](https://factory.com/news/missions-architecture))
- **Agents agree on lines, not on intent.** In CooperBench, two agents on
  overlapping work did about 30% worse than one. Chatting didn't help, but a plan
  up front cut merge conflicts from 51.5% to 29.4%.
  ([CooperBench](https://arxiv.org/html/2601.13295))
- **More isn't better past about 5.** CAID did worse with 8 engineers than with
  4, and Claude Code's agent teams suggest 3–5.
  ([agent teams](https://code.claude.com/docs/en/agent-teams))
- **Review with fresh eyes.** A reviewer that shares no context with the author
  finds more. ([Cognition](https://cognition.com/blog/multi-agents-working))

## What tessel does now

- **The planner plans for a team.** Its brief asks for:
  - a first task that lays down the shared types, interfaces, a fake and the
    acceptance checks;
  - features split as slices, each owning files named in its spec;
  - each task waiting only on what it truly needs;
  - a longest chain of 4 or fewer;
  - about 40 minutes per task, with a `Parts:` line naming what it builds;
  - any change to a shared interface filed as a task of its own.
- **Nothing starts until the plan is done.**
- **A queue-shaped plan goes back once.** With 6 or more tasks and a chain
  longer than 4 (or a circle), the planner is told the numbers and rewires its
  tasks with `note` and `after`. After that round, the plan runs as it stands.
- **A step that's too big goes back once.** More than 6 parts and the planner
  splits it. Real steps took about 9 minutes per part. The planner also hears how
  long the last steps in that project really took.
- **The shape is on record:** "split into 12 tasks: up to 5 at once, longest
  chain 3".
- **At most 8 of one plan's tasks run at once.** The hub's cap of 8 covers
  everything.
- **A task merges only after its dependency has.** It can start sooner: once a
  whole check of the first task leaves little to fix (at most 3 review findings
  and 8 kinds of failing tests; one test at six sizes is one kind), or its agent's own
  full test run does while it's still working, that code is shared and the next
  task starts on it. When it's finished it holds until the first
  has landed, then only its own commits move onto the final version, and every
  check and reviewer runs there. Never two deep, and never for work that lands
  through a PR, since a squash merge would have to be undone underneath it.

- **Files are a lock, but a light one.** Each spec ends with an `Owns:` line, and
  a task waits while another one that claims the same files is starting. Once
  it's known what that one really changes, only a real overlap holds others
  back: over 800 changed lines or 40 files. Less than that is merged instead:
  a merge takes about 3 minutes, waiting takes as long as the other task. A
  file the spec names itself holds at 100 lines.
  That's measured 10 minutes in, then every 3. Docs, lock files and package.json
  never hold anything back.
- **Sharing files isn't a reason to wait in line.** Escher makes a task wait only
  for one whose result it needs, and hears about it when a line gets longer than
  3. Work held back by files can start early too, on nearly finished code.
- **A first version is shown while it's built.** Work asked for in a chat that
  changes how something looks gets its link there once, about 10 minutes in. What
  the person says about a page they have open goes to that page's own agent.
- **You see what each agent says and which checks run.** A computer shows its
  agent's last words, its last steps, and each check with its time once they
  start. It's all read from what the agent already writes: nobody asks it
  anything, and no picture of the app is made until its task is opened.
- **A goal is done when its tasks are.** One that gets more work after it was
  done opens again by itself.
- **Too much for one agent isn't filed.** Escher's tasks need an `Owns:` line when
  other work is open, and a `Parts:` line when they're long. Over 6 parts, it's
  told to split it or let a planner do it.
- **Every check runs once per version of the code.** What passed is kept with the
  exact code it passed on. The agent's own check, the check before review and
  the merge share it, so a merge with nothing new takes seconds.
- **A suite runs only if the change can reach it.** When a change is only notes
  no code reads, the browser suites don't run. When it's only browser test files
  nothing imports, just those files run. One other changed file and all of them
  run. A suite that passed keeps its pass the same way when others land only
  tests or notes meanwhile. The task page shows what wasn't needed in grey, never as passed.
- **Agents ask, tessel runs.** `tessel_prove` answers with the quick checks and
  starts all browser suites on helper boxes. The agent keeps working and hears
  each failure when it's found.
- **A big step is read twice.** A reviewer looks at the first working version
  while the agent keeps building, and again at the end.
- **A flaky test isn't the step's fault.** A failed test that isn't part of the
  change runs twice more, then without the change. If it passes both times, or
  fails the same way without the change, the step goes on and the test gets a fix
  task of its own.
- **Work is merged before it's checked.** When others landed meanwhile, the work
  is put on top of it first. A conflict goes to its agent before anyone reads or
  tests the change. If one comes up after approval, the reviewer reads only the
  merged files.
- **Heavy checks run side by side on helper boxes.** Browser suites go to up to
  12 boxes made from the project's warm image. Tessel learns how long each suite
  takes, cuts the long ones into pieces, and each box takes the next piece when
  it's free. A box that breaks is replaced. A failure on a helper is run again
  in the task's own box, just the tests that failed, before anything is blamed.
  When no helper can be had, everything runs in the task's own box. Only the hub
  can report what a helper found, never an agent.
- **Workers start warm.** A repo's first worker starts building a warm image:
  - fork the repo's image;
  - fetch main;
  - build into a shared `CARGO_TARGET_DIR`;
  - run the repo's `.tessel/warm.sh` if it has one;
  - snapshot it.

  After merges it's rebuilt, at most hourly, under a new name, so workers never
  wait on it. Workers fetch main when the repo's already there, and build into
  the warm target.

## Not built, on purpose

- **A planner that wakes.** It would look again when a task lands or fails and
  replan the rest. Worth it once plans run long enough to drift.
