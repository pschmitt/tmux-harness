#!/usr/bin/env python3
"""The phone's side of run.sh: presses what a person would, and looks at what is there then. The page is asked over
the WebView's debugging port, which only the test's build of the app has.

usage: drive.py [TEST...]   (without one: all, in their order; each goes on where the one before it left the app)

With PHONE=1 it is careful with a phone that somebody uses: it leaves the browser, the log and all files that are not
its own alone, puts the rotation back, and signs in without the browser.
"""

import base64
import hashlib
import html
import http.client
import http.cookiejar
import http.server
import json
import math
import os
import pathlib
import re
import secrets
import signal
import socket
import ssl
import struct
import subprocess
import sys
import tempfile
import threading
import time
import urllib.parse
import urllib.request
import xml.etree.ElementTree as ET
import zlib

import websocket

APP = "dev.pschmitt.tmuxharness.e2e"
MAIN = f"{APP}/dev.pschmitt.tmuxharness.MainActivity"
BROWSER = os.environ.get("BROWSER", "org.chromium.chrome")
OUT = pathlib.Path(os.environ["OUT"])
PORT = int(os.environ["PORT"])
SERVER = f"localhost:{PORT}"
PHONE = os.environ.get("PHONE") == "1"
# What a phone in use is spared: they show its files, or open or change its browser
CONTAINER_ONLY = {"signin", "files", "outside", "widget"}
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


def there(*words):
    """Whether all of these are on the screen. Not `if seen()`: a node without others in it counts as false."""
    all_of = screen()
    return all(any(re.fullmatch(w, n.get(k) or "", re.I | re.S) for n in all_of for k in ("text", "content-desc")) for w in words)


def tap(words, seconds=20):
    x, y, right, bottom = bounds(until(lambda: seen(words), f"{words!r} is not on the screen", seconds))
    sh(f"input tap {(x + right) // 2} {(y + bottom) // 2}")


def unfold(words):
    """Opens the notification with these words, and no other app's."""
    all_of = screen()
    ours = next((bounds(n) for n in all_of if re.search(words, n.get("text") or "")), None)
    assert ours, f"no notification with {words!r} in the shade"
    near = [b for b in (bounds(n) for n in all_of if re.fullmatch("Expand", n.get("content-desc") or "", re.I)) if b[1] <= ours[3] and b[3] >= ours[1] - 200]
    if near:
        x, y, right, bottom = min(near, key=lambda b: abs(b[1] + b[3] - ours[1] - ours[3]))
        sh(f"input tap {(x + right) // 2} {(y + bottom) // 2}")


def write(text):
    sh("input text " + "'" + text.replace(" ", "%s") + "'")


def top():
    return sh("dumpsys activity activities | grep -m1 -E 'topResumedActivity|mResumedActivity'", check=False)


# --- pages, over their debugging port


class Web:
    """One page of the app, or of the browser."""

    def __init__(self, socket, match):
        self.port = adb("forward", "tcp:0", f"localabstract:{socket}")
        try:
            pages = json.load(urllib.request.urlopen(f"http://127.0.0.1:{self.port}/json", timeout=5))
            found = [p for p in pages if p["type"] == "page" and re.search(match, p["url"])]
            if not found:
                raise RuntimeError(f"no page {match}")
            self.line = websocket.create_connection(found[0]["webSocketDebuggerUrl"], timeout=15, suppress_origin=True)
        except BaseException:
            # Each left behind is an open file of the adb server, which others use as well
            adb("forward", "--remove", f"tcp:{self.port}", check=False)
            raise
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
    sh("cmd statusbar collapse", check=False)
    if f"{APP}/dev.pschmitt.tmuxharness.MainActivity" not in top():
        sh(f"am start -W --activity-clear-top -n {MAIN}")
    ask("document.querySelectorAll('dialog[open]').forEach((d) => d.close())")
    if not ask(f"!!{PROMPT}"):
        wait("!!document.querySelector(\"a[href^='#/s/']\")", "no conversation in the list")
        ask("location.hash = document.querySelector(\"a[href^='#/s/']\").getAttribute('href')")
    wait(f"!!{PROMPT} && document.body.innerText.includes('Berlin')", "the conversation is not there")


def clear():
    ask(f"(() => {{ const p = {PROMPT}; p.focus(); document.execCommand('selectAll'); document.execCommand('delete'); p.blur() }})()")
    wait(f"!{TOLD}.trim()", "the prompt is not empty")


def nginx(on):
    """The server, there or gone. Not `quit`: it would go on for the connections there are, and then remove the pid of the next one."""
    conf = ["nginx", "-e", OUT / "nginx.log", "-c", f"{os.environ['WORK']}/nginx.conf"]
    there = (pathlib.Path(os.environ["WORK"]) / "nginx.pid").exists
    if on:
        subprocess.Popen(conf)
    else:
        subprocess.run([*conf, "-s", "stop"], check=True)
    until(lambda: there() == on, "nginx does not start" if on else "nginx does not stop")
    time.sleep(1)


# --- the tests, in their order


