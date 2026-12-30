# Web UI

`tmux-harness-web` shows the daemon's conversations in a browser: the sessions
with their states, the conversation live, a composer, approvals and questions,
and starting, closing and reopening conversations. Every tmux window, with an
agent or without, also opens as a [terminal](#terminals). The agents keep running in
tmux, as with every other client.

![The start page: what needs an answer, what works, the latest answers and the usage limits](images/start.png)

It is a client like the TermuxPP Chat View and a process of its own, so the
daemon stays free of a user interface and of network listeners.

```text
browser --TLS--> reverse proxy --Unix socket--> tmux-harness-web --Unix socket--> tmux-harnessd
```

**Whoever reaches the page can run commands as you**, through any agent. Keep
it on a private network and behind a login.

## Running it

On NixOS, `services.tmux-harness.web` sets all of this up, see [Nix](nix.md#the-web-ui).

It listens on a Unix socket only, never on a TCP port, which every local user
could open:

- **By systemd socket activation**, for a reverse proxy: the socket belongs to
  the proxy's user with mode 0600, and the service runs as the user whose tmux
  it shows.
- **By itself**, on `$XDG_RUNTIME_DIR/tmux-harness-web.sock` (`--socket`), for
  this user alone. From another machine:
  `ssh -L 8080:/run/user/1000/tmux-harness-web.sock HOST`, then open
  `http://localhost:8080`.

| Option | |
| --- | --- |
| `--daemon PATH` | the daemon's socket (default `$XDG_RUNTIME_DIR/tmux-harness/default.sock`) |
| `--tmux PATH` | the tmux server's socket, for terminals (default: tmux's own default) |
| `--remote NAME[=DESTINATION]` | another host to show, reached with `ssh DESTINATION`; repeatable ([below](#other-hosts)) |
| `--mosh NAME` | open the terminals of this remote host with mosh; repeatable |
| `--terminal-font STYLE=PATH` | a file of the font for [terminals](#terminals): `regular`, `bold`, `italic` or `bold-italic`; repeatable |
| `--terminal-keys PATH` | a JSON file with the [keys below a terminal](#keys-on-a-touch-screen) on a touch screen |
| `--speech [NAME:]PATH` | offer [speech to text](speech.md) for dictation: the socket of its program, here or on a remote; without it there is none |
| `--ssh COMMAND` | the ssh command, split at spaces (default `ssh`) |
| `--host NAME` | a host name the page is opened under; repeatable. Loopback names always work |
| `--user NAME` | let in only this user; repeatable |
| `--oidc-issuer URL` | sign in with this OpenID Connect provider ([below](#sign-in)) |
| `--oidc-client ID`, `--oidc-group NAME` | the client id there, and the group a user must be in |
| `--app-sign-in` | lets the [Android app](android.md) sign in through the browser; needs `--oidc-issuer` |
| `--oidc-group-scope SCOPE` | the scope that puts the groups into the ID token (default `groups`; short names from Kanidm: `groups_name`) |
| `--session-days N` | how long a sign-in lasts (default 30, 365 at most) |
| `--session-key PATH` | the key that signs the sessions, made if missing (default `$STATE_DIRECTORY/session.key`) |
| `--name NAME`, `--unnamed NAME`, `--peer NAME` | for [two gateways](#two-gateways) under one address |

What it keeps (sign-ins of apps, notifications, moves) is in `$STATE_DIRECTORY`,
or beside the session key where there is none.

The proxy must pass `Host` unchanged and WebSocket upgrades through, and set
`X-Forwarded-Proto`.

## Sign-in

**With OpenID Connect**, the gateway signs users in itself: the authorization
code flow with PKCE, `state` and `nonce`, as a public client with the redirect
URI `https://HOST/auth/callback`. A user must be in the group and, with
`--user`, be named there as `preferred_username`. Without a session only the
sign-in pages, the logo and the web manifest are served.

The session is a signed cookie of 30 days (`--session-days`), bound to the host. The gateway keeps
no list of sessions: *Sign out* in the palette forgets it in that browser, and
only a new key (delete the file, restart) ends all of them. A user who loses
the group at the provider keeps an open session until it runs out; one taken
out of `--user` loses it at once. A WebSocket that is open stays so until it
closes.

**With a login proxy** in front instead, `--user` is compared with
`Remote-User`. The proxy must set that header itself, so that no client can.

**With neither**, whoever can open the socket is let in.

### Apps

An app such as TermuxPP signs in with a one-time code from the page and then
has a token of its own. *Settings* > *Connected apps* lists the apps and ends
one; opened on the phone, it also connects TermuxPP. Apps have their own way
in, made for mobile data: see [app-api.md](app-api.md).

## Other hosts

With `--remote`, the page shows the conversations and terminals of other
machines too, each of which runs its own `tmux-harnessd`. The gateway keeps one
SSH connection per host, opened when the page first needs it and closed after
an idle hour. Through it go the forwarded socket of the daemon there, the
tmux commands and the terminals. The control and forwarded sockets are in
`$RUNTIME_DIRECTORY`, else `$XDG_RUNTIME_DIR/tmux-harness-web`.

- SSH must work without a question: a key that needs no agent or passphrase,
  and a known host key.
- A host whose connection ends is shown as lost only after ten seconds in view;
  until then its conversations stay. One that was there is tried again every 15
  seconds or sooner, one that is off less and less often, down to once a minute.
  The others are not affected.
- `DESTINATION` is whatever `ssh` takes, so a host with several addresses needs only its ways
  in the SSH config; the NixOS module writes that for `remotes.NAME.fallbacks`
  ([Nix](nix.md)).
- Under `/h/NAME/` the same routes are allowed as for this host. Only names
  given with `--remote` exist.

**Icons.** `--host-looks FILE` gives hosts an icon and a colour, which the page shows
wherever it names one (`HostIcon.svelte`); only the icon is coloured. The names are those of
`--name` and `--remote`:

```json
{ "desk": { "color": "199", "icon": "laptop" }, "nas": { "color": "#0b87ca", "icon": "nas" } }
```

- `color`: `#rrggbb`, or what a shell prompt takes: the number of one of the 256 terminal
  colours, or `red`, `green`, `yellow`, `blue`, `magenta`, `cyan`, `white` or `black`. Too dark
  or too light for the theme, it is shown lighter or darker.
- `icon`: `laptop`, `desktop`, `monitor`, `server`, `home`, `cloud`, `mini` (a small
  box), `nas`, `board`, `router`,
  `phone` or `tablet`, or a character of a Nerd Font. Without one it is a server.

**Mosh** carries only a screen, so with `--mosh` the terminals of that host use
it and everything else stays on SSH. A terminal then survives a bad link
between the gateway and the host. It needs `mosh` on both sides and UDP ports
60000 to 61000 open on the host. The browser's own connection to the gateway is
a WebSocket either way.

**Whoever reaches the page can run commands on all of these hosts.**

## Two gateways

Two hosts can serve the page under one address, so that it stays while one of
them is down or restarts. Each runs its own daemon and gateway and has all the
others as `--remote`; a load balancer sends everybody to the first, and to the
second while the first is away. Say they are `desk` and `build`:

```sh
# On desk, the preferred one
tmux-harness-web --name desk --unnamed desk --remote build --remote nas --peer build …
# On build
tmux-harness-web --name build --unnamed desk --remote desk --remote nas --peer desk …
```

- **`--name`** is what this host is called. The two must agree on all names.
- **`--unnamed`** is the host whose ids bear no name, the same on both. With one
  gateway it is the gateway's own, so `claude:1` is a conversation of `desk` and
  `build/claude:1` one of `build`, whoever serves the page. Links, drafts and
  pins stay good, and one that had a single gateway changes nothing by adding a
  second one, as long as its host stays the unnamed one.
- **`--peer`** is the remote with the other gateway. The gateway of the unnamed
  host is the preferred one. It listens on `web-peer.sock` in its runtime
  directory, `/run/tmux-harness-web` as a system service and else
  `$XDG_RUNTIME_DIR/tmux-harness-web`, for its user alone; the other one opens that through its SSH connection
  and keeps the connection. Without `--peer` they would not know the same apps and
  subscriptions, and both would send each notification.

Both need the same `--host`, `--user` and OpenID options, the same version, a
clock that is right, and **the same session key**: a file that both can read, which
is never written once it is there. With another key everybody would have to sign in again
at each change, and the two share nothing; the log says so. SSH has to work in both directions.

**What they tell each other**, whenever it changes, over that connection:

- *Apps*: one that is paired on the one is known to the other before the app has its
  answer, if that one is there. One that is revoked is remembered for 90 days, so
  that a gateway which was away does not bring it back. An unknown token is refused
  only when both agree; else the answer is 503, as an app forgets a refused one.
- *Notifications*: the subscriptions and the key that signs them. When both have a
  key, the older one counts. The preferred gateway sends, and says that it did. The
  other one waits 20 seconds for that and else sends it itself, so none is lost,
  and one that came twice would replace the first.
- *Moves*: each runs its own and shows those of the other one. *Cancel* goes to the
  one that runs it; while that one is away it is refused. The daemon of the
  conversation lets only one of them move it. A move goes on once its gateway is
  back.

A code to connect an app is known only to the gateway that made it.

**The page** follows by itself (`lib/sessions.svelte.ts`). Its connections break, come
back at the other gateway, and it asks again which hosts there are; the name at
the bottom of the sidebar says which one serves it. When the unnamed host is off,
it is listed as away like any other. Its conversations stay, dimmed and with the
time they are from, prompts for it wait, and new conversations go to the host that
serves the page.

**The load balancer** has to try the second one when the first cannot be reached,
and only then. The gateway itself answers 502 for a host behind it that is off,
which is no reason to change. So where a proxy of its own is in front of each
gateway, that one marks *its* failures with another status:

```nginx
# On each host, in front of the gateway's socket
location / {
  proxy_pass http://unix:/run/tmux-harness-web.sock;
  # Only what nginx could not pass on; answers of the gateway go through
  error_page 502 504 =504 /gone;
}
location = /gone { internal; return 504; }

# The load balancer
upstream agents {
  server desk.example.org:443 max_fails=1 fail_timeout=5s;
  server build.example.org:443 backup;
}
location / {
  proxy_pass https://agents;
  proxy_connect_timeout 2s;
  proxy_next_upstream error timeout http_504;
}
```

`proxy_intercept_errors` stays off. nginx does not repeat a POST that it has sent,
which is right: the page asks whether it arrived. WebSockets need their usual headers
and a long `proxy_read_timeout`. With systemd socket activation a request waits while
the service restarts, so that is no change of gateways at all.

**The service** needs a state directory of its own, and as a system service
`RuntimeDirectory=tmux-harness-web` and the same user as SSH signs in as. A key for SSH that is
limited to `restrict,pty,port-forwarding` is enough.

## What the gateway checks

- **`Host`** is a known name: a foreign name that resolves to this machine (DNS
  rebinding) gets nothing.
- **`Origin`** is the page's own for every POST and WebSocket. Browsers do not
  keep a foreign page from opening a WebSocket; this does.
- **The session**, or `Remote-User` behind a login proxy (see [Sign-in](#sign-in)).
- **The route** is one the page uses. Agent hooks, tmux client commands and
  the rest of the daemon's API are not reachable.
- **A token** of an app counts instead of all that, never beside a session: a
  wrong one is refused whatever cookies come with it.
- Cookies, tokens and other headers of the login never go on to the daemon.

The page's Content-Security-Policy allows its own scripts only. Answers are
rendered as Markdown and sanitized, HTML in them is shown as text, and images
from elsewhere are not loaded. What the daemon serves is sandboxed when opened
on its own.

## The page

| Start page | A conversation | A question | A terminal |
| --- | --- | --- | --- |
| ![The start page on a phone](images/phone-start.png) | ![A conversation on a phone](images/phone-conversation.png) | ![An agent asks for permission, on a phone](images/phone-question.png) | ![A terminal with its keys, on a phone](images/phone-terminal.png) |

Svelte and TypeScript in `crates/tmux-harness-web/web`, built by Vite and
embedded in the binary (`build.rs`). `cargo build` works without Node and then
embeds a note instead of the page; the Nix package builds both.

- The list is sorted by state: needs input, failed, working, done, idle, with the
  symbols and colours of TermuxPP. While a
  conversation is open, Allow and Deny stand in the list, only for a plain yes
  or no whose command is there in full (`verdicts` in
  `lib/sessions.svelte.ts`). On the start page they are on its cards.
- The list folds to a rail of icons (`Alt B`), which still says by symbol who
  needs the user, with resume, notifications, settings and unfolding at its bottom, as in
  the list. On a tablet (50 to 64 rem) the rail is the default until one
  chooses otherwise.
- The state of a conversation is a badge on its agent's logo (`AgentMark.svelte`),
  in the header of its chat and terminal and in the rail; an idle one has none.
- A narrow screen, or a phone on its side, has one column (`lib/layout.ts` has
  the breakpoints). The list is a drawer there (`Drawer.svelte`), which the menu
  button opens over every view: the same list as beside the page, with the same
  header (its logo leads to the start page). An L from the left edge opens it too: a little down or up, then to
  the right, which Android does not take for its Back. Outside of a conversation
  any swipe to the right does, except on text fields and the keys of a terminal. A tap beside it, a swipe to the left, Back or going somewhere
  closes it. The button counts the other conversations that need the user, but not on
  the start page, which shows them. Without a count, a dot says that there are answers
  not read yet.
- The start page on a phone lists all conversations, what waits, failed or works
  before what is done or idle, and at its bottom has the box that starts a conversation; the agent's menu there leads to the
  dialog with the model and the rest.
- The list says of a host that is away that it is offline, refused the login or
  is not connected, with one line for those that share the reason; what ssh said is in
  the tooltip, and on a phone below that line at the end.
- At the bottom the list has each account's usage limits as a line; a
  press on one opens all of them.
- A press on a heading of the list folds what is below it (`FoldHead.svelte`): the states,
  the shelf, the terminals and the usage. The shelf and the terminals are folded at first,
  and the browser remembers what the user changes.
- A row or a question, swiped away to either side (on a phone only on the start
  page and to the left) closes that conversation (`lib/swipeaway.ts`). *Reopen* brings it back for 15 s. In
  a turn it is asked first, as reopening does not bring the turn back. It takes
  a longer swipe than the one between conversations.
- A notification at the bottom, such as *Closed … Reopen*, is swiped away to either side
  (`lib/swipetoast.ts`).
- On a touch screen, a swipe to the side in a conversation goes to the one before or after it in
  the list, in place (`lib/swipe.ts`). The page follows the finger with the next
  one beside it (`Beside.svelte`) and settles or goes back when it is let go. That one has the
  same header, question and prompt box (`PromptBox.svelte`) as it will have then, with its draft. What scrolls to
  the side itself, and the edges, where the system's back gesture begins, are left out.
  On a touch screen the end of both neighbours is loaded once the open one is there, and again
  when their state changes (`lib/near.svelte.ts`); a conversation begins with that, or with
  what it had when it was last open, until its own messages have come.
- A swipe up from the prompt box shows all conversations in a sheet, on a phone
  (`Switcher.svelte`, `lib/lift.ts`): the finger pulls it up, and down again from its title or the
  top of its list. Its rows are those of the start page, so they are swiped away there as well.
  A prompt that is long enough to scroll scrolls. In a terminal a swipe up belongs to the keys.
- *Settings* > *Gestures* says what a swipe to the left and one to the right do (`lib/sides.ts`):
  the next or previous conversation, the list of all, the latest message, the terminal, a new
  conversation, or nothing. The swipe up and the next one can be switched off there.
- With *Swipe a message right to quote* (off at first, as it is easily
  hit instead of the swipe between conversations), a swipe to the right on a message quotes it into
  the prompt (`lib/pull.ts`): a flick, or a
  pull until the icon beside it lights up. Of an answer over 600 characters it is the
  paragraph under the finger, and what moves is what is quoted. Pulled further than
  two fifths of the screen, it is the swipe to the conversation before again.
- Another conversation opened in any other way comes from where it stands in the
  list, from below or from above (`lib/passage.ts`), and the mark of what is open glides
  to its row, in the sidebar, in the narrow one and in the phone's drawer. In the list one that is
  closed goes to the side, and one that is shelved drops to the shelf (`lib/leave.ts`). On a phone a conversation
  slides over the start page and away from it again. None of it moves with
  `prefers-reduced-motion`.
- Prompts in the agent's own queue (`queue` of the `state` frame) are shown
  below the messages in the agent's order, whichever client sent them, each
  with a *Queued* mark; the working line counts them (`queueSize`).
- *Send now* hands queued prompts to the running turn (`sendNow` of the frame):
  one button on each where the agent can choose (Codex, OpenCode), else one for
  all of them (Claude, agy). Claude may interrupt what it is writing; the button's
  tooltip says so. *Edit* takes one back into the prompt (`takeBack` of the
  frame), below what is written there already and with its files, as far as this
  browser sent them; *Edit all* takes all of them, as one text (Claude, agy). Up
  in the empty prompt does the same for the last one, also for one that is not
  sent yet. In the prompt, Alt M sends the text into the running turn, and
  with an empty prompt what is queued.
- Alt J goes to the next conversation that needs input, and when there is none to
  the question or approval open in this one (a subagent's asks there too).
- *Overview* goes back in the history when the start page is the entry before,
  and else takes the conversation's place.
- With a mouse the page's base size is 15px, on touch 16px.
- A conversation stays at its end whatever changes its height, the prompt box
  included, until the user goes up (`lib/follow.svelte.ts`, also for a subagent).
- The list follows `GET /v1/events`. An open conversation loads its latest page
  from `/messages` and follows `/ws` from that offset, so a reconnect loses
  nothing; items change in place by id.
- The tmux windows are read again when a daemon says that they changed
  (`windows.changed`), at once or when the page is looked at again. A daemon
  notices within 2 seconds, 5 when all has been quiet.
- Tool bodies arrive shortened (`compact=1`) and are fetched when opened.
- A prompt has an `operationId`. When the answer to a send is lost, the page
  asks `/v1/operations/{id}` rather than sending again. A prompt that failed
  goes back into the composer, except when it may have arrived.
- **The shelf** (`Shelf.svelte`, `lib/shelf.svelte.ts`) holds conversations put
  aside: *Shelve* is beside *Close* in the menu, in Manage, in the palette and in
  the question before closing. It asks first when the agent works, waits for an
  answer or has something running in the background. The section is below the
  list, folded until one opens it, and in the start page. A press on an entry
  goes on with it. It is not there for hosts whose daemon knows no shelf, nor
  while a host is away.
- **New** (`NewSession.svelte`) is one button for both: the sheet starts a
  conversation, or opens a shell in a new tmux window (computer, tmux session,
  folder). Menus and the palette open a terminal without
  asking, and so does holding the button (`lib/longpress.ts`).
- **New conversation** begins with the prompt, which is optional, then the agents with the usage
  limits of the chosen one's account, the folder with those in use below it, the computer and the
  model. "Default" says which model that is where the host knows it (`defaultModel` of `GET agents`).
  All of it fits a desktop's sheet without scrolling. A press on the folder opens the folder list
  (`FolderPicker.svelte`) over the sheet; back leaves it without a change. The path and the way up
  stay above the list. The folders in use are those just chosen, that of the last start, and then
  where an agent did something last. The field filters, or takes a
  path (`~/src/ap`). By keyboard: the arrows and `Enter` go into a folder,
  `Backspace` goes up, `Ctrl` `Enter` uses the one that is shown.
- **Quick chat** takes the place of a folder, there and in the box of the start
  page, for hosts whose daemon knows them: the conversation runs in the
  background in a scratch folder, and closes a day after it is finished (see
  [Quick chats](design.md#quick-chats)). The page stays where it is and says that
  it has started, with *Open*. They are a group of their own in the lists,
  except those that need the user, which are where all of these are. *Keep*, in
  the header, the menu and Manage, makes one an ordinary conversation. The page
  chooses it again the next time, until a folder is chosen.
- **Open automatically**, off, leaves the page where it is for ordinary
  conversations too. The switch is also in *Settings* > *New conversations*.
- **Which agents** are offered is up to the host. *Settings* > *New conversations* takes single ones
  out in this browser. An app around the page can also rename them, give them another colour,
  icon or command, and add its own (`lib/agents.ts`; TermuxPP does with `sessions.chat.agents`).
- Its **prompt** is optional, except for a quick chat. The conversation opens at once and says above
  the prompt what waits; `lib/first.svelte.ts` sends it with `whenReady`, over and
  over until the agent takes input (90 s at most), whatever is shown meanwhile. It
  goes into the prompt instead, with the reason, when the agent asks something
  first (whether to trust the folder), does not get ready, or refuses it, or by
  *Edit*. One that may have arrived is never sent again. The text is kept in the
  browser until then, so neither a closed sheet nor a reload loses it. A daemon
  that does not know `whenReady` types without looking; what it cannot confirm
  comes back into the prompt as well.
- **Resume** (`Resume.svelte`, also from New conversation) lists what the
  agents of all connected hosts recorded, open or not, or of the host whose
  menu it was opened from. Each host answers for itself, and the list goes down
  as far as all that answered have told. A conversation that was moved, or that
  a host only knows from another one, is listed once. It shows the end of the
  picked one before it is resumed. A search hides what cannot match at once,
  asks for titles and folders and then goes through the messages, five rounds
  of `messages=true` at most until one asks for older ones. One whose folder is
  gone can only be read; one that is open outside tmux asks again.
- An answer to a dialog names its `dialogId`, so it cannot reach a later one.
- **The palette** also finds what was said (`lib/said.svelte.ts`): from three
  letters on, 300 ms after the last one, it asks `/v1/history?messages=true` of
  every connected host, three rounds at most. Each host's matches come below the
  titles when it answers. An open conversation opens at the place, a closed one
  is picked in Resume. Typing on or closing the palette ends the requests.

The start page (`Harness.svelte`) is an inbox, beside the list or, on a phone,
alone:

- **A box to start a conversation** (`StartBox.svelte`), at the
  bottom, where a conversation has its message box: the prompt, the agent,
  folder and computer. The rest scrolls above it. `/` goes to it, `Enter` starts.
  The text is the same as in the New conversation sheet, which has the model and
  tmux session as well (`lib/start.svelte.ts`).
- **What needs input** (`Ask.svelte`), the longest waiting first, with its answers:
  Allow and Deny as in the list, or the choices of a single question with one
  choice (`answers` in `lib/sessions.svelte.ts`). Whatever cannot be read there
  in full, has a warning, or takes several answers is opened to answer. An answer
  names its question (`dialogId`), and all are off for a moment after the
  questions moved (`lib/asking.svelte.ts`).
- **What failed**, with the error, and **what works**, with the step that runs
  now, as it reads in the conversation, and how long it has run.
- **Latest answers**, and how each ends: all since this browser last showed that
  conversation or its terminal, with a dot, then others up to four, or six with
  nothing to answer and nothing at work. On a phone they are in the drawer.
- **Usage** of the accounts and, with several, the **computers** (not on a phone). An account that
  several computers use is there once (`accounts` in `lib/usage.ts`): the same
  agent, with a week that ends at the same time.

All of it comes with the sessions (`step`, `lastWords`); a host with an older
daemon shows the last thing said instead.

| Key | |
| --- | --- |
| `Ctrl`/`⌘` `K` | the palette: go to a conversation (what needs input first), stop or close the open one, change the theme, turn on notifications |
| `Alt` `↑` / `↓` | the conversation above or below |
| `Alt` `J` | the next conversation that waits for an answer, else the question in this one |
| `Ctrl`/`⌘` `F` | find in the open conversation; again in its field, the browser's own search |
| `Alt` `T` | the terminal of the open conversation, and back |
| `Alt` `N`, `Alt` `H` | a new conversation, resume one |
| `Alt` `V` | paste the image of the clipboard into the prompt |
| `Alt` `U` | attach files to the prompt |
| `Ctrl` `U` | in any text field: delete to the start of the line, as in a shell; `Ctrl` `Z` brings it back |
| `Ctrl` `J` | a new line in the prompt, as `Shift` `Enter` |
| `Alt` `M` | send into the running turn: the prompt, or what is queued |
| `/` | the prompt, on the start page the box to start one; `Esc` leaves it while it is empty |
| `1` to `9` | the choice of an open dialog, unless one is writing |
| `↑` / `↓` | from row to row, once one in the list has the focus; with `Shift` the row itself moves |
| `?` | these shortcuts |
| `Ctrl` `Enter` | start, in the new conversation sheet |

Notifications come when an agent needs input or is done, with a notification
while the page is hidden or closed (see [Notifications](#notifications)).
Theme, color scheme and notifications are kept per browser. Nothing moves for those who ask their system for less motion.

Agents and the programs in terminals have the icons TermuxPP gives them
(`lib/programs.ts`), an agent's in its colour from the daemon's configuration.

## Themes

![A conversation in a light theme](images/light.png)

*Settings* (the gear below the list, the menu of an empty spot, or `Ctrl`/`⌘`
`K`) has the themes with a sample of each, and light or dark. Its other parts are
the prompt box, the gestures (where there is a touch screen), how usage limits are
shown, the keys below a terminal, notifications, what is kept offline, and the
account with the connected apps. They look as Android's own settings do (Material 3): tiles
in groups, a round icon in a colour for each part, large switches, and sliders for sizes
(`RangeField.svelte`), which count once they are let go. The parts stand beside the open one; on a
phone the settings are a page of their own with a list of them first, each with what is set, and
Back goes there. A press anywhere on a tile there opens its choice (`Settings.svelte`).
*Appearance*, *Panels*, *Gestures* and *Notifications* begin with a live preview that stays in view
(`SettingsPreview.svelte`): the text at the size a slider is at, the buttons and the panel in their
places, and the last swipe that was set, which plays again when pressed.
What is chosen applies at once, and this browser keeps it. A theme is a block of variables in `app.css`:
Slate, Violet, Moss and Ember only turn the hue; *TermuxPP* has the app's own
palette (its `colors_ui.xml`), its accent for what the user wrote, its flat
prompt box with a round attach button, and Tokyo Night in terminals and logs, in
light and dark. To add one, write its block, and
its name in `lib/prefs.svelte.ts`.

Two fingers do not zoom the page: they change the size of its text, from 75% to
150% in steps of 5, and the lines wrap anew (`lib/pinch.ts`). What was between the
fingers stays there. A touchpad's pinch and the wheel with `Ctrl` do the same;
the browser's own zoom (`Ctrl` `+`) still works. *Settings* has the size as well,
and this browser keeps it. Terminals have a size of their own, and images zoom.
While it changes, the size stands at the top for 3 s, with *Reset* unless it is the
default one (`SizeHint.svelte`); in a terminal in pixels, 14 being the default.

**Fonts** (*Settings*, `lib/fonts.svelte.ts`): conversations are in a sans serif, a serif or a monospace font, or in a file of
your own (`.ttf`, `.otf`, `.woff`, `.woff2`), which stays in this browser. *Panels* has the same choice for logs, diffs and
files, and a size for their text; without one it goes with the text of the page. Terminals have their own (`--terminal-font`).

**Conversation** (*Settings* > *Appearance*):

- *Start at the top of long answers* (off at first): while you are at the end, an answer that does not fit is not
  scrolled past its beginning (`lib/follow.svelte.ts`). *Jump to latest* goes on to its end.
- *Jump to latest button*: right, center, left or hidden. It counts what came since you scrolled up.
- *Previous prompt button* (off at first), at the top or above the prompt box: *Your prompt · 3 of 7*. Each press goes one
  prompt further up, among those that are loaded. For a few seconds after it there are ticks at the right edge, one for
  each prompt, to tap or to run a finger along; a wide screen always has them.

It also says how the list on a phone shows each account's usage limits: as
text, or bars for the 5 hours, the week, both, or the pace (as it is until you
choose): the week with a
mark where an even one would be, and the points ahead (`+`) or to spare (`−`),
coloured by that. What an account does not have gives way to what it has.

## The open conversation

![A conversation with the steps of the agent unfolded](images/conversation.png)

- With a mouse the prompt has the focus when a conversation opens, and again
  after an answer.
- **Find** (`Ctrl`/`⌘` `F`, the header's menu, the palette) looks through what is
  loaded, the steps that are folded included, and starts at the latest match;
  `Enter` goes to the one before, `Shift` `Enter` to the one after. Older
  messages are loaded while nothing is found, or past the oldest match: ten
  pages of 300 items, then one has to ask for more. The bodies of steps arrive
  shortened, so of a long output only the first 600 characters are searched.
  The marks are CSS highlights (`lib/found.ts`); without them it only scrolls.
- While others wait for an answer, a small button below the prompt says how many
  and goes to the next, the longest waiting first (`lib/next.ts`). Failed ones do
  not count. Nothing moves by itself after an answer.
- An image opens in the viewer. Wheel, pinch, `+` and `-` zoom; a double click
  or double tap shows that spot at the image's real size (on a touch screen at
  least 2.5 times as large as before), and another one all of it. A finger that
  trembles still taps (`lib/zoom.ts`). Swipes and arrow keys turn the page.
- A dialog ignores presses for 600 ms after it appears, so a double tap cannot
  answer the next one, and after an answer stays off until it changes (4 s
  at most). *Stop* says *Stopping* until the state changes.
- On a phone an open dialog takes the place of the composer and the settings;
  what was written comes back. The header has no *Close*: *Manage* and the menus do.
- What the agent did between two messages is one plain line, "Ran 5 commands,
  edited 2 files (1 failed) +37 −4" (`lib/work.ts`); while it works, the line
  tells the running step. Unfolded, each step has what it was for (the agent's
  own description) and below it the command, folder or server.
- Images the agent looked at, made or sent, with the caption it gave them, stand below
  that line, folded or not. Those that only a command's output or a question names are in their step.
- Notices that follow each other stand close together; three or more fold into
  one line. Errors are never folded.
- A long prompt of one's own is cut to eight lines on a touch screen, with
  *Show more*.
- The ticks of the prompts at the right edge are one stop for `Tab`; the arrows
  walk them.

## Subagents and background commands

What runs beside the agent is counted in the list, on the cards and in the
conversation's header (`lib/tasks.ts`). There one button, the stack of layers,
has both the background tasks and the [panels](#panels): with the number of those
that run, a red dot when a panel has failed, and with a thin bar for a progress panel. It
opens one list of them, by type (panels, subagents, commands, monitors) and with a colour for each: what runs, and behind *Show 5 finished* the latest 20
tasks that ended, each with how long it took and how it ended. When there is
only one panel, it opens at once. On a phone the button goes ten minutes
after the last task has ended, unless there are panels.

- **A subagent** opens as a conversation of its own, live and read-only. It
  starts with the latest 20 messages, and those before come as one scrolls up. The
  open list reads those ahead that are likely to be opened next (what runs, then
  the latest that ended), and one that was open before shows what it had until the
  news is in (`lib/subagents.ts`).
- **A command** opens as a log, like a panel's.
- *Open* on the step that started one leads to the same place, also when the
  list has forgotten a subagent of Claude's.

Which agents offer what is in [design.md](design.md) ("Activity"). What cannot
be opened is listed without a button. A host whose daemon has no `stream` yet
shows a subagent as it was when it was opened.

**Pages by requests, news by a stream.** A browser lets only one WebSocket at a
time wait for its server, and all others to that server wait behind it. What is
to be seen at once therefore comes by a plain request, and nothing opens a
WebSocket for a host before a plain request has found it there. The gateway also
refuses one after 1.5 seconds if that host is not connected yet, and goes on
connecting.

### Saved resets

Codex and Antigravity accounts can have resets of their usage limits saved up.
Wherever the limits are shown (sidebar, start page, a conversation's
dialog, a new conversation, and beside *Limit reached*) it then says how many
there are and until when, with *Use reset*. That always asks first. The question
says which limits are refilled and which are not, as far as the agent tells, how
many are left afterwards, and it warns while no limit is reached yet. If the answer gets
lost, the page asks again for the same use; a second reset is never used for it.

Claude tells of its saved resets only in its terminal: beside *Limit reached*
there is a link to it, where `/limit-reset` shows them.

## Managing a conversation

![The dialog of a conversation: usage, model, effort, mode, window and folder](images/manage.png)

One dialog (a sheet from below on a phone) has all one can do to a
conversation: rename it, or give it the agent's own title back; pin it; open its
terminal; stop the agent while it works; [move](#moving-conversations) it;
switch model, effort and permission mode; close it. It also says what is known about
it: its state and since when, the usage limits of its account with the pace of
the week, how full the context is, when it started, how many messages and steps
it has, its tokens and cost as far as the agent reports
them, what runs in the background, and its folder.

The name is the one you gave it, else the topic its agent set with
`tmux-harness topic`, else the agent's own title
([design.md](design.md#topics)). The pencil beside the name renames it. The dialog opens from the name or the tmux window at the top of a conversation, with
*Manage* or *Rename* in the context menu, with `m` on a focused row, and from the palette.

## Your own order

Rows of the sidebar drag to another place: with a mouse at once, with a finger
after holding it for 0.4 s. Held and let go without moving, a finger gets the
menu instead. A conversation stays in the group of its state, and pinned ones
among themselves (`lib/reorder.svelte.ts`, `lib/order.ts`).

- **Conversations** keep their place in all browsers and after a restart, as
  their daemon has it (`rank`, see [Names and pins](design.md#names-and-pins)),
  and take it along to other groups. One without a place is sorted by time: before
  the others, or after them among those that wait or work. A host with an older
  daemon cannot keep it, and a note says so.
- **Terminals** are in an order of their own in each browser; tmux does not know.
- While a row is held the list stands still: what changed shows when it is let go.
- *Sort by time* in the menu of a conversation undoes it.

## Moving conversations

A conversation's tmux window can be reordered, and taken into another tmux
session of its host, with all other windows of its panes:

- **By dragging** a row onto its name (on the start page with a finger as well, after a long
  press). The other tmux sessions of its host are offered below, to move to
  their end; `Esc` cancels.
- ***Move*** in the [dialog that manages it](#managing-a-conversation) has the
  tmux sessions, and first, left, right and last within its own. *Move to
  another tmux session* in the palette leads straight there.

### To another computer

With [other hosts](#other-hosts), *Move* begins with them. A conversation
goes there whole: what the agent recorded, subagents included, its scratch
folder, and the folders below `~/.cache/agents/` that it works with, all to the
same place. It opens in a new tmux window, in the tmux session of the same name
if there is one, with the same model. Only once it runs there does the old
window close; until then nothing is lost when something fails.

What the project over there lacks of git goes along too: commits, pushed or not, and
changed, new and deleted files that are not committed. What git ignores stays.
The dialog lists it, with a switch to leave it here. Nothing changes in the folder
here, and nothing is lost over there:

| The project's folder | What happens |
| --- | --- |
| is there and has it all | it moves at once |
| is there, but lacks something | says what goes along and asks first |
| is there, and has changes of its own, other commits or another branch | stays as it is; the dialog says so, and what stays here |
| is not there, and is a git repository with a remote | offers to clone it to the same path, on the same branch, with what is not pushed |
| is not there otherwise | does not move, and says why |

It also asks first when background commands or subagents run, which end, and it
names folders of more than 256 MiB that go along, with their size. While
the agent works or waits for an answer, the move waits for the end of the
turn. Should the conversation go on here all the same while it is copied, the
copy is closed again and the move starts over.

How far it is shows at the conversation and nowhere else: as a bar in its row,
on the start page and in the sidebar, and as a banner above its chat and its
terminal (`MoveBar.svelte`), with the step, how much is copied of how much, the
speed and the time left. The first line of its tmux window says the same. *Cancel* in
the banner works until the old one closes. A note at the end leads to it.

Until the turn ends, the conversation takes no new prompts and no other
switches, but what the agent asks can still be answered, and it can be stopped.
From then on it is read-only, also in tmux, so that nothing is said that would
stay behind. Queued prompts and the draft of this page go along.

An agent that asks over there whether to trust the project's folder gets a yes from
the move, as the conversation ran in it here. Anything else it asks first is the
user's: *Answer* leads to it, and the old conversation stays until it has its
answer.

A move that fails says why at the conversation, with the last lines of an agent
that ended, and has *Retry*. What it had put over there is taken away, also from the project.

Back from the other computer, a conversation finds the changes that it had taken
along still lying here. They make way for the newer ones, unless somebody went on
with them here ([The project's git state](design.md#the-projects-git-state)).

The gateway carries it, not the page: a phone that loses its connection does
not stop it, and every client sees it. It goes on by itself after a restart of
the gateway or of either daemon, from the step it was in. Both hosts need a
daemon that knows how, else it is refused before anything is copied
([Moving to another host](design.md#moving-to-another-host)).

The *Resume* dialog says of the copy that stays that the conversation was moved.

Conversations without a window move too (`SendAway.svelte`), and nothing is
started for it on either side:

- one on the shelf: *Move to another host* in its menu. It
  lands on the shelf there with its name, pin and last words, and leaves the one
  here once it is safely there.
- one in the *Resume* dialog: *Move* beside *Resume*. It is in the *Resume* dialog
  there afterwards, or opens there with *Open after moving*.

Their progress is on their entry, with *Cancel* in its menu or its banner. They
cannot be opened here meanwhile. Both hosts need a daemon that knows this.

### When it is refused

The new order shows at once. When the daemon refuses (see [Moving a
window](design.md#moving-a-window)), it goes back and a note says why.

## Context menus

Right click, the Menu key or `Shift` `F10`, or a long press on a touch screen
(a sheet from below on a phone) opens a menu for what is there:

| On | It offers |
| --- | --- |
| a conversation: its row, card or header | open (also in a new tab, or its terminal), pin, rename, [manage](#managing-a-conversation), model, permission mode, copy title, directory or link, stop while it works, close; *Allow* and *Deny* with the command, where the list offers them |
| a terminal's row | open, copy directory or link, a new terminal, close |
| the room around them, a host's connector | new conversation or terminal, resume; notifications, settings |
| a message, a code block, a tool step, a link | copy it (an answer as Markdown or plain text), put a prompt into the composer again, expand or collapse |
| an account's usage limits | new conversation with that agent, resume one, how usage is shown |
| an image, a panel, an attachment | viewer, copy, download; open, stop, remove (asked twice while it runs); remove, retry |
| a terminal with a selection (`Shift` drag where tmux takes the mouse) | copy, paste |

The browser's own menu stays in text fields, on a selection ours has nothing
for, in a terminal without one, and always with `Shift` held. On a touch screen
holding the text of a message (`data-text`) selects it, as anywhere else. The
menu that comes with it is the system's, which a page cannot add to; so *Quote* and
*More*, which opens the menu of the message, stand below the selected text, past
the handles, or above that menu where there is no room.
*Quote* puts the paragraph that was pressed into the prompt as a Markdown quote,
or what is selected (`QuoteButton.svelte`, `Alt` `Q`).
A finger's menu is shorter: no *Open* (a tap does that), and what copies is
behind *Copy…*.

A menu holds what was there when it opened; an answer from it names its
`dialogId` like every other. The places give their items with
`{@attach context(...)}` (`lib/menu.svelte.ts`), and the lists are in
`lib/menus.ts`.

A field with a few values to choose from (`Select.svelte`: agent, folder,
computer, model, tmux session) opens in the same menu, below it or, without
room there, above it, and on a phone as the sheet. No `<select>`: the browser's
list does not take the page's looks.

A press outside of a dialog closes it, whichever it is (`lib/outside.ts`).

## Model, mode and usage

In the prompt box, or under it with the compact one: the model by the name
people use (`gemini-4-neon-medium` is *Gemini 4 Neon*, the id is in the
tooltip), the reasoning effort, how full the context is and
the account's usage limits (inside the box only the worst one, once it is a
warning; narrow phones drop the numbers first). Model and effort are switched
there, the permission mode in the [conversation's dialog](#managing-a-conversation),
and all three from the palette or the conversation's menu, as far as the daemon
can:

| Agent | Model and effort | Mode |
| --- | --- | --- |
| Claude Code | any time, also while it works | while idle (the picker says so), those in its Shift-Tab cycle |
| Codex | with the app-server, any time, for the next turn | with the app-server, all but Auto |
| OpenCode | with its server | shown only |
| Antigravity | any time, also while it works | no |

The effort picker is a slider over the levels of the current model; a model without any
has no picker. A new model or effort is marked `next:` until the agent reports
it. When it has not after a whole turn that began later, the mark goes, and for an
effort a message says that the agent still runs with the old one. A refused switch
says why. A mode is chosen once a conversation runs
(`sessions/new` takes a model only).

The start page shows the limits of each host's
accounts. They are asked once when a host's events connect and then follow
`usage.updated`; the page polls nothing.

## Notifications

With notifications on, a browser is told when an agent asks, fails or is done, also
while the page is closed or the system has put the app to sleep. Turning them
on subscribes the browser at its maker's push service (Google, Mozilla,
Apple or Microsoft) and tells the gateway; turning them off ends both. *Settings*
says whether that works here and sends a test. On an iPhone or iPad the page
has to be on the home screen first.

- **Who learns what.** The gateway encrypts each notice for the browser (RFC
  8291), so the push service sees that and when one is sent, and about how long
  it is. The notice names the conversation and says what it asks or said last;
  a system may show that on a locked screen.
- **When.** The rules are those of the sound. A state that is over within a moment is
  not told, nor what happened before the gateway started to listen or more than
  an hour ago. A newer notice of a conversation replaces an older one, also one
  the push service still holds, for up to a day. A page that is looked at rings
  by itself, so nothing is shown then.
- **Allow and Deny** are in the notice where the list has them, with the whole
  command. They answer that very question: if it was answered meanwhile, or
  the sign-in has ended, nothing is sent and the conversation opens. Some
  systems let one press them while the screen is locked.
- **Until when.** A subscription belongs to the sign-in that made it. It ends
  with *Sign out*, and with a last notice when the sign-in runs out; the page
  subscribes anew once one has signed in again.

While a browser is subscribed the gateway follows all hosts, as it does for an
open page; with none it does nothing. The key that signs the notices and the
subscriptions are in `push.json` in the state directory (0600). Without a state
directory there is no push, and notifications work only while the page runs. The
gateway calls no address but those of the four push services, over HTTPS.

## Installing

The page is an installable app (PWA): from the browser's menu, or *Install as
an app* in the palette where the browser offers it. It needs HTTPS (or
`localhost`).

- **Without a network** it still starts, shows what it kept and takes prompts:
  see [Without a network](#without-a-network). The service worker (`src/sw.js`)
  keeps the page and the files its last load used. The page itself comes from
  the network first, for updates and for the sign-in. When that takes longer than
  400 ms, the kept page comes up, and what the server sends later is kept for
  the next time. Chromium gets the kept files without waking the worker.
- **While it loads** the logo is there (`index.html`), in the colours chosen last
  (`src/look.js`), and fades once the page runs. The list kept last is shown when the
  server has not sent one after 1.5 s.
- **After an update** a page that stayed open goes on. The terminal, a file of
  its own (`lib/ahead.ts`), is loaded with the page, as a server only has the
  files of its own version. When it is missing all the same, an old page loads
  anew by itself, unless something unfinished is open; then it offers a
  *Reload*.
- **Notifications** go through the service worker, the only way on Android, and
  a click opens the conversation. They need notifications on, and also come while
  the page is closed: see [Notifications](#notifications).
- **From other apps**: on Android the installed app is in the share menu, for
  files (a screenshot, say) and text. The page asks for the conversation and
  puts it into its prompt; nothing is sent. Text goes in as a quote, a link as it is;
  *Add as quote* switches that. The service worker keeps it until then. An app installed before this gets the entry when Chrome updates it,
  which can take a day, or when it is installed anew.
- **The icon** carries the number of conversations that need the user, where
  the system shows badges, and has shortcuts to a new conversation and the
  history.

On Android there is also [an app](android.md) around the page, with Quote in the system's menu for selected text,
the sidebar on the edge, voice typing that can stay on the phone, notifications without a browser, a widget and a lock.

## Without a network

The same goes for a server that is down or restarts: a proxy's error page (502 and
the like) counts as no answer, and is never shown.

- **Prompts wait in the browser.** Each prompt is stored (IndexedDB, with its
  files) before it is sent, and removed once the daemon has it. Without a
  connection it says *Sends when back online* and can be edited;
  the prompts of a conversation go out in order, also after a reload. While the
  agent asks something they wait for the answer. With the page closed the
  service worker sends them where the browser has Background Sync (Chromium,
  so Chrome on Android); elsewhere they go out when the page is opened.
- **Files hold nothing up.** They go up as soon as they are chosen, but a prompt
  can be sent before that is done or when it did not work: the outbox takes them
  along. Only a file that the server refuses (too large) has to be removed first.
- **New conversations wait too** (`lib/starts.svelte.ts`, `lib/launch.ts`). Without
  a connection *Start* puts them on the start page under *Waiting to start*, where
  they can be edited or discarded, and they start with their prompt once their
  computer answers, one after the other, while the page is open. The agents to
  choose from are those the computer had last. Each has an `operationId`, so a
  start whose answer got lost opens no second agent. One whose folder is gone
  by then is not started. The list is in the local storage.
- **Once only.** A send carries an id that the daemon knows for an hour
  ([design.md](design.md), "Sending twice"). When the answer got lost, the page
  asks about the id before it sends again. When too much time has passed to
  know, it says so and leaves *Send again* or *Dismiss* to the user.
- **Conversations and images to read.** The browser keeps the list, and the end
  of the 40 conversations opened or finished last, with their images (up to
  10 MB each, 200 MB together). Those that finish while the page is visible are
  fetched without being opened. A banner (`Away.svelte`) says that the connection
  is gone, and from when the kept state is.
- *Save recent conversations* in the settings
  turns the second part off and deletes what was kept. Signing out, or signing
  in as somebody else, deletes everything, unsent prompts too; the page asks
  first if there are any.

## The composer

![A new conversation: its prompt, agent, folder, computer and model](images/new.png)

The prompt box has two layouts, chosen in *Settings* (*Prompt box*): *Traditional*
has the text on top and below it, in the same box, attach, model, effort, mode,
context, voice and send in one row; *Compact* is one line of attach, text, voice
and send, with the settings of the agent under it.

The compact one has the look and measures of TermuxPP's prompt: a flat pill. In
both the messages go on behind the round top. The microphone is there while nothing is
written: see [voice typing](#voice-typing).

**Completions.** `@` at the start of a word lists files of the conversation's
working directory, a `/` at the start of the prompt its commands and skills, a
`/` further in (and Codex's `$`) skills only. `↑` `↓` choose, `Tab` or `Enter`
insert what the daemon says the agent understands, `Esc` closes. `Enter` sends
when no list is open, and when the word is complete already.

**A draft in the terminal** that somebody has typed there and not sent holds a
prompt up: it is shown, and *Replace draft and send* sends the prompt over it. What
was erased can be copied from the notice that follows. A prompt that had waited in
the browser says so under itself, with the same choice.

**Files** are attached with the paperclip, dropped onto the conversation or
pasted. Dropped onto a row or a question, they are
attached to that conversation, which opens. Chrome on Android offers the images
of the keyboard (its clipboard, stickers) only to a `contenteditable` element, so
there the prompt is one, read as plain text (`lib/rich.ts`). Chrome 159 to 162
have that switched off, unless `chrome://flags/#enable-android-media-insertion`
is on; the share menu (see *Installing*) and the [Android app](android.md) need no flag. An iPhone's text
field takes text only: there the `+` also has *Paste image*. A file dropped anywhere else is
ignored. They are uploaded at once, three at a time, and go with the next
prompt; up to 20, of 250 MiB each. A click on an image opens it, before it is sent and while it waits
in the agent's queue as well (`lib/queued.ts` keeps it for that). Until it goes out, *Edit* there
draws lines (`D`), rectangles (`R`) and arrows (`A`) on it, or crops it (`C`; `Annotate.svelte`); the result
is uploaded in its place, in the image's own size. *Edit* on any other image of the
conversation (`E`) leaves that one as it is and attaches the result to the prompt being written,
without sending it. They stay with their conversation while
others are shown, but not over a reload, which the text of the prompt does.
Before the page uploads a photo (`lib/photo.ts`; both can be turned off in the settings, *Prompt box*):

- *Resize large photos*: one of more than 2048 pixels a side becomes a JPEG of that size.
  Screenshots (PNG), GIFs and what the browser cannot read stay as they are.
- *Remove photo metadata*: a JPEG loses these. The picture itself stays as it
  is, bit for bit, and which way up it goes.

Thumbnails are `data:` URLs drawn in the page, so the policy is as before.
The gateway streams an upload through and holds it to the same limit; a reverse
proxy in front must allow that too (nginx: `client_max_body_size 250m`, and
`proxy_request_buffering off` so that progress means something).

## Voice typing

A tap on the microphone starts it, and pauses do not end it. The words appear in the prompt where the caret was, those
that may still change in a quieter colour. The bar that takes the place of the buttons shows how loud it hears you, the time
and the language, which a press changes, and has three ways out: *Cancel* (`Esc`) leaves the prompt as it was, *Done* leaves
the words in it to be checked, *Send* (`Enter`) sends them. Typing goes on behind the last word. After 20 seconds of silence it is
done by itself.

Held, the microphone listens until you let go; the words stay to be checked, and a finger that slides away from it drops
them. Nothing is sent by itself, unless *Send automatically* is on in *Settings* (*Voice typing*). There are also the
languages (those of the device, if nothing is chosen) and a switch for all of it.

In a browser it is the browser's speech recognition, where there is one (Chrome sends the sound to Google; Firefox has none). The
[Android app](android.md#voice-typing) has more: it can stay on the phone.

A server with [speech to text](speech.md) of its own adds a choice to the settings, *Speech recognition*:

- **This browser** (*This phone* in the app), the default: nothing is sent to your server.
- **Your server**, and nothing else. Works in Firefox too. If it is not available, voice typing says so.
- **Automatic**: your server, or this browser or phone if it does not answer within 2.5 seconds.

Your server detects which of your languages you speak, and gets names from the conversation for their spelling.

## Terminals

![A tmux window as a terminal](images/terminal.png)

A terminal is a tmux client of its own: the gateway runs `tmux` in a
pseudo-terminal and passes the bytes over a WebSocket to xterm.js.

- **It is a client of your own session**, like any other terminal attached to
  it: no session is made for it. Opening a window here therefore selects it for
  the other clients of that session too, and the page follows when one of them
  goes elsewhere. Closing the page only detaches.
- **Its size counts** like that of any client, so with tmux's `window-size
  latest` the window has the size of the terminal used last: that of a phone
  as soon as it opens there, and the old one again when the computer is used.
  Switched off with *Fit window*, the client is `ignore-size`: the window keeps
  the size its other clients give it. The page remembers the choice.
- **Images** are shown: Sixel, which tmux handles itself, and with tmux's
  `allow-passthrough on` kitty's graphics protocol (`kitten icat`, `timg`;
  `lib/graphics.ts`) and iTerm2's, from programs that send it through tmux
  (`timg -pi` does not). Of an animation the first frame is shown. tmux forgets
  a Sixel when the window's size changes, also its height, and paints the text
  only; kitty's stay. After the page is loaded again, kitty's come back when the
  program draws them anew, as in any terminal. mosh carries no images
  (`--mosh`).
- **A new terminal** starts in the home directory, with the `PATH` of the tmux
  server: tmux would take that of the client opening it, a service here.
- **Closing one** (its menu, its header, `Ctrl` `K`) ends its tmux window with all
  that runs there. The page asks first and names the program; when that is another
  one by the time of the answer, nothing is closed and it asks again. Agents'
  windows are closed with their conversation.
- **The font** is the page's own monospace, or the files given with
  `--terminal-font`. They are served to who is signed in only, and are not kept
  for the start without a network. Icons of a [Nerd Font](https://www.nerdfonts.com)
  that it lacks come from the page, in the chat as well
  (`web/src/fonts`); a browser loads them once there is one to show.
- **Chat and terminal** of an agent's window are two views of the same thing:
  the button at the end of the header, or `Alt` `T`, goes from one to the other. It
  has the icon of the one it goes to.
- **What a terminal needs is there before it is asked for** (`lib/ready.ts`). Most of
  the time until its first text went into the WebSocket, which takes four or five
  round trips, and into the font. In a browser that has opened a terminal before, an
  open conversation therefore loads the code and the font after a second and makes a
  connection with `wait=true`. It is not a client of tmux: the gateway attaches one
  only when the page sends `start` with the size, so no window changes its size.
  The gateway ends an unused one after 50 s, and the page makes another only while
  one scrolls, types or moves the pointer. With the browser's data saver on, nothing
  is loaded ahead. A press on the button makes a connection too, if there is none.
- Of the user's font a terminal waits for the regular face only, and not longer than
  0.3 s. The others follow once it is live.
- tmux does not say which window a client shows. The gateway looks (one tmux
  command) at most every 2 s, and only after the terminal was drawn on. The
  same command tells the columns of window and client, and whether the pane is
  in its history.
- The client writes its name and process to a server option
  (`@harness_web_…`), so that the gateway can tell it from the others. The
  option goes with the connection. A browser that says nothing for 90 s is
  taken for gone.
- After a lost connection the page attaches again without selecting a window.
  The same goes for a terminal on another host whose SSH connection ends (`ssh`
  exits with 255). A client that was detached is not brought back unasked.
- What is copied in tmux (OSC 52) lands in the browser's clipboard. Programs
  cannot read the clipboard. `Ctrl` `Shift` `C` copies the selection.
- On Android the field says it is for an e-mail address: the only kind for which
  Gboard neither corrects nor suggests other words and still has all keys. So
  there is an `@` where the comma was; the comma is on the page with symbols.
- **A blank terminal:** once for each connection the page looks whether the text
  that arrived is also on the screen. If not, it opens the terminal again without
  WebGL, and the gateway logs `a terminal stayed blank` with the host and the
  reason: `Silent` (no output arrived), `Undrawn` (xterm.js did not draw) or
  `Unpainted` (the GPU's picture is empty).
- When tmux on another host does not answer, the gateway asks over the shared ssh
  connection and gives it up after 5 seconds without an answer, so that a host
  that changed its network is back sooner than ssh would notice (45 seconds).
- The page's shortcuts are off while a terminal has the keyboard, but for
  `Alt` `T` (the chat) and `Ctrl` `Shift` `Space` (the palette).
- A window wider than the terminal shows its left part only. The page says how
  many columns are shown, with a button for *Fit window*.
- After scrolling back, a round button leaves tmux's history.
- Scrolling goes line by line: the page says by how many, once a frame, and the
  gateway scrolls the history of the pane under the pointer by as many. A turn of
  the wheel would be five lines to tmux. A program that takes the wheel itself gets
  one turn for three lines.

On a touch screen:

- A drag scrolls, with a swing, two fingers change the size of the text, and a long press
  opens *Select text*: the visible screen as text, to select from or copy whole.
- Rows of keys have what the keyboard lacks. They look and work as TermuxPP's
  and stay as they are while the keyboard is up. A key brings up no keyboard;
  opening a terminal does, as it has the focus then.
  *Terminal options* has Paste, and a way to change the keys.

### Keys on a touch screen

They are described as TermuxPP's `extra-keys.keys`, a list of rows. What
*Settings* keeps in a browser goes before the file of `--terminal-keys`, and
that before TermuxPP's default two rows. *Settings* edits them key by key, or all of
them under *JSON*, in colour and with the line that is wrong. The file has that
list, or an object:

```json
{"keys": [["ESC", {"key": "CTRL", "hold": "SHIFT"}, {"key": "|", "double-tap": "/", "menu": ["~", {"key": "-", "default": true}]}],
          ["TAB", {"macro": "CTRL c", "display": "^C"}, {"key": "HOME", "hold": {"action": "open-palette"}}]],
 "swipe": {"left": {"action": "next-tmux-window"}, "right": {"action": "previous-tmux-window"}}}
```

- A key is its name or an object with `key`, `macro` or `action`, and
  `display` for its label. `""` is a gap. Besides, a key can have `hold`,
  `popup` (swipe up), `double-tap`, `triple-tap`, `fling-left`, `fling-right`,
  `fling-down`, `menu` (long press, slide, lift; `default` is the item above the
  key), `hint`, `hint-mode`, `text-color` and `background-color`.
- `CTRL`, `ALT` and `SHIFT` hold for the next key; tapped twice or long they
  are locked until the next tap. Arrows, `PGUP`, `PGDN`, `BKSP` and `DEL` go on
  while they are held, unless a long press has another use.
- `PREFIX` (here only) is tmux's prefix, and hidden when that is no key that can
  be sent. `PASTE`, `KEYBOARD` and `DRAWER` (the list) work as in TermuxPP.
- `swipe` is a swipe along the rows.
- The actions are those in `lib/extrakeys.ts`. Others of TermuxPP, `command` and
  `FN` are left out, and *Settings* names them.

| Route | |
| --- | --- |
| `GET /term/windows` | all windows. tmux tells of no changes without a client, so the page asks when it has a reason to |
| `POST /term/windows` | `{"session": "$0"}`: a new window with a shell |
| `POST /term/{window}/close` | `{"command": "zsh", "panes": 1}`: closes it, unless something else runs there by now (409) |
| `GET /term/{window}/ws?cols=&rows=&width=&height=` | binary messages are keys and output; `{"resize": {"cols", "rows", "width", "height"}}` (the last two in pixels, for images; may be left out), `{"fit": true}`, `{"bottom": true}` (leave the history) and `{"next": true}` (the session's next window, `false`: the one before) are text. From the gateway: `{"window": "@3"}`, what is shown now; `{"view": {"cols", "shown", "mode"}}`, the columns of window and client and whether the pane is in its history; `{"prefix": "C-b"}`, the session's, once. `fit=true`: the size counts from the start; `again=true`: leave the session at the window it shows |

## Tests

`npm run check` and `npm test` check the page, and `scripts/web-e2e/run.sh`
drives all of it in a browser against a stub agent. Its parts run side by
side, about two minutes in all; `ONLY="move menus"` runs just those. In CI
the parts are spread over several jobs; a failed one keeps its screenshots and
logs as an artifact.

The pictures on this page are made by `scripts/web-e2e/shots.py`, which answers
all requests of the page itself, with invented computers and conversations.

## Panels

The panes an agent opens beside its own (see [design.md](design.md#panels))
are in the list behind the header's button, together with the background tasks: a log with a dot while it runs, a
progress panel with its count and running step. They open
one at a time: beside the conversation when the view is wide enough (52 rem),
else as a bottom sheet over it. The edge between them drags (or takes the arrow
keys) and the width is kept.

The sheet opens at a bit more than half the height and dims what is behind it.
Its bar or header pulls it up for the full height, and down to half or away;
a tap on the bar switches between the two heights. What decides is where the
swipe was heading (`lib/sheet.ts`; TermuxPP has the same rule). A tap beside
it, Escape and on a phone the system's back hide it, too. The arrow in
its header goes back to the list. One cannot write while it is open, and when the
agent asks something it hides by itself.

*Settings* > *Panels* has two more places for where there is no room beside the conversation: *Above the prompt* and *Below the
header*. The panel then takes a part of the height instead of lying over the conversation, so that both can be read and the
prompt box stays in reach. The other panels are tabs in its header, its edge sizes it (this browser remembers how high), and
a keyboard that leaves no room for it hides it meanwhile.

What runs or has failed comes first in the list.

- **Log:** the live stream in its colours, dark in both schemes as the terminal.
  It follows its end until one scrolls up. Its text gets a little smaller where the
  width of the pane fits then; longer lines wrap, except in tables and trees drawn
  with lines, which scroll sideways. The stream is open only while the
  panel is shown, and reconnects.
- **Progress:** the steps with their times and the time left (by the browser's
  clock, so a skewed one shows).
- **Diff, image, file:** fetched when shown and when the source changes; a file
  is highlighted in the page, with its named line marked. A
  diff's long lines wrap or scroll; they wrap on a phone until told otherwise.

The header has one button that ends something, and beside the conversation an
**X** that only hides the panel. The first is **Stop** while a log runs (Ctrl-C, asked again; its output stays), else
**Remove**, which closes the panel's pane. The context menu can also stop and
remove a running one at once. The gateway passes `content`, `stream`, `stop` and `close` of
`/v1/panels/{pane}`; for another host under `/h/HOST`, like all else.
