# The API for apps

`tmux-harness-web` is also a way in for apps, such as TermuxPP: one address and
one connection for the agents of all its hosts, instead of an SSH connection to
each daemon. It is made for phones on mobile data. The daemons' own sockets
work as before; this is another way to them.

Version 1. New fields and frames may be added to it; an app ignores what it
does not know.

## Signing in

An app gets a token of its own by *pairing*:

1. A user who is signed in on the page asks for a code:
   `POST /auth/apps/code` answers `{"code","expires"}`. It works once, for five
   minutes.
2. The app sends `POST /app/v1/pair` with `{"code","name"}`, where the name is
   what the user knows the device by. The answer is `{"id","name","token"}`.
   A code that does not work gets `403` with `"code": "code_invalid"`.
3. From then on each request carries `Authorization: Bearer TOKEN`. On `401`
   the token has ended, and the app has to be paired again. On `503` with
   `"code": "not_known_yet"` that is not known at the moment: keep the token and
   try again, after the seconds in `Retry-After`. It comes from one of [two
   gateways](web.md#two-gateways) that cannot ask the other one.

A token is worth as much as a shell on every host: whoever has it can tell the
agents what to do. An app keeps it where other apps cannot read it, sends it
over HTTPS only, and checks that the certificate is the host's.

The gateway keeps the SHA-256 of each token, in `apps.json` in its state
directory. `GET /auth/apps` lists a user's apps for the page, and
`POST /auth/apps/{id}/revoke` ends one at once, its open connection included.
An app ends its own with `POST /app/v1/unpair`.
A token also ends after 90 days without use, and with its user's place in
`--user`. As with sessions, the gateway does not hear of a user who loses the
group at the provider: revoke the apps then.

There are apps only where the gateway signs users in itself (`--oidc-issuer`).
A token opens neither the page, nor the terminals, nor `/auth/`. It does move
conversations between the hosts, with the folders that belong to them, see
[Moves](#moves).

## Requests

- `GET /app/v1` answers `{"version":1,"app","user","hosts","looks"}`. `hosts` names the
  other hosts. `looks` has the icon and colour of those that were given one, by their label:
  `{"desk":{"color":"#ff00af","icon":"laptop"}}`. The icons are listed in
  [web.md](web.md#other-hosts); one that is no such name is a character of a Nerd Font.
- `/v1/...` is the API of the daemon beside the gateway and `/h/HOST/v1/...`
  that of another host, as in [design.md](design.md#daemon-api). Which routes
  there are is in `proxy.rs`: those of the page, and for apps `GET sessions`,
  `GET sessions/{id}/file`, `GET panes/{pane}/file` and `POST windows/new`.
- WebSockets are not reached this way; the stream below carries them.

- `/app/v1/moves` moves conversations to another host, see [Moves](#moves).

Send `Accept-Encoding: gzip`, and `If-None-Match` with the `ETag` of what the
app still has. Ask for conversations with `compact=1`.

## The stream

`GET /app/v1/stream` (WebSocket) is the one connection an app holds.

| Parameter | |
| --- | --- |
| `since` | the last `at` the app has, to get only what is new |
| `deflate=1` | messages come as binary ones, which together are one raw deflate stream (RFC 1951). Each ends with a sync flush, so it can be read at once. In Java: one `Inflater(true)` for the connection |
| `skip` | hosts to leave out, with commas between them; see below |
| `pace`, `ping`, `steps=1` | see [Rhythm](#rhythm) |

### News

The first message, and one whenever something changes:

```json
{ "type": "news", "at": "Zk3xQ1aB.118",
  "hosts": [
    { "host": "", "full": true, "label": "desk", "link": "live", "usage": [ ... ],
      "sessions": [ { "paneId": "%4", "set": { "id": "claude:…", "state": "waiting" }, "unset": ["dialog"] } ],
      "gone": ["%2"] } ] }
```

- `at` is where the app is now. It is kept, also across restarts of the app
  together with the state, and sent as `since` the next time.
- `full` means: forget what was known of this host, this is all there is.
  Otherwise a message holds only what is new since the last one, or since
  `since`. A first message without hosts says that nothing is.
- `host` is `""` for the gateway's own, or with [two
  gateways](web.md#two-gateways) for the same host on both. `label` is what to
  call it; there it is always the host's name, also of one that is `lost` or was
  never reached. `link` is `connecting`, `live` or
  `lost`, with a `problem` that says why. `label`, `link` and `problem` come
  together: without a `problem` there is none. The sessions of a lost host stay
  as they were. The gateway goes on trying; the app has nothing to do.
- An `at` of another gateway, or from before a restart, counts for nothing: every
  host is `full` then.
- `usage` is the whole list of the accounts' limits. An entry's `resets` are its
  saved resets; `POST /v1/usage/AGENT/reset` uses one, see
  [Saved resets](design.md#saved-resets).
- `shelf` is the whole list of shelved conversations, as `GET /v1/shelf`
  answers. A `full` host without it has a daemon that knows no shelf.
- A session belongs to its pane. `set` holds the fields that changed, `unset`
  those it no longer has. `new` means that another session had this pane id:
  forget its fields first. When the `id` changes, the pane went on with another
  conversation, and an app that shows it follows.
- `moving` of a session: it is on its way to another host. `to`, `phase`
  (`waiting`, `copying`, `cloning`, `starting`, `asking`, `closing`), `bytes`,
  and where known `total`, `rate` in bytes a second and `arrived`, the id of the
  session over there. Meanwhile it is read-only: whatever writes is answered
  with 409 `moving`, except for answers and stopping during `waiting`. With
  `asking`, the session `arrived` of the other host waits for the user.
  When `moving` goes, the move is over ([While it moves](design.md#while-it-moves)).
  An item of the `shelf` has the same while it moves; unshelving and discarding
  it answer 409 then ([Without a window](design.md#without-a-window)).
- `gone`: panes without a session now.

Beside `hosts`, a news message has `moves` when they are others than before, and
the first one always has it: the whole list, as under [Moves](#moves). In a
gateway that does not let apps move anything it is missing there.

A field that changed five times while nobody could listen is sent once.

An app that reaches a host another way, over SSH for instance, needs nothing of
it here: `{ "type": "skip", "hosts": ["", "HOST"] }` names all of those hosts,
`""` being the gateway's own. One that is not in the next such list comes back
with `full`.

### Rhythm

`pace` is how many seconds lie at least between two news, 1 by default. A
change of `state`, `dialog` or `id`, and a session that comes or goes, do not
wait for it and take along what does. `ping` is after how many seconds without
traffic the gateway tries the line, 45 by default, from 15 to 1500; if one is
not answered until the next, the connection ends.

Both can change at any time:

```json
{ "type": "rhythm", "pace": 60, "ping": 1200, "steps": false }
```

With `steps`, sessions also have their `step` and `lastWords`
([Step and last words](design.md#daemon-api)). They change with every
tool call: without it they are never sent, and no message is sent because of
them. An app asks for them while it shows them. Then they all come once, with
the next news; when it stops, forget them, since their changes are not told
any more.

An app on the screen takes the defaults. In the background, a long `pace` and
`ping` let the radio sleep, and "needs input" and "done" still arrive at once.

### Channels

An open conversation (`sessions/{id}/ws`), a background task
(`sessions/{id}/tasks/{task}/stream`) or a panel (`panels/{pane}/stream`) goes
over the same connection, up to eight at a time:

```json
{ "type": "open", "ch": 1, "path": "/h/HOST/v1/sessions/ID/ws?offset=8123&deltas=1&compact=1" }
{ "type": "send", "ch": 1, "data": { "type": "draft", "text": "…" } }
{ "type": "close", "ch": 1 }
```

The daemon's frames come back as `{"ch":1,"data":{...}}`. `{"ch":1,"closed":"why"}`
says that it has ended; the app opens it again with the last `byteOffset`, as
it would with a connection of its own.

`{"type":"error","message"}` answers what could not be read.

## Moves

The same as on the page ([To another host](design.md#moving-to-another-host)).
Hosts are named as in `hosts` of `GET /app/v1`, `""` being the gateway's own, and
`session` is the id at its own host. A refusal is 409 with
`{"code":"not_movable","message"}`; the message is for the user.

| Request | |
| --- | --- |
| `POST /app/v1/moves/plan` | what a move would mean, of `{"from","to","session"}`: `title`, `busy` (it waits for that first) or null, `bytes`, `clone` (the project is cloned to that folder first), `tree` (`goes`: commits and changed files of the project go along; `stays`: they would, but the request had `"leave": true`; absent: there is nothing to choose), and `notes`, each with `code`, `text` and maybe `items`. The user has to see the notes |
| `POST /app/v1/moves` | starts it: the same, and `accepted` with the `code`s of the notes the user agreed to. A note that is not among them refuses it. Answers with the move |
| `GET /app/v1/moves` | the moves; the stream has them too, so there is no need to ask again and again |
| `POST /app/v1/moves/ID/cancel` | until the old one closes |
| `POST /app/v1/moves/ID/again` | the same once more, after it failed or was cancelled |
| `POST /app/v1/moves/ID/dismiss` | the user has read how it ended: nobody is told of it any more |

With `"leave": true` in the first two, the project's git state stays here.

For a conversation without a window, shelved or recorded, add `"closed": true` to
the first two, and `"open": true` to open a recorded one over there.

A move has `id`, `from`, `to`, `session`, `title` and `phase`: those of `moving`
above, and then `done`, `failed` or `cancelled`. `arrived` is what the session is
called over there. `message` says why it failed, or what the agent over there
asks, and `said` has the last lines of an agent that ended there. How much is
copied is in `moving` of the session; one without a window has `copied` here
(`bytes`, `total`, `rate`), and `kept` when it stays closed. An `id` is never used
again, is below 2^53, and of two gateways each has its own: with one that it does not
know, a gateway does nothing (409, or 204 to a `dismiss`). One that is over is told of for ten minutes, a failure for a day.

With [two gateways](web.md#two-gateways), each lists the moves of the other one too,
as they were when it last heard of them, until it is restarted itself. `cancel` goes to the one
that runs the move, and is refused with a message while that one is away. `again` starts
a new one where it is asked for.

A move takes the conversation, not what is typed in the agent's terminal and not
sent.

## What it costs

Measured on a desk with ten busy agents, for one minute of `/v1/events`: 128 kB
as it is, 37 kB with `deltas=1`, under 8 kB in one deflate stream, and most of
that is the first full state. Coming back with `since` costs about 100 bytes
when nothing has changed.

While no app listens, the gateway follows no host (after two minutes, so that a
tunnel does not count).
