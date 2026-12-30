#!/usr/bin/env python3
"""The phone's side of run.sh: presses what a person would, and looks at what is there then. The page is asked over
the WebView's debugging port, which only the test's build of the app has.

usage: drive.py [TEST...]   (without one: all, in their order; each goes on where the one before it left the app)

With PHONE=1 it is careful with a phone that somebody uses: it leaves the browser, the log and all files that are not
its own alone, puts the rotation back, and signs in without the browser.
"""

import base64
import hashlib
import http.cookiejar
import json
import os
import pathlib
import re
import secrets
import ssl
import subprocess
import sys
import time
import urllib.parse
import urllib.request
import xml.etree.ElementTree as ET

import websocket

APP = "dev.pschmitt.tmuxharness.e2e"
MAIN = f"{APP}/dev.pschmitt.tmuxharness.MainActivity"
BROWSER = os.environ.get("BROWSER", "org.chromium.chrome")
OUT = pathlib.Path(os.environ["OUT"])
PORT = int(os.environ["PORT"])
SERVER = f"localhost:{PORT}"
PHONE = os.environ.get("PHONE") == "1"
# What a phone in use is spared: they show its files, or open or change its browser
CONTAINER_ONLY = {"signin", "files", "outside"}
PICTURE = "tmux-harness-e2e.png"


def adb(*args, check=True, binary=False):
    done = subprocess.run(["adb", *map(str, args)], capture_output=True, timeout=120)
    if check and done.returncode:
        raise RuntimeError(f"adb {args[:3]}: {done.stderr.decode()[-400:]}{done.stdout.decode()[-400:]}")
    return done.stdout if binary else done.stdout.decode(errors="replace").strip()


def sh(command, check=True):
    return adb("shell", command, check=check)


def until(what, tell, seconds=20):
    """Waits for `what()` to be true, and gives it."""
    end = time.time() + seconds
    trouble = None
    while time.time() < end:
        try:
            got = what()
            # A node without others in it counts as false
            if isinstance(got, ET.Element) or got:
                return got
            trouble = got
        except (OSError, RuntimeError, KeyError, ValueError, IndexError, ET.ParseError, websocket.WebSocketException) as e:
            trouble = e
        time.sleep(0.25)
    raise AssertionError(f"{tell}: {trouble!r}")


def shot(name):
    (OUT / f"{name}.png").write_bytes(adb("exec-out", "screencap", "-p", binary=True))


# --- what is on the screen, whoever drew it


def screen():
    """Every node on it, of all windows, thus of the menu for selected text too."""
    sh("rm -f /sdcard/ui.xml; uiautomator dump --windows /sdcard/ui.xml >/dev/null 2>&1 || uiautomator dump /sdcard/ui.xml >/dev/null", check=False)
    return list(ET.fromstring(adb("exec-out", "cat", "/sdcard/ui.xml")).iter("node"))


def bounds(node):
    return tuple(map(int, re.findall(r"-?\d+", node.get("bounds"))))


def seen(words):
    """The node with this text or description; a pattern has to match all of it."""
    for node in screen():
        if any(re.fullmatch(words, node.get(k) or "", re.I | re.S) for k in ("text", "content-desc")):
            return node
    return None


def tap(words, seconds=20):
    x, y, right, bottom = bounds(until(lambda: seen(words), f"{words!r} is not on the screen", seconds))
    sh(f"input tap {(x + right) // 2} {(y + bottom) // 2}")


def write(text):
    sh("input text " + "'" + text.replace(" ", "%s") + "'")


def top():
    return sh("dumpsys activity activities | grep -m1 -E 'topResumedActivity|mResumedActivity'", check=False)


# --- pages, over their debugging port