def test_server():
    """The first start asks for the server, and takes only one that is there and is one."""
    adb("uninstall", APP, check=False)
    adb("install", "-r", os.environ["APK"])
    if os.environ.get("UNLOCK"):
        # That may take longer than its screen stays on
        subprocess.run(os.environ["UNLOCK"], shell=True, stdout=subprocess.DEVNULL, check=False)
    adb("reverse", f"tcp:{PORT}", f"tcp:{PORT}")
    adb("reverse", f"tcp:{PORT + 1}", f"tcp:{PORT + 1}")
    sh(f"am start -W -n {MAIN}")
    until(lambda: seen("Connect to a server"), "it does not ask for the server")
    shot("01-server")
    for address, answer in [
        (f"http://{SERVER}", "Only HTTPS connections are supported\\."),
        ("two words", "Enter a valid server address.*"),
        ("localhost:9", "The server is not responding.*"),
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
    until(lambda: seen("Signed out"), "it does not go on to the sign-in")
    shot("03-signed-out")


def test_unreachable():
    """Without the server there is a page that says so, and a way to try again."""
    sh(f"am force-stop {APP}")
    nginx(False)
    sh(f"am start -W -n {MAIN}")
    until(lambda: seen(said("not_there")), "nothing tells of it")
    shot("04-unreachable")
    nginx(True)
    tap("Try again")
    until(lambda: seen("Signed out"), "it did not try again")


class Mute:
    """In place of the server: takes connections and never says a word, as a network may that drops what it does not like."""

    def __enter__(self):
        nginx(False)
        self.ear = socket.create_server(("127.0.0.1", PORT))

    def __exit__(self, *_):
        self.ear.close()
        nginx(True)


class Held:
    """The daemon stops answering; the gateway in front of it goes on."""

    def __enter__(self):
        self.pid = next(int(p.parent.name) for p in pathlib.Path("/proc").glob("[0-9]*/cmdline") if f"{os.environ['WORK']}/d.sock\0--".encode() in p.read_bytes() + b"--" and b"tmux-harnessd\0" in p.read_bytes())
        os.kill(self.pid, signal.SIGSTOP)

    def __exit__(self, *_):
        os.kill(self.pid, signal.SIGCONT)


def forget_lists():
    """What the page kept of the conversations: it would show that."""
    ask("""new Promise((done) => {
        const asked = indexedDB.open('tmux-harness', 1)
        asked.onsuccess = () => {
            const all = asked.result.transaction(['lists', 'talks'], 'readwrite')
            all.objectStore('lists').clear()
            all.objectStore('talks').clear()
            all.oncomplete = () => { asked.result.close(); done(true) }
        }
    })""")


def said(name):
    """One of the shell's own texts, as a pattern."""
    texts = (pathlib.Path(__file__).resolve().parents[2] / "android/shell/src/main/res/values/strings.xml").read_text()
    return re.escape(html.unescape(re.search(rf'name="shell_{name}">([^<]*)<', texts)[1]).replace("\\'", "'"))


def middle():
    """The part of the screen that has the logo while the page loads: some of its rows, four bytes a pixel."""
    raw = adb("exec-out", "screencap", binary=True)
    wide, high = struct.unpack_from("<II", raw)
    body = raw[len(raw) - wide * high * 4 :]
    return [body[(y * wide + wide // 3) * 4 : (y * wide + wide * 2 // 3) * 4] for y in range(high * 43 // 100, high * 57 // 100, 4)]


def lit(rows):
    """How much of it is not the ground."""
    ground = rows[0][:4]
    dots = [row[i : i + 4] for row in rows for i in range(0, len(row), 16)]
    return sum(dot != ground for dot in dots) / len(dots)


def test_mute():
    """A server that does not even refuse: the logo, then in words what is waited for, then that it is not there."""
    sh(f"am force-stop {APP}")
    with Mute():
        sh(f"am start -W -n {MAIN}")
        began = time.time()
        until(lambda: there("Loading"), "no logo while it connects", 6)
        until(lambda: there(said("connecting")), "it does not say what it waits for", 10)
        assert time.time() - began > 2, "it says so at once"
        shot("04b-connecting")
        until(lambda: there(said("not_there")), "it goes on for ever", 25)
        assert not there("Loading"), "the logo is still there"
        tap("Try again")
        until(lambda: there("Loading"), "no logo while it tries again", 6)
    tap("Try again", 30)
    until(lambda: there("Signed out"), "it did not try again")
    assert not there("Loading"), "the logo is over the sign-in"


def times():
    """How long a start took, in ms since Android began it: until the page began, until it ran, and until it had drawn something."""
    wait("!!performance.getEntriesByName('drawn').length", "the page does not say that it has drawn something", 30)
    at, begun, ran, drawn = ask("""(() => {
        const [page] = performance.getEntriesByType('navigation')
        return [performance.timeOrigin, page.responseEnd, page.domInteractive, performance.getEntriesByName('drawn')[0].startTime]
    })()""")
    launch = sh("logcat -d -b events -v epoch | grep -E 'wm_create_activity|wm_restart_activity' | tail -1")
    origin = at - float(launch.split()[0]) * 1000
    return [round(origin + part) for part in (0, begun, ran, drawn)]


def test_times():
    """Not a test: prints how long cold starts take, page and conversations from the server each time."""
    for _ in range(6):
        sh(f"am force-stop {APP}; sleep 1; am start -W -n {MAIN}")
        print("start: page asked for, there, run, drawn (ms):", *times(), flush=True)
        time.sleep(1)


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


def test_loading():
    """The logo is over the page until that has drawn something, moves, and stays away while the page lives."""
    wait("!!document.querySelector(\"a[href^='#/s/']\")", "no list")
    until(lambda: not there("Loading"), "the logo stays")
    forget_lists()
    with Held():
        sh(f"am force-stop {APP}; am start -W -n {MAIN}")
        # Away and back: it goes on. The page itself says after 8 s that nobody answers
        sh("input keyevent HOME; sleep 0.5")
        sh(f"am start -W -n {MAIN}")
        until(lambda: there(said("fetching")), "it does not say what it waits for", 6)
        shot("07b-loading")
        first = middle()
        assert lit(first) > 0.05, f"no logo: {lit(first)}"
        assert any(middle() != first for _ in range(4)), "nothing moves"
        until(lambda: there("Connecting.*"), "the page never says itself that nobody answers", 15)
    wait("!!document.querySelector(\"a[href^='#/s/']\")", "no list once the daemon answers", 30)
    until(lambda: not there("Loading"), "the logo stays over the list", 5)
    before = pid()
    sh("input keyevent HOME; sleep 1")
    sh(f"am start -W -n {MAIN}")
    assert pid() == before and not there("Loading"), "the logo comes although the page is alive"
    # Without motion it only stands there
    forget_lists()
    scale = sh("settings get global animator_duration_scale")
    sh("settings put global animator_duration_scale 0")
    try:
        with Held():
            sh(f"am force-stop {APP}; am start -W -n {MAIN}")
            until(lambda: there(said("fetching")), "no words without motion", 12)
            first = middle()
            assert lit(first) > 0.05, "no logo without motion"
            for _ in range(4):
                time.sleep(0.7)
                assert middle() == first, "it moves"
        until(lambda: not there("Loading"), "it stays without motion", 30)
    finally:
        # Android does not notice when it is deleted
        sh(f"settings put global animator_duration_scale {1 if scale == 'null' else scale}")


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


def keyboard(what, said=""):
    """What the test's keyboard answers."""
    out = sh(f"am broadcast -n {APP}/dev.pschmitt.tmuxharness.TestKeyboard\\$Told --es what {what} --es said '{said}'")
    return re.search(r'data="([^"]*)"', out)[1]


def test_images():
    """Images of the keyboard and of Android's Paste are attached, and only a prompt is offered to it for that."""
    talk()
    clear()
    before = sh("settings get secure default_input_method")
    mine = f"{APP}/dev.pschmitt.tmuxharness.TestKeyboard"
    sh(f"ime enable {mine}; ime set {mine}")
    names = lambda *all_of: wait(f"JSON.stringify({NAMES}) === {json.dumps(json.dumps(all_of, separators=(',', ':')))}", f"not attached: {all_of}")
    drop = lambda: ask("document.querySelectorAll('[aria-label=Attachments] [aria-label^=Remove]').forEach((b) => b.click())")
    try:
        time.sleep(1)
        press(PROMPT)
        until(lambda: "image/" in keyboard("offered"), "the keyboard is not told that the prompt takes images")

        # In the middle of a word, which goes on after it
        keyboard("compose", "hel")
        for n, ending in enumerate(("png", "gif", "webp"), 1):
            assert keyboard("commit", ending) == "true", f"a {ending} is refused"
            wait(f"{ATTACHED} === {n}", f"the {ending} is not attached")
        names("pasted.png", "pasted.gif", "pasted.webp")
        keyboard("compose", "hello")
        keyboard("finish")
        wait(f"{TOLD}.trim() === 'hello'", "the word is broken")
        assert ask(f"document.activeElement === {PROMPT}"), "the prompt lost the focus"
        assert "mInputShown=true" in sh("dumpsys input_method | grep -m1 mInputShown=", check=False), "the keyboard went away"
        wait("document.querySelectorAll('[aria-label=Attachments] img').length === 3", "there is no preview")
        wait("!!document.querySelector('[aria-label=Attachments] li.done')", "it is not uploaded")
        shot("45-images")
        # As it was, with both of its pictures
        assert "65 B" in ask("document.querySelector('[aria-label=Attachments] [aria-label=\"pasted.gif\"]').innerText"), "the GIF was changed"
        drop()
        names()

        # Without a network it waits
        nginx(False)
        assert keyboard("commit", "png") == "true"
        wait("!!document.querySelector('[aria-label=Attachments] li.held')", "it does not wait for the network", 30)
        nginx(True)
        drop()

        # Paste of Android's own menu. The clipboard of a phone in use is left alone
        for clip, attached, words in () if PHONE else (("gif", ["pasted.gif"], ""), ("text", [], "copied words")):
            ask(f"(() => {{ const p = {PROMPT}; document.execCommand('selectAll'); document.execCommand('delete') }})()")
            keyboard(*(("copy", clip) if attached else ("copy-text", words)))
            press(PROMPT, long=True)
            until(lambda: seen("Paste"), "there is no Paste")
            if attached:
                shot("46-paste")
            tap("Paste")
            names(*attached)
            wait(f"{TOLD}.trim() === {json.dumps(words)}", "not what was copied")
            drop()

        # Any other field takes text only
        ask("(() => { const f = document.createElement('input'); f.id = 'other'; f.style = 'position:fixed;top:40%;left:10%;width:80%;height:4rem;z-index:99'; document.body.append(f) })()")
        press("document.querySelector('#other')")
        wait("document.activeElement?.id === 'other'", "the other field has no focus")
        until(lambda: keyboard("offered") == "", "another field is said to take images")
        assert keyboard("commit", "png") == "false", "another field takes an image"
        press(PROMPT)
        until(lambda: "image/" in keyboard("offered"), "the prompt is not said to take images again")
        time.sleep(1)
        assert ask(ATTACHED) == 0
    finally:
        nginx(True)
        ask("document.querySelector('#other')?.remove()")
        sh(f"ime set {before}; ime disable {mine}", check=False)
    clear()


def hears(what, said="", who="TestRecognition"):
    """What Android's recognition, or the app's own, hears from now on; its answer to `asked` as a dictionary."""

    def tell():
        out = sh(f"am broadcast -n {APP}/dev.pschmitt.tmuxharness.{who}\\$Told --es what {what} --es said '{said}'")
        return re.search(r'data="([^"]*)"', out)[1]

    if what == "asked":
        return dict(re.findall(r"(\w+)=(\[[^]]*\]|\S+)", tell()))
    # The page is ready a little before the recognizer is
    until(lambda: tell() == "done", f"nobody listens to {what} {said}")


def test_records():
    """The page may record for our own server's recognizer, once Android was asked, and never gets the camera."""
    talk()
    sh(f"pm revoke {APP} android.permission.RECORD_AUDIO", check=False)
    talk()
    get = """navigator.mediaDevices.getUserMedia(%s).then((s) => { s.getTracks().forEach((t) => t.stop()); return 'recorded' }, (e) => e.name)"""
    # A container has neither camera nor microphone, and WebView looks for them first
    none = ("NotFoundError", "NotReadableError")
    camera = [ask(get % what) for what in ("{ video: true }", "{ video: true, audio: true }")]
    print("the page's camera:", camera)
    assert "recorded" not in camera, "the page can have the camera"
    assert "MainActivity" in top(), "it asks for the microphone, but gets nothing of what it wanted"
    ask(f"window.got = ''; {get % '{ audio: true }'}.then((r) => {{ window.got = r }}); 0")
    time.sleep(2)
    if ask("window.got") not in none:
        until(lambda: "GrantPermissions" in top(), "Android does not ask")
        sh("input keyevent KEYCODE_BACK")
        wait("window.got === 'NotAllowedError'", "it records without being allowed to")
    sh(f"pm grant {APP} android.permission.RECORD_AUDIO")
    talk()
    got = ask(get % "{ audio: true }")
    assert got == "recorded" or got in none, f"it does not record: {got}"
    print("the page's microphone:", got)


def own(what, said=""):
    return hears(what, said, "TestOwn")


def test_voice():
    """Voice input: what the phone has for it, what becomes of the words, and that none are lost or go elsewhere unasked."""
    before = sh("settings get secure voice_recognition_service")
    mine = f"{APP}/dev.pschmitt.tmuxharness.TestRecognition"
    sh(f"settings put secure voice_recognition_service {mine}; pm grant {APP} android.permission.RECORD_AUDIO")
    bar = "document.querySelector('.voice[role=group]')"
    heard = "document.querySelector('.heard')?.innerText"
    button = lambda name: BUTTON % json.dumps(name)
    alert = "[...document.querySelectorAll('[role=alert]')].map((a) => a.innerText).join()"
    level = f"Math.max(...[...{bar}.querySelectorAll('i')].map((i) => new DOMMatrix(getComputedStyle(i).transform).d))"
    starts = lambda: int(hears("asked").get("starts", 0))

    def begin(**stored):
        talk()
        ask("Object.keys(localStorage).filter((k) => k.startsWith('voice')).forEach((k) => localStorage.removeItem(k))")
        ask(f"Object.entries({json.dumps(stored)}).forEach(([k, v]) => localStorage.setItem('voice-' + k, v))")
        ask("location.reload()")
        time.sleep(1)
        talk()
        clear()

    def speak():
        press(button("Voice typing"))
        wait(f"!!{bar} && !!{bar}.querySelector('.ready')", "it does not listen")

    try:
        # A phone without any of its own, and with a default one
        own("there")
        own("can")
        begin()
        if not PHONE:
            speak()
            until(lambda: hears("asked")["language"].startswith("en"), "Android's is not asked, or for another language")
            until(lambda: int(hears("asked")["given"]) > 32000, "it is given no sound")
            hears("partial", "run the")
            wait(f"/^Run the$/i.test({heard}.trim())", "the first words do not show")
            wait(f"{level} > 0.3", "the level does not move")
            hears("segment", "run the tests")
            time.sleep(6)
            hears("partial", "and then")
            wait(f"/^Run the tests and then$/i.test({heard}.trim())", "a pause ends it, or words are lost")
            time.sleep(0.5)
            shot("47-voice")
            # It ends by itself, and fails: on it goes
            for what, said in (("over", ""), ("error", "7"), ("error", "5")):
                was = starts()
                hears(what, said)
                until(lambda: starts() > was, f"no further go after {what} {said}")
            hears("segment", "deploy")
            wait(f"/run the tests and then deploy$/i.test({heard}.trim())", "words are lost between two goes")
            press(button("Done"))
            wait(f"!{bar} && /^Run the tests and then deploy$/i.test({TOLD}.trim())", "the words are not in the prompt")
            clear()

            # Into the background
            speak()
            hears("partial", "half a sentence")
            sh("input keyevent KEYCODE_HOME")
            time.sleep(2)
            was = hears("asked")["given"]
            time.sleep(1)
            assert hears("asked")["given"] == was, "it goes on in the background"
            talk()
            wait(f"!{bar} && /^half a sentence$/i.test({TOLD}.trim())", "the words are gone")
            clear()

            # Held
            x, y = place(button("Voice typing"))
            holding = subprocess.Popen(["adb", "shell", f"input swipe {x} {y} {x} {y} 5000"])
            until(lambda: "Release to finish" in (ask(f"{bar}?.innerText") or ""), "it is not held")
            hears("partial", "only while held")
            holding.wait()
            wait(f"!{bar} && /^only while held$/i.test({TOLD}.trim())", "letting go does not end it")
            clear()

        # The app's own, which stays on the phone
        own("there", "en-US")
        begin()
        was = starts()
        speak()
        assert int(own("asked")["starts"]) > 0
        own("partial", "This one")
        own("kept", "This one stays here.")
        own("partial", "And goes")
        wait(f"{heard}.trim() === 'This one stays here. And goes'", "the app's own recognizer is not heard")
        if not PHONE:
            # It fails, and there is nothing else on the phone: that is said, and nobody else is asked
            own("fail")
            wait(f"{alert}.includes('On-device recognition failed')", "nobody says that it failed")
            assert starts() == was, "it was sent elsewhere"
            wait(f"{TOLD}.trim() === 'This one stays here. And goes'", "what was said is gone")
            time.sleep(1)
            shot("48-voice-failed")
            press(button("Use online recognition"))
            until(lambda: starts() == was + 1, "the other one does not start")
            hears("segment", "in the cloud")
            press(button("Done"))
            wait(f"{TOLD}.trim() === 'This one stays here. And goes in the cloud'", "its words are not there")
        else:
            press(button("Cancel"))
        clear()

        # A model that could be fetched, and only by a press
        own("there")
        own("can", "en-US")
        if not PHONE:
            was = starts()
            press(button("Voice typing"))
            wait(f"/English isn.t downloaded/.test({alert})", "nobody says that the model is missing")
            assert starts() == was, "it was sent elsewhere"
            assert own("asked")["coming"] == "[]", "it was fetched by itself"
            press(button("Voice settings"))
            wait(f"!!{button('Download English')}", "nothing to download it with")
            time.sleep(1)
            shot("49-voice-settings")
            press(button("Download English"))
            until(lambda: own("asked")["coming"] == "[en-US]", "it is not fetched")
            wait("document.querySelector('dialog[open]').innerText.includes('Downloading…')", "nobody says that it comes")
            own("there", "en-US")
            own("fetched")
            wait("document.querySelector('dialog[open]').innerText.includes('Downloaded · Gemini Nano')", "nobody says that it is there")
            # Off: the default one
            ask("document.querySelector('dialog[open] [role=switch][aria-label=\"On-device recognition\"]').click()")
            wait("document.querySelector('dialog[open]').innerText.includes('Audio may be sent to Google')", "nobody says where it goes")
            time.sleep(1)
            shot("50-voice-default")
            talk()
            speak()
            until(lambda: starts() == was + 1, "off does not mean the default one")
            press(button("Cancel"))
            wait(f"!{bar}", "Cancel does not end it")
    finally:
        own("there")
        own("can")
        sh(f"settings put secure voice_recognition_service '{before}'" if before not in ("", "null") else "settings delete secure voice_recognition_service")
        ask("Object.keys(localStorage).filter((k) => k.startsWith('voice')).forEach((k) => localStorage.removeItem(k))")
        ask("location.reload()")
        time.sleep(1)
    talk()
    clear()


def test_spoken():
    """On a phone that can: its own recognition with real speech. SPOKEN=FILE, 16 kHz mono PCM; WORDS, a pattern of what it says; LANGUAGES as in the settings."""
    begins = time.time()
    adb("push", os.environ["SPOKEN"], "/data/local/tmp/said.pcm")
    sh(f"chmod 644 /data/local/tmp/said.pcm; run-as {APP} sh -c 'mkdir -p files; cat /data/local/tmp/said.pcm > files/said.pcm'; rm /data/local/tmp/said.pcm; pm grant {APP} android.permission.RECORD_AUDIO")
    talk()
    clear()
    ask(f"localStorage.setItem('voice-languages', {json.dumps(os.environ.get('LANGUAGES', 'en-US'))}); localStorage.setItem('voice-local', {json.dumps(os.environ.get('LOCAL', 'on'))}); location.reload()")
    time.sleep(1)
    # OWN: how the app's own does. "fail" after a while: Android's goes on from there
    fails = os.environ.get("OWN") == "fail"
    own("there", "en-US" if fails else "")
    talk()
    try:
        press(BUTTON % '"Voice typing"')
        said = lambda: ask("document.querySelector('.heard')?.innerText") or ""
        if fails:
            own("partial", "this is said again")
            time.sleep(2)
            own("fail")
        long = pathlib.Path(os.environ["SPOKEN"]).stat().st_size / 32000
        last = ""
        while time.time() - begins < long + 45:
            now = said()
            if now != last:
                print(f"     {time.time() - begins:5.1f} {now}", flush=True)
                last = now
            if re.search(os.environ["WORDS"], now, re.I | re.S):
                break
            time.sleep(0.4)
        else:
            raise AssertionError(f"not understood: {last!r}")
        shot("51-spoken")
        ask(f"({BUTTON % '\"Done\"'}).click()")
        wait(f"!document.querySelector('.voice') && {TOLD}.trim().length > 20", "the words are not in the prompt")
        print("     in the prompt: " + ask(f"{TOLD}"), flush=True)
    finally:
        own("there")
        sh(f"run-as {APP} rm files/said.pcm", check=False)
        ask("localStorage.removeItem('voice-languages'); localStorage.removeItem('voice-local'); location.reload()")
        time.sleep(1)
        talk()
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
    until(lambda: not there("Copy"), "the menu stays")
    shot("12-quoted")
    clear()


def test_share():
    """Text and files of other apps go into a conversation."""
    talk()
    sheet = dialog("Add to conversation")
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
    wait(dialog("Add to conversation"), "no dialog")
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


GIVEN = [f"android.permission.READ_MEDIA_{what}" for what in ("IMAGES", "VIDEO", "VISUAL_USER_SELECTED")]
ALBUM = "/sdcard/Pictures/tmux-harness-e2e"
# On a phone in use so many that no picture of theirs comes into sight
SCENES = 60 if PHONE else 14
pushed = 0
ATTACHED = "[...document.querySelectorAll('[aria-label=Attachments] li')].length"
NAMES = "[...document.querySelectorAll('[aria-label=Attachments] li')].map((l) => l.ariaLabel)"


def scene(n, width=360, height=480):
    """An invented picture: hills under a sun, each in other colours."""
    hues = [(255, 183, 94), (120, 170, 255), (255, 120, 140), (150, 220, 190), (190, 150, 255), (255, 220, 130)]
    sky, land = hues[n % 6], hues[(n * 5 + 2) % 6]
    sun = (width * (0.25 + 0.1 * (n % 6)), height * (0.22 + 0.05 * (n % 4)))
    rows = bytearray()
    for y in range(height):
        rows.append(0)
        for x in range(width):
            far = height * 0.55 + 40 * math.sin(x / 55 + n)
            near = height * 0.75 + 30 * math.sin(x / 38 + n * 2)
            if y > near:
                color = [c * 0.35 for c in land]
            elif y > far:
                color = [c * 0.6 for c in land]
            elif (x - sun[0]) ** 2 + (y - sun[1]) ** 2 < 42**2:
                color = (255, 250, 235)
            else:
                color = [c * (0.55 + 0.45 * y / far) for c in sky]
            rows += bytes(int(c) for c in color)
    chunk = lambda kind, data: struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    head = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", head) + chunk(b"IDAT", zlib.compress(bytes(rows))) + chunk(b"IEND", b"")


def album():
    """Pictures and a video on the device, newer than all others there."""
    global pushed
    pushed = int(sh("date +%s")) - 1
    here = OUT / "album"
    if not here.exists():
        here.mkdir()
        for n in range(SCENES):
            (here / f"scene-{n:02}.png").write_bytes(scene(n))
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "testsrc2=size=360x480:rate=24:duration=7", "-pix_fmt", "yuv420p", here / "scene-film.mp4"], check=True)
    sh(f"mkdir -p {ALBUM}")
    # The newest first in the app: the last one, the film, then the others. Android notes when it saw them, in seconds
    scenes = [here / f"scene-{n:02}.png" for n in range(SCENES)]
    for files in (scenes[:-1], [here / "scene-film.mp4"], scenes[-1:]):
        adb("push", *files, f"{ALBUM}/")
        # All at once: one by one it takes so long that a phone switches its screen off
        sh(f"content call --uri content://media --method scan_file --arg {ALBUM} >/dev/null", check=False)
        time.sleep(1.1)
    until(lambda: sh(f"content query --uri content://media/external/file --projection _id --where \"_data LIKE '%/tmux-harness-e2e/scene-%' AND media_type IN (1, 3)\" | grep -c _id") == str(SCENES + 1), "Android does not list the pictures")


def shot_of_sheet(name):
    """On a phone in use only while nothing but the invented ones can be seen: they are the newest, and all are of today."""
    if PHONE:
        before = int(sh(f"content query --uri content://media/external/file --projection _id --where \"date_added > {pushed} AND _data NOT LIKE '%/tmux-harness-e2e/%' AND media_type IN (1, 3)\" | grep -c _id", check=False) or 0)
        assert not before and len(tiles()) < SCENES, "there may be pictures of theirs"
    shot(name)


def unalbum():
    sh(f"content delete --uri content://media/external/file --where \"_data LIKE '%/tmux-harness-e2e/%'\"; rm -rf {ALBUM}", check=False)


def attach():
    press(BUTTON % json.dumps("Attach files"))
    until(lambda: there("Gallery", "Camera"), "the sheet does not open")
    time.sleep(0.8)


def tiles():
    return sorted((n for n in screen() if re.match("(Photo|Video), ", n.get("content-desc") or "")), key=lambda n: (bounds(n)[1], bounds(n)[0]))


def touch(node, long=False):
    x, y, right, bottom = bounds(node)
    x, y = (x + right) // 2, (y + bottom) // 2
    sh(f"input swipe {x} {y} {x} {y} 900" if long else f"input tap {x} {y}")


def gone():
    ours = lambda: [n.get("text") for n in screen() if n.get("package") == APP and n.get("text")]
    try:
        until(lambda: "Gallery" not in ours(), "the sheet stays")
    except AssertionError as e:
        raise AssertionError(f"{e}, with {ours()[:12]} in {top()[-120:]}") from None


def forget():
    ask("document.querySelectorAll('[aria-label=Attachments] button').forEach((b) => /Remove/.test(b.ariaLabel || b.title) && b.click())")
    wait(f"{ATTACHED} === 0", "the attachments stay")


def test_sheet():
    """The app's own sheet: photos if it may see them, the camera, and an answer for the page whatever happens."""
    talk()
    sh(f"for p in {' '.join(GIVEN)}; do pm revoke {APP} $p; pm clear-permission-flags {APP} $p user-set user-fixed; done", check=False)
    album()
    talk()
    try:
        # Without access: the camera, the gallery and files, and why it asks
        attach()
        shot("30-sheet-asks")
        assert there("Allow access", "Files") and not tiles(), "it does not tell what it wants"
        for leave in ("Back", "Close", "outside"):
            if leave == "Back":
                sh("input keyevent KEYCODE_BACK")
            elif leave == "Close":
                tap("Close")
            else:
                sh("input tap 500 250")
            gone()
            assert ask(ATTACHED) == 0
            # The button works again only if the page was answered
            attach()

        # The camera, and none after all
        tap("Camera")
        tap("Take it")
        gone()
        wait(f"{ATTACHED} === 1", "the photo is not attached")
        first = ask(NAMES)
        attach()
        tap("Camera")
        until(lambda: seen("Take it"), "no camera")
        sh("input keyevent KEYCODE_BACK")
        until(lambda: seen("Gallery"), "it does not come back to the sheet")
        tap("Close")
        gone()
        forget()

        # Android ends the app behind the camera: the photo is not lost
        attach()
        tap("Camera")
        until(lambda: seen("Take it"), "no camera")
        old = pid()
        sh(f"run-as {APP} kill -9 {old[0]}")
        until(lambda: pid() != old, "it does not end")
        tap("Take it")
        # The first may be back: WebView had no time to write down that it was removed
        wait(f"!!{PROMPT} && {NAMES}.some((n) => !{json.dumps(first)}.includes(n))", "the photo is lost", 40)
        time.sleep(1)
        new = [name for name in ask(NAMES) if name not in first]
        assert len(new) == 1, f"it came more than once: {new}"
        forget()
        attach()

        # With access
        tap("Allow access")
        tap("Allow all|Allow")
        until(lambda: len(tiles()) >= 5, "there are no photos")
        time.sleep(1.5)
        shot_of_sheet("31-sheet")
        found = tiles()
        assert "Video, 0:07" in found[1].get("content-desc"), f"the video is not told: {[n.get('content-desc') for n in found]}"
        touch(found[0])
        touch(found[1])
        touch(found[3])
        until(lambda: there("3 selected", "Add 3"), "it does not count")
        touch(found[3])
        until(lambda: seen("Add 2"), "it does not take one back")
        touch(found[3])
        until(lambda: seen("Add 3"), "it does not take it again")
        time.sleep(0.5)
        shot_of_sheet("32-chosen")
        # Up, and the list in it goes on
        sh("input swipe 500 1500 500 500 300")
        time.sleep(1)
        shot_of_sheet("33-full")
        assert bounds(seen("Close"))[1] < 500, "it is not pulled up"
        sh("input swipe 500 700 500 1900 150")
        time.sleep(1)
        touch(tiles()[2], long=True)
        until(lambda: seen("Select"), "it is not shown large")
        time.sleep(1)
        shot("34-large")
        sh("input swipe 900 1100 200 1100 120")
        until(lambda: seen("Selected"), "no swipe to the next one")
        sh("input keyevent KEYCODE_BACK")
        until(lambda: seen("Gallery"), "Back closes more than the large one")
        touch(tiles()[1], long=True)
        until(lambda: seen("Selected"), "the video is not shown")
        time.sleep(2.5)
        shot("35-film")
        tap("Add 3")
        gone()
        wait(f"{ATTACHED} === 3", "they are not attached")
        wait("[...document.querySelectorAll('[aria-label=Attachments] li')].every((l) => !/%|waiting/.test(l.innerText))", "they do not go up", 40)
        names = ",".join(ask(NAMES))
        assert "scene-film.mp4" in names and names.count("scene-") == 3, names
        shot("36-attached")
        forget()

        # Pulled down it goes, and the page is answered
        attach()
        x, y, right, bottom = bounds(seen("Attach"))
        sh(f"input swipe 500 {y} 500 2200 200")
        gone()
        # Only some of them: the way to more is there
        sh(f"pm revoke {APP} {GIVEN[0]}; pm revoke {APP} {GIVEN[1]}")
        time.sleep(1)
        sh(f"pm grant {APP} {GIVEN[2]}", check=False)
        talk()
        attach()
        until(lambda: seen("Select more photos"), "no way to more of them")
        shot("37-some")
        tap("Close")
        gone()

        # Off: Android's own, and no access is left
        sh(f"pm grant {APP} {GIVEN[0]}")
        talk()
        command("App settings")
        until(lambda: "OptionsActivity" in top(), "no settings")
        sh("input swipe 500 1700 500 500 200")
        time.sleep(1)
        flip("Built-in photo picker")
        until(lambda: not on("Built-in photo picker"), "it stays on")
        shot("38-off")
        sh(f"am force-stop {APP}")
        time.sleep(2)
        talk()
        until(lambda: f"{GIVEN[0]}: granted=true" not in sh(f"dumpsys package {APP}"), "the access stays")
        press(BUTTON % json.dumps("Attach files"))
        until(lambda: "MainActivity" not in top(), "Android's chooser does not come")
        assert not there("Gallery"), "the sheet comes though it is off"
        sh("input keyevent KEYCODE_BACK")
        until(lambda: "MainActivity" in top(), "the chooser stays")
        command("App settings")
        until(lambda: "OptionsActivity" in top(), "no settings")
        sh("input swipe 500 1700 500 500 200")
        time.sleep(1)
        flip("Built-in photo picker")
        until(lambda: on("Built-in photo picker"), "it stays off")
        sh("input keyevent KEYCODE_BACK")
    finally:
        unalbum()


def test_files():
    """A picture of the conversation comes down to the phone."""
    talk()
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
    # That ends the app, if it had the permission
    sh(f"pm revoke {APP} android.permission.RECORD_AUDIO", check=False)
    talk()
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


def tell(words):
    """Types into the agent's own terminal."""
    subprocess.run(["tmux", "-S", os.environ["TMUX_SOCKET"], "send-keys", "-t", "main:0.0", words, "Enter"], check=True)


class Daemon(http.client.HTTPConnection):
    def __init__(self):
        super().__init__("localhost", timeout=10)

    def connect(self):
        self.sock = socket.socket(socket.AF_UNIX)
        self.sock.connect(f"{os.environ['WORK']}/d.sock")

    def ask(self, method, path, body=None):
        self.request(method, path, json.dumps(body) if body else None, {"Content-Type": "application/json"})
        return json.loads(self.getresponse().read() or b"null")


def sessions():
    all_of = Daemon().ask("GET", "/v1/sessions")
    return all_of["sessions"] if isinstance(all_of, dict) else all_of


def hook(name, s=None, **event):
    """What the agent tells the daemon by itself, of its first conversation or of [s]."""
    s = s or sessions()[0]
    said = {"session_id": s["id"].split(":", 1)[1], "transcript_path": s["transcriptPath"], "hook_event_name": name, **event}
    Daemon().ask("POST", "/v1/hook", {"pane_id": s["paneId"], "event": said})


def turn(prompt):
    """A turn of the agent, with its hooks: they tell that it is done."""
    hook("UserPromptSubmit", prompt=prompt)
    tell(prompt)
    until(lambda: f"Echo: **{prompt}**" in log(), "the agent does not answer")
    hook("Stop")


def log():
    """All that the agent wrote down."""
    return "".join(f.read_text() for f in pathlib.Path(os.environ["WORK"]).glob(".claude/projects/*/*.jsonl"))


def notes():
    """What the app shows in the notification shade, as Android keeps it, without the line of its connection."""
    all_of = sh("dumpsys notification --noredact").split("NotificationRecord(")
    return [n for n in all_of[1:] if f"pkg={APP}" in n and "channel=line" not in n and re.search("channel=(asks|done)", n)]


def shade(on):
    sh(f"cmd statusbar {'expand-notifications' if on else 'collapse'}")
    time.sleep(1)


def command(name):
    """One of the page's search."""
    ask("document.body.dispatchEvent(new KeyboardEvent('keydown', { key: 'k', ctrlKey: true, bubbles: true, cancelable: true }))")
    find = f"[...document.querySelectorAll('dialog[open] [role=option]')].find((o) => o.textContent.includes({json.dumps(name)}))"
    wait(f"!!{find}", f"no {name!r} in the search")
    ask(f"{find}.scrollIntoView({{ block: 'center' }})")
    time.sleep(0.5)
    press(find)


def test_launcher():
    """The latest conversations are in the launcher's menu, and something shared with one of them goes right there."""
    talk()
    held = until(lambda: re.search(r"ShortcutInfo \{id=(claude:[^,]+)", sh(f"dumpsys shortcut {APP}")), "no shortcut to the conversation")
    ask("location.hash = '#/'")
    sh(f"am start -W -a android.intent.action.VIEW -d 'dev.pschmitt.tmuxharness:/s/{urllib.parse.quote(held[1], safe='')}' -n {MAIN}")
    wait(f"!!{PROMPT}", "the shortcut does not open the conversation")
    ask("location.hash = '#/'")
    wait(f"!{PROMPT}", "it stays")
    sh(f"am start -W -a android.intent.action.SEND -t text/plain --es android.intent.extra.TEXT 'words for this one' --es android.intent.extra.shortcut.ID '{held[1]}' -n {MAIN}")
    wait(f"!!{PROMPT} && {TOLD}.includes('words for this one')", "it is not in the prompt of that conversation")
    assert not ask("!!document.querySelector('dialog[open]')"), "it asks again"
    clear()


def test_tile():
    """The tile of the quick settings opens the dialog for a new conversation."""
    talk()
    tile = f"{APP}/dev.pschmitt.tmuxharness.NewTile"
    sh(f"cmd statusbar add-tile {tile}")
    try:
        time.sleep(2)
        sh("input keyevent KEYCODE_HOME")
        sh(f"cmd statusbar click-tile {tile}")
        until(lambda: APP in top(), "the tile does not open the app")
        wait(dialog("New conversation"), "no dialog for a new conversation")
        time.sleep(1)
        shot("21-new")
    finally:
        sh(f"cmd statusbar remove-tile {tile}; cmd statusbar collapse")
    ask("document.querySelectorAll('dialog[open]').forEach((d) => d.close())")


def allow():
    """Notifications, if Android asks for them."""
    if int(sh("getprop ro.build.version.sdk")) < 33 or "POST_NOTIFICATIONS: granted=true" in sh(f"dumpsys package {APP}"):
        return
    until(lambda: "GrantPermissions" in top(), "Android does not ask")
    time.sleep(1)
    shot("22-may-it")
    tap("Allow")


def test_widget():
    """The widget tells who works and who needs somebody, and opens the conversation."""
    talk()
    command("App settings")
    until(lambda: "OptionsActivity" in top(), "the page does not open the app's settings")
    notes_on = until(lambda: next((n for n in screen() if n.get("text") == "Notifications" and n.get("checkable") == "true"), None), "no switch")
    if notes_on.get("checked") != "true":
        x, y, right, bottom = bounds(notes_on)
        sh(f"input tap {(x + right) // 2} {(y + bottom) // 2}")
    allow()
    tap("Add widget to home screen")
    tap("Add automatically|Add to home screen|Add")
    time.sleep(2)
    sh("input keyevent KEYCODE_HOME")
    time.sleep(1)
    sh("input keyevent KEYCODE_HOME")
    if seen("New conversation") is None:
        # On the next page, if the first has no room
        sh("input swipe 900 1300 100 1300 200")
    until(lambda: seen("New conversation"), "the widget is not on the home screen")
    tell("ask")
    until(lambda: seen("Needs input"), "the widget does not tell that an agent asks")
    # The notification lies over it at first
    until(lambda: seen("Allow") is None, "the notification stays on top")
    time.sleep(1)
    shot("27-widget")
    tap("Needs input")
    until(lambda: APP in top(), "the widget does not open the app")
    wait(f"document.body.innerText.includes('touch hello.txt')", "it does not open the conversation")
    tell("1")
    command("Turn off notifications")
    wait("localStorage.bell === 'off'", "the bell stays on")


def test_locked():
    """On a locked phone Allow asks for the phone's lock first, and nothing reaches the agent before."""
    if PHONE and not os.environ.get("UNLOCK"):
        print("     $UNLOCK is no command that unlocks this phone: not tested", flush=True)
        return
    talk()
    command("Turn on notifications")
    allow()
    until(lambda: "Watch" in sh(f"dumpsys activity services {APP}"), "the connection has no service")
    if PHONE and sh("settings get global zen_mode") != "0":
        print("     Do Not Disturb is on: not tested", flush=True)
        return
    if not PHONE:
        sh("locksettings set-pin 1234")
    try:
        time.sleep(2)
        sh("input keyevent KEYCODE_HOME")
        time.sleep(3)
        said = log().count("You pressed 1.")
        tell("ask")
        until(lambda: any("touch hello.txt" in n for n in notes()), "no notification of a question")
        shut = lambda: "isKeyguardShowing=true" in sh("dumpsys window")
        sh("input keyevent KEYCODE_SLEEP")
        until(shut, "the phone does not lock")
        time.sleep(3)
        sh("input keyevent KEYCODE_WAKEUP")
        time.sleep(1.5)
        ours = "touch hello\\.txt|Needs input"
        until(lambda: any(re.search(ours, n.get("text") or "") for n in screen()), "the locked phone does not tell of it")
        if seen("Allow") is None:
            unfold(ours)
            time.sleep(1.5)
        # A phone that shows nothing private while it is locked has no buttons there either
        if seen("Allow") is not None:
            tap("Allow")
            time.sleep(3)
            assert shut(), "it is unlocked without its lock"
            assert log().count("You pressed 1.") == said, "the answer went out from a locked phone"
        else:
            print("     no buttons on the locked phone", flush=True)
        if PHONE:
            subprocess.run(os.environ["UNLOCK"], shell=True, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        else:
            if not any(n.get("password") == "true" for n in screen()):
                sh("input swipe 500 1900 500 300 200")
                time.sleep(1)
            sh("input text 1234; sleep 0.5; input keyevent KEYCODE_ENTER")
        until(lambda: not shut(), "the phone stays locked")
        time.sleep(4)
        if log().count("You pressed 1.") == said:
            # The question is still there, as Android forgot what was pressed, or there was nothing to press
            print("     not answered by unlocking", flush=True)
            tell("1")
    finally:
        if not PHONE:
            sh("locksettings clear --old 1234")
    talk()
    command("Turn off notifications")
    wait("localStorage.bell === 'off'", "the bell stays on")


def bell():
    talk()
    if "Watch" in sh(f"dumpsys activity services {APP}"):
        return
    command("Turn on notifications")
    allow()
    wait("document.body.innerText.includes('Notifications on')", "the page does not say that they are on")
    until(lambda: "Watch" in sh(f"dumpsys activity services {APP}"), "the connection has no service")


def test_notes():
    """With the bell on the app tells of agents while it is closed, and they can be answered right there."""
    if not PHONE:
        # This ends the app. Out of sight, as only then the WebView writes down at once what the page keeps
        sh("input keyevent KEYCODE_HOME")
        time.sleep(3)
        sh(f"pm revoke {APP} android.permission.POST_NOTIFICATIONS", check=False)
        time.sleep(1)
    bell()
    held = lambda: ask("fetch('/auth/apps').then((r) => r.text())")
    until(lambda: "tmux-harness, " in held(), "it is not among the connected apps")

    time.sleep(3)
    tell("ask")
    wait("document.body.innerText.includes('touch hello.txt')", "the page does not show the question")
    time.sleep(2)
    assert not notes(), "it tells of what is looked at"
    tell("1")
    wait("document.body.innerText.includes('You pressed 1.')", "no answer")

    sh("input keyevent KEYCODE_HOME")
    time.sleep(2)
    tell("ask")
    until(lambda: any("touch hello.txt" in n for n in notes()), "no notification of a question")
    # Do Not Disturb may keep them out of the shade: that is theirs to decide, and nothing can be pressed there then
    hushed = PHONE and sh("settings get global zen_mode") != "0"
    if hushed:
        print("     Do Not Disturb is on: the buttons of notifications are not tested", flush=True)
        tell("2")
    else:
        shade(True)
        if seen("Allow") is None:
            unfold(r"touch hello\.txt")
        until(lambda: seen("Allow"), "no Allow")
        until(lambda: seen("Deny"), "no Deny")
        time.sleep(1)
        if not PHONE:
            # Theirs would be on it
            shot("23-asks")
        tap("Deny")
    # One given elsewhere is no news that hurries: it comes with the next minute's, and "Done" may take its place
    until(lambda: not any("touch hello.txt" in n for n in notes()), "the notification stays after the answer", 75 if hushed else 20)
    until(lambda: "You pressed 2." in log(), "the answer did not arrive")
    shade(False)

    # The connection comes back after the server was away
    nginx(False)
    time.sleep(2)
    nginx(True)
    time.sleep(8)
    turn("all well")
    until(lambda: any("Echo: " in n for n in notes()), "no notification that it is done", 60)
    if not hushed:
        shade(True)
        if seen("Reply") is None:
            unfold("Echo: ")
        tap("Reply")
        time.sleep(1.5)
        write("from the shade")
        time.sleep(1)
        if not PHONE:
            shot("24-reply")
        tap("Send")
        until(lambda: re.search("from the shade", log(), re.I), "the reply did not arrive")
        shade(False)

    ask("location.hash = '#/'")
    # The answer comes after the news that it is done
    turn("look at this")
    until(lambda: any("Echo: " in n for n in notes()), "no notification of the next answer")
    if hushed:
        return
    shade(True)
    tap("Echo: .*look at this.*")
    until(lambda: APP in top(), "the notification does not open the app")
    wait(f"!!{PROMPT}", "it does not open the conversation")
    until(lambda: not notes(), "it stays when it was opened")


def write_down(s, **record):
    """A record in the transcript of a conversation."""
    now = time.strftime("%Y-%m-%dT%H:%M:%S.000Z", time.gmtime())
    with open(s["transcriptPath"], "a") as f:
        f.write(json.dumps({"uuid": secrets.token_hex(8), "timestamp": now, **record}) + "\n")


def step(s, what):
    """The agent runs a command for this, and does not get done with it."""
    call = {"type": "tool_use", "id": f"toolu_{secrets.token_hex(6)}", "name": "Bash", "input": {"command": "make", "description": what}}
    write_down(s, type="assistant", message={"role": "assistant", "model": "claude-test-1", "content": [call]})


def work(s, prompt, what):
    """A turn that goes on until its Stop."""
    hook("UserPromptSubmit", s, prompt=prompt)
    write_down(s, type="user", message={"role": "user", "content": prompt})
    step(s, what)


def live():
    """The notification of agents at work; there is at most one."""
    those = sh("dumpsys notification --noredact").split("\n  Snoozed notifications", 1)[0].split("NotificationRecord(")[1:]
    all_of = [n for n in those if f"pkg={APP} " in n.split("\n", 1)[0] and "channel=live" in n.split("\n", 1)[0]]
    # While it is posted it is listed twice
    assert len({re.search("key=(\\S+?):? ", n)[1] for n in all_of}) < 2, "there are several notifications of agents at work"
    return all_of[0] if all_of else ""


def says(*words):
    return until(lambda: (n := live()) and all(re.search(w, n) for w in words) and n, f"the notification does not say {words}", 30)


def progress(*args):
    """The panel with the steps of the agent."""
    pane = sessions()[0]["paneId"]
    where = {**os.environ, "TMUX": f"{os.environ['TMUX_SOCKET']},0,0", "TMUX_PANE": pane}
    subprocess.run([os.environ["HARNESS"], "panel", *args], check=True, env=where, stdout=subprocess.DEVNULL)


def test_live():
    """While agents work there is one silent notification, which says what they do and only how far it is if somebody knows."""
    bell()
    sh("input keyevent KEYCODE_HOME")
    sdk = int(sh("getprop ro.build.version.sdk"))
    hushed = PHONE and sh("settings get global zen_mode") != "0"
    s = sessions()[0]
    # Whatever is left of the tests before
    hook("Stop", s)
    until(lambda: not live(), "it is there while nobody works", 30)

    work(s, "Look after the clock", "run the tests")
    said = says("Run the tests", "android.showChronometer=Boolean \\(true\\)")
    channel = re.search(r"NotificationChannel\{mId='live'[^\n]*", said)[0]
    assert "mSound=null" in channel and "mVibrationEnabled=false" in channel, "it is not silent"
    assert "importance=3" in said, "Android does not show it on the lock screen"
    # Since Android 16, beside the clock, unless the phone's owner does not want that
    if sdk >= 36:
        assert "requestPromotedOngoing=Boolean (true)" in said, "it does not ask for its place beside the clock"
        print(f"     beside the clock: {'PROMOTED_ONGOING' in said}", flush=True)
    assert re.search("android.progressIndeterminate=Boolean \\(true\\)", said), "it knows how far it is, but nobody does"
    if not PHONE:
        shade(True)
        shot("40-live")
        shade(False)
    step(s, "write it down")
    says("Write it down")

    progress("progress", "--title", "The clock", "--steps", "Look", "Mend", "Test")
    says("0 of 3 steps done")
    progress("progress", "next")
    says("1 of 3 steps done")
    if not PHONE:
        shade(True)
        shot("41-steps")
        shade(False)

    # Another agent: they share it, and the one that is done leaves it
    folder = f"{os.environ['WORK']}/work/app"
    other = "7d1c2b3a-1111-4222-8333-444455556666"
    subprocess.run(["tmux", "-S", os.environ["TMUX_SOCKET"], "new-window", "-d", "-t", "main:", "-c", folder, f"{os.environ['WORK']}/bin/claude --resume {other}"], check=True)
    try:
        second = until(lambda: next((o for o in sessions() if other in o["id"]), None), "the second agent is not there")
        work(second, "Paint the door", "mix the paint")
        says("2 agents working", "Mix the paint")
        if not PHONE:
            shade(True)
            shot("42-two")
            shade(False)
        hook("Stop", second)
        said = says("1 of 3 steps done")
        assert "agents working" not in said, "it still counts the one that is done"
    finally:
        subprocess.run(["tmux", "-S", os.environ["TMUX_SOCKET"], "kill-window", "-t", "main:1"], check=False)
    progress("close", "--kind", "progress")
    until(lambda: "of 3 steps" not in live(), "it goes on counting without the panel", 30)

    # Without a connection nobody knows how it goes on
    nginx(False)
    says("Disconnected")
    nginx(True)
    until(lambda: (n := live()) and "Disconnected" not in n, "it does not come back with the connection", 60)

    # A question is told of by its own notification, and only by that. The turn goes on after it
    began = re.search(r"\bwhen=(\d+)", live())[1]
    tell("ask")
    time.sleep(1)
    hook("Notification", s, notification_type="permission_prompt", message="Claude needs your permission to use Bash")
    until(lambda: any("touch hello.txt" in n for n in notes()), "no notification of the question")
    until(lambda: not live(), "the question is told of twice")
    if sdk >= 36:
        assert "requestPromotedOngoing=Boolean (true)" in "".join(notes()), "the question does not take the place beside the clock"
    if not PHONE:
        shade(True)
        shot("43-question")
        shade(False)
    tell("2")
    hook("PostToolUse", s, tool_name="Bash", tool_input={"command": "touch hello.txt"}, tool_response={})
    until(lambda: not any("touch hello.txt" in n for n in notes()), "the question stays", 75)
    said = until(live, "it does not come back after the answer")
    assert re.search(r"\bwhen=(\d+)", said)[1] == began, "it counts the turn from the question on"
    hook("Stop", s)

    # Stop does what the page's does: the agent gets an Escape. The clock on it runs, and uiautomator reads no screen
    # that changes each second, so this sends what the button does
    work(s, "Count to a million", "count")
    said = says("Count")
    assert re.search(r'"Stop"', said), "no Stop"
    began = re.search(r"\bwhen=(\d+)", said)[1][:-3]
    pane = lambda: subprocess.run(["tmux", "-S", os.environ["TMUX_SOCKET"], "capture-pane", "-p", "-t", "main:0.0"], check=True, capture_output=True, text=True).stdout
    stop = lambda start: sh(f"su 0 am start-foreground-service --user 0 -n {APP}/dev.pschmitt.tmuxharness.Watch -a stop --es id '{s['id']}' --es title x --el start {start}")
    if not PHONE:
        # News of the agent would take the refusal away again
        time.sleep(3)
        stop(int(began) - 60)
        until(lambda: any("Couldn't stop the agent" in n for n in notes()), "it stops a turn that is over")
        assert "^[" not in pane(), "it stopped another turn"
        stop(began)
        until(lambda: "^[" in pane(), "the agent is not stopped")
        subprocess.run(["tmux", "-S", os.environ["TMUX_SOCKET"], "send-keys", "-t", "main:0.0", "C-u"], check=True)

    # Put away, it stays away for this turn, and comes with the next one
    if PHONE and not hushed and sdk >= 34:
        # Without a connection no clock runs on it, so uiautomator can tell where it is
        nginx(False)
        says("Disconnected")
        # By now the phone may have gone to sleep
        if os.environ.get("UNLOCK"):
            subprocess.run(os.environ["UNLOCK"], shell=True, stdout=subprocess.DEVNULL, check=False)
        shade(True)
        x, y, right, bottom = bounds(until(lambda: seen("Disconnected"), "it is not in the shade"))
        sh(f"input swipe 250 {(y + bottom) // 2} 1040 {(y + bottom) // 2} 200")
        until(lambda: not live(), "it cannot be put away")
        shade(False)
        nginx(True)
        time.sleep(10)
    elif not PHONE:
        # The shade of the container heeds no swipe that comes from adb, whosever notification it is: as if Android had seen one
        sh(f"su 0 am broadcast --user 0 -n {APP}/dev.pschmitt.tmuxharness.Starts -a away --esa ids '{s['id']}'")
        until(lambda: not live(), "it does not stay away")
    if not PHONE or not hushed and sdk >= 34:
        step(s, "count on")
        time.sleep(12)
        assert not live(), "it comes back in the same turn"
    hook("Stop", s)
    until(lambda: any("Done" in n or "Echo" in n or "channel=done" in n for n in notes()), "no news that it is done", 60)
    work(s, "And once more", "count again")
    says("Count again")

    # Off, nothing of it is left
    sh(f"am start -W -n {APP}/dev.pschmitt.tmuxharness.OptionsActivity")
    to("Live progress")
    flip("Live progress")
    until(lambda: not on("Live progress"), "it stays on")
    until(lambda: not live(), "the notification stays")
    channels = sh(f"cmd notification list_channels {APP} 0 2>/dev/null; dumpsys notification | grep -F \"mId='live'\"", check=False)
    assert all("mDeleted=true" in line for line in channels.splitlines() if "mId='live'" in line), "its channel stays"
    flip("Live progress")
    says("Count again")
    if not PHONE:
        shot("44-switch")
    sh("input keyevent KEYCODE_HOME")
    hook("Stop", s)
    until(lambda: not live(), "it stays when nobody works", 30)


def to(name):
    """To this one of the settings."""
    for _ in range(6):
        if there(name):
            return
        sh("input swipe 500 1500 500 900 200")
        time.sleep(0.8)
    raise AssertionError(f"no {name} in the settings")


def switch(name):
    return until(lambda: next((n for n in screen() if n.get("text") == name and n.get("checkable") == "true"), None), f"no {name}")


def on(name):
    return switch(name).get("checked") == "true"


def to_end():
    """To the last of the settings. How long the page is depends on what is on."""
    for _ in range(5):
        sh("input swipe 500 1700 500 300 200")
        time.sleep(1)
        if there("tmux-harness \\d.*"):
            return
    raise AssertionError("the settings do not end")


def flip(name):
    touch(switch(name))


def test_options():
    """The app's own settings: each switch does what it says, and off leaves nothing."""
    talk()
    command("App settings")
    until(lambda: "OptionsActivity" in top(), "the page does not open the app's settings")
    time.sleep(1)
    shot("25-options")
    assert on("Notifications"), "it does not know that notifications are on"

    flip("Conversation shortcuts")
    until(lambda: "ShortcutInfo {id=claude:" not in sh(f"dumpsys shortcut {APP}"), "the shortcuts stay")
    flip("Conversation shortcuts")
    flip("Notifications")
    until(lambda: not on("Notifications"), "they stay on")
    until(lambda: "Watch" not in sh(f"dumpsys activity services {APP}"), "the service stays")
    sh("input keyevent KEYCODE_BACK")
    until(lambda: "MainActivity" in top(), "Back does not go to the page")
    until(lambda: "tmux-harness, " not in ask("fetch('/auth/apps').then((r) => r.text())"), "it is still a connected app")
    assert ask("localStorage.getItem('bell')") == "off", "the page's bell stays on"
    until(lambda: "ShortcutInfo {id=claude:" in sh(f"dumpsys shortcut {APP}"), "the shortcuts do not come back")
    if PHONE:
        return

    # The lock, with a lock of the phone to ask for
    sh("locksettings clear --old 1234", check=False)
    sh("input swipe 500 1500 500 300 200", check=False)
    sh(f"am start -W -n {APP}/dev.pschmitt.tmuxharness.OptionsActivity")
    to_end()
    flip("App lock")
    until(lambda: seen("Set up a screen lock on this phone first\\."), "it takes a lock that asks for nothing")
    sh("input swipe 500 700 500 1700 200")
    time.sleep(1)
    flip("Notifications")
    until(lambda: on("Notifications"), "they do not come back")
    until(lambda: "Watch" in sh(f"dumpsys activity services {APP}"), "the connection does not come back")
    sh("input keyevent KEYCODE_HOME")
    time.sleep(2)
    turn("before the lock")
    until(lambda: any("Echo: " in n for n in notes()), "no notification before the lock", 60)
    sh(f"am start -W -n {APP}/dev.pschmitt.tmuxharness.OptionsActivity")
    to_end()
    sh("locksettings set-pin 1234")
    try:
        flip("App lock")
        pin()
        to_end()
        until(lambda: on("App lock"), "it is not on")
        until(lambda: not notes(), "a notification from before still tells what it is about")
        sh("input keyevent KEYCODE_HOME")
        time.sleep(3)
        turn("behind the lock")
        until(notes, "no notification with the lock on", 60)
        # Its words come a moment later, and must not appear then either
        time.sleep(20)
        said = "".join(notes())
        assert "Done" in said and "App locked" in said, "the notification does not say that there is something"
        assert not re.search("Echo: |behind the lock|Older question", said), "the notification tells what is behind the lock"
        sh(f"am force-stop {APP}; am start -W -n {MAIN}")
        time.sleep(2)
        # Some do not take a picture of Android's question
        try:
            shot("26-locked")
        except RuntimeError:
            pass
        assert not any(n.get("class") == "android.webkit.WebView" for n in screen()), "the page is there behind the lock"
        pin()
        wait(f"!!document.querySelector(\"a[href^='#/s/']\") || !!{PROMPT}", "it does not open")
        assert "ShortcutInfo {id=claude:" not in sh(f"dumpsys shortcut {APP}"), "the launcher names what is behind the lock"
        sh(f"am start -W -n {APP}/dev.pschmitt.tmuxharness.OptionsActivity")
        to_end()
        flip("App lock")
        pin()
        to_end()
        until(lambda: not on("App lock"), "it is not off")
        sh("input keyevent KEYCODE_BACK")
    finally:
        sh("locksettings clear --old 1234")


def pin():
    until(lambda: any(n.get("password") == "true" or n.get("class") == "android.widget.EditText" for n in screen()), "nothing asks for the PIN")
    time.sleep(2)
    sh("input text 1234; sleep 0.5; input keyevent KEYCODE_ENTER")
    until(lambda: "BiometricPrompt" not in sh("dumpsys window | grep mCurrentFocus"), "the PIN is not taken")


# --- updates


class Releases:
    """What GitHub would be: the newest commit, what changed, and the files. Each fault is one that has to be refused."""

    old, new = "1" * 40, "2" * 40

    def __init__(self):
        self.ahead, self.files, self.fault, self.asked = 0, {}, None, []
        ours = self

        class Answers(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def do_GET(self):
                ours.asked.append(self.path)
                try:
                    self.answer(self.path)
                except OSError:
                    # The app hung up
                    self.close_connection = True

            def answer(self, path):
                if ours.fault == "enough":
                    return self.say(b"{}", 403, {"X-RateLimit-Reset": str(int(time.time()) + 900)})
                newest = ours.new if ours.ahead else ours.old
                if path == "/api/git/ref/tags/latest":
                    if self.headers["If-None-Match"] == f'"{newest}"':
                        return self.say(b"", 304)
                    return self.say(json.dumps({"object": {"sha": newest, "type": "commit"}}).encode(), 200, {"ETag": f'"{newest}"'})
                if path.startswith(f"/api/compare/{ours.old}...{ours.new}?"):
                    return self.say(json.dumps({"ahead_by": ours.ahead, "behind_by": 0}).encode())
                if path.startswith(f"/api/commits?sha={ours.new}&path=android&"):
                    changes = ["A bell that rings\n\nAnd more about it", "The widget has corners"]
                    return self.say(json.dumps([{"sha": str(n) * 40, "commit": {"message": m}} for n, m in enumerate(changes, 3)]).encode())
                file = ours.files.get(path.removeprefix("/files/"))
                if file is None:
                    return self.say(b"", 404)
                if ours.fault == "elsewhere" and path.endswith(".apk"):
                    return self.say(b"", 302, {"Location": f"https://localhost:{PORT}/app.apk"})
                self.say(file)

            def say(self, body, code=200, more={}):
                self.send_response(code)
                for name, value in {"Content-Length": len(body), **more}.items():
                    self.send_header(name, str(value))
                self.end_headers()
                large = len(body) > 100_000
                for at in range(0, len(body), 65536):
                    if large and ours.fault == "cut" and at > len(body) // 2:
                        self.close_connection = True
                        return
                    self.wfile.write(body[at : at + 65536])
                    if large and ours.fault == "slow":
                        # uiautomator reads a screen only while nothing on it changes
                        time.sleep(1.5)

            def log_message(self, *_):
                pass

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 8445), Answers)
        tls = pathlib.Path(os.environ["CA"]).parent
        trust = ssl.create_default_context(ssl.Purpose.CLIENT_AUTH)
        trust.load_cert_chain(tls / "server.pem", tls / "server.key")
        self.server.socket = trust.wrap_socket(self.server.socket, server_side=True)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        adb("reverse", "tcp:8445", "tcp:8445")

    def release(self, apk, sum_of=None, ahead=1):
        name = "tmux-harness-android-latest-app-release.apk"
        self.ahead = ahead
        self.files = {name: apk, "SHA256SUMS": f"{hashlib.sha256(sum_of or apk).hexdigest()}  {name}\n".encode()}

    def close(self):
        self.server.shutdown()
        self.server.server_close()
        adb("reverse", "--remove", "tcp:8445", check=False)


def build():
    return int(re.search(r"versionCode=(\d+)", sh(f"dumpsys package {APP}"))[1])


def by():
    return re.search(r"installerPackageName=(\S+)", sh(f"dumpsys package {APP}"))[1]


def planned():
    return [int(n) for n in re.findall(rf"JOB #\S+?/(\d+): \S+ {re.escape(APP)}/", sh("dumpsys jobscheduler"))]


def updates():
    """The page of the settings about updates."""
    if "UpdatesActivity" in top():
        return
    sh(f"am start -W -n {APP}/dev.pschmitt.tmuxharness.OptionsActivity")
    to_end()
    tap("Updates")
    until(lambda: there("Current version: .*"), "there is no page about updates")


def up():
    """To the beginning of the page."""
    sh("input swipe 500 700 500 1800 200")
    time.sleep(1)


def updated(to, was):
    """The new version is there, opened by itself, and shows the conversation again."""
    until(lambda: build() == to, "it is not updated", 60)
    until(lambda: APP in top() and pid(), "it is not opened again", 30)
    wait(f"location.hash === {json.dumps(was)} && !!{PROMPT}", "it comes back elsewhere", 40)


def test_updates():
    """The app updates itself: only to what is newer and has its signature, and not while something would be lost."""
    github = Releases()
    try:
        update(github)
    finally:
        github.close()


def update(github):
    old = pathlib.Path(os.environ["APK"]).read_bytes()
    new = pathlib.Path(os.environ["NEWER"]).read_bytes()
    first = build()
    talk()
    was = ask("location.hash")

    updates()
    assert not github.asked, f"it asks before anybody wants it: {github.asked}"
    tap("Check for updates")
    until(lambda: there("Up to date"), "it does not say that there is none")
    assert github.asked == ["/api/git/ref/tags/latest"], f"it asks for more than it needs: {github.asked}"
    github.fault = "enough"
    tap("Check for updates")
    until(lambda: there("Too many requests to GitHub.*"), "it does not say when it may ask again")
    github.fault = None
    github.release(new)
    tap("Check for updates")
    until(lambda: there(f"Update available: build {first + 1}", "Update", ".*A bell that rings\n.*corners"), "it does not find the update")
    shot("40-update")
    tap("Check for updates")
    until(lambda: github.asked[-2:].count("/api/git/ref/tags/latest") == 1 and there("Update"), "it does not look again")

    # None of these may get in
    bad = bytes([old[0]]) + bytes(b ^ 1 for b in new[1:200]) + new[200:]
    signed = resigned(new)
    other = adb("exec-out", "cat", sh("pm path com.android.shell").splitlines()[0].removeprefix("package:"), binary=True)
    for name, apk, sum_of, fault, answer in [
        ("a checksum that is not its own", new, old, None, "The download is corrupted.*"),
        ("a file that is no app", bad, None, None, "The download is corrupted.*"),
        ("another app", other, None, None, "The download contains a different app.*"),
        ("another signature", signed, None, None, "Invalid signature.*"),
        ("the version that is installed", old, None, None, "The download is not a newer version.*"),
        ("half a file", new, None, "cut", "Download interrupted.*|Couldn't reach GitHub\\."),
        ("a way elsewhere", new, None, "elsewhere", "Unexpected response from GitHub.*|Blocked a download from an unknown site.*"),
    ]:
        github.release(apk, sum_of)
        github.fault = fault
        tap("Update")
        until(lambda: there(answer), f"{name}: not refused", 60)
        assert build() == first, f"{name}: installed"
        assert not sh(f"run-as {APP} ls no_backup/update 2>/dev/null", check=False), f"{name}: the file stays"
    shot("41-refused")
    github.fault = None
    github.release(new)

    # What somebody writes is not lost
    talk()
    press(PROMPT)
    write("not yet")
    wait(f"/not yet/i.test({TOLD})", "no draft")
    updates()
    tap("Update")
    until(lambda: there("Finish or close open drafts.*"), "a draft does not hold it up")
    talk()
    clear()

    # A bar with the real share, and a way to stop it
    updates()
    github.fault = "slow"
    tap("Update")
    until(lambda: there("Downloading update…", "\\d+%, .* of .*", "Cancel"), "nothing tells how far it is")
    shot("42-loading")
    sh("input keyevent KEYCODE_HOME")
    if not PHONE:
        sh(f"pm grant {APP} android.permission.POST_NOTIFICATIONS", check=False)
        until(lambda: any("Downloading update…" in n and "%" in n for n in update_notes()), "no notification while it is out of sight")
    updates()
    tap("Cancel")
    until(lambda: there("Update", "Check for updates") and not there("Cancel"), "it does not stop")
    until(lambda: not any("Downloading" in n for n in update_notes()), "the notification stays")
    assert build() == first
    github.fault = None

    if PHONE:
        return

    # Without Shizuku, Android asks
    to_bottom()
    until(lambda: there("Install Shizuku to update.*", "Get Shizuku"), "it does not say that Shizuku is not there")
    up()
    sh(f"appops set {APP} REQUEST_INSTALL_PACKAGES allow")
    tap("Update")
    until(lambda: "packageinstaller" in top().lower(), "Android does not ask", 60)
    time.sleep(1)
    shot("43-android-asks")
    tap("Cancel")
    until(lambda: there("Update", "Check for updates"), "after a No it does not rest", 30)
    assert build() == first
    tap("Update")
    until(lambda: "packageinstaller" in top().lower(), "Android does not ask again", 60)
    time.sleep(1)
    tap("Update")
    until(lambda: build() == first + 1, "Android does not install it", 60)
    until(lambda: any(f"Updated to build {first + 1}" in n for n in update_notes()), "nothing says that it is done")
    talk()
    assert not update_notes(), "the notification stays"
    assert ask("location.hash") == was, "it comes back elsewhere"
    updates()
    until(lambda: there(f"Current version: .*build {first + 1} .*"), "it does not say what is installed")
    assert not there("Update"), "it offers what is installed"

    if not os.environ.get("SHIZUKU"):
        print("     $SHIZUKU is no APK: updates without a question are not tested", flush=True)
        return
    try:
        silent(github, first, was)
    finally:
        adb("uninstall", "moe.shizuku.privileged.api", check=False)


def silent(github, first, was):
    """Through Shizuku there is no question, and it can go by itself."""

    def back():
        """The first version again, recorded as from another app (one that is there), with all that ours has kept."""
        adb("install", "-r", "-d", "-i", "com.android.settings", os.environ["APK"])
        assert build() == first and by() == "com.android.settings", f"build {build()} by {by()}"
        talk()

    back()
    adb("install", "-r", os.environ["SHIZUKU"])
    updates()
    until(lambda: there("Not running\\. Start Shizuku.*", "Open Shizuku"), "it does not say that Shizuku is not running")
    lib = sh("pm path moe.shizuku.privileged.api").splitlines()[0].removeprefix("package:").rsplit("/", 1)[0]
    sh(f"{lib}/lib/*/libshizuku.so")
    until(lambda: there("Permission required.*"), "it does not say that it may not use it", 30)
    to_bottom()
    shot("44-shizuku")
    tap("Allow")
    tap("Allow all the time")
    until(lambda: there("Ready\\. Updates install.*"), "it is not ready")
    up()
    tap("Check for updates")
    tap("Update")
    updated(first + 1, was)
    assert by() == "com.android.settings", f"it is recorded as from {by()} now"

    # By itself: found by one job, put in place by the other, once nobody looks
    back()
    assert planned() == [1], f"planned: {planned()}"
    updates()
    to_bottom()
    flip("Install automatically")
    until(lambda: on("Install automatically"), "it is not on")
    shot("45-by-itself")
    sh("input keyevent KEYCODE_HOME")
    time.sleep(2)
    sh(f"cmd jobscheduler run -f {APP} 1")
    until(lambda: 2 in planned() or build() == first + 1, "nothing is planned", 30)
    sh(f"cmd jobscheduler run -f {APP} 2", check=False)
    until(lambda: build() == first + 1, "it is not updated by itself", 90)
    time.sleep(3)
    assert APP not in top(), "it comes to the front by itself"
    until(lambda: any(f"Updated to build {first + 1}" in n for n in update_notes()), "it does not say so")
    talk()
    assert ask("location.hash") == was, "it comes back elsewhere"

    # Shizuku ends: Android asks again, and nothing breaks
    back()
    sh("pkill -f shizuku_server", check=False)
    updates()
    until(lambda: there("Not running\\. Start Shizuku.*"), "it does not say that Shizuku has ended", 30)

    # What fails without anybody asking for it bothers nobody
    sh("input keyevent KEYCODE_HOME")
    github.fault, asked = "enough", len(github.asked)
    sh(f"cmd jobscheduler run -f {APP} 1")
    until(lambda: len(github.asked) > asked, "it does not look by itself", 30)
    updates()
    assert there("Check for updates") and not there("Too many requests to GitHub.*"), "it complains of what nobody asked for"
    assert 1 in planned(), f"planned: {planned()}"
    github.fault = None

    # Off is off
    to_bottom()
    flip("Check automatically")
    until(lambda: not on("Check automatically"), "it is not off")
    assert not planned(), f"still planned: {planned()}"
    flip("Check automatically")
    until(lambda: planned() == [1], "not planned again")


def to_bottom():
    sh("input swipe 500 1700 500 300 200")
    time.sleep(1)


def update_notes():
    return [n for n in sh("dumpsys notification --noredact").split("NotificationRecord(")[1:] if f"pkg={APP}" in n and "channel=updates" in n]


def resigned(apk):
    """The same app with the signature of somebody else."""
    with tempfile.TemporaryDirectory() as there_:
        dir_ = pathlib.Path(there_)
        (dir_ / "a.apk").write_bytes(apk)
        subprocess.run(
            ["keytool", "-genkeypair", "-keystore", dir_ / "k", "-storepass", "invented", "-alias", "k", "-keyalg", "RSA", "-keysize", "2048", "-dname", "CN=somebody else"],
            check=True, capture_output=True,
        )
        sign = next(pathlib.Path(os.environ["ANDROID_HOME"]).glob("build-tools/*/apksigner"))
        subprocess.run([sign, "sign", "--ks", dir_ / "k", "--ks-pass", "pass:invented", dir_ / "a.apk"], check=True, capture_output=True)
        return (dir_ / "a.apk").read_bytes()


def test_signout():
    """Signing out in the page signs the app out, with all that it kept, and the browser is asked anew."""
    talk()
    if "Watch" not in sh(f"dumpsys activity services {APP}"):
        command("Turn on notifications")
    until(lambda: "Watch" in sh(f"dumpsys activity services {APP}"), "the connection has no service")
    ask("fetch('/auth/logout', { method: 'POST' }).then(() => location.assign('/auth/signed-out'))")
    until(lambda: "Watch" not in sh(f"dumpsys activity services {APP}"), "it goes on listening")
    named = lambda: "ShortcutInfo {id=claude:" in sh(f"dumpsys shortcut {APP}")
    until(lambda: not named(), "the launcher still has the conversations")
    sh("input keyevent KEYCODE_HOME")
    time.sleep(1)
    sh(f"am start -W -n {MAIN}")
    time.sleep(2)
    assert not named(), "the launcher has the conversations again"
    sh(f"am force-stop {APP}; am start -W -n {MAIN}")
    until(lambda: seen("Signed out"), "it does not tell")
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
        chosen = [name for name in chosen if name not in ("hold", "times", "spoken") and (PHONE or name != "session")]
    failed = []
    sh("cmd statusbar collapse", check=False)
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
                # On a phone in use it may show what is theirs
                if not PHONE:
                    shot(f"failed-{name}")
                    (OUT / f"failed-{name}.txt").write_text("\n---\n".join(notes()) + "\n" + top() + adb("exec-out", "cat", "/sdcard/ui.xml"))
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
