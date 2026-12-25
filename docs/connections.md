# Connections

A connection is an outside service your agents can use: Linear, GitHub, your own
server. Add one on the Connections page, or make a file. This is a whole one:

```yaml
name: Linear
server: https://mcp.linear.app/mcp
```

It goes in `~/.tessel/connections/linear.yaml`. `server` is the address of an MCP
server, or the command that starts one. tessel finds out by itself how to sign
in and what the tools do.

Nothing is contacted or started before you turned it on, and a file whose server,
key or tools changed is off again until you looked at it. For a file you wrote
yourself, `tesselctl connection mode linear ask` turns it on.

```
tesselctl connection ls
tesselctl connection add linear
tesselctl connection new "My notes" npx -y my-notes-mcp
tesselctl connection sign-in linear
pbpaste | tesselctl connection key github
tesselctl connection mode linear read
tesselctl connection uses
tesselctl connection rm linear
```

These come with tessel: GitHub, Linear, Notion, Granola, Sentry, Grafana Cloud,
PostHog, Supabase and Stripe.

## What agents may do

| Mode | Looking | Changing | Deleting |
| --- | --- | --- | --- |
| `read` | runs | refused | refused |
| `ask`, as it starts | runs | asks you | asks you |
| `go` | runs | runs | asks you |

tessel makes every call itself, so an agent never sees your key or sign-in, and
can't get around the mode. Calls are written down without what was said in them:
`tesselctl connection uses` has the last hundred.

A team with `access` gets a connection only when `access.servers` names it.
Sealed chats, and the support agent that answers in Slack, get none.

Keys and sign-ins are in the keychain on a Mac, and in a file only you can read
elsewhere. They go to the connection's own address and nowhere else.

## Everything a file can have

```yaml
name: Work
about: Issues and projects
kind: Projects
icon: linear
server: https://mcp.work.example/mcp
sign_in: key
key:
  from: https://work.example/keys
  header: X-Api-Key
  format: "{key}"
  hosts: [api.work.example]
tools:
  read: [search_*]
  destroy: [run_sql]
events:
  assigned:
    name: An issue is assigned to you
    every: 5m
    tool: list_issues
    with: { assignee: me }
    rows: issues
    title: "{{key}}: {{title}}"
    url: url
    body: description
```

| Key | What it does |
| --- | --- |
| `sign_in` | `browser`, `key` or `none`, when it can't be found out |
| `key.from` | Where you get a key |
| `key.header`, `key.format` | How it's sent. `Authorization` and `Bearer {key}` if you don't say |
| `key.env` | For a command: the variable it reads the key from |
| `key.hosts` | Other hosts that may get the key, for events that look there |
| `tools` | What a tool does, when the server says it wrong or not at all: `read`, `write`, `destroy` |

A tool nobody says anything about counts as one that changes something.

## Starting work

An event is something to look at every few minutes. Each new thing in it starts
a workflow once:

```yaml
name: Triage
on: {event: work/assigned}
steps:
  - "Look into {{event.title}}: {{event.body}}"
```

- `tool` and `with` call one of its tools, which has to be one that only looks.
  `get: https://…` reads an address that answers with JSON instead.
- `rows` is where the list is in the answer, and `id` what tells one from
  another. Both can be left out when it's a list of things with an `id`.
- `title`, `url`, `body` and `id` are a field, or text with `{{field}}` in it.
- `every` is five minutes if you don't say, and one at the least.

tessel looks only when a workflow starts on it, and looking uses no tokens. What
is there at the first look starts nothing. One run goes at a time, and the rest
wait their turn.