class Web:
    """One page of the app, or of the browser."""

    def __init__(self, socket, match):
        port = adb("forward", "tcp:0", f"localabstract:{socket}")
        self.port = port
        pages = json.load(urllib.request.urlopen(f"http://127.0.0.1:{port}/json", timeout=5))
        found = [p for p in pages if p["type"] == "page" and re.search(match, p["url"])]
        if not found:
            adb("forward", "--remove", f"tcp:{port}")
            raise RuntimeError(f"no page {match}")
        self.line = websocket.create_connection(found[0]["webSocketDebuggerUrl"], timeout=15, suppress_origin=True)
        self.n = 0

    def call(self, method, **params):
        self.n += 1
        self.line.send(json.dumps({"id": self.n, "method": method, "params": params}))
        while True:
            said = json.loads(self.line.recv())
            if said.get("id") == self.n:
                return said.get("result", {})

    def ask(self, script):
        said = self.call("Runtime.evaluate", expression=script, returnByValue=True, awaitPromise=True, userGesture=True)
        if "exceptionDetails" in said:
            raise RuntimeError(json.dumps(said["exceptionDetails"])[:500])
        return said["result"].get("value")

    def close(self):
        self.line.close()
        adb("forward", "--remove", f"tcp:{self.port}", check=False)


def pid():
    return sh(f"pidof {APP}", check=False).split()[:1]


def app(match=f"^https://{SERVER}/"):
    def connect():
        return Web(f"webview_devtools_remote_{pid()[0]}", match)

    return until(connect, "the app shows no page of the server")


def ask(script):
    """Asks the app's page, whichever process has it now."""
    web = app()
    try:
        return web.ask(script)
    finally:
        web.close()


def wait(script, tell, seconds=20):
    return until(lambda: ask(script), tell, seconds)


BUTTON = "[...document.querySelectorAll('button, a, [role=menuitem]')].filter((b) => b.checkVisibility()).find((b) => (b.ariaLabel || b.textContent).trim() === %s)"
PROMPT = "document.querySelector('[aria-label=Prompt]')"
TOLD = f"({PROMPT}.value ?? {PROMPT}.innerText)"


def place(find):
    """Where on the screen the middle of something of the page is."""
    web = until(lambda: next((n for n in screen() if n.get("class") == "android.webkit.WebView" and n.get("package") == APP), None), "no WebView")
    x, y, right, _ = bounds(web)
    at = ask(f"(() => {{ const r = ({find}).getBoundingClientRect(); return [r.x + r.width / 2, r.y + r.height / 2, innerWidth] }})()")
    scale = (right - x) / at[2]
    return int(x + at[0] * scale), int(y + at[1] * scale)


def press(find, long=False):
    wait(f"!!({find})", f"not in the page: {find}")
    x, y = place(find)
    sh(f"input swipe {x} {y} {x} {y} 900" if long else f"input tap {x} {y}")


def dialog(name):
    return f"[...document.querySelectorAll('dialog[open]')].some((d) => (d.ariaLabel || document.getElementById(d.getAttribute('aria-labelledby'))?.textContent || '').trim() === {json.dumps(name)})"


def talk():
    """The app, with the conversation open and nothing over it."""
    if APP not in top():
        sh(f"am start -W -n {MAIN}")
    ask("document.querySelectorAll('dialog[open]').forEach((d) => d.close())")
    if not ask(f"!!{PROMPT}"):
        ask("location.hash = document.querySelector(\"a[href^='#/s/']\")?.getAttribute('href') ?? location.hash")
    wait(f"!!{PROMPT} && document.body.innerText.includes('Berlin')", "the conversation is not there")


def clear():
    ask(f"(() => {{ const p = {PROMPT}; p.focus(); document.execCommand('selectAll'); document.execCommand('delete'); p.blur() }})()")
    wait(f"!{TOLD}.trim()", "the prompt is not empty")


def nginx(on):
    subprocess.run(["nginx", "-e", OUT / "nginx.log", "-c", f"{os.environ['WORK']}/nginx.conf", "-s", "quit"] if not on else ["true"], check=True)
    if on:
        subprocess.Popen(["nginx", "-e", OUT / "nginx.log", "-c", f"{os.environ['WORK']}/nginx.conf"])
    time.sleep(1)


