# Android app

A small app around the [web UI](web.md): the page is the server's own, so what is new there is in the app
without an update of it. The app adds what a browser does not let a page do:

- **Quote** in Android's own menu for selected text, before Copy.
- **The left edge**: a pull from the middle of it opens the sidebar. Android gives an app 200 dp of the height of
  an edge; everywhere else on it a swipe is Back, as always.
- **Back** closes the dialog on top, then goes back in the page, then leaves the app, which stays as it is.
- **Sharing** text and files from other apps into a conversation, without waiting for Chrome to make the entry.
- **[Attaching](#attaching)** from a sheet with the latest photos and videos and the camera.
- **Images from the keyboard** (its clipboard, stickers, GIFs) and *Paste* in Android's menu [attach](#attaching) them.
- **[Voice typing](#voice-typing)** that listens through pauses, on the phone itself where it can, which WebView has none of.
- **[Notifications](#notifications)** with Allow, Deny and Reply, also while the app is closed.
- **[Updates](#updates)** of itself from this project's releases, with Shizuku without a question.
- A [lock](#the-apps-settings), a widget, a tile, and the latest conversations in the launcher and when sharing.
- Its own window and icon, no address bar, and no browser that forgets the page.

At the first start it asks for the address of the server. It connects over HTTPS only, to a certificate that
Android trusts.

## What a browser does better

- Copying a **picture** to the clipboard, and opening a picture in another tab.
- Servers behind another login than the gateway's own OpenID Connect (a proxy's page, HTTP basic), with a
  private certificate authority, or below a path.

## Setting up the server

The browser signs in for the app, and the gateway has to allow that: `--app-sign-in`, next to
`--oidc-issuer` (NixOS: `services.tmux-harness.web.appSignIn = true`). It is off by default, and then
`/auth/app` signs nobody in. A load balancer needs nothing for it; with [two gateways](web.md#two-gateways) either
of them can finish what the other began.

## Signing in

A WebView is no place for a password: the app around it could read it, and passkeys and password managers
work badly there. So the app never shows the provider's page:

1. The app makes a random secret, the *verifier* (32 bytes), and opens `/auth/app?challenge=…` in the browser: an
   [Auth Tab](https://developer.android.com/reference/androidx/browser/auth/AuthTabIntent), or a Custom Tab where
   the browser is older. The challenge is the verifier's SHA-256.
2. The gateway sends the browser to the provider, with the same checks as for the page (state, nonce, PKCE,
   group). It does so also if the browser is signed in: no session can make another one.
3. Back from there, a page asks whether to sign in to the app, and says what that can do. Only a press on its button goes on.
   The browser itself gets no session.
4. The button hands the app a code, through `dev.pschmitt.tmuxharness:/signed-in?code=…`. It is sealed with the
   gateway's session key, holds the user and the challenge, and is good for two minutes.
5. The app sends code and verifier to `POST /auth/app/session` and gets the session cookie, the same as a
   browser has: `Secure`, `HttpOnly`, 30 days unless `--session-days` says otherwise. It goes into the WebView's cookie store.

[TermuxPP](https://github.com/pschmitt/termuxpp) can show the page as well and signs in the same way, with
`/auth/app?challenge=…&app=termuxpp`: the code then goes to `dev.pschmitt.termux:/signed-in`. The gateway knows these two
apps by name and hands a code to no other address.

### What could go wrong

| Threat | What stands against it |
|---|---|
| Another app claims the scheme and gets the code | The code is worth nothing without the verifier, which only goes to the server. With an Auth Tab the browser gives the code to the app that asked, and to no other |
| The code is used twice | Each gateway takes one once. The other of two would take it again, but only with the verifier |
| A page or app starts a sign-in of its own, and hopes for a press on the button | The page says to go on only if one has just started this in the app; the code goes to the app with this scheme. **This is the weakest point**: an app that claims the scheme *and* starts the sign-in has the verifier. It takes a malicious app on the phone and a person who signs in to it. Leave `--app-sign-in` off where that is not acceptable |
| Somebody hands the app a code of theirs, so that one works in their account | The app takes a code only while it waits for one, and theirs does not fit its verifier |
| Addresses end up in logs and histories | What is in them is the challenge and a code that has expired or was used. The code names the user, readable to who has it; the session and the verifier are never in an address |
| The phone is lost | As with a browser: a session ends after `--session-days` (30), and all end with a new session key |
| Somebody finds the phone and answers an agent from a notification | Android asks for the phone's lock first. Answers can be switched off, and are with the app's own lock |
| The token for notifications gets out | It is encrypted in the phone's keystore, and in no address or log. It can do what the page can, as that of any connected app, and is ended in the page's settings |
| Another app opens one of the app's screens or conversations | It can only open them: nothing is sent, answered or switched by that |
| A backup takes the session along | The app is not in backups or transfers to a new phone |

The session's rules are those of the page: requests from other origins are refused, `POST` needs the gateway's
own `Origin`, and a user who is not allowed does not get in.

## The app and the page

- The page and the app talk over `window.tmuxHarnessApp`, a line that WebView gives to the server's origin only,
  and of which the app hears the main frame only. A handful of messages go over it (`Message.kt`,
  `lib/native.svelte.ts`): what is selected, what colour the bars get, Back, voice typing, what was shared, the bell, the
  latest conversations, and whether something is open that an update would end. None of them reads a file or starts a program. The page knows the app by this line, not by the user agent, and in a
  browser nothing changes.
- Nothing but the server's own origin loads in the app. Other links open in the browser; schemes that are not for
  the web open nothing.
- No access to files or content providers, no mixed content, no cleartext, no remote debugging in a release. A
  certificate that does not hold is an error without a way past it.
- What other apps share is read at once and given to the page, at most 100 MB and 20 files. A share of the app's
  own files is refused.

Permissions that Android asks for: the microphone at the first dictation, notifications when they are switched on, and
photos and videos when somebody presses *Allow access* where files are [attached](#attaching).
Without a question it has the internet, the state of the network, vibration, a service in the foreground and the
start with the phone (both only used for notifications), the wish to install an [update](#updates), for which Android asks
each time, and fingerprint and face for the lock, of which it hears
only yes or no. The page itself can only have the microphone, for speech recognition [on your own
server](web.md#voice-typing) if you chose that, and never the camera. What is said stays on the phone where the phone can write it down; see [voice typing](#voice-typing).

## Voice typing

The page has the bar, the words and the [settings](web.md#voice-typing); the app has the microphone and the recognizer.

| *On-device recognition* | The phone | What listens |
| --- | --- | --- |
| on (as it comes) | has Gemini Nano for the language (Pixel 10 and newer) | Gemini Nano, by Google's ML Kit; if it fails, Android's on-device recognizer, which gets the unfinished sentence once more |
| on | has the language in Android's on-device recognizer | that one |
| on | could have the language, but its model is not there | nothing. The page says so, with the way to the download, and offers the default recognizer for this once |
| any | has no recognition of its own | Android's default recognizer; the settings say that in place of the switch |
| off | any | Android's default recognizer, which may send what is said to its maker, mostly Google |

- While it is on, nothing goes to the default recognizer unless somebody presses for it. A model is only downloaded after a
  press as well, and Android asks once more, with its size.
- ML Kit keeps what is said on the phone, but sends Google figures about its use. *Gemini Nano* in the settings switches it off. It is not
  free software and only in this app, not in the library: `gradle -PmlKit=false` builds the app without it.
- From Android 13 on the app records by itself and hands the sound to the recognizer. So there are no beeps, a Bluetooth
  headset's microphone works, and what was not understood yet is played to the next go or the next recognizer. At most half a
  minute of it is kept, in memory only. Before Android 13 the recognizer has the microphone, and a word can get lost where it starts again.
- It ends after 20 seconds of silence, when the app leaves the screen, and when a call or another app takes the sound.
  Other sound pauses meanwhile, and the screen stays on.

Measured with sentences that a machine spoke, on Android 15 with Google's recognizers:

| | On the device (Android) | Default (Google's servers) |
| --- | --- | --- |
| Punctuation and capitals | yes | no |
| German and English in turn | yes, with both models there and a pause of some 2 s between them; without a pause the sentence is lost | no, only the language asked for |
| German with English words ("den Gateway neu deployen") | mostly right | not measured |
| Names given along ("kanidm") | makes no difference | makes no difference |

As the names make no difference to the recognizers, the page puts those that it knows into the text by itself, where they only
differ in spaces, hyphens and capitals: "tmux harness" becomes `tmux-harness`. Gemini Nano takes one language at a time, so the
button in the bar changes it.

### In other apps

Everything between the page and Android is a library, `android/shell`: the WebView with its rules, the sign-in, the
line to the page, Quote, the edge, Back, sharing, voice typing, images from the keyboard and the attach sheet. The app around it has the rest:
its settings, the lock, notifications, the widget and updates. [TermuxPP](https://github.com/pschmitt/termuxpp) shows the
page with the same library.

- An app makes a `HarnessShell` in a `ViewGroup` of its own and tells it in an `Around` who it is and what it does by
  itself. The rules above hold there as well: no app can loosen them, and what the page can ask for is what `Around` has.
- An app can bring a recognizer of its own (`voice`, an `OwnRecognizer`) that is asked before Android's. For voice typing its
  manifest needs `RECORD_AUDIO` and `MODIFY_AUDIO_SETTINGS`; without the second one a headset's microphone is not used.
- An app with terminals of its own says so (`terminals`). The page's terminal button then asks it first for the tmux window
  (`terminal`, with the host and tmux's id of the window, and nothing else), and shows its own if the app has none.
- An app can say how the page should look and work there (`wishes`, `lib/wishes.svelte.ts`: theme, size of the text, fonts,
  prompt box, colours, swipes, buttons, panels, the agents of new conversations and more). What was changed last counts, there
  or in the page's settings.
- Where the wishes say `own` for a font, the page asks for its file (`font`, for conversations or for panels and nothing else).
  Where they say `app` for a swipe, the app hears of it (`swiped`) and does what it wants.
- The page says how many prompts wait in it (`waiting`), so that the app does not drop it before they are sent.
- **While the page loads** the shell shows the logo on the page's last ground (`Loading.kt`): nothing for the first 150 ms,
  then for 400 ms at least, until the page says that it has drawn a list, a conversation or a terminal (`drawn`). After 3 s it
  says what it waits for, after 15 s without a page that the server is not there. It moves on Android's render thread,
  stands still where animations are off, and does not come when the page is alive. `takeOver()` begins with the
  logo where Android's splash screen left it.
- An app that shows something else first can call `HarnessShell.prepare()` when it is idle. It starts the WebView, but loads no
  page: that would take memory and hold a connection for somebody who may not want it.
- An app is known to the gateway by its name (`APPS` in `auth.rs`), and with it the only address that a sign-in
  goes back to. A new one has to be added there.

Each change of `android/shell` on `main` is published once, by `.github/workflows/android-shell.yml`: version `1.` and the
number of commits, as a Maven repository in the branch `maven`. An app names the version and pins a commit of that branch:

```groovy
maven {
    url "https://raw.githubusercontent.com/pschmitt/tmux-harness/<commit of the branch maven>/"
    content { includeGroup "dev.pschmitt.tmuxharness" }
}
// implementation "dev.pschmitt.tmuxharness:shell:1.<n>"
```

The shell needs Android 10. It has no newer AndroidX than TermuxPP can take, and its resources begin with `shell_`; an
app gives it other colours with its own `shell_ground`, `shell_text`, `shell_quiet`, `shell_act` and `shell_on_act`.

## Attaching

The page's attach button opens a sheet of the app's:

- **Camera** is the first tile and opens the phone's camera app. If Android ends the app meanwhile, the photo still gets
  into the conversation.
- **The latest photos and videos**, up to 300. A press chooses one, and the number says in which order they go. Hold one
  to see it large, or a video to play without sound; a swipe shows the next one there.
- **Gallery** is Android's own photo picker, with albums and all that is older, and **Files** has everything else.
- Pulled up, the sheet fills the screen; pulled down, Back or a press beside it closes it.

It offers what the page asks for (`accept`, `multiple`, `capture`) and has the page's colours.

Only the tiles need access to photos and videos, and the app asks for it when *Allow access* is pressed, not before.
Without it there are still the camera, the gallery and files, none of which needs a permission. If you allow only some
photos (Android 14 and newer), the sheet shows those, and *Select more photos* changes which. Nothing leaves the phone but what is
added, and Android takes the place out of photos from the tiles: the app does not ask for that.

Android's *embedded* photo picker would need no permission, but it draws its own grid, where the camera cannot be a
tile, its library is an alpha version, and phones without a recent system module do not have it.

**Images from the keyboard and the clipboard** go to the prompt as if they came from the sheet, without a dialog and with
the keyboard still open. A WebView offers keyboards text only, so the app offers images itself, and only while a prompt has
the focus (the page says so); a search, a name or a terminal takes text as before. They arrive as they are: a GIF still
moves, where the WebView's own Paste makes a still PNG of it. If text was copied together with an image, *Paste* inserts
the text. The page has to be of a gateway that knows this; an older one gets none.

## Notifications

They are off until somebody switches them on: the bell of the page and *Notifications* in the app's settings are the
same switch. Android asks for its permission then. They come when an agent needs you, fails or is done, also while
the app is closed, and go when that is over or was seen elsewhere. While the page is looked at, it rings itself.

- **Allow and Deny** are there if the notification shows all that the question is about, by the same rules as those
  of the [browser](web.md). They answer this very question: once it is over, elsewhere or by the agent, the answer
  is refused and the app says so.
- **Reply** sends the next prompt to an agent that is done.
- A locked phone shows only that an agent needs you, and asks for its lock before it takes an answer (Android 12
  and newer; before that the app refuses one while the phone is locked). *Quick replies* switches all
  of that off.

### Live progress

While an agent works there is one silent notification more, on Android 16 and newer as a *Live Update*: also beside
the clock and first in the shade. If other apps have one there too, Android shortens them to their icons. It says

- the conversation, its agent, the step it is at in the words of the page, and since when this turn goes on;
- how far it is, if somebody knows: the steps of a progress panel (`tmux-harness panel progress`), the subagents that
  are done if it started several, or how much of a conversation was copied to another computer. Otherwise the bar only
  shows that something goes on. Lists of tasks that agents keep for themselves are not among it, as the daemon does
  not know them;
- of several agents at work, how many they are and the latest five, in the same notification.

When an agent has a question, its own notification takes the place beside the clock ("Needs input"), with Allow and Deny. When
it is done or failed there is the regular one, and nothing is told twice. *Stop* ends the turn, like Stop in the page. It
is there under the same conditions as Allow, and refused once that turn is over. Swiped away, the notification stays
away until the next prompt, also when a question comes in between. It is on the lock screen too, though never with a
sound: where Android hides private content there, it says only how many agents work. Without a connection for 20
seconds it says so instead of guessing.

*Live progress* in the app's settings switches all of that off. If Android does not allow Live Updates for the app,
the settings say so and lead to the place where it can be allowed; until then it is a notification like any other. An
update of the app that you started is shown the same way.

TermuxPP has a notification like this one. If both apps are connected to the same agents, both tell of them: neither
can know of the other, so switch one of them off.

### How it works

WebView has no Web Push, and the other ways need a second app that holds the connection (UnifiedPush) or an
account at Google and its library in the app (Firebase). So the app holds a connection of its own, as TermuxPP does:
the [stream for apps](app-api.md), in a service with a silent notification that Android demands ("Connected to the
server"; it can be switched off by itself in Android's settings).

**Battery**: there is one connection for all hosts, and nothing asks at intervals. The gateway sends at once what
somebody has to know, and collects the rest for a minute, compressed. A sign of life goes over it every ten minutes,
and the phone looks every eleven whether the connection still works. Without a network nothing is tried, and a server
that does not answer is tried ever more seldom, down to every five minutes.

The notification of agents at work goes over the same connection and never wakes the phone. While the screen is on
*and* an agent works, the app asks the server for news every five seconds instead of every minute, and for the steps,
which are not sent otherwise; it draws them at most every three seconds. With the screen off it is back to a minute,
and only a turn that begins or ends is drawn. Android counts the time by itself. This has not been measured over
days yet; Android's battery settings tell what it takes on your phone.

Some phones end apps in the background all the same. If notifications come late or stop, allow the app
*unrestricted* battery use; the app's settings have the way there.

For the connection the app gets a token of its own, as one of the *Connected apps* in the page's settings, where it
can be ended. It is kept encrypted with a key of the phone's keystore. Switching notifications off, signing out in
the page or changing the server deletes it on the phone and at the gateway. A session that only ran out leaves it: the
notifications go on until the token is ended or was not used for 90 days.

## The app's settings

In the page's settings under *App settings*, or in Android's info about the app. Each is a switch, and what is off
leaves nothing behind:

| Setting | Off at first | |
|---|---|---|
| **Notifications** | yes | see above, with sounds in Android's own settings |
| **Quick replies** | no | Allow, Deny and Reply |
| **Live progress** | no | one silent notification of what they do ([more](#live-progress)), with the notifications |
| **Conversation shortcuts** | no | the latest four, by their titles: hold the app's icon to open one, or choose one as the target when another app shares something. It goes into the prompt of that conversation, unsent |
| **Keep screen on in terminal** | yes | |
| **Built-in photo picker** | no | the [sheet](#attaching). Off, there is Android's own chooser, and the app gives back its access to photos (Android 13 and newer; before that, take it back in Android's settings) |
| **Updates**: check automatically | no | asks GitHub twice a day; [more](#updates) |
| **Updates**: install automatically | yes | needs Shizuku |
| **App lock** | yes | asks for the finger, the face or the phone's lock at the start and after a minute away. No conversations in the launcher and the widget then, notifications that say only that somebody needs you or is done, without answers, and no picture in the list of recent apps |

There is also a **widget** for the home screen, with who needs you, works or is done; it needs
notifications to be on. A **tile** for the quick settings opens the dialog for a new conversation.

The lock keeps somebody out who has the unlocked phone in the hand.

## Updates

*App settings*, *Updates* shows what is installed, what is newer and what changed in the app since. *Check for updates* and *Update*
do what they say, with the steps, a bar with the real share, and *Cancel* until Android begins to install. Out of sight the
same is a notification.

| | At first | Off |
|---|---|---|
| **Check automatically** | on: twice a day, over any network, and a notification for a new build if the app may show any | no request at all until you press *Check for updates* |
| **Install automatically** | off | on: through Shizuku only, on a network without a data limit, while the app is out of sight |

- **[Shizuku](https://shizuku.rikka.app/)** lets an app do what `adb` may, if you allow it there. With it an update needs no
  question, and the app opens again where it was, if it was open. Without it, or while it does not run, Android's own
  installer asks each time, and at the first time whether this app may install anything. Play Protect may want to scan the
  new build before. A notification says when it is done.
- **Nothing gets lost**: while there is a draft, a dialog (a picture being edited, say), an upload, a recording or a
  sign-in, the app does not update. *Update* says so, and *Install automatically* tries again later. The page answers
  that, so its server has to be of this version or newer.
- **What is asked**: GitHub hears the commits that are compared and the phone's address, as with any download. The
  first request is for the newest commit; only if that is another one, two more tell how much newer it is and what
  changed. There is no account and no token; without one GitHub answers 60 requests an hour from one address. If a
  look by itself fails, the next one comes after a quarter of an hour and not after twelve.

### What could go wrong

| Threat | What stands against it |
|---|---|
| Somebody gives the app another program | It comes over HTTPS from this repository's releases, whose address is fixed in the app; a redirect goes to GitHub's own hosts only. Its checksum has to be that of `SHA256SUMS`, its name this app's, and its certificate that of the installed app. Android checks the signature once more |
| Somebody takes over the releases on GitHub | They have the checksums too, but not the key: the certificate does not match, and nothing is installed |
| An old version with a known fault is offered as new | The version code has to be higher than the installed one |
| The file is changed after it was checked | It lies in the app's own storage, and what goes to Android is counted again on its way: if one byte differs, the session is dropped before its end |
| Another app uses the way to Shizuku | What runs there takes orders from this app only, and can put a build in place of this very app and nothing else. Android still wants the same signature |
| The download breaks off, the phone is full, Shizuku ends, Android refuses | The installed app stays as it is, the file is deleted, and the page says what happened |

A debug build and one that you signed yourself have no updates: nothing published fits their signature.

### Together with F-Droid

Both can be used at once: the build is the same, and each offers only what is newer than what is installed. Android keeps
who installed an app, and lets only that one update it without a question:

- Through **Shizuku** this record stays as it was. An app from F-Droid stays one of F-Droid's.
- Through **Android's installer** the app itself is recorded then. F-Droid still shows new builds, but Android asks before
  F-Droid installs one, and records F-Droid again after that.
- From Android 14 on a store can also claim to be the *owner* of updates. Android then asks whether another one may
  update the app; an update through Shizuku is not asked that.

## Installing

Each change of the app on `main` is built by the CI and published as the
[`latest`](https://github.com/pschmitt/tmux-harness/releases/tag/latest) prerelease, signed with the app's
permanent key, so one installs over the other. `SHA256SUMS` and a build attestation are next to it:

```sh
gh attestation verify tmux-harness-android-latest-app-release.apk --repo pschmitt/tmux-harness \
  --signer-repo pschmitt/ci-workflows
```

An F-Droid repository can take it from there; name, description and icon for it are in `android/fdroid/`.
The certificate's SHA-256 is
`51:DB:25:F7:95:2A:1C:F5:CE:D1:B8:DF:3F:59:20:4F:DF:09:7C:D8:D8:11:6B:5C:FF:94:0A:51:1E:65:69:D3`.

## Building

```sh
nix develop .#android -c gradle -p android lint testReleaseUnitTest assembleRelease
# android/app/build/outputs/apk/release/app-release.apk
```

`:shell:publishReleasePublicationToBranchRepository` puts the library into `android/shell/build/maven`, where another app can
take it from before it is published.

A build of your own is signed with your computer's debug key and does not install over a published one, nor the
other way round. The version code is the number of commits, so it needs the whole git history.

`scripts/android-e2e/run.sh` drives the app on an Android that adb reaches (an emulator or a container, never a
phone in use), against the real gateway with invented conversations and a stand-in for the provider:

```sh
ANDROID_SERIAL=emulator-5554 nix develop .#android-e2e -c scripts/android-e2e/run.sh
```

With `SHIZUKU=FILE`, the APK of Shizuku, it also tests updates without a question; without it only those that Android asks about.

It needs a browser with a debugging port there, Chromium by default (`BROWSER=com.android.chrome` for another), and
a WebView of version 111 or newer.
