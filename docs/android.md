# Android app

A small app around the [web UI](web.md): the page is the server's own, so what is new there is in the app
without an update of it. The app adds what a browser does not let a page do:

- **Quote** in Android's own menu for selected text, before Copy.
- **The left edge**: a pull from the middle of it opens the sidebar. Android gives an app 200 dp of the height of
  an edge; everywhere else on it a swipe is Back, as always.
- **Back** closes the dialog on top, then goes back in the page, then leaves the app, which stays as it is.
- **Sharing** text and files from other apps into a conversation, without waiting for Chrome to make the entry.
- **Dictation** with the phone's speech recognition, which WebView has none of.
- Its own window, icon and shortcuts, no address bar, and no browser that forgets the page.

At the first start it asks for the address of the server. It connects over HTTPS only, to a certificate that
Android trusts.

## What a browser does better

- **Notifications**: the app has none yet, see [below](#notifications). The bell of the page makes its sound
  while the app is open.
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
   browser has: `Secure`, `HttpOnly`, seven days. It goes into the WebView's cookie store.

### What could go wrong

| Threat | What stands against it |
|---|---|
| Another app claims the scheme and gets the code | The code is worth nothing without the verifier, which only goes to the server. With an Auth Tab the browser gives the code to the app that asked, and to no other |
| The code is used twice | Each gateway takes one once. The other of two would take it again, but only with the verifier |
| A page or app starts a sign-in of its own, and hopes for a press on the button | The page says to go on only if one has just started this in the app; the code goes to the app with this scheme. **This is the weakest point**: an app that claims the scheme *and* starts the sign-in has the verifier. It takes a malicious app on the phone and a person who signs in to it. Leave `--app-sign-in` off where that is not acceptable |
| Somebody hands the app a code of theirs, so that one works in their account | The app takes a code only while it waits for one, and theirs does not fit its verifier |
| Addresses end up in logs and histories | What is in them is the challenge and a code that has expired or was used. The code names the user, readable to who has it; the session and the verifier are never in an address |
| The phone is lost | As with a browser: a session ends after seven days, and all end with a new session key |
| A backup takes the session along | The app is not in backups or transfers to a new phone |

The session's rules are those of the page: requests from other origins are refused, `POST` needs the gateway's
own `Origin`, and a user who is not allowed does not get in.

## The app and the page

- The page and the app talk over `window.tmuxHarnessApp`, a line that WebView gives to the server's origin only,
  and of which the app hears the main frame only. A handful of messages go over it (`Message.kt`,
  `lib/native.svelte.ts`): what is selected, what colour the bars get, Back, dictation, and what was shared. None
  of them reads a file or starts a program. The page knows the app by this line, not by the user agent, and in a
  browser nothing changes.
- Nothing but the server's own origin loads in the app. Other links open in the browser; schemes that are not for
  the web open nothing.
- No access to files or content providers, no mixed content, no cleartext, no remote debugging in a release. A
  certificate that does not hold is an error without a way past it.
- What other apps share is read at once and given to the page, at most 100 MB and 20 files. A share of the app's
  own files is refused.

Permissions: the internet, the state of the network, and the microphone, asked for at the first dictation. The
speech recognition is the phone's own and may send what it hears to its maker.

## Notifications

WebView has no Web Push, so the app would have to receive them itself. The ways to that:

| Way | What it takes |
|---|---|
| **UnifiedPush** | No account. Another app (ntfy, for one) holds the connection, and the gateway has to send to that app's server, which it does not allow today |
| **Firebase** (FCM) | A Google account and project, their keys on the gateway, and Google's library in the app |
| **A connection of the app's own** | Nothing else, but a permanent notification and some battery, all day. TermuxPP does it like that |

Until one is there, install the page from Chrome next to the app, or use TermuxPP, for notifications.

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

A build of your own is signed with your computer's debug key and does not install over a published one, nor the
other way round. The version code is the number of commits, so it needs the whole git history.

`scripts/android-e2e/run.sh` drives the app on an Android that adb reaches (an emulator or a container, never a
phone in use), against the real gateway with invented conversations and a stand-in for the provider:

```sh
ANDROID_SERIAL=emulator-5554 nix develop .#android-e2e -c scripts/android-e2e/run.sh
```

It needs a browser with a debugging port there, Chromium by default (`BROWSER=com.android.chrome` for another), and
a WebView of version 111 or newer.