# --- the tests, in their order


def test_server():
    """The first start asks for the server, and takes only one that is there and is one."""
    adb("uninstall", APP, check=False)
    adb("install", "-r", os.environ["APK"])
    adb("reverse", f"tcp:{PORT}", f"tcp:{PORT}")
    adb("reverse", f"tcp:{PORT + 1}", f"tcp:{PORT + 1}")
    sh(f"am start -W -n {MAIN}")
    until(lambda: seen("Which server\\?"), "it does not ask for the server")
    shot("01-server")
    for address, answer in [
        (f"http://{SERVER}", "The app connects over https only."),
        ("two words", "This is not the address of a server.*"),
        ("localhost:9", "It does not answer.*"),
    ]:
        field = next(n for n in screen() if n.get("class") == "android.widget.EditText")
        x, y, right, bottom = bounds(field)
        sh(f"input tap {(x + right) // 2} {(y + bottom) // 2}; input keycombination 113 29; input keyevent KEYCODE_DEL")
        write(address)
        sh("input keyevent KEYCODE_ENTER")
        until(lambda: seen(answer), f"{address}: not refused")
    shot("02-refused")
    sh("input keycombination 113 29; input keyevent KEYCODE_DEL")
    write(SERVER)
    # Without the keyboard, which may cover the button
    sh("input keyevent KEYCODE_ENTER")
    until(lambda: seen("You are signed out"), "it does not go on to the sign-in")
    shot("03-signed-out")


def test_unreachable():
    """Without the server there is a page that says so, and a way to try again."""
    sh(f"am force-stop {APP}")
    nginx(False)
    sh(f"am start -W -n {MAIN}")
    until(lambda: seen("The server is not there"), "nothing tells of it")
    shot("04-unreachable")
    nginx(True)
    tap("Try again")
    until(lambda: seen("You are signed out"), "it did not try again")


def test_signin():
    """The browser signs in and hands over; the app alone has the session then."""
    adb("logcat", "-c")
    sh("echo 'chrome --disable-fre --no-first-run --no-default-browser-check --ignore-certificate-errors' > /data/local/tmp/chrome-command-line")
    sh(f"am force-stop {BROWSER}; am set-debug-app --persistent {BROWSER}; cmd role add-role-holder android.app.role.BROWSER {BROWSER}", check=False)
    tap("Sign in")
    until(lambda: BROWSER in top(), "no browser opens", 40)

    def tab(match):
        return until(lambda: Web("chrome_devtools_remote", match), f"the browser does not show {match}", 60)

    provider = tab(f":{PORT + 1}/authorize")
    time.sleep(1)
    shot("05-provider")
    provider.ask("document.getElementById('go').click()")
    provider.close()
    ask_first = tab("/auth/callback")
    until(lambda: ask_first.ask("document.body.innerText.includes('Sign in to the app?')"), "it hands over without asking")
    time.sleep(1)
    shot("06-hand-over")
    assert "tmux-harness-session" not in (ask_first.ask("document.cookie") or ""), "the browser has the session"
    # The press of a person, over the debugging port: uiautomator does not get to see a browser that plays something
    ask_first.ask("document.querySelector('a[href^=\"dev.pschmitt.tmuxharness:\"]').click()")
    ask_first.close()
    until(lambda: APP in top(), "it does not come back to the app", 30)
    wait("!!document.querySelector(\"a[href^='#/s/']\")", "the page is not signed in", 40)
    time.sleep(1)
    shot("07-signed-in")
    assert not ask("document.cookie"), "the page can read the session"
    log = adb("logcat", "-d")
    leaks = [line[:160] for line in log.splitlines() if re.search(r"signed-in\?code=\w{8}|challenge=\w{8}|harness-session=\w{4}", line)]
    assert not leaks, f"in the log: {leaks[:3]}"


