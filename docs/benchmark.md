# Does a team do better than one agent?

A little, for about three times the money. Measured on 2026-12-23, with the
General team's **Look into it** workflow against one agent given the same
question and the same rules about sources.

| | One Opus agent | Team, all Sonnet | Team, all Opus (what ships) |
| --- | --- | --- | --- |
| Score out of 10 | 8.0 | 6.6 | **8.4** |
| Picked as best | 2 of 10 | 0 of 10 | **8 of 10** |
| Cost per answer | **$0.94** | $1.01 | $2.87 |
| Time per answer | **1m 15s** | 2m 12s | 4m 55s |

By question, with both judgements:

| Question | One agent | Sonnet team | Opus team |
| --- | --- | --- | --- |
| How long a Vercel Sandbox runs, what survives, what it costs | **9, 9** | 7, 7 | 8, 8 |
| Updating a macOS app outside the App Store | 7, 7 | 6, 6 | **8, 8** |
| Adding a NOT NULL column to a huge Postgres table | 8, 8 | 6, 6 | **9, 9** |
| Holding a Rust mutex guard across an await | 8, 8 | 7, 7 | **9, 8** |
| GDPR deadlines for an access request | 8, 8 | 7, 7 | **8, 9** |

## What it says

- **Use one agent to look something up.** When the docs answer the question
  plainly, a team finds the same facts and takes longer to say them.
- **Use a team when being wrong is expensive.** It won where something had to be
  tried or where sources disagree: it ran the Postgres change on a real server,
  and it was the only one to find a 2026 court ruling.
- **A team of cheaper models isn't a saving.** It cost as much as one Opus agent
  and came last on every question. That's why the General team uses Opus. Sonnet
  is left with short jobs like reading a deadline list.

## How it was done

- Five questions with public sources, one run each.
- The judge was Opus in a separate chat with web access. It saw the answers in
  random order without knowing who wrote them, checked their claims against
  sources, and judged each question twice.
- Cost is what Claude Code reports for the run. On a subscription it's a share of
  the weekly limit, not a bill.

## What to doubt

- **Five questions is few.** The gap between 8.0 and 8.4 is smaller than the
  difference between two judgements of the same answer, which was sometimes a
  whole point.
- **The team's prompt was changed after a first try.** There, its Rust answer had
  a wrong claim that nobody had tested, and it lost that question to the one
  agent, 7 to 9. The checker is now told to try what can be tried, and all five
  team answers were made again. The one agent kept its first answers, except on
  GDPR, where every answer was made again.
- **One judge model, from the same family as the writers.**
- **Only questions and answers were measured**, not code.

An earlier round used Sonnet on both sides: the team scored 8.0 and one agent
6.8, for 2.8 times the cost. The team won all five questions, but made two wrong
claims where the one agent made none.