def test_session():
    """On a phone in use: a session as the browser would hand it over, but fetched here and put into the WebView."""
    trust = ssl.create_default_context(cafile=os.environ["CA"])
    # The test's own authority is a plain one
    trust.verify_flags &= ~ssl.VERIFY_X509_STRICT
    keep = urllib.request.build_opener(
        urllib.request.HTTPSHandler(context=trust), urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar())
    )
    verifier = secrets.token_urlsafe(32)
    challenge = base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest()).decode().rstrip("=")
    page = keep.open(f"https://{SERVER}/auth/app?challenge={challenge}")
    go = re.search(r"href='(/yes[^']*)'", page.read().decode())[1].replace("&amp;", "&")
    handed = keep.open(urllib.parse.urljoin(page.url, go)).read().decode()
    code = re.search(r'signed-in\?code=([^"]+)"', handed)[1]
    body = json.dumps({"code": code, "verifier": verifier}).encode()
    asked = urllib.request.Request(
        f"https://{SERVER}/auth/app/session", body, {"Content-Type": "application/json", "Origin": f"https://{SERVER}"}
    )
    name, value = keep.open(asked).headers["Set-Cookie"].split(";")[0].split("=", 1)
    web = app("")
    try:
        put = {"name": name, "value": value, "url": f"https://{SERVER}/", "path": "/", "secure": True, "httpOnly": True, "expires": time.time() + 3600}
        assert web.call("Network.setCookie", **put).get("success"), "the WebView does not take the session"
    finally:
        web.close()
    # It writes the cookies down when it leaves the screen
    sh("input keyevent KEYCODE_HOME")
    time.sleep(2)
    sh(f"am force-stop {APP}; am start -W -n {MAIN}")
    wait("!!document.querySelector(\"a[href^='#/s/']\")", "the page is not signed in", 40)


def test_keyboard():
    """The keyboard takes its room from the page, and nothing is below the bars."""
    talk()
    before = ask("innerHeight")
    shot("08-talk")
    press(PROMPT)
    until(lambda: "mInputShown=true" in sh("dumpsys input_method | grep -m1 mInputShown=", check=False), "no keyboard")
    wait(f"innerHeight < {before} - 100", "the keyboard covers the page")
    # Some keyboards make its first letter a capital
    write("typed here")
    wait(f"/typed here/i.test({TOLD})", "it does not arrive in the prompt")
    time.sleep(1)
    shot("09-keyboard")
    bottom = ask(f"{PROMPT}.getBoundingClientRect().bottom <= innerHeight")
    assert bottom, "the prompt is below the keyboard"
    sh("input keyevent KEYCODE_BACK")
    wait(f"innerHeight >= {before} - 2", "the room does not come back")
    assert ask(f"!!{PROMPT}"), "Back closed more than the keyboard"


def test_rotation():
    """Turning the phone keeps the page as it is."""
    talk()
    ask("window.kept = 1")
    was = {key: sh(f"settings get system {key}") for key in ("accelerometer_rotation", "user_rotation")}
    try:
        sh("settings put system accelerometer_rotation 0; settings put system user_rotation 1")
        wait("innerWidth > innerHeight", "it does not turn")
        time.sleep(1)
        shot("10-landscape")
        assert ask("window.kept") == 1, "the page was loaded again"
        assert "typed here" in ask(TOLD).lower(), "the draft is gone"
        sh("settings put system user_rotation 0")
        wait("innerWidth < innerHeight", "it does not turn back")
    finally:
        for key, value in was.items():
            sh(f"settings delete system {key}" if value == "null" else f"settings put system {key} {value}")


def test_death():
    """Android may end the app in the background: it comes back where it was."""
    talk()
    was = ask("location.hash")
    sh("input keyevent KEYCODE_HOME")
    until(lambda: APP not in top(), "it stays in front")
    time.sleep(2)
    old = pid()
    sh(f"am kill {APP}")
    until(lambda: not pid(), "it does not end")
    sh(f"am start -W -n {MAIN}")
    wait(f"location.hash === {json.dumps(was)} && !!{PROMPT}", "it comes back elsewhere", 30)
    assert pid() != old
    wait(f"/typed here/i.test({TOLD})", "the draft is gone")
    clear()


def test_quote():
    """Quote is the first of Android's own menu for selected text."""
    talk()
    # A word in the last answer
    word = """(() => { const walk = document.createTreeWalker(document.querySelector('article'), 4)
      let n, last; while ((n = walk.nextNode())) if (n.data.includes('fixes the clock')) last = n
      last.parentElement.scrollIntoView({ block: 'center' })
      const r = document.createRange(); const at = last.data.indexOf('clock'); r.setStart(last, at); r.setEnd(last, at + 5); return r })()"""
    ask(f"{word}.toString()")
    time.sleep(1)
    press(word, long=True)
    until(lambda: seen("Copy"), "Android shows no menu for the selection")
    until(lambda: seen("Quote"), "there is no Quote in it")
    names = [n.get("text") or n.get("content-desc") for n in screen()]
    time.sleep(1)
    shot("11-selected")
    at = {name: bounds(seen(name))[0] for name in ("Quote", "Copy")}
    assert at["Quote"] < at["Copy"], f"Quote is not first: {at} {names}"
    assert not ask(f"!!{BUTTON % json.dumps('Quote')}"), "the page shows its own Quote as well"
    # Some containers have no finger, and the page then no More
    assert not ask("matchMedia('(pointer: coarse)').matches") or ask("""[...document.querySelectorAll('button')].some((b) => b.checkVisibility() && /More|actions/i.test(b.ariaLabel || b.textContent))"""), "More is gone"
    tap("Quote")
    wait(f"/^> .*clock/m.test({TOLD})", "it is not quoted")
    wait("getSelection().isCollapsed || !!getSelection().focusNode?.parentElement?.closest('[aria-label=Prompt]')", "it is still selected")
    until(lambda: not seen("Copy"), "the menu stays")
    shot("12-quoted")
    clear()


def test_share():
    """Text and files of other apps go into a conversation."""
    talk()
    sheet = dialog("Add to which conversation?")
    sh(f"am start -W -a android.intent.action.SEND -t text/plain --es android.intent.extra.TEXT 'words of another app' -n {MAIN}")
    wait(sheet, "the page does not ask where it goes")
    time.sleep(1)
    shot("13-share")
    press("document.querySelector('dialog[open] .talks button')")
    wait(f"{TOLD}.includes('words of another app')", "the text is not in the prompt")
    assert ask(TOLD).lstrip().startswith(">"), "it is not a quote"
    clear()

    shot("share")
    adb("push", OUT / "share.png", f"/sdcard/Pictures/{PICTURE}")
    sh(f"am broadcast -a android.intent.action.MEDIA_SCANNER_SCAN_FILE -d 'file:///sdcard/Pictures/{PICTURE}' >/dev/null", check=False)
    row = until(
        lambda: re.search(r"_id=(\d+)", sh(f"content query --uri content://media/external/images/media --projection _id --where \"_display_name=\'{PICTURE}\'\"", check=False)),
        "Android does not list the picture",
    )
    uri = f"content://media/external/images/media/{row[1]}"
    # Android lends the app what is in the intent's data; another app's own call does so for the extra too
    sh(f"am start -W -a android.intent.action.SEND -t image/png -d {uri} --eu android.intent.extra.STREAM {uri} --grant-read-uri-permission -n {MAIN}")
    wait(sheet, "the page does not ask where the picture goes")
    time.sleep(1)
    shot("14-share-picture")
    press("document.querySelector('dialog[open] .talks button')")
    wait("document.querySelector('[aria-label=Attachments]')?.innerText.includes('tmux-harness-e2e') || !!document.querySelector('[aria-label=Attachments] img')", "the picture is not attached", 30)
    time.sleep(1)
    shot("15-attached")
    ask("document.querySelectorAll('[aria-label=Attachments] button').forEach((b) => /Remove/.test(b.ariaLabel || b.title) && b.click())")
    sh(f"content delete --uri {uri}; rm -f /sdcard/Pictures/{PICTURE}", check=False)


def test_back():
    """Back closes what is open, then goes back in the page, then leaves the app as it is."""
    talk()
    sh(f"am start -W -a android.intent.action.SEND -t text/plain --es android.intent.extra.TEXT closed -n {MAIN}")
    wait(dialog("Add to which conversation?"), "no dialog")
    was = ask("location.hash")
    sh("input keyevent KEYCODE_BACK")
    wait("!document.querySelector('dialog[open]')", "Back leaves the dialog open")
    assert ask("location.hash") == was, "Back did two things"
    ask("location.hash = '#/'")
    time.sleep(0.5)
    ask(f"location.hash = {json.dumps(was)}")
    wait(f"!!{PROMPT}", "no conversation")
    sh("input keyevent KEYCODE_BACK")
    wait(f"location.hash !== {json.dumps(was)}", "Back does not go back in the page")
    for _ in range(30):
        if APP not in top():
            break
        sh("input keyevent KEYCODE_BACK")
        time.sleep(1)
    assert APP not in top(), "Back does not leave the app"
    ask("window.kept = 2")
    sh(f"am start -W -n {MAIN}")
    assert ask("window.kept") == 2, "the page was loaded again"


def test_edge():
    """A pull from the left edge opens the sidebar in the middle of the height; elsewhere it is Back."""
    talk()
    x, y, right, bottom = max(map(bounds, screen()), key=lambda b: (b[2] - b[0]) * (b[3] - b[1]))
    middle = (y + bottom) // 2
    sh(f"input swipe 2 {middle} {right * 2 // 3} {middle} 400")
    wait("!!document.querySelector('dialog[open]')", "the pull does not open the sidebar")
    time.sleep(1)
    shot("16-sidebar")
    assert APP in top()
    sh("input keyevent KEYCODE_BACK")
    wait("!document.querySelector('dialog[open]')", "Back leaves the sidebar open")
    was = ask("location.hash")
    ask("location.hash = '#/'")
    time.sleep(0.5)
    ask(f"location.hash = {json.dumps(was)}")
    wait(f"!!{PROMPT}", "no conversation")
    time.sleep(1)
    high = y + (bottom - y) // 5
    sh(f"input swipe 2 {high} {right * 2 // 3} {high} 400")
    wait(f"location.hash !== {json.dumps(was)}", "Android's Back is gone from the rest of the edge")
    assert not ask("!!document.querySelector('dialog[open]')"), "the sidebar opened as well"


def test_files():
    """A file from the phone goes up, and a picture of the conversation comes down."""
    talk()
    press(BUTTON % json.dumps("Attach files"))
    until(lambda: APP not in top() or seen("Attach"), "no chooser")
    time.sleep(2)
    shot("17-chooser")
    sh("input keyevent KEYCODE_BACK")
    until(lambda: "MainActivity" in top(), "the chooser stays")
    press(BUTTON % json.dumps("Attach files"))
    time.sleep(1)
    sh("input keyevent KEYCODE_BACK")
    until(lambda: "MainActivity" in top(), "it opens only once")

    sh("rm -f /sdcard/Download/*.png", check=False)
    ask("(() => { const i = [...document.querySelectorAll('article img')].at(-1); i.scrollIntoView({ block: 'center' }); (i.closest('button') ?? i).click() })()")
    link = "document.querySelector('dialog[open] a[download]')"
    press(link)
    until(lambda: sh("ls /sdcard/Download | grep -iE 'png|jpg|jpeg|webp'", check=False), "nothing in Downloads")
    time.sleep(0.5)
    shot("18-saved")


def test_outside():
    """What is not of the server opens in the browser, never in the app."""
    talk()
    link = "[...document.querySelectorAll('article a')].find((a) => a.href.startsWith('https://example.org'))"
    ask(f"{link}.scrollIntoView({{ block: 'center' }})")
    time.sleep(0.5)
    press(link)
    until(lambda: BROWSER in top(), "it does not open in the browser", 30)
    sh(f"am start -W -n {MAIN}")
    assert ask("location.origin") == f"https://{SERVER}"
    for bad in ("https://example.org/", "file:///sdcard/ui.xml", "javascript:document.body.remove()", f"http://{SERVER}/"):
        ask(f"location.href = {json.dumps(bad)}") if not bad.startswith("javascript") else None
        time.sleep(1.5)
        if APP not in top():
            sh(f"am start -W -n {MAIN}")
        assert ask("location.origin") == f"https://{SERVER}", f"{bad} is in the app"
    assert not ask("!!window.tmuxHarnessApp?.addJavascriptInterface")


def test_frames():
    """A frame of the page is not heard, though WebView gives it the line too."""
    talk()
    sh(f"pm revoke {APP} android.permission.RECORD_AUDIO", check=False)
    said = "tmuxHarnessApp.postMessage(JSON.stringify({ type: 'listen', language: 'en' }))"
    ask(f"""new Promise((done) => {{ const f = document.createElement('iframe'); f.srcdoc = '<p>x'
      f.onload = () => {{ f.contentWindow.{said}; setTimeout(() => {{ f.remove(); done() }}, 1500) }}; document.body.append(f) }})""")
    assert "MainActivity" in top(), "a frame can have the app ask for the microphone"
    ask(said)
    until(lambda: "GrantPermissions" in top(), "the page itself is not heard either")
    time.sleep(1)
    shot("19-microphone")
    sh("input keyevent KEYCODE_BACK")
    until(lambda: "MainActivity" in top(), "the question stays")


def test_signout():
    """Signing out in the page signs the app out, and the browser is asked anew."""
    talk()
    ask("fetch('/auth/logout', { method: 'POST' }).then(() => location.reload())")
    until(lambda: seen("You are signed out"), "it does not tell")
    shot("20-signed-out")


def test_hold():
    """Not a test: leaves all as it is, for a look by hand, until the file $OUT/go is there."""
    talk()
    print("holds", flush=True)
    until((OUT / "go").exists, "nobody let go", 3600)
    (OUT / "go").unlink()


def main():
    tests = {name[5:]: test for name, test in globals().items() if name.startswith("test_")}
    chosen = sys.argv[1:] or list(tests)
    if PHONE:
        chosen = [name for name in chosen if name not in CONTAINER_ONLY]
    if not sys.argv[1:]:
        chosen = [name for name in chosen if name != "hold" and (PHONE or name != "session")]
    failed = []
    began = sh("date '+%m-%d %H:%M:%S.000'")
    for name in chosen:
        start = time.time()
        try:
            tests[name]()
            print(f"ok   {name} {time.time() - start:.0f}s", flush=True)
        except Exception as e:  # noqa: BLE001: the next ones still tell something
            failed.append(name)
            print(f"FAIL {name} {time.time() - start:.0f}s: {type(e).__name__}: {str(e)[:700]}", flush=True)
            try:
                shot(f"failed-{name}")
            except Exception:  # noqa: BLE001
                pass
    if not PHONE:
        (OUT / "logcat.txt").write_text(adb("logcat", "-d", check=False))
    crashes = adb("logcat", "-d", "-b", "crash", "-T", began, check=False)
    if APP in crashes:
        failed.append("crash")
        print("\n".join(line for line in crashes.splitlines() if "AndroidRuntime" in line)[-3000:])
    sys.exit(f"failed: {', '.join(failed)}" if failed else 0)


main()
