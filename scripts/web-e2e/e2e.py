"""The browser side of run.sh: `seed DIR` prints the transcript the stub starts
with, `test URL` drives the page, and `hosts`, `controls`, `panels`, `composer`, `move`,
`menus`, `tasks` and the others drive their parts of it. `move-seed DIR` sets up the home for `move`."""

import base64
import json
import os
import pathlib
import re
import struct
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request
import zlib

CONVERSATION = "0b6d4a52-1111-4222-8333-444455556666"
ANSWER = """The test compares **local time** with UTC, and CI runs in UTC.

## What changed
1. `login.rs` uses UTC for the session's expiry
2. The test fixes the clock, see [the docs](https://example.org/x) and [the file](src/login.rs)

```rust
let zone = utc();
```

| Zone | Before | After |
|---|---|---|
| Berlin | passed | passes |
| UTC | failed | passes |

<img src=x onerror="window.pwned=1"><script>window.pwned=1</script> and [bad](javascript:window.pwned=1)"""


def unfolded():
    """The terminals of the list are folded at first; the tests want to see them. `new_page_as_is` leaves them so."""
    from playwright.sync_api import Browser

    # A page without a store, such as an empty one, has no list either
    script = "try { if (localStorage.getItem('parts') === null) localStorage.setItem('parts', '') } catch {}"
    page, context = Browser.new_page, Browser.new_context

    def new_page(self, **how):
        g = page(self, **how)
        g.context.add_init_script(script)
        return g

    def new_context(self, **how):
        c = context(self, **how)
        c.add_init_script(script)
        return c

    Browser.new_page_as_is, Browser.new_page, Browser.new_context = page, new_page, new_context


def reopening(message):
    """The browser's note of a conversation that the daemon does not know yet, just after Reopen."""
    return "404" in message.text and "/messages?" in (message.location.get("url") or "")


def sidebar(g):
    """Opens the list of a phone, a drawer."""
    g.get_by_role("button", name=re.compile("^Sidebar")).click()
    return g.get_by_role("dialog", name="Sidebar")


def overview(g):
    """Back to the start page of a phone."""
    sidebar(g).get_by_role("link", name="Overview").click()


def settings_part(look, name):
    """Goes to a part of the settings, on a phone through their list."""
    back = look.get_by_role("button", name="All settings")
    if back.count():
        back.click()
    look.get_by_role("navigation").get_by_role("button", name=re.compile(f"^{name}")).click()


def close_settings(look):
    """On a phone Back goes to their list first."""
    back = look.get_by_role("button", name="All settings")
    if back.count():
        back.click()
    look.get_by_role("button", name="Close", exact=True).click()


def choose(field, name):
    """Picks from a list of the page's own: `field` is its button."""
    field.click()
    field.page.get_by_role("menu").get_by_role("menuitemradio", name=name, exact=True).click()


def first_talk(g):
    """The first conversation of the list, on a phone of the start page."""
    return g.locator("nav.phone a[href^='#/s/'], nav a.row[href^='#/s/']").first


def background(g):
    """The button of the header with the panels and background tasks."""
    return g.locator("article > header [data-background]")


def new_conversation(g):
    """Opens the sheet on a phone, which has the button in its sidebar."""
    sidebar(g).get_by_role("button", name="New", exact=True).click()


def picture(width, height, colour):
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    rows = b"".join(
        b"\0" + b"".join(bytes(colour) if (x // 50 + y // 50) % 2 else b"\xf2\xf2\xf2" for x in range(width))
        for y in range(height)
    )
    head = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", head) + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b"")
    source = {"type": "base64", "media_type": "image/png", "data": base64.b64encode(png).decode()}
    return {"type": "image", "source": source}


def seed(cwd):
    edit = {
        "file_path": "/home/me/app/src/login.rs",
        "old_string": "let zone = local();",
        "new_string": "let zone = utc();",
    }
    turns = []
    for i in range(70):
        turns += [
            ("user", f"Older question {i}"),
            ("assistant", [{"type": "text", "text": f"Older answer {i}."}]),
        ]
    pictures = [picture(2400, 1200, (70, 120, 210)), picture(300, 500, (210, 110, 70))]
    turns += [
        ("user", [{"type": "text", "text": "Compare these two."}, *pictures]),
        ("assistant", [{"type": "text", "text": "The second one is taller."}]),
        ("user", "Why does the login test fail on CI?\nIt passes here."),
        (
            "assistant",
            [{"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "cargo test login"}}],
        ),
        (
            "user",
            [
                {
                    "type": "tool_result",
                    "tool_use_id": "t1",
                    "content": "FAILED\n" + "line of output\n" * 200 + "THE END",
                }
            ],
        ),
        ("assistant", [{"type": "tool_use", "id": "t2", "name": "Edit", "input": edit}]),
        ("user", [{"type": "tool_result", "tool_use_id": "t2", "content": "ok"}]),
        ("assistant", [{"type": "text", "text": ANSWER}]),
    ]
    for n, (role, content) in enumerate(turns):
        message = {"role": role, "content": content} | (
            {"model": "claude-test-1"} if role == "assistant" else {}
        )
        print(
            json.dumps(
                {
                    "type": role,
                    "uuid": f"s{n}",
                    "timestamp": "2026-01-01T10:00:00.000Z",
                    "cwd": cwd,
                    "sessionId": CONVERSATION,
                    "message": message,
                }
            )
        )


def many():
    states = ["working", "waiting", "done", "idle", "working", "done", "error", "idle", "working", "idle", "done"]
    agents = [("Claude", "#d97757"), ("Codex", "#7aa2f7"), ("OpenCode", "#a3be8c")]
    sessions = [
        {
            "id": f"x:{i}", "agent": "claude", "tmuxSession": f"${i // 6}", "tmuxSessionName": ["main", "work"][i // 6],
            "windowIndex": i % 6, "windowName": f"window-{i}", "paneId": f"%{i}", "cwd": f"/home/me/project-{i}",
            "state": state, "since": time.time() - 60 * i, "title": f"Conversation number {i}",
            "lastSnippet": "The build passes again. " * (i % 4 + 1), "label": agents[i % 3][0], "color": agents[i % 3][1],
        }
        for i, state in enumerate(states)
    ]
    return {"type": "snapshot", "host": "example", "sessions": sessions}


def asking():
    """`many()` with two yes-or-no questions, answerable in the list."""
    snapshot = many()
    options = [{"key": "1", "label": "Yes"}, {"key": "2", "label": "No"}]
    for i, detail in [(1, ["cargo test --workspace", "Run the test suite"]), (3, ["git push origin main"])]:
        snapshot["sessions"][i] |= {
            "state": "waiting",
            "dialog": {"id": f"d{i}", "title": "Bash command", "question": "Do you want to proceed?", "detail": detail, "options": options},
        }
    return snapshot


def busy(count):
    """`asking()` with what a current daemon says of each, `count` conversations long."""
    snapshot = asking()
    first = snapshot["sessions"]
    first[0]["step"] = {"name": "Bash", "summary": "Bash: Run the whole test suite of the workspace", "startedAt": (time.time() - 75) * 1000}
    first[4]["step"] = {"name": "Read", "summary": "Read: /home/me/project-4/crates/core/src/transcript.rs", "startedAt": (time.time() - 3) * 1000}
    first[0]["since"] = time.time() - 200
    first[2]["lastWords"] = "All 412 tests pass. The login keeps its session over a restart now, and the old cookies end after a day. Shall I deploy it?"
    first[2]["since"] = first[6]["since"] = time.time() + 5
    first[6]["lastSnippet"] = "API Error: 529 The service is overloaded. Try again in a moment."
    more = [dict(s, id=f"x:{i}", windowIndex=i % 6, windowName=f"window-{i}", paneId=f"%{i}", title=f"Conversation number {i}") for i, s in enumerate(first * 3)]
    return snapshot | {"sessions": more[:count]}


EARS = """window.ears = []
window.SpeechRecognition = window.webkitSpeechRecognition = class {
  results = []
  start() { ears.push(this); setTimeout(() => this.onstart?.()) }
  stop() { setTimeout(() => this.onend?.()) }
  abort() { this.gone = true; setTimeout(() => this.onend?.()) }
}
// The last one hears it; what is not final gives way to what comes next
window.hear = (transcript, isFinal) => {
  const ear = ears.at(-1)
  ear.onspeechstart?.()
  ear.results = [...ear.results.filter((r) => r.isFinal), Object.assign([{ transcript }], { isFinal })]
  ear.onresult?.({ results: ear.results })
}"""


def speaking(b, url, errs):
    """Voice input with a browser that hears what the test says: its bar in both prompt boxes, and what becomes of the words."""
    from playwright.sync_api import expect

    def page(width, height, touch, kind, **store):
        c = b.new_context(viewport={"width": width, "height": height}, has_touch=touch, is_mobile=touch, locale="en-DE", color_scheme=store.pop("scheme", "dark"), service_workers="block")
        c.add_init_script(EARS)
        if store.pop("app", False):
            c.add_init_script("window.app = { said: [] }; window.tmuxHarnessApp = { postMessage: (m) => app.said.push(JSON.parse(m)), onmessage: null }")
        for key, value in {"prompt-box": kind, **store}.items():
            c.add_init_script(f"localStorage.setItem({json.dumps(key)}, {json.dumps(value)})")
        g = c.new_page()
        g.on("pageerror", lambda e: errs.append(str(e)))
        # The conversation is not only this test's: nothing reaches it
        g.route("**/send", lambda route: (sent.append(route.request.post_data_json), route.fulfill(json={"state": "submitted"})))
        g.goto(url)
        link = g.locator("nav a[href^='#/s/']").first
        link.tap() if touch else link.click()
        expect(g.locator("footer .prompt-field").first).to_be_visible()
        return g

    sent = []
    for kind in ("traditional", "compact"):
        for scheme in ("dark", "light"):
            g = page(390, 780, True, kind, scheme=scheme, theme="termuxpp" if scheme == "dark" else "slate")
            field = g.locator("footer [contenteditable]")
            mic, bar, heard = g.get_by_role("button", name="Voice typing"), g.get_by_role("group", name="Voice typing"), g.locator("footer .heard")
            field.fill("Please  now")
            field.evaluate("f => { f.focus(); getSelection().collapse(f.firstChild, 7) }")
            mic.tap()
            expect(bar).to_be_visible()
            assert g.evaluate("ears.at(-1).lang") == "en-DE"
            # The keyboard stays: the field below has the focus
            expect(field).to_be_focused()
            g.evaluate("hear('run the tests', true)")
            g.evaluate("hear('and then show me what is left of the plan', false)")
            expect(heard).to_have_text("Please run the tests and then show me what is left of the plan now")
            expect(heard.locator("span")).to_have_text("and then show me what is left of the plan")
            assert heard.locator("span").evaluate("e => getComputedStyle(e).color !== getComputedStyle(e.parentElement).color")
            g.wait_for_timeout(500)
            g.screenshot(path=f"voice-{kind}-{scheme}.png")
            assert g.evaluate("document.documentElement.scrollWidth <= innerWidth")
            for name in ("Cancel", "Language: English (Germany)", "Done", "Send"):
                at = bar.get_by_role("button", name=name, exact=True).bounding_box()
                assert at["height"] >= 40 and at["x"] + at["width"] <= 390, (name, at)
            # In the other language, with all that was said
            bar.get_by_role("button", name=re.compile("^Language")).tap()
            expect(bar.get_by_role("button", name="Language: German (Germany)")).to_be_visible()
            assert g.evaluate("ears.map((e) => [e.lang, !!e.gone])") == [["en-DE", True], ["de-DE", False]]
            g.evaluate("hear('und dann Schluss', true)")
            expect(heard).to_have_text("Please run the tests and then show me what is left of the plan und dann Schluss now")
            # A browser that ends by itself goes on
            time.sleep(0.6)
            g.evaluate("ears.at(-1).onend()")
            expect(bar).to_be_visible()
            assert g.evaluate("ears.length") == 3
            bar.get_by_role("button", name="Done").tap()
            expect(bar).to_have_count(0)
            expect(field).to_have_text("Please run the tests and then show me what is left of the plan und dann Schluss now")
            assert not sent
            # Cancel: as it was
            before = field.inner_text()
            mic.tap()
            g.evaluate("hear('nothing of this', true)")
            expect(heard).to_contain_text("nothing of this")
            bar.get_by_role("button", name="Cancel").tap()
            expect(bar).to_have_count(0)
            expect(field).to_have_text(before)
            # Whoever types goes on behind the words
            field.fill("")
            mic.tap()
            g.evaluate("hear('type', true)")
            field.press_sequentially("d")
            expect(bar).to_have_count(0)
            expect(field).to_have_text("typed")
            # Nothing said, and no microphone
            field.fill("")
            mic.tap()
            expect(heard).to_have_attribute("data-placeholder", "Listening…")
            bar.get_by_role("button", name="Done").tap()
            expect(g.get_by_role("alert")).to_have_text("No speech detected.")
            mic.tap()
            g.evaluate("ears.at(-1).onerror({ error: 'not-allowed' }); ears.at(-1).onend()")
            expect(g.get_by_role("alert")).to_contain_text("Microphone access is blocked")
            expect(bar).to_have_count(0)
            # Held: until it is let go of
            cdp = g.context.new_cdp_session(g)
            at = mic.bounding_box()
            x, y = at["x"] + at["width"] / 2, at["y"] + at["height"] / 2
            finger = lambda what, *points: cdp.send("Input.dispatchTouchEvent", {"type": what, "touchPoints": [{"x": x, "y": y} for x, y in points]})
            finger("touchStart", (x, y))
            expect(bar).to_contain_text("Release to finish")
            g.evaluate("hear('held for a while', false)")
            time.sleep(0.6)
            g.screenshot(path=f"voice-{kind}-{scheme}-held.png")
            expect(mic).to_be_visible()
            finger("touchEnd")
            expect(bar).to_have_count(0)
            expect(field).to_have_text("held for a while")
            finger("touchStart", (x, y))
            g.evaluate("hear('not this', false)")
            for i in range(1, 6):
                finger("touchMove", (x, y - 20 * i))
            expect(bar).to_contain_text("Release to cancel")
            time.sleep(0.4)
            finger("touchEnd")
            expect(bar).to_have_count(0)
            expect(field).to_have_text("held for a while")
            assert not sent
            g.context.close()
    print("ok voice input in both prompt boxes", flush=True)

    # With a keyboard and a mouse
    g = page(1280, 800, False, "traditional")
    box, bar = g.locator("footer textarea"), g.get_by_role("group", name="Voice typing")
    mic = g.get_by_role("button", name="Voice typing")
    mic.click()
    expect(bar).to_be_visible()
    g.evaluate("hear('look at tmux harness', false)")
    time.sleep(0.4)
    g.screenshot(path="voice-desktop.png")
    g.keyboard.press("Escape")
    expect(bar).to_have_count(0)
    expect(box).to_have_value("")
    mic.focus()
    g.keyboard.press("Enter")
    expect(bar).to_be_visible()
    box.focus()
    g.evaluate("hear('say hello', true)")
    g.keyboard.press("Enter")
    expect(bar).to_have_count(0)
    expect(box).to_have_value("")
    g.wait_for_timeout(500)
    assert len(sent) == 1 and "say hello" in json.dumps(sent[0]), sent
    g.context.close()

    # Off is off, and letting go sends for those who want that
    g = page(390, 780, True, "traditional", voice="off")
    expect(g.get_by_role("button", name="Voice typing")).to_have_count(0)
    g.context.close()
    print("ok voice input by keyboard, and without", flush=True)

    # In the app, by what a phone can do by itself
    none = {"works": False, "there": [], "coming": [], "can": []}
    nano = lambda **now: {"name": "Gemini Nano", "there": [], "coming": [], "can": [], **now}
    seen = "app.said.filter((m) => m.type === '%s')"
    for case, phone in {
        "there": {**none, "works": True, "there": ["en-US"], "can": ["de-DE"]},
        "nano": {**none, "works": True, "there": ["en-US"], "own": nano(there=["en-US", "de-DE"])},
        "download": {**none, "works": True, "there": ["de-DE"], "can": ["en-US"], "own": nano()},
        "nothing": {**none, "own": nano()},
    }.items():
        g = page(390, 780, True, "traditional", app=True)
        tell = lambda **message: g.evaluate("m => tmuxHarnessApp.onmessage({ data: JSON.stringify(m) })", message)
        said = lambda kind: g.evaluate(seen % kind)
        tell(type="app", listens=True, options=True)
        mic, bar = g.get_by_role("button", name="Voice typing", exact=True), g.get_by_role("group", name="Voice typing")
        mic.tap()
        expect(bar).to_be_visible()
        # On the phone, unless one says otherwise
        ask = said("listen")[-1]
        assert ask["local"] and ask["own"] and ask["languages"] == ["en-DE", "de-DE"], ask
        if case == "download":
            tell(type="silence", error="language-not-supported")
            expect(g.get_by_role("alert")).to_contain_text("English isn't downloaded.")
            g.wait_for_timeout(300)
            g.screenshot(path="voice-app-missing.png")
            assert len(said("listen")) == 1
            g.get_by_role("button", name="Use online recognition").tap()
            assert said("listen")[-1]["local"] is False
            tell(type="listening", local=False, languages=["en-US"])
            tell(type="heard", words="only this time", kept=14)
            bar.get_by_role("button", name="Done").tap()
            expect(g.locator("footer [contenteditable]")).to_have_text("only this time")
            mic.tap()
            assert said("listen")[-1]["local"] is True
            tell(type="silence", error="language-not-supported")
            g.get_by_role("button", name="Voice settings").tap()
        else:
            tell(type="listening", local=case != "nothing", languages=["en-US"])
            tell(type="silence", error="network")
            alert = g.get_by_role("alert")
            expect(alert).to_contain_text("Couldn't recognize speech." if case == "nothing" else "On-device recognition failed.")
            expect(g.get_by_role("button", name="Use online recognition")).to_have_count(0 if case == "nothing" else 1)
            g.evaluate("location.hash = '#/'")
            sidebar(g).get_by_role("button", name="Settings").tap()
            settings_part(g, "Voice typing")
        assert said("languages")[-1]["wanted"] == ["en-DE", "de-DE"]
        tell(type="languages", **phone)
        box = g.get_by_role("dialog")
        local, extra = box.get_by_role("switch", name="On-device recognition"), box.get_by_role("switch", name="Gemini Nano")
        expect(extra).to_have_count(1 if case == "nano" else 0)
        if case == "nothing":
            expect(box).to_contain_text("On-device recognition isn't available on this phone.")
            expect(local).to_have_count(0)
        else:
            expect(local).to_be_checked()
        if case == "there":
            expect(box).to_contain_text("Downloaded · Android")
            box.get_by_role("button", name="Download German").tap()
            assert said("fetch")[-1] == {"type": "fetch", "language": "de-DE", "own": False}
            tell(type="languages", **{**phone, "coming": ["de-DE"], "can": []})
            expect(box).to_contain_text("Downloading…")
            expect(box.get_by_role("button", name=re.compile("^Download"))).to_have_count(0)
        if case == "nano":
            expect(box.get_by_text("Downloaded · Gemini Nano")).to_have_count(2)
            extra.uncheck(force=True)
            expect(box.get_by_text("Downloaded · Gemini Nano")).to_have_count(0)
            expect(box).to_contain_text("Downloaded · Android")
        g.wait_for_timeout(400)
        g.screenshot(path=f"voice-settings-{case}.png")
        if case == "nano":
            local.uncheck(force=True)
            expect(box).to_contain_text("Audio may be sent to Google")
            expect(extra).to_have_count(0)
            g.wait_for_timeout(400)
            g.screenshot(path="voice-settings-default.png")
            assert g.evaluate("[localStorage['voice-local'], localStorage['voice-own']]") == ["off", "off"]
        g.context.close()
    print("ok voice input by what a phone can do itself", flush=True)


def hearing(url, without):
    """Voice typing with our own server's recognizer: only once it was chosen, and what happens when it is away."""
    from playwright.sync_api import expect, sync_playwright

    expect.set_options(timeout=20000)
    errs = []
    with sync_playwright() as p:
        # Its microphone beeps once a second
        b = p.chromium.launch(args=["--use-fake-device-for-media-stream", "--use-fake-ui-for-media-stream"])

        def page(at, ears=True, gone=False, **store):
            c = b.new_context(viewport={"width": 390, "height": 780}, has_touch=True, is_mobile=True, locale="de-DE", color_scheme="dark", service_workers="block")
            c.add_init_script(EARS if ears else "delete window.SpeechRecognition; delete window.webkitSpeechRecognition")
            # Every microphone that was opened
            c.add_init_script("""window.streams = []
            const get = navigator.mediaDevices.getUserMedia.bind(navigator.mediaDevices)
            navigator.mediaDevices.getUserMedia = async (what) => { const s = await get(what); streams.push(s); return s }""")
            for key, value in store.items():
                c.add_init_script(f"localStorage.setItem({json.dumps(key.replace('_', '-'))}, {json.dumps(value)})")
            g = c.new_page()
            g.on("pageerror", lambda e: errs.append(str(e)))
            g.lines = []
            g.on("websocket", lambda w: g.lines.append(w.url) if "/speech/" in w.url else None)
            if gone:
                g.route_web_socket("**/speech/ws", lambda w: w.close())
            g.goto(at)
            g.locator("nav a[href^='#/s/']").first.tap()
            field = g.locator("footer [contenteditable]")
            expect(field).to_be_visible()
            return g, field, g.get_by_role("button", name="Voice typing", exact=True), g.get_by_role("group", name="Voice typing")

        def settings(g):
            g.evaluate("location.hash = '#/'")
            sidebar(g).get_by_role("button", name="Settings").tap()
            settings_part(g, "Voice typing")
            return g.get_by_role("dialog").filter(has=g.get_by_role("heading", name="Voice typing"))

        silent = "streams.every((s) => s.getTracks().every((t) => t.readyState === 'ended'))"

        # Without a recognizer nobody hears of it
        assert b.new_context().request.get(f"{without}speech/ws").status == 404
        g, _, mic, bar = page(without)
        box = settings(g)
        expect(box.get_by_role("switch", name="Voice typing")).to_be_visible()
        expect(box.get_by_role("button", name="Speech recognition")).to_have_count(0)
        g.context.close()
        g, _, mic, bar = page(without, ears=False)
        expect(mic).to_have_count(0)
        expect(settings(g)).to_contain_text("This browser doesn't support voice typing.")
        g.context.close()
        print("ok no server's recognizer, no word of it", flush=True)

        # With one it is this browser that listens, until somebody says otherwise
        g, field, mic, bar = page(url)
        mic.tap()
        expect(bar).to_be_visible()
        g.evaluate("hear('from the browser', true)")
        bar.get_by_role("button", name="Done").tap()
        expect(field).to_have_text("from the browser")
        assert not g.lines and not g.evaluate("streams.length")
        box = settings(g)
        who = box.get_by_role("button", name="Speech recognition")
        expect(who).to_have_text("This browser")
        who.tap()
        menu = g.get_by_role("menu")
        expect(menu.get_by_role("menuitemradio")).to_have_text(["This browser", "Your server", "Automatic"])
        g.wait_for_timeout(400)
        g.screenshot(path="hearing-choice.png")
        menu.get_by_role("menuitemradio", name="Your server").tap()
        expect(box).to_contain_text("Audio is sent only to your server")
        g.wait_for_timeout(400)
        g.screenshot(path="hearing-settings.png")
        assert g.evaluate("localStorage['voice-where']") == "server"
        g.context.close()
        print("ok the server only once it is chosen", flush=True)

        # It hears the beeps, also in a browser that has no recognition
        g, field, mic, bar = page(url, ears=False, voice_where="server")
        mic.tap()
        expect(g.locator("footer .heard")).to_contain_text("please check")
        g.screenshot(path="hearing-bar.png")
        assert len(g.lines) == 1 and not g.evaluate(silent)
        bar.get_by_role("button", name="Done").tap()
        expect(bar).to_have_count(0)
        expect(field).to_contain_text(re.compile(r"^please check.* de-DE"))
        assert g.evaluate(silent)
        # Cancel lets go of the microphone too
        before = field.inner_text()
        mic.tap()
        expect(g.locator("footer .heard")).to_contain_text("please", timeout=15000)
        bar.get_by_role("button", name="Cancel").tap()
        expect(field).to_have_text(before)
        assert g.evaluate(silent)
        g.context.close()
        print("ok the server writes down what it hears", flush=True)

        # Away: whoever chose it is not heard by anything else; automatic goes on with the browser
        g, field, mic, bar = page(url, gone=True, voice_where="server")
        mic.tap()
        expect(g.get_by_role("alert")).to_contain_text("Speech recognition on your server isn't available.")
        assert not g.evaluate("ears.length") and g.evaluate(silent)
        g.context.close()
        g, field, mic, bar = page(url, gone=True, voice_where="auto")
        mic.tap()
        g.wait_for_function("ears.length === 1")
        g.evaluate("hear('the browser took over', true)")
        bar.get_by_role("button", name="Done").tap()
        expect(field).to_have_text("the browser took over")
        assert g.evaluate(silent)
        g.context.close()
        print("ok the browser listens where the server is away, if that is wanted", flush=True)

        # An app from before cannot record for the page: its phone listens as it did
        for new in (False, True):
            c = b.new_context(viewport={"width": 390, "height": 780}, has_touch=True, is_mobile=True, service_workers="block")
            c.add_init_script("window.app = { said: [] }; window.tmuxHarnessApp = { postMessage: (m) => app.said.push(JSON.parse(m)), onmessage: null }")
            g = c.new_page()
            g.on("pageerror", lambda e: errs.append(str(e)))
            g.goto(url)
            g.wait_for_function("!!tmuxHarnessApp.onmessage")
            g.evaluate("m => tmuxHarnessApp.onmessage({ data: JSON.stringify(m) })", {"type": "app", "listens": True, "options": True, "records": new})
            box = settings(g)
            who = box.get_by_role("button", name="Speech recognition")
            expect(who).to_have_count(1 if new else 0)
            if new:
                expect(who).to_have_text("This phone")
            c.close()
        print("ok in the app, where it lets the page record", flush=True)
        print("hearing page errors:", errs)
        b.close()
    sys.exit(bool(errs))


def finding(b, url, errs):
    """The find bar in the seeded conversation, and the way to the next one that asks."""
    from playwright.sync_api import expect

    for width, height, touch in [(1280, 800, False), (390, 844, True)]:
        c = b.new_context(viewport={"width": width, "height": height}, has_touch=touch, is_mobile=touch, color_scheme="dark")
        g = c.new_page()
        g.on("pageerror", lambda e: errs.append(str(e)))
        pages = []

        def small(route):
            pages.append(route.request.url)
            route.continue_(url=re.sub(r"limit=300", "limit=20", route.request.url))

        g.route(re.compile(r"/messages\?.*limit=300"), small)
        g.goto(url)
        first_talk(g).click()
        expect(g.locator(".answer").last).to_be_visible()
        bar = g.get_by_role("search", name="Find in conversation")
        field = bar.get_by_role("searchbox")
        count = bar.locator(".count")
        # Whether the match that is looked at is on the screen
        seen = """() => { const [r] = CSS.highlights.get('found-at') ?? []; if (!r) return false
            const m = r.getBoundingClientRect(), s = document.querySelector('article > .scroll').getBoundingClientRect()
            return m.height > 0 && m.top >= s.top && m.bottom <= s.bottom && m.left >= 0 && m.right <= innerWidth && r.toString() }"""

        def sees(what):
            """Waits for that match, and says what there is instead."""
            for _ in range(100):
                if (now := g.evaluate(seen)) == what:
                    return
                g.wait_for_timeout(100)
            g.screenshot(path="find-failed.png")
            raise AssertionError((what, now, count.inner_text()))

        if touch:
            g.locator("article header .about").click(button="right")
            g.get_by_role("menuitem", name="Find in conversation").tap()
        else:
            g.keyboard.press("Control+f")
        expect(field).to_be_focused()
        # In a step that is folded
        field.fill("line of output")
        sees("line of output")
        expect(g.locator(".steps details[open], details.alone[open]").first).to_be_visible()
        assert not pages, pages
        # Only in messages that are not loaded yet, page by page
        field.fill("older answer 3.")
        sees("Older answer 3.")
        expect(count).to_contain_text("1 of 1")
        assert len(pages) > 1, pages
        field.fill("older question")
        expect(count).to_contain_text(re.compile(r"\b1 of \d\d"))
        sees("Older question")
        first = g.evaluate("[...CSS.highlights.get('found-at')][0].startContainer.data")
        assert first == "Older question 69", first
        field.press("Enter")
        expect(count).to_contain_text(re.compile(r"\b2 of \d\d"))
        bar.get_by_role("button", name="Next match").click()
        expect(count).to_contain_text(re.compile(r"\b1 of \d\d"))
        g.wait_for_timeout(400)
        g.screenshot(path=f"find-{width}.png")
        field.fill("no such text at all")
        expect(count).to_have_text("No results")
        assert g.evaluate("document.documentElement.scrollWidth<=innerWidth")
        # The second time it is the browser's
        assert g.evaluate("""() => document.querySelector('.findbar input').dispatchEvent(
            new KeyboardEvent('keydown', { key: 'f', ctrlKey: true, bubbles: true, cancelable: true }))""")
        field.press("Escape")
        expect(bar).to_have_count(0)
        assert not g.evaluate("CSS.highlights.has('found')")
        c.close()

    for width, height, touch in [(1280, 800, False), (360, 640, True)]:
        c = b.new_context(viewport={"width": width, "height": height}, has_touch=touch, is_mobile=touch, color_scheme="dark")
        g = c.new_page()
        g.on("pageerror", lambda e: errs.append(str(e)))
        g.route_web_socket(re.compile("/v1/events"), lambda ws: ws.send(json.dumps(asking())))
        g.route(re.compile(r"/messages\?"), lambda r: r.fulfill(json={"items": [{"kind": "user", "id": "u", "text": "Hello"}], "byteOffset": 0, "session": {}}))
        g.route_web_socket(re.compile(r"/sessions/.*/ws"), lambda ws: ws.send(json.dumps({"type": "ready", "byteOffset": 0})))
        at = lambda: g.evaluate("decodeURIComponent(location.hash)")
        g.goto(url + "#/s/x%3A0")
        more = g.locator("footer .under > a")
        expect(more).to_have_accessible_name("2 others need input. Next: Conversation number 3")
        g.wait_for_timeout(500)
        g.screenshot(path=f"next-{width}.png")
        box, pill = more.bounding_box(), g.locator("footer .pill").bounding_box()
        assert box["y"] >= pill["y"] + pill["height"] - 1 and box["x"] + box["width"] <= width and box["y"] + box["height"] <= height, (box, pill)
        more.click()
        expect(g.locator("article h2")).to_have_text("Conversation number 3")
        # It asks itself, and one other does
        expect(more).to_have_accessible_name("1 other needs input. Next: Conversation number 1")
        if touch:
            more.tap()
        else:
            g.keyboard.press("Alt+j")
        expect(g.locator("article h2")).to_have_text("Conversation number 1")
        assert at() == "#/s/x:1", at()
        c.close()


def layouts(b, url, errs):
    """Density, the phone's bar, the sheets and the keys, with a long mocked list."""
    from playwright.sync_api import expect

    def page(width, height, touch=False, scheme="dark", snapshot=asking, at=""):
        # What goes through a service worker would pass by the mocks
        c = b.new_context(viewport={"width": width, "height": height}, has_touch=touch, is_mobile=touch, color_scheme=scheme, service_workers="block")
        g = c.new_page()
        g.on("pageerror", lambda e: errs.append(str(e)))
        g.route_web_socket(re.compile("/v1/events"), lambda ws: ws.send(json.dumps(snapshot())))
        g.goto(url + at)
        return g

    def done(g):
        g.context.close()

    def shot(g, name):
        g.wait_for_timeout(600)
        g.screenshot(path=name)

    def boxes(g, selector):
        return g.locator(selector).evaluate_all("all => all.map(e => e.getBoundingClientRect().toJSON())")

    for width, height, least in [(390, 844, 8), (360, 640, 5)]:
        for scheme in ["dark", "light"]:
            g = page(width, height, True, scheme)
            box = g.locator("nav.phone form.start")
            expect(box).to_be_visible()
            shot(g, f"list-{width}-{scheme}.png")
            below = box.bounding_box()["y"]
            allow, deny = boxes(g, "nav.phone .ask .choices button")[:2]
            assert min(allow["height"], deny["height"]) >= 44 and min(allow["width"], deny["width"]) >= 88 and deny["x"] - allow["right"] >= 8, (allow, deny)
            assert g.evaluate("document.documentElement.scrollWidth<=innerWidth")
            # All are there, what needs the user first, and the last one comes clear of the box
            expect(g.locator("nav.phone a[href^='#/s/']")).to_have_count(11)
            assert g.locator("nav.phone section h2").all_inner_texts() == ["Needs input", "Failed", "Working", "Done", "Idle"]
            g.locator("nav.phone .scroll").evaluate("e=>e.scrollTop=e.scrollHeight")
            assert boxes(g, "nav.phone .item")[-1]["bottom"] <= below + 1
            side = sidebar(g)
            expect(side.locator("a.row").first).to_be_visible()
            shot(g, f"sidebar-{width}-{scheme}.png")
            end = side.locator("footer").bounding_box()["y"]
            seen = [r for r in boxes(g, "dialog.drawer .slot a.row") if r["bottom"] <= end]
            rows = {round(r["height"]) for r in boxes(g, "dialog.drawer .slot:not(.waiting):not(.idle) a.row")}
            idle = boxes(g, "dialog.drawer .slot.idle a.row")[0]["height"]
            print("list", width, height, "conversations", len(seen), "rows", rows, "idle", idle, flush=True)
            assert len(seen) >= least and max(rows) <= 62 and idle >= 42, (len(seen), rows, idle)
            done(g)

    g = page(390, 844, True)
    side = sidebar(g)
    for name in ["New", "Resume", "Notifications", "Settings"]:
        expect(side.get_by_role("button", name=name, exact=True)).to_have_count(1)
    side.get_by_role("button", name="Search", exact=True).tap()
    options = g.get_by_role("option")
    expect(options.first).to_contain_text("Conversation number")
    expect(g.get_by_role("option", name=re.compile("Next conversation(?! that)|sidebar"))).to_have_count(0)
    # Measured once the sheet has grown to its size
    shot(g, "palette-390.png")
    assert 40 <= options.first.bounding_box()["height"] <= 46, options.first.bounding_box()
    g.keyboard.press("Escape")
    new_conversation(g)
    start = g.get_by_role("dialog", name="New conversation").get_by_role("button", name="Start", exact=True)
    expect(start).to_be_enabled()
    assert g.evaluate("document.activeElement.tagName") == "DIALOG"
    for width, height in [(390, 844), (360, 640)]:
        g.set_viewport_size({"width": width, "height": height})
        shot(g, f"new-{width}.png")
        # The folder is there without scrolling
        where = g.get_by_role("dialog", name="New conversation").get_by_role("button", name="Folder, ")
        assert where.bounding_box()["y"] + where.bounding_box()["height"] < start.bounding_box()["y"]
        where.tap()
        use = g.get_by_role("button", name=re.compile("^Use "))
        expect(g.locator(".entries button").nth(1)).to_be_visible()
        assert g.locator(".entries button").first.bounding_box()["height"] >= 42
        g.wait_for_timeout(300)
        shot(g, f"folder-{width}.png")
        assert use.bounding_box()["y"] + use.bounding_box()["height"] <= height
        assert g.get_by_role("button", name="Go up").bounding_box()["height"] >= 40
        assert g.locator(".entries").bounding_box()["height"] > height * 0.5
        assert g.evaluate("document.activeElement.tagName") != "INPUT", "the keyboard came up"
        # What the back gesture sends
        g.keyboard.press("Escape")
        expect(start).to_be_visible()
        box = start.bounding_box()
        assert box["y"] + box["height"] <= height and box["height"] >= 44, box
        # What the menus say fits them, beside their arrow
        for menu in g.locator("dialog .pair .select span").all():
            assert menu.evaluate("e => e.scrollWidth <= e.clientWidth"), menu.inner_text()
    g.get_by_role("dialog", name="New conversation").get_by_role("button", name="Close", exact=True).tap()
    done(g)

    g = page(1280, 720)
    rows = g.locator("nav a.row")
    expect(rows).not_to_have_count(0)
    shot(g, "list-1280.png")
    assert g.evaluate("getComputedStyle(document.documentElement).fontSize") == "15px"
    # The name of the computer has room beside the buttons
    host = g.get_by_title("Current server")
    host.evaluate("e => (e.lastChild.textContent = 'build-server-01')")
    assert host.evaluate("e => e.scrollWidth <= e.clientWidth"), host.bounding_box()
    expect(g.get_by_role("button", name="Notifications", exact=True)).to_be_visible()
    assert g.locator("nav .slot.idle a.row").first.bounding_box()["height"] < 44
    assert g.locator("main section h2").all_inner_texts()[:4] == ["Needs input", "Failed", "Working", "Latest answers"]
    rows.first.focus()
    g.keyboard.press("ArrowDown")
    expect(rows.nth(1)).to_be_focused()
    g.keyboard.press("ArrowUp")
    expect(rows.first).to_be_focused()
    g.keyboard.press("?")
    keys = g.get_by_role("dialog", name="Keyboard shortcuts")
    expect(keys).to_be_visible()
    shot(g, "keys.png")
    g.keyboard.press("Escape")
    expect(keys).to_have_count(0)
    g.keyboard.press("Control+k")
    expect(g.get_by_role("option").first).to_contain_text("Conversation number 3")
    shot(g, "palette-1280.png")
    g.keyboard.press("Escape")
    g.keyboard.press("Alt+n")
    where = g.get_by_role("dialog", name="New conversation").get_by_role("button", name="Folder, ")
    expect(g.get_by_role("dialog", name="New conversation").get_by_label("Prompt", exact=True)).to_be_focused()
    # All of it is in view
    assert g.locator("dialog[open] .fields").evaluate("e => e.scrollHeight <= e.clientHeight")
    shot(g, "new-1280.png")
    before = where.inner_text()
    where.press("Enter")
    chooser = g.get_by_role("dialog", name="Choose folder")
    finder = chooser.get_by_role("textbox", name="Filter folders")
    expect(finder).to_be_focused()
    # A typed path is one; its last part filters
    finder.fill("/us")
    entry = chooser.locator(".entries button", has_text="usr")
    expect(entry).to_have_class(re.compile(r"\bat\b"))
    finder.press("Enter")
    expect(chooser.locator("nav [aria-current]")).to_have_text("usr")
    expect(finder).to_have_value("")
    shot(g, "folder-1280.png")
    # The way up stays in view while the folders scroll
    finder.fill("/sys/cl")
    expect(chooser.locator(".entries button", has_text="class")).to_have_class(re.compile(r"\bat\b"))
    finder.press("Enter")
    expect(chooser.locator("nav [aria-current]")).to_have_text("class")
    up, entries = chooser.get_by_role("button", name="Go up"), chooser.locator(".entries")
    expect(entries.locator("button").nth(12)).to_be_attached()
    top = up.bounding_box()["y"]
    assert entries.evaluate("e => { e.scrollTop = 200; return e.scrollTop }") == 200
    assert up.bounding_box()["y"] == top
    shot(g, "folder-scrolled.png")
    up.click()
    expect(chooser.locator("nav [aria-current]")).to_have_text("sys")
    finder.fill("/us")
    expect(entry).to_have_class(re.compile(r"\bat\b"))
    finder.press("Enter")
    expect(chooser.locator("nav [aria-current]")).to_have_text("usr")
    expect(up).to_be_visible()
    finder.press("Backspace")
    expect(chooser.locator("nav [aria-current]")).to_have_text("/")
    expect(up).to_be_disabled()
    g.keyboard.press("Escape")
    expect(g.get_by_role("dialog", name="New conversation")).to_be_visible()
    expect(where).to_have_text(before, use_inner_text=True)
    where.click()
    finder.fill("/usr/")
    expect(chooser.get_by_role("button", name="Use usr")).to_be_visible()
    finder.press("Control+Enter")
    expect(where).to_have_accessible_name("Folder, /usr")
    expect(g.get_by_role("group", name="Recent folders").get_by_role("button", name="usr", exact=True)).to_have_attribute("aria-pressed", "true")
    g.keyboard.press("Escape")
    expect(g.locator("dialog[open]")).to_have_count(0)
    done(g)

    for width, height, scheme in [(1440, 900, "dark"), (1440, 900, "light"), (1280, 720, "light")]:
        g = page(width, height, scheme=scheme)
        expect(g.locator("main .page a[href^='#/s/']").first).to_be_visible()
        shot(g, f"board-{width}-{scheme}.png")
        done(g)

    g = page(900, 700)
    expect(g.locator("nav .mini").first).to_be_visible()
    assert g.locator("nav .mini").first.bounding_box()["height"] <= 40
    shot(g, "tablet.png")
    g.get_by_role("button", name="Expand sidebar").click()
    g.reload()
    expect(g.locator("nav a.row").first).to_be_visible()
    done(g)

    # A phone on its side is still a phone
    g = page(844, 390, True)
    expect(g.locator("nav.phone form.start")).to_be_visible()
    expect(g.locator("main article")).to_have_count(0)
    shot(g, "landscape.png")
    first_talk(g).tap()
    expect(g.locator("main article h2")).to_be_visible()
    expect(g.get_by_role("button", name=re.compile("^Sidebar"))).to_have_count(1)
    expect(sidebar(g).locator("a.row").first).to_be_visible()
    done(g)

    # New, held by a finger: a terminal at once, no sheet and no menu
    g = page(390, 844, True)
    opened = []
    def answer(route):
        if route.request.method != "POST":
            return route.fallback()
        opened.append(route.request.post_data_json)
        route.fulfill(json={"id": "@97"})
    g.route("**/term/windows", answer)
    new = sidebar(g).get_by_role("button", name="New", exact=True)
    # It slides in
    g.wait_for_timeout(700)
    at = new.bounding_box()
    finger = g.context.new_cdp_session(g)
    finger.send("Input.dispatchTouchEvent", {"type": "touchStart", "touchPoints": [{"x": at["x"] + at["width"] / 2, "y": at["y"] + at["height"] / 2}]})
    g.wait_for_timeout(900)
    finger.send("Input.dispatchTouchEvent", {"type": "touchEnd", "touchPoints": []})
    g.wait_for_timeout(600)
    g.screenshot(path="new-held.png")
    assert len(opened) == 1, (opened, g.url, g.locator("dialog[open], .toast").all_inner_texts())
    expect(g.locator("dialog[open]")).to_have_count(0)
    done(g)
    text_size(b, url, errs)
    system_bars(b, url, errs)
    swiped_in(b, url, errs)
    phone_settings(b, url, errs)


def test(url):
    from playwright.sync_api import expect, sync_playwright

    expect.set_options(timeout=15000)
    errs = []

    def step(name):
        print("ok", name, flush=True)

    def shot(name):
        """Once the animations are over."""
        time.sleep(0.6)
        g.screenshot(path=name)

    def gap(when):
        """The view stays at the end. A slow machine gets a moment to catch up."""
        time.sleep(0.3)
        short = lambda: g.locator(".scroll").last.evaluate("e=>e.scrollHeight-e.scrollTop-e.clientHeight")
        end = time.monotonic() + 2
        while (left := short()) >= 5 and time.monotonic() < end:
            time.sleep(0.1)
        gone = g.get_by_role("button", name="Jump to latest").count()
        assert left < 5, (when, left, "left the end" if gone else "follows")

    with sync_playwright() as p:
        b = p.chromium.launch()
        c = b.new_context(viewport={"width": 1280, "height": 860}, color_scheme="dark")
        g = c.new_page()
        g.on("console", lambda m: errs.append(f"{m.text} {m.location.get('url')}") if m.type == "error" and not reopening(m) else None)
        g.on("pageerror", lambda e: errs.append(str(e)))
        g.goto(url)
        row = g.locator("nav .row").first
        expect(row).to_be_visible()
        step("session listed")
        row.click()
        ans = g.locator(".answer").last
        expect(ans).to_contain_text("What changed")
        prompt = g.get_by_label("Prompt", exact=True)
        expect(prompt).to_be_focused()
        g.keyboard.press("Escape")
        expect(prompt).not_to_be_focused()
        assert g.locator("article header").bounding_box()["height"] <= 56
        step("prompt focused, Escape leaves it")
        assert g.evaluate("window.pwned") is None
        assert ans.locator("img,script").count() == 0
        assert ans.locator("a[href]").count() == 1
        step("markdown safe")
        s = g.locator(".scroll").last
        assert s.evaluate("e=>e.scrollHeight-e.scrollTop-e.clientHeight") < 5
        step("starts at end")
        shot("desk.png")
        w = g.locator("details").last
        w.locator("summary").first.click()
        g.locator("details details").first.locator("summary").click()
        expect(g.locator("pre.output").first).to_contain_text("THE END")
        g.locator("details details").nth(1).locator("summary").click()
        expect(g.locator(".plus").first).to_contain_text("utc")
        step("steps expand in full")
        shot("steps.png")
        pictures = g.locator(".images a")
        expect(pictures).to_have_count(2)
        pictures.first.click()
        viewer = g.get_by_role("dialog", name="Images")
        expect(viewer.locator("header")).to_contain_text("1 of 2")
        expect(viewer.locator("header")).to_contain_text("2400 × 1200")
        shown = viewer.locator(".stage img")
        width = lambda: shown.evaluate("e=>e.getBoundingClientRect().width")
        time.sleep(0.4)
        whole = width()
        assert 900 < whole <= 1280, whole
        shot("viewer.png")
        g.mouse.move(400, 400)
        g.mouse.wheel(0, -400)
        time.sleep(0.4)
        assert width() > whole * 1.3, (whole, width())
        left = shown.evaluate("e=>e.getBoundingClientRect().left")
        g.mouse.down()
        g.mouse.move(460, 400, steps=4)
        g.mouse.up()
        time.sleep(0.4)
        assert shown.evaluate("e=>e.getBoundingClientRect().left") > left + 20
        g.keyboard.press("0")
        for _ in range(50):
            if abs(width() - whole) < 2:
                break
            time.sleep(0.1)
        assert abs(width() - whole) < 2, (whole, width())
        g.mouse.dblclick(640, 400)
        time.sleep(0.4)
        assert abs(width() - 2400) < 5, width()
        g.keyboard.press("ArrowRight")
        expect(viewer.locator("header")).to_contain_text("2 of 2")
        time.sleep(0.4)
        assert abs(width() - 300) < 2, width()
        with g.expect_download():
            viewer.get_by_role("link", name="Download").click()
        g.set_viewport_size({"width": 390, "height": 780})
        shot("viewer-phone.png")
        g.set_viewport_size({"width": 1280, "height": 860})
        g.keyboard.press("Escape")
        expect(viewer).to_have_count(0)
        step("images")
        zoom_by_finger(b, g.url, errs)
        step("phone: a double tap zooms")
        # Wherever the pointer is, the copy button is either there or not
        copy = g.get_by_role("button", name="Copy answer").last
        copy.scroll_into_view_if_needed()
        area = copy.bounding_box()
        for y in range(int(area["y"]) - 6, int(area["y"] + area["height"]) + 12, 5):
            g.mouse.move(area["x"] + 20, y)
            g.wait_for_timeout(250)
            seen = set()
            for _ in range(5):
                g.mouse.move(area["x"] + 20 + _ % 2, y)
                g.wait_for_timeout(20)
                seen.add(copy.evaluate("e=>getComputedStyle(e).opacity"))
            assert len(seen) == 1, (y, seen)
        g.mouse.move(area["x"] + 10, area["y"] + 4)
        time.sleep(0.3)
        shot("copy.png")
        step("copy button is steady")
        k = g.locator(".user").count()
        s.evaluate("e=>e.scrollTop=0")
        g.get_by_role("button", name="Show earlier").click()
        expect(g.locator(".user").nth(k + 5)).to_be_attached()
        assert s.evaluate("e=>e.scrollTop") > 200
        step("older page keeps place")
        g.locator(".rail button").first.hover()
        expect(g.locator(".rail button").first.locator("span")).to_be_visible()
        g.get_by_role("button", name="Jump to latest").click()
        gap("latest")
        box = g.get_by_label("Prompt", exact=True)
        box.fill("hello web")
        box.press("Enter")
        expect(g.locator(".answer").last).to_contain_text("Echo: hello web")
        expect(g.locator(".outgoing")).to_have_count(0)
        assert g.locator(".user", has_text="hello web").count() == 1
        assert box.input_value() == ""
        gap("send")
        step("send")
        box.fill("ask")
        box.press("Enter")
        card = g.get_by_role("region", name="Agent question")
        expect(card).to_contain_text("Do you want to proceed?")
        expect(g.locator("nav .waiting h2")).to_have_text(re.compile("Needs input"))
        expect(g.locator("nav .waiting code")).to_have_text("touch hello.txt")
        expect(g).to_have_title(re.compile(r"^\(1\)"))
        gap("ask")
        shot("ask.png")
        expect(card.get_by_role("button", name="Yes")).to_be_enabled()
        g.keyboard.press("1")
        expect(g.locator(".answer").last).to_contain_text("You pressed 1")
        expect(box).to_be_focused()
        expect(card).to_have_count(0)
        gap("approve")
        assert g.get_by_role("button", name="Approve").count() == 0
        step("approve")
        g.set_viewport_size({"width": 390, "height": 780})
        shot("phone.png")
        expect(sidebar(g).locator("a.row").first).to_be_visible()
        shot("phone-list.png")
        assert g.evaluate("document.documentElement.scrollWidth<=innerWidth")
        g.locator("dialog.drawer a.row").first.click()
        expect(g.locator("dialog[open]")).to_have_count(0)
        g.set_viewport_size({"width": 1280, "height": 860})
        g.get_by_role("button", name="New", exact=True).click()
        expect(g.get_by_role("button", name="Start", exact=True)).to_be_enabled()
        shot("new.png")
        g.get_by_role("dialog", name="New conversation").get_by_role("button", name="Close", exact=True).click()
        expect(g.locator("dialog[open]")).to_have_count(0)
        g.get_by_role("button", name="Resume", exact=True).click()
        expect(g.locator("dialog .list .row").first).to_be_visible()
        shot("history.png")
        g.get_by_role("dialog", name="Resume conversation").get_by_role("button", name="Close", exact=True).click()
        g.locator("article header .window").click()
        manage = g.get_by_role("dialog", name="Manage conversation")
        manage.get_by_role("button", name="Close conversation").click()
        sure = g.get_by_role("dialog", name="Close conversation?")
        expect(sure.get_by_role("button", name="Cancel")).to_be_focused()
        g.wait_for_timeout(500)
        shot("close.png")
        sure.get_by_role("button", name="Close conversation").click()
        g.get_by_role("button", name="Reopen").click()
        expect(g.locator(".answer").last).to_contain_text("You pressed 1")
        step("close, reopen")
        # The closed one is still on its way out
        expect(g.locator("nav [inert]")).to_have_count(0)
        rows = g.locator("nav a.row").count()
        shelve = lambda: (g.locator("article header .window").click(), g.get_by_role("dialog", name="Manage conversation").get_by_role("button", name="Shelve", exact=True).click())
        shelve()
        expect(g.get_by_text(re.compile("^Shelved "))).to_be_visible()
        expect(g.locator("nav a.row")).to_have_count(rows - 1)
        lane = g.locator("nav").get_by_role("region", name="Shelf")
        head = lane.get_by_role("button", name="Shelf")
        expect(head).to_have_attribute("aria-expanded", "false")
        expect(head).to_contain_text("1")
        head.click()
        kept = lane.locator(".shelved")
        expect(kept).to_have_count(1)
        g.wait_for_timeout(300)
        shot("shelf.png")
        g.set_viewport_size({"width": 390, "height": 844})
        expect(g.locator("nav.phone .shelved")).to_be_visible()
        shot("shelf-phone.png")
        g.set_viewport_size({"width": 1280, "height": 860})
        # It is the daemon that keeps it, and the page that it is unfolded
        g.reload()
        kept.click()
        expect(kept).to_have_count(0)
        expect(g.locator("nav a.row")).to_have_count(rows)
        expect(g.locator(".answer").last).to_contain_text("You pressed 1")
        shelve()
        g.get_by_role("button", name="Undo", exact=True).click()
        expect(g.locator(".answer").last).to_contain_text("You pressed 1")
        expect(kept).to_have_count(0)
        # Taken off the shelf it is only among the recorded ones
        shelve()
        kept.click(button="right")
        g.get_by_role("menuitem", name="Remove from shelf").click()
        expect(kept).to_have_count(0)
        g.get_by_role("button", name="Resume", exact=True).click()
        again = g.get_by_role("dialog", name="Resume conversation")
        again.locator(".list .row").first.click()
        again.get_by_role("button", name="Resume", exact=True).click()
        # The row may be there first, and the keys further down do nothing under a dialog
        expect(again).to_have_count(0)
        expect(g.locator(".answer").last).to_contain_text("You pressed 1")
        expect(g.locator("nav a.row")).to_have_count(rows)
        step("shelve, go on with it, undo, take it off the shelf")
        expect(g.locator(".answer .hljs-keyword")).not_to_have_count(0)
        g.keyboard.press("Control+k")
        expect(g.get_by_role("option")).not_to_have_count(0)
        shot("palette.png")
        g.get_by_role("combobox", name="Search", exact=True).fill("theme violet")
        g.keyboard.press("Enter")
        assert g.evaluate("document.documentElement.dataset.theme") == "violet"
        shot("violet.png")
        box.fill("ask")
        box.press("Enter")
        expect(card).to_be_visible()
        g.keyboard.press("Control+k")
        g.get_by_role("combobox", name="Search", exact=True).fill("overview")
        g.keyboard.press("Enter")
        expect(g.locator("main .ask")).to_have_count(1)
        shot("board.png")
        g.keyboard.press("Alt+ArrowDown")
        expect(card).to_be_visible()
        g.locator("nav").get_by_role("button", name=re.compile("^Allow")).click()
        expect(card).to_have_count(0)
        g.keyboard.press("Control+k")
        g.get_by_role("combobox", name="Search", exact=True).fill("theme slate")
        g.keyboard.press("Enter")
        step("palette, themes, board, keys")

        # The picker, and a theme with colours of its own
        # Where people sign in, apps can be connected and ended
        android = b.new_context(viewport={"width": 390, "height": 780}, color_scheme="dark", user_agent="Mozilla/5.0 (Linux; Android 16) Chrome/140 Mobile")
        known = [{"id": "p1", "name": "Pixel", "created": 1, "used": int(time.time()) - 7200}]
        ended = []

        def end(route):
            ended.append(route.request.url)
            known.clear()
            route.fulfill(status=204)

        android.route("**/auth/session", lambda r: r.fulfill(json={"user": "kim"}))
        android.route("**/auth/apps", lambda r: r.fulfill(json=known))
        android.route("**/auth/apps/code", lambda r: r.fulfill(json={"code": "c-1", "expires": 1}))
        android.route("**/auth/apps/*/revoke", end)
        a = android.new_page()
        a.goto(g.url.split("#")[0])
        sidebar(a).get_by_role("button", name="Settings").click()
        apps = a.get_by_role("dialog", name="Settings")
        settings_part(apps, "Account and apps")
        expect(apps.get_by_text("last used 2 h ago")).to_be_visible()
        with a.expect_request("**/auth/apps/code") as asked:
            apps.get_by_role("button", name="Connect TermuxPP").click()
        assert asked.value.method == "POST"
        apps.get_by_role("button", name="Disconnect Pixel").scroll_into_view_if_needed()
        a.screenshot(path="apps.png")
        apps.get_by_role("button", name="Disconnect Pixel").click()
        assert not ended
        apps.get_by_role("button", name="Confirm: disconnect Pixel").click()
        expect(apps.get_by_text("Pixel")).to_have_count(0)
        assert ended[0].endswith("/auth/apps/p1/revoke")
        android.close()
        step("connected apps are listed, added and ended")

        g.get_by_role("button", name="Settings").click()
        look = g.get_by_role("dialog", name="Settings")
        expect(look.locator(".themes label")).to_have_count(5)
        expect(look.get_by_role("radio", name="Slate")).to_be_checked()
        look.get_by_text("TermuxPP", exact=True).click()
        time.sleep(0.3)
        shot("theme-picker.png")
        assert look.get_by_role("heading").all_inner_texts() == ["Settings", "Appearance", "Conversation"]
        parts = look.get_by_role("navigation").get_by_role("button")
        assert parts.all_inner_texts() == ["Appearance", "Prompt box", "Voice typing", "New conversations", "Panels", "Usage limits", "Terminal keys", "Notifications", "Offline"]
        # With the arrow keys as well
        parts.first.focus()
        g.keyboard.press("ArrowDown")
        g.keyboard.press("Enter")
        expect(look.get_by_role("region", name="Prompt box")).to_be_visible()
        for name in parts.all_inner_texts():
            settings_part(look, name)
            expect(look.get_by_role("region", name=name)).to_be_visible()
            time.sleep(0.3)
            shot(f"settings-{name.split()[0].lower()}.png")
        settings_part(look, "Appearance")
        look.get_by_text("Light", exact=True).click()
        shot("theme-picker-light.png")
        look.get_by_text("Dark", exact=True).click()
        look.get_by_role("button", name="Close", exact=True).click()
        g.reload()
        said = g.locator(".user").last
        expect(said).to_be_visible()
        assert said.evaluate("(n) => getComputedStyle(n).backgroundColor") == "rgb(110, 72, 170)"
        assert g.evaluate("document.querySelector('meta[name=theme-color]').content") == "#141118"
        time.sleep(0.4)
        shot("theme-termuxpp.png")
        g.get_by_role("button", name="Settings").click()
        look.get_by_text("Light", exact=True).click()
        look.get_by_role("button", name="Close", exact=True).click()
        time.sleep(0.3)
        shot("theme-termuxpp-light.png")
        g.locator("nav a.row", has_text="shell").click()
        expect(g.locator(".xterm-screen")).to_be_visible()
        assert g.locator(".stage").evaluate("(n) => getComputedStyle(n).backgroundColor") == "rgb(26, 27, 38)"
        time.sleep(0.5)
        shot("theme-termuxpp-terminal.png")
        # An open terminal follows
        g.get_by_role("button", name="Settings").click()
        look.get_by_text("Slate", exact=True).click()
        look.get_by_text("Dark", exact=True).click()
        look.get_by_role("button", name="Close", exact=True).click()
        time.sleep(0.3)
        shot("theme-slate-terminal.png")
        g.evaluate("localStorage.removeItem('scheme'); document.documentElement.dataset.scheme = 'system'")
        g.locator("nav a.row[href^='#/s/']").click()
        expect(said).to_be_visible()
        step("appearance: the TermuxPP theme, light, dark and in a terminal")
        g.locator("nav a.row", has_text="shell").click()
        screen = g.locator(".xterm-screen")
        expect(screen).to_be_visible()
        expect(g.locator(".over")).to_have_count(0)
        time.sleep(1)
        # Drawn on a canvas, so what it did tells whether it works
        g.keyboard.type("touch typed-$((40+2)); printf '\\e[1;32mgreen\\e[0m \\e[44m blue \\e[0m\\n'; seq 5\n")
        time.sleep(0.5)
        g.keyboard.press("Control+k")
        expect(g.locator("dialog[open]")).to_have_count(0)
        listing = pathlib.Path(sys.argv[3]) / "work/docs/typed-42"
        assert listing.exists(), "the shell did not get the keys"
        shot("terminal.png")
        assert g.evaluate("[...document.fonts].some((f) => f.family.includes('Own Terminal Font') && f.status === 'loaded')")
        # Icons of a Nerd Font: fetched once there is one, in a terminal and in text
        icons = "[...document.fonts].filter((f) => f.family.includes('Nerd Symbols') && f.status === 'loaded').length"
        assert g.evaluate(icons) == 0
        # The Ctrl K from above is in the line
        g.keyboard.press("Control+u")
        g.keyboard.type("printf '\\357\\204\\240 \\356\\202\\240 icons\\n'\n")
        g.wait_for_function(f"() => {icons} === 1", timeout=10000)
        time.sleep(0.5)
        shot("terminal-icons.png")
        g.evaluate('''() => { const text = document.createElement('p'); text.className = 'icons-test'
            text.innerHTML = 'Glyph \\uf120 and <code>\\ue0a0 \\u{f0e1e}</code> in a line'
            Object.assign(text.style, { position: 'fixed', inset: '40% auto auto 40%', padding: '1rem', background: 'var(--page)', zIndex: 99 })
            document.body.append(text) }''')
        g.wait_for_function(f"() => {icons} === 2", timeout=10000)
        g.locator(".icons-test").screenshot(path="text-icons.png")
        g.evaluate("document.querySelector('.icons-test').remove()")

        def client():
            fields = "#{client_width} #{client_height} #{window_width} #{window_height} #{client_flags}"
            listed = subprocess.run(["tmux", "-S", f"{sys.argv[3]}/tmux.sock", "list-clients", "-F", fields], capture_output=True, text=True, check=True)
            *size, flags = listed.stdout.split()
            return [int(n) for n in size], flags

        def filled():
            """The window has the terminal's size, and the terminal fills its box."""
            (cols, rows, wide, high), _ = client()
            room = g.evaluate("(() => { const b = document.querySelector('.box'), s = b.querySelector('.xterm-screen'); return [b.clientWidth - s.clientWidth, b.clientHeight - s.clientHeight, s.clientWidth, s.clientHeight] })()")
            assert (wide, high) == (cols, rows - 1), client()
            assert 0 <= room[0] < 2 * room[2] / cols and 0 <= room[1] < 2 * room[3] / rows, (room, cols, rows)
            return cols, rows

        before = filled()
        g.get_by_role("button", name="Larger text").click()
        time.sleep(1)
        after = filled()
        assert after[1] < before[1], (before, after)
        g.set_viewport_size({"width": 900, "height": 700})
        time.sleep(1)
        assert filled()[0] < after[0]
        g.set_viewport_size({"width": 1280, "height": 860})
        time.sleep(1)
        filled()
        g.get_by_role("button", name="Fit window").click()
        time.sleep(0.5)
        assert "ignore-size" in client()[1]
        step("terminal: its size, its font")
        expect(g.locator("nav .row")).to_have_count(2)
        time.sleep(6)
        expect(g.locator("nav .row")).to_have_count(2)
        step("a terminal is no second conversation")
        g.get_by_role("button", name="Collapse sidebar").click()
        expect(g.get_by_role("button", name="Expand sidebar")).to_be_focused()
        expect(g.locator("nav .mini")).to_have_count(2)
        assert g.locator("nav").bounding_box()["width"] < 80
        time.sleep(1)
        shot("rail.png")
        g.locator("nav .mini").first.click()
        expect(g.locator(".answer").last).to_be_visible()
        expect(g.locator("nav .mini[aria-current]")).to_have_count(1)
        g.reload()
        expect(g.locator("nav .mini")).to_have_count(2)
        shot("rail-chat.png")
        g.set_viewport_size({"width": 390, "height": 780})
        expect(sidebar(g).locator("a.row")).to_have_count(2)
        expect(g.get_by_role("button", name="Collapse sidebar")).to_have_count(0)
        g.keyboard.press("Escape")
        expect(g.locator("dialog[open]")).to_have_count(0)
        g.set_viewport_size({"width": 1280, "height": 860})
        expect(g.locator("nav .mini")).to_have_count(2)
        g.keyboard.press("Alt+b")
        expect(g.locator("nav .row")).to_have_count(2)
        g.locator("nav a.row", has_text="shell").click()
        expect(g.locator(".xterm-screen")).to_be_visible()
        step("sidebar folds and unfolds")
        g.get_by_role("button", name="New", exact=True).click()
        sheet = g.get_by_role("dialog")
        expect(sheet.get_by_role("radio", name="Conversation")).to_be_checked()
        sheet.get_by_text("Terminal", exact=True).click()
        shot("new-terminal.png")
        expect(g.get_by_role("dialog", name="New terminal").get_by_label("Prompt", exact=True)).to_have_count(0)
        sheet.get_by_role("button", name="Open", exact=True).click()
        expect(sheet).to_have_count(0)
        expect(g.locator("nav a.row")).to_have_count(3)
        expect(g.locator(".picked")).to_have_count(1)
        # Held, the button opens one at once
        g.get_by_role("button", name="New", exact=True).click(delay=700)
        expect(g.locator("nav a.row")).to_have_count(4)
        expect(g.locator(".xterm-screen")).to_be_visible()
        expect(g.get_by_role("dialog")).to_have_count(0)
        g.keyboard.press("Control+d")
        expect(g.locator("nav a.row")).to_have_count(3)
        # Closed from the page: what the question named is what ends, else it asks again
        g.get_by_role("button", name="New", exact=True).click(delay=700)
        expect(g.locator("nav a.row")).to_have_count(4)
        expect(g.locator(".over")).to_have_count(0)
        doomed = "@" + g.url.rsplit("/", 1)[1]
        g.get_by_role("button", name="Close terminal").click()
        ask = g.get_by_role("dialog")
        expect(ask).to_contain_text("Close terminal?")
        subprocess.run(["tmux", "-S", f"{sys.argv[3]}/tmux.sock", "send-keys", "-t", doomed, "sleep 99", "Enter"], check=True)
        running = ["tmux", "-S", f"{sys.argv[3]}/tmux.sock", "display-message", "-p", "-t", doomed, "#{pane_current_command}"]
        while subprocess.run(running, capture_output=True, text=True, check=True).stdout.strip() != "sleep":
            time.sleep(0.1)
        ask.get_by_role("button", name="Close terminal").click()
        expect(ask).to_contain_text("Another command is running now. sleep will be stopped")
        shot("close-terminal.png")
        expect(g.locator("nav a.row")).to_have_count(4)
        ask.get_by_role("button", name="Close terminal").click()
        expect(ask).to_have_count(0)
        expect(g.locator("nav a.row")).to_have_count(3)
        g.wait_for_timeout(700)
        assert "#/t/" not in g.url, g.url
        g.locator("nav a.row", has_text="shell").first.click(button="right")
        g.get_by_role("menuitem", name="Close terminal").click()
        ask.get_by_role("button", name="Cancel").click()
        expect(ask).to_have_count(0)
        expect(g.locator("nav a.row")).to_have_count(3)
        # The first try was refused on purpose
        refused = [e for e in errs if "409" in e and e.endswith(f"/term/{doomed[1:]}/close")]
        assert len(refused) == 1, errs
        errs.remove(refused[0])
        step("a terminal is closed, after a question")
        g.locator("nav .row").first.click()
        g.get_by_role("link", name="Terminal", exact=True).click()
        # The button is the way to the other view
        chat = g.get_by_role("link", name="Chat", exact=True)
        expect(chat).to_be_visible()
        time.sleep(1)
        shot("agent-terminal.png")
        # No session of its own, and the page goes along when the session does
        tmux = lambda *args: subprocess.run(["tmux", "-S", f"{sys.argv[3]}/tmux.sock", *args], capture_output=True, text=True, check=True).stdout
        assert tmux("list-sessions", "-F", "#{session_name}").split() == ["main"]
        tmux("select-window", "-t", "main:1")
        expect(g.locator("nav a.row[aria-current]")).to_contain_text("shell")
        assert g.url.endswith("#/t/1"), g.url
        expect(chat).to_have_count(0)
        tmux("select-window", "-t", "main:0")
        expect(chat).to_be_visible()
        g.locator(".xterm-helper-textarea").focus()
        g.keyboard.press("Alt+t")
        expect(g.locator(".answer").last).to_be_visible()
        g.keyboard.press("Alt+t")
        expect(g.locator(".xterm-screen")).to_be_visible()
        dialled = []
        g.on("websocket", lambda ws: dialled.append(ws.url) if "/term/" in ws.url else None)
        g.get_by_role("link", name="Chat", exact=True).click()
        expect(g.locator(".answer").last).to_be_visible()

        # The connection for the next one is there before it is asked for, and is no client of tmux until then
        def until(done, what):
            for _ in range(100):
                if done():
                    return
                g.wait_for_timeout(100)
            raise AssertionError((what, dialled, tmux("list-clients")))

        until(lambda: dialled and not tmux("list-clients"), "one is ready, and no client")
        g.wait_for_timeout(500)
        assert len(dialled) == 1 and "wait=true" in dialled[0] and not tmux("list-clients"), (dialled, tmux("list-clients"))
        g.get_by_role("link", name="Terminal", exact=True).click()
        until(lambda: tmux("list-clients"), "a client")
        g.wait_for_timeout(500)
        size = tmux("list-clients", "-F", "#{client_width}x#{client_height}").split()
        assert len(dialled) == 1 and len(size) == 1 and size != ["80x24"], (dialled, size)
        g.get_by_role("link", name="Chat", exact=True).click()
        expect(g.locator(".answer").last).to_be_visible()
        g.locator("nav a.row[href='#/t/1']").click()
        expect(g.locator(".xterm-screen")).to_be_visible()
        g.locator(".xterm-helper-textarea").focus()
        g.keyboard.press("Control+Shift+Space")
        expect(g.get_by_role("combobox", name="Search", exact=True)).to_be_visible()
        g.keyboard.press("Escape")
        expect(g.locator("dialog[open]")).to_have_count(0)
        for (width, height), scheme in [((1280, 720), "dark"), ((1440, 900), "light")]:
            g.set_viewport_size({"width": width, "height": height})
            g.emulate_media(color_scheme=scheme)
            g.wait_for_timeout(700)
            assert g.locator("article > header").bounding_box()["height"] <= 58
            shot(f"terminal-{height}-{scheme}.png")
        g.set_viewport_size({"width": 1280, "height": 860})
        g.emulate_media(color_scheme="dark")
        step("a key out of the terminal")
        terminal_images(g, tmux, pathlib.Path(sys.argv[3]), shot)
        assert not errs, errs
        step("images in the terminal: Sixel, kitty, iTerm2")
        # tmux ignores the size of a phone only while another client has one that counts
        g.get_by_role("button", name="Fit window").click()
        expect(g.get_by_role("button", name="Fit window")).to_have_attribute("aria-pressed", "true")
        touch = b.new_context(viewport={"width": 390, "height": 844}, has_touch=True, is_mobile=True, color_scheme="dark", permissions=["clipboard-read", "clipboard-write"])
        phone = touch.new_page()
        phone.on("pageerror", lambda e: errs.append(str(e)))
        phone.goto(url + "#/t/1")
        expect(phone.locator(".xterm-screen")).to_be_visible()
        key = lambda name: phone.get_by_role("button", name=name, exact=True)
        focused = lambda: phone.evaluate("document.activeElement.tagName === 'TEXTAREA'")
        high = lambda sel: phone.locator(sel).bounding_box()["height"]
        expect(key("Prefix")).to_be_visible()
        key("Esc").tap()
        assert not focused(), "a key of the bar brought up the keyboard"
        assert high("article > header") <= 50, high("article > header")
        boxes = phone.eval_on_selector_all(".keys button", "all => all.map(e => e.getBoundingClientRect().toJSON())")
        assert len(boxes) == 16 and len({round(r["y"]) for r in boxes}) == 3 and min(r["height"] for r in boxes) >= 40, boxes
        def soon(done, what):
            for _ in range(100):
                if done():
                    return
                phone.wait_for_timeout(100)
            raise AssertionError(what())

        # The window takes the phone's size at once, and keeps its own when that is switched off
        def small():
            """The phone's client: its columns, those of the window, whether its size counts."""
            rows = [l.split() for l in tmux("list-clients", "-F", "#{client_width} #{window_width} #{client_flags}").splitlines()]
            cols, wide, flags = min(rows, key=lambda row: int(row[0]))
            return int(cols), int(wide), "ignore-size" not in flags
        soon(lambda: small()[0] == small()[1] < 100 and small()[2], small)
        expect(phone.locator(".wide")).to_have_count(0)
        phone.screenshot(path="phone-terminal.png")
        phone.get_by_role("button", name="Terminal options").tap()
        phone.get_by_role("button", name="Fit window").tap()
        soon(lambda: small()[1] > small()[0] and not small()[2], small)
        expect(phone.locator(".wide")).to_contain_text(re.compile(r"\d+ columns, \d+ shown"))
        key("Alt").tap()
        expect(key("Alt")).to_have_attribute("aria-pressed", "true")
        key("Left").tap()
        expect(key("Alt")).to_have_attribute("aria-pressed", "false")
        key("Keyboard").tap()
        assert focused()
        phone.get_by_role("button", name="Terminal options").tap()
        phone.get_by_role("button", name="Larger text").tap()
        assert focused(), "the header closed the keyboard"
        assert phone.evaluate("localStorage.getItem('terminal-size')") == "15"
        phone.screenshot(path="phone-terminal-menu.png")
        phone.get_by_role("button", name="Terminal options").tap()
        # With the keyboard up the keys stay where they are
        phone.set_viewport_size({"width": 390, "height": 460})
        assert len({round(b["y"]) for b in phone.eval_on_selector_all(".keys button", "all => all.map(e => e.getBoundingClientRect().toJSON())")}) == 3
        phone.wait_for_timeout(300)
        phone.screenshot(path="phone-terminal-short.png")
        key("Keyboard").tap()
        assert not focused()
        phone.set_viewport_size({"width": 390, "height": 844})
        step("terminal on a phone: keys, header, keyboard")
        docs = pathlib.Path(sys.argv[3]) / "work/docs"
        pane = lambda what: tmux("display-message", "-p", "-t", "main:1", "#{" + what + "}").strip()

        # Empties the line the arrows left
        key("^C").tap()
        phone.evaluate("navigator.clipboard.writeText('cat > held\\n')")
        key("Paste").tap()
        soon(lambda: pane("pane_current_command") == "cat", lambda: pane("pane_current_command"))
        assert not focused(), "Paste brought up the keyboard"
        right = key("Right").bounding_box()
        phone.mouse.move(right["x"] + 10, right["y"] + 10)
        phone.mouse.down()
        phone.wait_for_timeout(900)
        phone.mouse.up()
        phone.wait_for_timeout(500)
        tmux("send-keys", "-t", "main:1", "Enter", "C-d")
        soon(lambda: (docs / "held").exists() and (docs / "held").read_text().endswith("\n"), lambda: "no held")
        held = (docs / "held").read_text().count("\x1b[C")
        assert 3 <= held <= 14, held
        key("Prefix").tap()
        key("Keyboard").tap()
        phone.set_viewport_size({"width": 390, "height": 460})
        phone.keyboard.type("t")
        soon(lambda: pane("pane_mode") == "clock-mode", lambda: pane("pane_mode"))
        key("Esc").tap()
        soon(lambda: pane("pane_in_mode") == "0", lambda: pane("pane_mode"))
        key("Keyboard").tap()
        phone.set_viewport_size({"width": 390, "height": 844})
        phone.evaluate("() => { navigator.clipboard.readText = () => Promise.reject(new Error('no')) }")
        key("Paste").tap()
        note = phone.locator(".toast")
        expect(note).to_contain_text("Clipboard access is blocked")
        phone.wait_for_timeout(400)
        low = note.bounding_box()
        assert low["y"] + low["height"] <= phone.locator(".keys[role=toolbar]").bounding_box()["y"], "a note covers the keys"
        step("paste, held keys, prefix")
        tmux("copy-mode", "-t", "main:1")
        down = phone.get_by_role("button", name="Scroll to bottom")
        expect(down).to_be_visible()
        phone.screenshot(path="phone-terminal-history.png")
        down.tap()
        soon(lambda: pane("pane_in_mode") == "0", lambda: "still in its history")
        expect(down).to_have_count(0)
        cdp = touch.new_cdp_session(phone)
        finger = lambda kind, *at: cdp.send("Input.dispatchTouchEvent", {"type": kind, "touchPoints": [{"x": x, "y": y, "id": n} for n, (x, y) in enumerate(at)]})
        finger("touchStart", (200, 300))
        phone.wait_for_timeout(800)
        finger("touchEnd")
        sheet = phone.get_by_role("dialog", name="Select text")
        expect(sheet).to_be_visible()
        expect(sheet.locator("pre")).to_contain_text("cat > held")
        phone.screenshot(path="phone-terminal-select.png")
        sheet.get_by_role("button", name="Copy all").tap()
        expect(phone.locator(".toast", has_text="Copied")).to_be_visible()
        sheet.get_by_role("button", name="Close", exact=True).tap()
        expect(sheet).to_have_count(0)
        assert not focused(), "a long press brought up the keyboard"
        was = int(phone.evaluate("localStorage.getItem('terminal-size')"))
        finger("touchStart", (150, 300), (250, 300))
        finger("touchMove", (175, 300), (225, 300))
        finger("touchEnd")
        soon(lambda: int(phone.evaluate("localStorage.getItem('terminal-size')")) < was, lambda: "no pinch")
        hint = phone.locator(".sizing")
        expect(hint).to_contain_text(" px")
        phone.screenshot(path="terminal-size.png")
        hint.get_by_role("button", name="Reset").tap()
        expect(hint).to_contain_text("14 px")
        assert phone.evaluate("localStorage.getItem('terminal-size')") == "14"
        assert not focused(), "Reset brought up the keyboard"
        step("history, select text, pinch")
        terminal_keys(phone, touch, tmux, soon, pane, docs)
        assert not errs, errs
        step("keys: menu, double tap, swipes, locks, their editor")
        phone.set_viewport_size({"width": 390, "height": 480})
        phone.wait_for_timeout(500)
        assert high(".keys") <= 160, high(".keys")
        phone.screenshot(path="phone-terminal-short.png")
        phone.set_viewport_size({"width": 360, "height": 640})
        phone.emulate_media(color_scheme="light")
        phone.wait_for_timeout(500)
        phone.screenshot(path="phone-terminal-small.png")
        phone.locator(".wide").get_by_role("button", name="Fit").tap()
        expect(phone.locator(".wide")).to_have_count(0)
        # A computer that is used again has its size back
        soon(lambda: small()[0] == small()[1], small)
        g.locator(".xterm-helper-textarea").focus()
        g.keyboard.press("Enter")
        soon(lambda: small()[1] > small()[0], small)
        assert phone.evaluate("document.documentElement.scrollWidth<=innerWidth")
        touch.close()
        step("new terminal, to the chat and back, on a phone")
        crowd = b.new_page(viewport={"width": 1440, "height": 900})
        crowd.on("pageerror", lambda e: errs.append(str(e)))
        crowd.route_web_socket(re.compile("/v1/events"), lambda ws: ws.send(json.dumps(many())))
        crowd.goto(url)
        expect(crowd.locator("main :is(.ask, .item, .answer)")).to_have_count(8)
        expect(crowd.locator("nav a.row[href^='#/s/']")).to_have_count(11)
        assert crowd.locator("nav .slot h2").all_inner_texts() == ["Needs input\n1", "Failed\n1", "Working\n3", "Done\n3", "Idle\n3"]
        first = b.new_page_as_is(viewport={"width": 1440, "height": 900})
        first.goto(url)
        shells = first.locator("nav").get_by_role("button", name=re.compile("^Terminals"))
        expect(shells).to_have_attribute("aria-expanded", "false")
        expect(first.locator("nav a.row[href^='#/t/']")).to_have_count(0)
        shells.click()
        expect(first.locator("nav a.row[href^='#/t/']")).not_to_have_count(0)
        first.reload()
        expect(shells).to_have_attribute("aria-expanded", "true")
        first.close()
        # A press on a heading folds what is below it, and the page remembers that
        done = crowd.locator("nav").get_by_role("button", name=re.compile("^Done"))
        there = crowd.locator("nav .slot a.row").count()
        done.click()
        expect(crowd.locator("nav .slot a.row")).to_have_count(there - 3)
        crowd.reload()
        expect(done).to_have_attribute("aria-expanded", "false")
        expect(crowd.locator("nav .slot a.row")).to_have_count(there - 3)
        crowd.screenshot(path="folded.png")
        done.click()
        expect(crowd.locator("nav .slot a.row")).to_have_count(there)
        time.sleep(0.6)
        crowd.screenshot(path="crowd.png")
        crowd.close()
        step("start page with many conversations")
        c2 = b.new_context(viewport={"width": 390, "height": 780}, has_touch=True, is_mobile=True)
        back = c2.new_page()
        back.on("pageerror", lambda e: errs.append(str(e)))
        back.goto(url)
        first = back.locator("nav.phone a[href^='#/s/']").first
        first.tap()
        menu = back.get_by_role("button", name=re.compile("^Sidebar"))
        expect(back.locator(".answer").last).to_be_visible()
        length = back.evaluate("history.length")
        sidebar(back).get_by_role("link", name="Overview").tap()
        expect(first).to_be_visible()
        # It went back rather than on, so the system's Forward, not Back, returns there
        assert back.evaluate("history.length") == length and back.url.rstrip("#/") == url.rstrip("/"), back.url
        back.go_forward()
        expect(menu).to_be_visible()
        expect(back.locator(".answer").last).to_be_visible()
        address = back.url
        back.goto("about:blank")
        back.goto(address)
        expect(back.locator(".answer").last).to_be_visible()
        length = back.evaluate("history.length")
        sidebar(back).get_by_role("link", name="Overview").tap()
        expect(first).to_be_visible()
        assert back.evaluate("history.length") == length
        c2.close()
        step("Overview goes back to the start page, or takes the conversation's place")
        g.emulate_media(color_scheme="light")
        shot("light.png")
        print("console errors:", errs)
        b.close()
        sys.exit(bool(errs))


def terminal_keys(phone, touch, tmux, soon, pane, docs):
    """What the keys below a terminal do besides a tap, and changing them."""
    from playwright.sync_api import expect

    key = lambda name: phone.get_by_role("toolbar", name="Keys").get_by_role("button", name=name, exact=True)
    cdp = touch.new_cdp_session(phone)
    finger = lambda kind, *at: cdp.send("Input.dispatchTouchEvent", {"type": kind, "touchPoints": [{"x": x, "y": y} for x, y in at]})

    def middle(name):
        b = key(name).bounding_box()
        return b["x"] + b["width"] / 2, b["y"] + b["height"] / 2

    def drag(name, dx, dy, wait=0, lift=True):
        x, y = middle(name)
        finger("touchStart", (x, y))
        phone.wait_for_timeout(wait)
        for part in (0.3, 0.7, 1):
            finger("touchMove", (x + dx * part, y + dy * part))
        if lift:
            finger("touchEnd")

    out = docs / "typed"
    tmux("send-keys", "-t", "main:1", "clear; cat > typed", "Enter")
    soon(lambda: pane("pane_current_command") == "cat", lambda: pane("pane_current_command"))
    # A tap types |, two type /, the menu has the rest
    key("|").tap()
    phone.wait_for_timeout(400)
    key("|").tap()
    key("|").tap()
    phone.wait_for_timeout(400)
    x, y = middle("|")
    finger("touchStart", (x, y))
    menu = phone.locator(".keys .menu")
    expect(menu).to_be_visible()
    expect(menu.locator(".picked")).to_have_count(1)
    phone.wait_for_timeout(250)
    phone.screenshot(path="phone-terminal-keymenu.png")
    box = menu.bounding_box()
    assert box["x"] >= 0 and box["x"] + box["width"] <= 390, box
    to = menu.locator("span", has_text="$").bounding_box()
    finger("touchMove", (to["x"] + to["width"] / 2, y - 20))
    expect(menu.locator(".picked")).to_have_text("$")
    finger("touchEnd")
    expect(menu).to_have_count(0)
    # The menu whose first item is above the key: lifting takes it
    finger("touchStart", middle("-"))
    expect(menu.locator(".picked")).to_have_text("/")
    finger("touchEnd")
    # Shift by a long press on Ctrl holds for one key
    finger("touchStart", middle("Ctrl"))
    phone.wait_for_timeout(600)
    finger("touchEnd")
    phone.locator(".xterm-helper-textarea").focus()
    phone.keyboard.type("ab")
    tmux("send-keys", "-t", "main:1", "Enter")
    soon(lambda: out.exists() and out.read_text().endswith("\n"), lambda: "nothing typed")
    assert out.read_text() == "|/$/Ab\n", out.read_text()
    # Twice is locked: two times Ctrl-C, then released
    key("Ctrl").tap()
    key("Ctrl").tap()
    expect(key("Ctrl")).to_have_class(re.compile("locked"))
    phone.keyboard.type("c")
    expect(key("Ctrl")).to_have_attribute("aria-pressed", "true")
    soon(lambda: pane("pane_current_command") != "cat", lambda: "cat still runs")
    key("Ctrl").tap()
    expect(key("Ctrl")).to_have_attribute("aria-pressed", "false")
    # Down on Esc puts them away. The tap that brings them back was lost three times in CI: touchstart and touchend
    # arrived, 45 ms after the keys had gone, and Chromium made no click of them. No finger is that fast
    phone.evaluate("""() => {
        const seen = window.touches = []
        const name = (el) => el.closest?.('button')?.getAttribute('aria-label') || el.closest?.('button')?.textContent || el.tagName
        for (const type of ['pointerdown', 'pointerup', 'pointercancel', 'touchstart', 'touchend', 'touchcancel', 'contextmenu', 'click'])
            addEventListener(type, (e) => seen.push([type, Math.round(e.timeStamp), name(e.target)]), true)
        let had
        new MutationObserver(() => {
            const has = !!document.querySelector('[role=toolbar][aria-label=Keys]')
            if (has !== had) seen.push([(had = has) ? 'keys' : 'no keys', Math.round(performance.now())])
        }).observe(document.body, { childList: true, subtree: true })
    }""")
    drag("Esc", 0, 40)
    expect(phone.get_by_role("toolbar", name="Keys")).to_have_count(0)
    show = phone.get_by_role("button", name="Show keys")
    phone.wait_for_timeout(400)
    show.tap()
    try:
        expect(phone.get_by_role("toolbar", name="Keys")).to_be_visible(timeout=8000)
    except AssertionError:
        phone.screenshot(path="phone-keys-gone.png")
        raise AssertionError(("the keys did not come back", phone.evaluate("window.touches"), show.count(), show.bounding_box(), phone.url, phone.locator(".over, .toast, dialog[open]").all_inner_texts()))
    # Along the row: the next window and back
    here = phone.url
    drag("Home", -120, 4)
    expect(phone).not_to_have_url(here)
    expect(phone.locator(".xterm-screen")).to_be_visible()
    drag("Home", 120, 4)
    expect(phone).to_have_url(here)
    # Their editor
    phone.get_by_role("button", name="Terminal options").tap()
    phone.get_by_role("button", name="Edit keys").tap()
    sheet = phone.get_by_role("dialog", name="Settings")
    row = sheet.get_by_role("group", name="Row 1")
    row.scroll_into_view_if_needed()
    row.get_by_role("button", name="End", exact=True).tap()
    one = sheet.get_by_role("group", name="Selected key")
    one.get_by_label("Key", exact=True).fill("F5")
    one.get_by_label("Label").fill("Run")
    one.get_by_label("Label").press("Enter")
    one.get_by_label("Label").blur()
    expect(row.get_by_role("button", name="Run", exact=True)).to_be_visible()
    phone.screenshot(path="phone-terminal-editor.png")
    sheet.get_by_text("JSON", exact=True).tap()
    text = sheet.get_by_label("The keys as JSON")
    assert '"F5"' in text.input_value()
    text.fill("[[")
    expect(sheet.get_by_role("alert")).to_contain_text("Not JSON")
    text.fill('[["ESC", {"display": "x"}]]')
    expect(sheet.get_by_role("alert")).to_contain_text("Row 1, key 2")
    sheet.get_by_role("button", name="Close", exact=True).tap()
    expect(key("Run")).to_be_visible()
    phone.get_by_role("button", name="Terminal options").tap()
    phone.get_by_role("button", name="Edit keys").tap()
    sheet.get_by_role("button", name="Reset to default").tap()
    sheet.get_by_role("button", name="Close", exact=True).tap()
    expect(key("Run")).to_have_count(0)
    expect(key("End")).to_be_visible()


def system_bars(b, url, errs):
    """Behind the system's bars, a conversation on a phone goes on in its own colour."""
    from playwright.sync_api import expect

    c = b.new_context(viewport={"width": 390, "height": 780}, has_touch=True, is_mobile=True, color_scheme="dark")
    g = c.new_page()
    g.on("pageerror", lambda e: errs.append(str(e)))
    # One that works, whose light would be the brightest
    s = {"id": "claude:bars", "agent": "claude", "paneId": "%1", "tmuxSession": "$1", "windowId": "@1", "windowName": "bars", "title": "Paint the bars", "cwd": "/srv/app", "state": "working", "since": time.time() - 60}
    g.route_web_socket(re.compile("/v1/events"), lambda ws: ws.send(json.dumps({"type": "snapshot", "sessions": [s]})))
    c.new_cdp_session(g).send("Emulation.setSafeAreaInsetsOverride", {"insets": {"top": 50, "bottom": 30}})
    g.goto(f"{url}#/s/claude%3Abars")
    expect(g.locator(".app.reading main header").first).to_be_visible()
    # The light takes a while to change
    time.sleep(1.5)
    shot = base64.b64encode(g.screenshot(path="system-bars.png")).decode()
    seen = g.evaluate("""async ([shot, spots]) => {
      const picture = new Image()
      picture.src = 'data:image/png;base64,' + shot
      await picture.decode()
      const c = new OffscreenCanvas(picture.width, picture.height).getContext('2d')
      c.drawImage(picture, 0, 0)
      return spots.map(([x, y]) => [...c.getImageData(x, y, 1, 1).data])
    }""", [shot, [[195, 56], [5, 5], [385, 5], [195, 45], [5, 775], [385, 775]]])
    assert all(colour == seen[0] for colour in seen), seen
    c.close()


def phone_settings(b, url, errs):
    """The settings on a phone: a page with a list, a page for each part, and Back between them."""
    from playwright.sync_api import expect

    for scheme in ("dark", "light"):
        c = b.new_context(viewport={"width": 390, "height": 780}, has_touch=True, is_mobile=True, color_scheme=scheme, device_scale_factor=2)
        g = c.new_page()
        g.on("pageerror", lambda e: errs.append(str(e)))
        c.new_cdp_session(g).send("Emulation.setSafeAreaInsetsOverride", {"insets": {"top": 40, "bottom": 24}})
        g.goto(url)
        sidebar(g).get_by_role("button", name="Settings").tap()
        look = g.get_by_role("dialog", name="Settings")
        expect(look.get_by_role("heading", name="Settings")).to_be_visible()
        time.sleep(0.6)
        whole = look.bounding_box()
        assert (whole["x"], whole["y"], whole["width"], whole["height"]) == (0, 0, 390, 780), whole
        assert look.get_by_role("button", name="Close", exact=True).bounding_box()["y"] >= 40
        g.screenshot(path=f"settings-{scheme}-list.png")
        # Down the list, the title goes into the bar
        scroll = look.locator(".both")
        scroll.evaluate("e => e.scrollTo(0, 120)")
        expect(look.locator(".bar span")).to_have_css("opacity", "1")
        parts = look.get_by_role("navigation").get_by_role("button")
        names = [t.split("\n")[0] for t in parts.all_inner_texts()]
        for name in names:
            row = parts.filter(has_text=re.compile(f"^{name}"))
            row.scroll_into_view_if_needed()
            was = scroll.evaluate("e => e.scrollTop")
            row.tap()
            expect(look.get_by_role("region", name=name)).to_be_visible()
            time.sleep(0.5)
            assert scroll.evaluate("e => e.scrollTop") == 0, (name, "does not begin at its top")
            assert scroll.evaluate("e => e.scrollWidth <= e.clientWidth"), (name, "is wider than the screen")
            if name in ("Appearance", "Panels", "Notifications"):
                expect(look.get_by_role("img", name="Preview")).to_be_visible()
            if name == "New conversations":
                logos = look.locator(".line .mark svg path").evaluate_all("all => all.map(e => e.getAttribute('d'))")
                assert len(logos) > 2 and len(set(logos)) == len(logos), "each agent has its own logo"
            g.screenshot(path=f"settings-{scheme}-{name.split()[0].lower()}.png")
            look.get_by_role("button", name="All settings").tap()
            expect(look.get_by_role("navigation")).to_be_visible()
            assert abs(scroll.evaluate("e => e.scrollTop") - was) <= 1, (name, was, scroll.evaluate("e => e.scrollTop"), "the list is where it was")
        # A press anywhere on the tile opens the choice
        settings_part(look, "Panels")
        # Once it has slid in
        time.sleep(0.6)
        tile = look.locator(".line", has_text="Position").first.bounding_box()
        g.touchscreen.tap(tile["x"] + tile["width"] - 20, tile["y"] + 14)
        g.get_by_role("menuitemradio", name="Above the prompt").tap()
        expect(look.get_by_role("button", name="Panel position")).to_contain_text("Above the prompt")
        # A swipe that was just set plays
        if look.get_by_role("button", name="All settings").count():
            look.get_by_role("button", name="All settings").tap()
        settings_part(look, "Gestures")
        time.sleep(0.6)
        choose(look.get_by_role("button", name=re.compile("^Swipe left")), "Jump to latest")
        again = look.get_by_role("button", name=re.compile("^Preview: Jump to latest"))
        expect(again).to_be_visible()
        time.sleep(0.75)
        g.screenshot(path=f"settings-{scheme}-swipe.png")
        again.tap()
        choose(look.get_by_role("button", name=re.compile("^Swipe left")), "Next conversation")
        settings_part(look, "Appearance")
        size = look.get_by_role("slider", name="Text size")
        time.sleep(0.6)
        size.scroll_into_view_if_needed()
        rail = size.bounding_box()
        g.touchscreen.tap(rail["x"] + rail["width"] - 4, rail["y"] + rail["height"] / 2)
        expect(size).to_have_value(size.get_attribute("max"))
        # The preview stays in view, and has the size of the slider while that moves
        preview = look.get_by_role("img", name="Preview")
        expect(preview).to_be_in_viewport()
        was = preview.locator("p").last.evaluate("e => parseFloat(getComputedStyle(e).fontSize)")
        size.evaluate("e => { e.value = 75; e.dispatchEvent(new Event('input', { bubbles: true })) }")
        assert preview.locator("p").last.evaluate("e => parseFloat(getComputedStyle(e).fontSize)") < was * 0.6
        size.evaluate("e => { e.value = e.max; e.dispatchEvent(new Event('change', { bubbles: true })) }")
        look.get_by_role("button", name="Smaller text").tap()
        expect(size).not_to_have_value(size.get_attribute("max"))
        look.get_by_title("Reset to default").tap()
        expect(size).to_have_value("100")
        g.keyboard.press("Escape")
        expect(look.get_by_role("navigation")).to_be_visible()
        g.keyboard.press("Escape")
        expect(look).to_have_count(0)
        c.close()


def swiped_in(b, url, errs):
    """What a swipe pulls in has its whole header and prompt from the start, and they stay as they are."""
    from playwright.sync_api import expect

    def one(n, title, **more):
        return {"id": f"claude:in{n}", "agent": "claude", "paneId": f"%{n}", "tmuxSession": "$1", "tmuxSessionName": "work", "windowId": f"@{n}", "windowIndex": n,
                "windowName": f"in{n}", "title": title, "cwd": "/srv/app", "state": "idle", "since": 1000 - n, "rank": n, "model": "claude-opus-4-8", "effort": "high",
                "tokens": {"contextPercent": 66}, **more}

    ask = {"id": "q", "question": "Go on?", "options": [{"key": "1", "label": "Yes"}, {"key": "2", "label": "No"}]}
    all_of = [one(1, "The first"), one(2, "At rest"), one(3, "At work", state="working"), one(4, "With a draft"), one(5, "Asks", state="waiting", dialog=ask)]
    # Where each part is and what it says, within its conversation
    parts = """(root) => {
      const at = root.getBoundingClientRect(), seen = {}
      const all = { field: '.prompt-field', attach: 'button.attach', mic: '.mic', go: '.send, .stop', model: '.model', effort: '.effort', context: '.numbers',
        terminal: 'header a[aria-label=Terminal]', menu: 'header .menu', title: 'header .about', window: 'header .window', question: '[data-question]' }
      for (const [name, css] of Object.entries(all)) {
        const e = [...root.querySelectorAll(css)].find((e) => (root.matches('.beside') || !e.closest('.beside')) && e.offsetWidth)
        if (!e) continue
        const r = e.getBoundingClientRect(), look = getComputedStyle(e)
        seen[name] = [Math.round(r.x - at.x), Math.round(r.y - at.y), Math.round(r.width), Math.round(r.height), look.color, look.backgroundColor, e.innerText.trim() || e.dataset.placeholder || e.placeholder || '']
      }
      return seen
    }"""
    for kind in ("traditional", "compact"):
        c = b.new_context(viewport={"width": 390, "height": 780}, has_touch=True, is_mobile=True, color_scheme="dark", reduced_motion="reduce")
        c.add_init_script(f"localStorage.setItem('prompt-box', '{kind}'); localStorage.setItem('draft:claude:in4', 'Half a thought')")
        g = c.new_page()
        g.on("pageerror", lambda e: errs.append(str(e)))
        g.route_web_socket(re.compile("/v1/events"), lambda ws: ws.send(json.dumps({"type": "snapshot", "sessions": all_of})))
        cdp = c.new_cdp_session(g)
        g.goto(f"{url}#/s/claude%3Ain1")
        expect(g.locator("footer .prompt-field")).to_be_visible()
        time.sleep(1)
        there = {o["id"]: o for o in all_of}
        met = []
        # Through all of them, whichever way they are in the list
        for way in (-1, 1):
            for _ in all_of:
                start = 300 if way < 0 else 90
                cdp.send("Input.dispatchTouchEvent", {"type": "touchStart", "touchPoints": [{"x": start, "y": 300}]})
                for i in range(1, 11):
                    cdp.send("Input.dispatchTouchEvent", {"type": "touchMove", "touchPoints": [{"x": start + way * 20 * i, "y": 300}]})
                    time.sleep(0.02)
                time.sleep(0.3)
                came = g.locator(".beside")
                seen = came.evaluate(parts) if came.count() else None
                title = came.locator("header .about > b").inner_text() if came.count() else ""
                if seen:
                    g.screenshot(path=f"swiped-in-{kind}-{title.split()[-1]}.png")
                cdp.send("Input.dispatchTouchEvent", {"type": "touchEnd", "touchPoints": []})
                time.sleep(1.2)
                if not seen:
                    continue
                expect(g.locator("article header h2")).to_have_text(title)
                real = g.locator("article:has(> header)").evaluate(parts)
                assert set(seen) == set(real), (kind, title, set(seen) ^ set(real))
                for part, was in seen.items():
                    now = real[part]
                    assert all(abs(p - q) <= 1 for p, q in zip(was[:4], now[:4])) and was[4:] == now[4:], (kind, title, part, was, now)
                assert ("question" if title == "Asks" else "go") in seen, (title, seen)
                if title == "With a draft":
                    assert seen["field"][-1] == "Half a thought", seen
                met.append(title)
        assert {o["title"] for o in there.values()} <= set(met), met
        c.close()


def text_size(b, url, errs):
    """Two fingers change the size of the text and leave the page as wide as it is."""
    from playwright.sync_api import expect

    c = b.new_context(viewport={"width": 390, "height": 780}, has_touch=True, is_mobile=True, color_scheme="dark")
    g = c.new_page()
    g.on("pageerror", lambda e: errs.append(str(e)))
    g.route_web_socket(re.compile("/v1/events"), lambda ws: ws.send(json.dumps(asking())))
    g.goto(url)
    expect(g.locator("h2").first).to_be_visible()
    cdp = c.new_cdp_session(g)

    def fingers(kind, *points):
        cdp.send("Input.dispatchTouchEvent", {"type": kind, "touchPoints": [{"x": x, "y": y, "id": i} for i, (x, y) in enumerate(points)]})

    def pinch(near, far, x=195, y=400):
        fingers("touchStart", (x, y - near), (x, y + near))
        for i in range(1, 11):
            at = near + (far - near) * i / 10
            fingers("touchMove", (x, y - at), (x, y + at))
            time.sleep(0.02)
        fingers("touchEnd")
        time.sleep(0.2)

    font = lambda: float(g.evaluate("parseFloat(getComputedStyle(document.documentElement).fontSize)"))
    fits = lambda: g.evaluate("[visualViewport.scale, document.documentElement.scrollWidth - innerWidth]")
    assert font() == 16
    pinch(100, 125)
    assert font() == 20 and fits() == [1, 0], (font(), fits())
    # Something between the fingers stays there
    where = """([x, y]) => { const e = window.held ??= document.elementFromPoint(x, y); const r = e.getBoundingClientRect(); return (y - r.top) / r.height }"""
    g.evaluate("""() => { const e = [...document.querySelectorAll('nav.phone, nav.phone *')].find((e) => e.scrollHeight > e.clientHeight + 200 && /auto|scroll/.test(getComputedStyle(e).overflowY)); e.scrollTop = 150 }""")
    time.sleep(0.3)
    was = g.evaluate(where, [195, 400])
    pinch(60, 180)
    assert font() == 24 and fits() == [1, 0], (font(), fits())
    off = lambda: (g.evaluate(where, [195, 400]) - was) * g.evaluate("window.held.getBoundingClientRect().height")
    assert abs(off()) < 3, off()
    g.screenshot(path="text-large.png")
    g.reload()
    expect(g.locator("h2").first).to_be_visible()
    assert font() == 24, "forgotten"
    pinch(200, 60)
    assert font() == 12 and fits() == [1, 0], (font(), fits())
    g.screenshot(path="text-small.png")
    # It says so, and goes back; at the end of the way it still says where it is
    hint = g.locator(".sizing")
    expect(hint).to_contain_text("75%")
    expect(hint).to_have_count(0, timeout=6000)
    pinch(200, 60)
    expect(hint).to_contain_text("75%")
    hint.get_by_role("button", name="Reset").tap()
    assert font() == 16, font()
    expect(hint).to_contain_text("100%")
    expect(hint.get_by_role("button")).to_have_count(0)
    c.close()

    c = b.new_context(viewport={"width": 1280, "height": 720}, color_scheme="dark")
    g = c.new_page()
    g.on("pageerror", lambda e: errs.append(str(e)))
    g.route_web_socket(re.compile("/v1/events"), lambda ws: ws.send(json.dumps(asking())))
    g.goto(url)
    expect(g.locator("h2").first).to_be_visible()
    # A touchpad's pinch
    g.evaluate("for (let i = 0; i < 10; i++) document.querySelector('main').dispatchEvent(new WheelEvent('wheel', { deltaY: -1, ctrlKey: true, bubbles: true, cancelable: true, clientX: 700, clientY: 300 }))")
    time.sleep(0.2)
    assert g.evaluate("localStorage.getItem('text-size')") == "110"
    expect(g.locator(".sizing")).to_contain_text("110%")
    g.screenshot(path="text-hint.png")
    g.get_by_role("button", name="Settings").first.click()
    size = g.get_by_role("group", name="Text size")
    size.get_by_role("button", name="Larger text").click()
    expect(size).to_contain_text("115%")
    g.screenshot(path="text-settings.png")
    size.get_by_role("button", name="115%").click()
    expect(size).to_contain_text("100%")
    assert font() == 15
    c.close()


def zoom_by_finger(b, url, errs):
    """The image viewer with real touches, which tremble as fingers do."""
    from playwright.sync_api import expect

    c = b.new_context(viewport={"width": 390, "height": 780}, has_touch=True, is_mobile=True, color_scheme="dark")
    m = c.new_page()
    m.on("pageerror", lambda e: errs.append(str(e)))
    m.goto(url)
    m.locator(".images a").first.tap()
    viewer = m.get_by_role("dialog", name="Images")
    head = viewer.locator("header")
    expect(head).to_contain_text("2400 × 1200")
    shown = viewer.locator(".stage img")
    box = lambda: shown.evaluate("e=>e.getBoundingClientRect().toJSON()")
    # Past the time in which a dialog that just came up ignores presses
    time.sleep(0.8)
    cdp = c.new_cdp_session(m)

    def touch(kind, *points):
        cdp.send("Input.dispatchTouchEvent", {"type": kind, "touchPoints": [{"x": x, "y": y, "id": i} for i, (x, y) in enumerate(points)]})

    def tap(x, y, shake=7, hold=0.03):
        touch("touchStart", (x, y))
        touch("touchMove", (x + shake, y - shake))
        time.sleep(hold)
        touch("touchEnd")

    def drag(x, y, to_x, to_y):
        touch("touchStart", (x, y))
        for i in range(1, 9):
            touch("touchMove", (x + (to_x - x) * i / 8, y + (to_y - y) * i / 8))
        touch("touchEnd")
        time.sleep(0.5)

    def double(x, y, dx=6, pause=0.08):
        tap(x, y)
        time.sleep(pause)
        tap(x + dx, y + 4)
        time.sleep(0.5)

    whole = box()
    assert abs(whole["width"] - 390) < 2, whole
    x, y = 290, whole["y"] + 120
    at = lambda r: ((x - r["x"]) / r["width"], (y - r["y"]) / r["height"])
    before = at(whole)
    tap(x, y)
    time.sleep(0.7)
    assert box() == whole, "one tap is none"
    double(x, y, pause=0.7)
    assert box() == whole, "nor are two far apart in time"
    time.sleep(0.5)
    double(x, y, dx=-180)
    assert box() == whole, "nor in place"
    time.sleep(0.5)
    double(x, y)
    near = box()
    assert abs(near["width"] - 2400) < 5, near
    assert all(abs(p - q) < 0.03 for p, q in zip(before, at(near))), (before, at(near))
    m.screenshot(path="viewer-phone-zoomed.png")
    drag(200, 400, 120, 400)
    assert abs(box()["x"] - near["x"] + 80) < 16, (near, box())
    double(200, 400)
    assert abs(box()["width"] - whole["width"]) < 2, box()
    # Nothing is behind the bars of the system
    cdp.send("Emulation.setSafeAreaInsetsOverride", {"insets": {"top": 50, "bottom": 30}})
    time.sleep(0.4)
    tops = head.locator("p, button, a").evaluate_all("all => all.filter(e => e.offsetWidth).map(e => e.getBoundingClientRect().top)")
    assert len(tops) >= 4 and min(tops) >= 50, tops
    assert viewer.locator(".viewer > :last-child").evaluate("e => [...e.children].every(c => c.getBoundingClientRect().bottom <= innerHeight - 30)")
    m.screenshot(path="viewer-phone-bars.png")
    cdp.send("Emulation.setSafeAreaInsetsOverride", {"insets": {}})
    time.sleep(0.4)
    # Two fingers, from 100 px apart to 200
    y = 400
    touch("touchStart", (145, y), (245, y))
    for i in range(1, 11):
        touch("touchMove", (145 - i * 5, y), (245 + i * 5, y))
    touch("touchEnd")
    time.sleep(0.5)
    assert 1.8 < box()["width"] / whole["width"] < 2.2, box()
    double(200, 400)
    assert abs(box()["width"] - whole["width"]) < 2, box()
    drag(300, 400, 120, 405)
    expect(head).to_contain_text("2 of 2")
    expect(head).to_contain_text("300 ×")
    time.sleep(0.4)
    double(195, 380)
    assert abs(box()["width"] - 750) < 3, ("a small one gets larger than it is", box())
    double(195, 380)
    drag(120, 400, 300, 405)
    expect(head).to_contain_text("1 of 2")
    c.close()


def step_pictures(b, url, errs):
    """What an agent looked at or sent is shown without unfolding its steps."""
    from playwright.sync_api import expect

    def step(id, name, summary, *images, **more):
        return {"kind": "tool_call", "id": id, "name": name, "summary": f"{name}: {summary}", "status": "ok",
                "images": [{"id": i, "url": f"/v1/images/{i}", "mimeType": "image/png"} for i in images], **more}

    items = [
        {"kind": "user", "id": "u0", "text": "Draw it."},
        step("w1", "Bash", "List the drawings", "listed", output="/tmp/listed.png"),
        step("w2", "Read", "/tmp/wide.png", "wide"),
        step("w3", "Read", "/tmp/gone.png", "gone"),
        step("w4", "SendUserFile", "sent", "tall", "wide", input=json.dumps({"caption": 'Now and "later"', "files": ["/tmp/tall.png", "/tmp/wide.png"]}, indent=2)),
        {"kind": "assistant", "id": "a", "markdown": "Which one?"},
        step("w5", "Read", "/tmp/tall.png", "tall"),
        {"kind": "assistant", "id": "a2", "markdown": "This one."},
    ]
    sizes = {"wide": (1200, 500, (70, 120, 210)), "tall": (300, 700, (210, 110, 70)), "listed": (50, 50, (9, 9, 9))}
    drawn = {i: base64.b64decode(picture(*size)["source"]["data"]) for i, size in sizes.items()}

    def image(route):
        body = drawn.get(route.request.url.split("/")[-1].split("?")[0])
        route.fulfill(body=body, content_type="image/png") if body else route.fulfill(status=404)

    for name, size, touch in [("phone", (390, 844), True), ("laptop", (1280, 860), False)]:
        c = b.new_context(viewport={"width": size[0], "height": size[1]}, has_touch=touch, is_mobile=touch, color_scheme="dark", service_workers="block")
        g = c.new_page()
        g.on("pageerror", lambda e: errs.append(str(e)))
        g.route(re.compile(r"/messages\?"), lambda r: r.fulfill(json={"items": items, "byteOffset": 0, "session": {}}))
        g.route("**/v1/images/*", image)
        g.route_web_socket(re.compile(r"/sessions/.*/ws"), lambda ws: ws.send(json.dumps({"type": "ready", "byteOffset": 0})))
        g.goto(url)
        first_talk(g).click()
        first, second = (g.locator(".block.work").nth(n) for n in (0, 1))
        # Not the one a command listed, the missing one or the same one again
        expect(first.locator("img:visible")).to_have_count(2)
        expect(first.locator("figcaption")).to_have_text('Now and "later"')
        expect(second.locator("img:visible")).to_have_count(1)
        assert first.locator("details[open]").count() == 0
        g.wait_for_timeout(600)
        g.screenshot(path=f"step-pictures-{name}.png")
        for img in first.locator("img:visible").all():
            box = img.bounding_box()
            assert box["width"] > 60 and box["height"] <= 230 and box["x"] + box["width"] <= size[0], box
        # Unfolded, a step does not show them twice, but has those that are not below
        first.locator("summary").first.click()
        steps = first.locator(".steps > details")
        for n in (0, 1):
            steps.nth(n).locator("summary").click()
        expect(steps.nth(0).locator("img")).to_have_count(1)
        expect(steps.nth(1).locator("img")).to_have_count(0)
        first.locator(".pictures img:visible").first.click()
        expect(g.locator("dialog[open] img").first).to_be_visible()
        g.keyboard.press("Escape")
        expect(g.locator("dialog[open]")).to_have_count(0)
        c.close()


def talk(b, url, errs):
    """The open conversation with what the stub never says: notices, a long
    prompt, tables, long forms and a running turn."""
    from playwright.sync_api import expect

    step_pictures(b, url, errs)
    long = "\n".join(f"Line {i} of a long prompt" for i in range(20))
    items = [
        {"kind": "user", "id": "u0", "text": long},
        {"kind": "tool_call", "id": "t", "name": "Bash", "summary": "Bash: Run the tests", "status": "ok",
         "input": json.dumps({"command": "cargo test login", "description": "Run the tests"})},
        {"kind": "assistant", "id": "a", "markdown": "Done.\n\n| Zone | Note |\n|---|---|\n| Berlin | " + "a long remark " * 8 + "|\n\n```sh\njust test\n```"},
        {"kind": "thinking", "id": "w0", "text": "The retries need a look."},
        {"kind": "tool_call", "id": "w1", "name": "Bash", "summary": "Bash: Check how the retries went", "status": "error",
         "input": json.dumps({"command": "journalctl -u retry --since today | tail -n 40", "description": "Check how the retries went"}), "output": "No entries"},
        {"kind": "tool_call", "id": "w2", "name": "Bash", "summary": "Bash: tail -n 5 retry.log", "status": "ok", "input": json.dumps({"command": "tail -n 5 retry.log"})},
        {"kind": "tool_call", "id": "w3", "name": "Read", "summary": "Read: /home/me/app/src/session/expiry.ts", "status": "ok"},
        {"kind": "diff", "id": "w4", "path": "/home/me/app/src/session/expiry.ts", "diff": "-a\n+b", "status": "ok", "added": 37, "removed": 4},
        {"kind": "tool_call", "id": "w5", "name": "mcp__plugin_hm_concord__finish_work", "summary": "hm/concord/finish_work", "status": "ok"},
        {"kind": "assistant", "id": "a2", "markdown": "The retries work again."},
        *({"kind": "system", "id": f"n{i}", "text": f'Agent "check {i}" finished', "status": "completed"} for i in range(6)),
        {"kind": "user", "id": "u1", "text": "Thanks."},
        {"kind": "system", "id": "c", "text": "Conversation compacted", "status": "compacted"},
    ]
    question = {
        "id": "q1", "question": "", "options": [],
        "questions": [
            {"question": f"Question {n}: how should the session expiry be stored?", "multiSelect": False,
             "options": [{"key": str(k), "label": f"Choice {k}", "description": "A line that says what it means."} for k in (1, 2, 3)]}
            for n in (1, 2)
        ],
    }
    approval = {"id": "a1", "question": "Do you want to proceed?", "title": "Bash command", "detail": ["touch hello.txt"],
                "options": [{"key": "1", "label": "Yes", "selected": True}, {"key": "2", "label": "No", "selected": False}]}

    for name, size, touch in [("phone", (390, 844), True), ("small", (360, 640), True), ("laptop", (1280, 720), False), ("wide", (1440, 900), False)]:
        for scheme in ("dark", "light"):
            c = b.new_context(viewport={"width": size[0], "height": size[1]}, has_touch=touch, is_mobile=touch, color_scheme=scheme)
            g = c.new_page()
            g.on("pageerror", lambda e: errs.append(str(e)))
            sockets, answered = [], []
            g.route(re.compile(r"/messages\?"), lambda r: r.fulfill(json={"items": items, "byteOffset": 0, "session": {}}))
            g.route(re.compile(r"/respond$"), lambda r: (answered.append(r.request.post_data_json), r.fulfill(json={})))

            def connect(ws):
                sockets.append(ws)
                ws.send(json.dumps({"type": "ready", "byteOffset": 0}))

            g.route_web_socket(re.compile(r"/sessions/.*/ws"), connect)

            def state(value, dialog=None):
                sockets[-1].send(json.dumps({"type": "state", "state": value, "dialog": dialog}))

            def shot(what):
                g.wait_for_timeout(600)
                g.screenshot(path=f"talk-{name}-{scheme}-{what}.png")

            g.goto(url)
            first_talk(g).click()
            expect(g.locator(".notes summary")).to_contain_text("6 notices")
            for _ in range(100):
                if sockets:
                    break
                g.wait_for_timeout(100)
            state("done")
            tool = g.locator(".block.work > details").first
            # A single step has no line over it
            expect(tool.locator("summary")).to_have_text(re.compile("Run the tests"))
            tool.locator("summary").click()
            expect(tool.locator("pre").first).to_have_text("cargo test login")
            many = g.locator(".block.work > details").nth(1)
            line = many.locator("summary").first
            expect(line).to_contain_text("Ran 2 commands, read a file, edited a file, used Concord")
            for part in (line.get_by_text("(1 failed)"), line.get_by_text("+37"), line.get_by_text("−4")):
                expect(part).to_be_visible()
            assert line.bounding_box()["x"] + line.bounding_box()["width"] <= size[0]
            # Whole on a phone too, in a second line; one line where there is room
            text = line.locator(".line")
            assert text.evaluate("e => e.scrollWidth <= e.clientWidth")
            rows = round(text.bounding_box()["height"] / text.evaluate("e => parseFloat(getComputedStyle(e).lineHeight)"))
            assert rows == 1 if not touch else rows in (2, 3), rows
            line.click()
            steps = many.locator("details > summary")
            expect(steps).to_have_count(6)
            expect(steps.nth(1)).to_contain_text(re.compile(r"Check how the retries went\s*journalctl -u retry.*failed", re.S))
            expect(steps.nth(3)).to_contain_text(re.compile(r"Read expiry\.ts\s*~/app/src/session"))
            many.scroll_into_view_if_needed()
            shot("steps")
            assert g.locator("td").nth(1).bounding_box()["width"] <= 290
            header = g.locator("article header").bounding_box()["height"]
            # Two lines, of which each is a button
            assert header <= 56, header
            more = g.get_by_role("button", name="Show more")
            if touch:
                expect(g.get_by_role("button", name="Close", exact=True)).to_have_count(0)
                bubble = g.locator(".user").first
                before = bubble.bounding_box()["height"]
                assert before < 220, before
                more.click()
                assert bubble.bounding_box()["height"] > before + 150
                g.get_by_role("button", name="Show less").click()
            else:
                expect(more).to_have_count(0)
            g.locator("article .scroll").evaluate("e=>e.scrollTop=e.scrollHeight")
            shot("talk")
            g.locator("article .scroll").evaluate("e=>e.scrollTop=0")
            latest = g.get_by_role("button", name="Jump to latest")
            box = latest.bounding_box()
            # 2.5rem, of a mouse's 15px
            side = 40 if touch else 37.5
            assert (box["width"], box["height"]) == (side, side) and box["x"] > size[0] / 2, box
            shot("top")
            latest.click()

            state("waiting", question)
            card = g.get_by_role("region", name="Agent question")
            send = card.get_by_role("button", name="Answer", exact=True)
            expect(card.locator("input[type=radio]").first).to_be_enabled()
            expect(send).to_be_in_viewport()
            if touch:
                expect(g.get_by_label("Prompt", exact=True)).to_be_hidden()
                expect(g.locator(".controls")).to_be_hidden()
            expect(card.get_by_role("status")).to_have_text("0 of 2 answered")
            shot("form")
            if not touch:
                # Out of the prompt, where the keys are for the question
                g.locator("article .scroll").click(position={"x": 5, "y": 5})
                g.keyboard.press("2")
                g.keyboard.press("3")
                expect(card.locator("fieldset").nth(0).locator("input").nth(1)).to_be_checked()
                expect(card.locator("fieldset").nth(1).locator("input").nth(2)).to_be_checked()
                g.keyboard.press("Enter")
                expect(card.get_by_role("status")).to_have_text("Sending answer")
                expect(g.get_by_label("Prompt", exact=True)).to_be_focused()
                assert answered[-1]["answers"] == [{"question": 0, "options": ["2"]}, {"question": 1, "options": ["3"]}], answered

            state("waiting", approval)
            yes = card.get_by_role("button", name="Yes")
            # A press right after it appeared was meant for what stood there
            expect(yes).to_be_disabled()
            expect(yes).to_be_enabled()
            no = card.get_by_role("button", name="No")
            apart = no.bounding_box()["y"] - yes.bounding_box()["y"] - yes.bounding_box()["height"]
            assert not touch or apart >= 10, apart
            shot("approval")
            count = len(answered)
            yes.click()
            expect(card.get_by_role("status")).to_have_text("Sending answer")
            expect(no).to_be_disabled()
            # The card says so before the request is out
            for _ in range(50):
                if len(answered) > count:
                    break
                g.wait_for_timeout(100)
            assert len(answered) == count + 1, answered

            state("working")
            stop = g.get_by_role("button", name="Stop", exact=True)
            expect(stop).to_be_visible()
            shot("working")
            # One round button: with something to send it queues, else it stops, and only when pressed twice
            field = g.get_by_label("Prompt", exact=True)
            field.fill("and then")
            expect(g.get_by_role("button", name="Queue")).to_be_enabled()
            expect(stop).to_have_count(0)
            field.fill("")
            count = len(answered)
            stop.click()
            again = g.get_by_role("button", name="Press again to stop")
            expect(again).to_be_visible()
            time.sleep(0.3)
            shot("stop")
            expect(stop).to_be_visible(timeout=5000)
            assert len(answered) == count, "one press stopped the agent"
            stop.click()
            again.click()
            expect(g.get_by_role("button", name="Stopping")).to_be_disabled()
            state("done")
            expect(g.get_by_role("button", name=re.compile("Stop"))).to_have_count(0)
            assert g.evaluate("document.documentElement.scrollWidth<=innerWidth")
            c.close()
        print("ok talk:", name, flush=True)


def reading(b, url, errs):
    """Long answers from their first line, the two buttons over a conversation, and fonts of one's own."""
    from playwright.sync_api import expect

    para = "The retries need a longer pause, as the service answers late in the morning. "
    items = []
    for i in range(6):
        items += [{"kind": "user", "id": f"u{i}", "text": f"Question {i}"}, {"kind": "assistant", "id": f"a{i}", "markdown": "\n\n".join([para * 3] * 5)}]
    c = b.new_context(viewport={"width": 390, "height": 780}, has_touch=True, is_mobile=True, color_scheme="dark")
    g = c.new_page()
    g.on("pageerror", lambda e: errs.append(str(e)))
    g.on("console", lambda m: errs.append(m.text) if "Content Security Policy" in m.text else None)
    sockets = []
    g.route(re.compile(r"/messages\?"), lambda r: r.fulfill(json={"items": items, "byteOffset": 0, "session": {}}))

    def connect(ws):
        sockets.append(ws)
        ws.send(json.dumps({"type": "ready", "byteOffset": 0}))

    g.route_web_socket(re.compile(r"/sessions/.*/ws"), connect)

    def settings(part, page=g):
        sidebar(page).get_by_role("button", name="Settings").click()
        look = page.get_by_role("dialog", name="Settings")
        settings_part(look, part)
        return look

    def pick(look, label, name):
        look.get_by_role("button", name=label).click()
        g.get_by_role("menuitemradio", name=name, exact=True).click()
        expect(look.get_by_role("button", name=label)).to_contain_text(name)

    def told(*more):
        for item in more:
            sockets[-1].send(json.dumps({"type": "item", "item": item, "byteOffset": 1}))

    g.goto(url)
    expect(g.locator("h2").first).to_be_visible()
    look = settings("Appearance")
    look.get_by_role("switch", name="Start at the top of long answers").set_checked(True)
    pick(look, "Jump to latest button", "Center")
    pick(look, "Previous prompt button", "Top")
    g.screenshot(path="reading-settings.png")
    g.keyboard.press("Escape")
    if look.count():
        g.keyboard.press("Escape")
    expect(look).to_have_count(0)
    if g.get_by_role("dialog", name="Sidebar").count():
        g.keyboard.press("Escape")
    first_talk(g).click()
    scroll = g.locator("article .scroll")
    latest = g.get_by_role("button", name=re.compile("^Jump to latest"))
    prompt = g.get_by_role("button", name=re.compile("^Your prompt"))
    expect(g.locator(".answer")).to_have_count(6)
    # The whole of the last answer does not fit: its beginning is what is read first
    time.sleep(0.8)
    place = lambda what: what.bounding_box()["y"] - scroll.bounding_box()["y"]
    assert 0 <= place(g.locator(".answer").last) < 60, place(g.locator(".answer").last)
    box = latest.bounding_box()
    assert abs(box["x"] + box["width"] / 2 - 195) < 2, box
    expect(prompt).to_contain_text("of 6")
    g.screenshot(path="reading-start.png")
    latest.click()
    expect(latest).to_have_count(0)
    expect(prompt).to_have_count(0)
    # What is written meanwhile is counted while one is elsewhere
    scroll.evaluate("e => { e.dispatchEvent(new WheelEvent('wheel')); e.scrollTop = e.scrollHeight / 2 }")
    expect(latest).to_be_visible()
    expect(latest.locator("small")).to_have_count(0)
    told({"kind": "assistant", "id": "late", "markdown": "It is done."})
    expect(latest.locator("small")).to_have_text("1")
    g.screenshot(path="reading-count.png")
    # From prompt to prompt, up to the first
    seen = []
    for _ in range(6):
        if not prompt.count():
            break
        seen.append(int(re.search(r"(\d+) of 6", prompt.inner_text())[1]))
        prompt.click()
        time.sleep(0.9)
    assert seen == list(range(seen[0], 0, -1)) and seen[0] >= 2, seen
    expect(prompt).to_have_count(0)
    assert 0 <= place(g.locator(".user").first) < 40
    expect(g.locator(".rail")).to_be_visible()
    g.screenshot(path="reading-rail.png")
    expect(g.locator(".rail")).to_be_hidden(timeout=8000)
    print("ok reading: long answers from their start, and back from prompt to prompt", flush=True)

    # Fonts
    face = lambda what, page=g: page.locator(what).first.evaluate("e => getComputedStyle(e).fontFamily")
    look = settings("Appearance")
    pick(look, "Font of conversations", "Serif")
    assert "Noto Serif" in face("body"), face("body")
    font = next((pathlib.Path(__file__).parents[2] / "crates/tmux-harness-web/web/dist/assets").glob("*mono*.woff2"))
    field = look.get_by_label("Font file")
    field.set_input_files({"name": "not.ttf", "mimeType": "font/ttf", "buffer": b"no font at all"})
    expect(g.get_by_text(re.compile("Couldn't use not.ttf"))).to_be_visible()
    assert "Noto Serif" in face("body")
    field.set_input_files({"name": "Mine.woff2", "mimeType": "font/woff2", "buffer": font.read_bytes()})
    expect(look.get_by_role("button", name="Font of conversations")).to_contain_text("Your own")
    expect(look.get_by_text("Mine.woff2")).to_be_visible()
    assert face("body").startswith('"Own chat"'), face("body")
    g.reload()
    expect(g.locator("article h2")).to_be_visible()
    g.wait_for_function("[...document.fonts].some(f => f.family.includes('Own chat') && f.status === 'loaded')")
    assert face("body").startswith('"Own chat"')
    look = settings("Panels")
    size = look.get_by_role("group", name="Text size")
    size.get_by_role("button", name="Larger text in panels").click()
    expect(size).to_contain_text("14 px")
    pick(look, "Font of panels", "Sans serif")
    pick(look, "Panel position", "Below the header")
    g.screenshot(path="reading-panels.png")
    assert g.evaluate("getComputedStyle(document.documentElement).getPropertyValue('--panel-size')") == "14px"
    size.get_by_role("button", name="14 px").click()
    expect(size).to_contain_text("Default")
    c.close()

    # A swipe shows the next one where it will open: at that answer, or at its end once that is read
    c = b.new_context(viewport={"width": 390, "height": 780}, has_touch=True, is_mobile=True, color_scheme="dark", reduced_motion="reduce")
    c.add_init_script("localStorage.setItem('answers-from-start', 'on')")
    g = c.new_page()
    g.on("pageerror", lambda e: errs.append(str(e)))
    g.route(re.compile(r"/messages\?"), lambda r: r.fulfill(json={"items": items, "byteOffset": 0, "session": {}}))
    g.route_web_socket(re.compile(r"/sessions/.*/ws"), lambda ws: ws.send(json.dumps({"type": "ready", "byteOffset": 0})))
    both = [{"id": f"claude:r{n}", "agent": "claude", "paneId": f"%{n}", "tmuxSession": "$1", "tmuxSessionName": "work", "windowId": f"@{n}", "windowIndex": n,
             "windowName": f"r{n}", "title": f"Talk {n}", "cwd": "/srv/app", "state": "idle", "since": 1000 - n, "rank": n} for n in (1, 2)]
    g.route_web_socket(re.compile("/v1/events"), lambda ws: ws.send(json.dumps({"type": "snapshot", "sessions": both})))
    cdp = c.new_cdp_session(g)
    g.goto(f"{url}#/s/claude%3Ar1")
    real = g.locator("article:has(> header) .scroll [data-block=a5]")
    expect(real).to_be_visible()
    y = lambda what: what.evaluate("e => Math.round(e.getBoundingClientRect().top)")

    def swipe(way):
        start = 300 if way < 0 else 90
        cdp.send("Input.dispatchTouchEvent", {"type": "touchStart", "touchPoints": [{"x": start, "y": 300}]})
        for i in range(1, 11):
            cdp.send("Input.dispatchTouchEvent", {"type": "touchMove", "touchPoints": [{"x": start + way * 20 * i, "y": 300}]})
            time.sleep(0.03)
        time.sleep(0.5)
        came = g.locator(".beside .block").last
        was = y(came) if came.count() else None
        g.screenshot(path=f"reading-swipe{way}.png")
        cdp.send("Input.dispatchTouchEvent", {"type": "touchEnd", "touchPoints": []})
        time.sleep(1.2)
        return was

    way = -1
    was = swipe(way)
    if was is None:
        way = 1
        was = swipe(way)
    assert was is not None and was > 0 and abs(was - y(real)) <= 2, (was, y(real))
    g.get_by_role("button", name="Jump to latest").click()
    time.sleep(0.6)
    ended = y(real)
    assert ended < 0, ended
    swipe(-way)
    was = swipe(way)
    assert was is not None and abs(was - y(real)) <= 2 and was < 0, (was, y(real), ended)
    print("ok reading: a swipe shows the next one where it opens", flush=True)
    c.close()


def composer(url):
    """Completions and uploads."""
    from playwright.sync_api import expect, sync_playwright

    expect.set_options(timeout=20000)
    errs = []
    png = base64.b64decode(picture(640, 420, (70, 160, 120))["source"]["data"])
    image = {"name": "screen shot.png", "mimeType": "image/png", "buffer": png}
    # Over axum's default of 2 MB, which the whole way has to allow
    log = {"name": "build.log", "mimeType": "text/plain", "buffer": b"line of output\n" * 400_000}
    # What a drop or a paste carries
    carried = """([name, type, data]) => {
        const transfer = new DataTransfer()
        transfer.items.add(new File([Uint8Array.from(atob(data), c => c.charCodeAt(0))], name, { type }))
        return transfer
    }"""

    def step(name):
        print("ok composer:", name, flush=True)

    def watch(page):
        page.on("pageerror", lambda e: errs.append(str(e)))
        # The refused upload is meant
        page.on("console", lambda m: errs.append(f"{m.text} {m.location.get('url')}") if m.type == "error" and "413" not in m.text else None)

    with sync_playwright() as p:
        b = p.chromium.launch()
        g = b.new_page(viewport={"width": 1280, "height": 860}, color_scheme="dark")
        watch(g)
        g.goto(url)
        g.locator("nav a.row[href^='#/s/']").click()
        expect(g.locator(".answer").last).to_contain_text("What changed")
        box = g.get_by_label("Prompt", exact=True)
        popup = g.get_by_role("listbox", name="Completions")
        options = popup.get_by_role("option")
        chosen = popup.locator("[aria-selected=true]")

        box.fill("one two\nthree four")
        box.press("End")
        for _ in " four":
            box.press("ArrowLeft")
        for left in ["one two\n four", "one two four", " four"]:
            box.press("Control+u")
            expect(box).to_have_value(left)
        box.press("Control+z")
        expect(box).to_have_value("one two four")
        # What came back is selected
        box.press("ArrowRight")
        box.press("Control+j")
        expect(box).to_have_value("one two\n four")
        box.fill("")
        g.keyboard.press("Control+k")
        go = g.get_by_role("combobox", name="Search", exact=True)
        go.fill("settings")
        go.press("Control+u")
        expect(go).to_have_value("")
        g.keyboard.press("Escape")
        expect(g.locator("dialog[open]")).to_have_count(0)
        step("Ctrl U deletes to the start of the line, Ctrl J starts one")

        # The closed dialog gives the focus back, twice (lib/outside.ts); a / in between is the page's shortcut
        expect(box).to_be_focused()
        g.wait_for_timeout(300)
        box.press_sequentially("/")
        expect(box).to_have_value("/")
        expect(options.first).to_be_visible()
        expect(box).to_have_attribute("aria-expanded", "true")
        first = chosen.get_attribute("id")
        box.press("ArrowDown")
        expect(chosen).not_to_have_attribute("id", first)
        assert box.get_attribute("aria-activedescendant") == chosen.get_attribute("id")
        g.screenshot(path="composer-commands.png")
        box.press("ArrowUp")
        box.press_sequentially("comp")
        expect(chosen).to_contain_text("/compact")
        box.press("Escape")
        expect(popup).to_have_count(0)
        box.press_sequentially("a")
        time.sleep(0.4)
        expect(popup).to_have_count(0)
        step("commands, keys, escape")

        box.fill("")
        box.press_sequentially("please /ti")
        expect(options).to_have_count(1)
        expect(chosen).to_contain_text("/tidy")
        box.press("Tab")
        expect(box).to_have_value("please /tidy ")
        expect(box).to_be_focused()
        box.press_sequentially("@s")
        expect(chosen).to_contain_text("src/")
        box.press("Enter")
        expect(box).to_have_value("please /tidy @src/")
        expect(options.filter(has_text="login.rs")).to_be_visible()
        g.screenshot(path="composer-files.png")
        options.filter(has_text="login.rs").click()
        expect(box).to_have_value("please /tidy @src/login.rs ")
        expect(box).to_be_focused()
        expect(popup).to_have_count(0)
        step("skills inside a prompt, files, directories")

        # A whole command is sent by Enter, though it is still listed
        box.fill("")
        box.press_sequentially("/compact")
        expect(chosen).to_contain_text("/compact")
        box.press("Enter")
        expect(box).to_have_value("")
        expect(g.locator(".answer").last).to_contain_text("Echo: /compact")
        box.fill("hello composer")
        box.press("Enter")
        expect(g.locator(".answer").last).to_contain_text("Echo: hello composer")
        step("enter sends")

        chips = g.get_by_role("list", name="Attachments").get_by_role("listitem")
        send = g.get_by_role("button", name="Send", exact=True)
        held = []
        g.route("**/upload", lambda route: held.append(route))
        g.locator("footer input[type=file]").set_input_files([image])
        expect(chips).to_have_count(1)
        expect(chips.first.locator("progress")).to_be_attached()
        expect(chips.first.locator("img")).to_have_attribute("src", re.compile("^data:image/"))
        # It may go out before the upload is through, and then waits for it
        expect(send).to_be_enabled()
        g.wait_for_function("document.querySelector('progress')")
        held[0].fulfill(status=413, body="upload exceeds the 250 MiB limit")
        expect(chips.first.get_by_role("alert")).to_have_text("upload exceeds the 250 MiB limit")
        expect(send).to_be_disabled()
        g.screenshot(path="composer-failed.png")
        g.unroute("**/upload")
        chips.first.get_by_role("button", name="Retry screen shot.png").click()
        expect(chips.first).to_have_class(re.compile("done"))
        g.locator("footer input[type=file]").set_input_files([log, {"name": "empty.txt", "mimeType": "text/plain", "buffer": b""}])
        expect(chips).to_have_count(3)
        expect(chips.nth(2).get_by_role("alert")).to_contain_text("empty")
        expect(chips.nth(1)).to_have_class(re.compile("done"))
        g.screenshot(path="composer-chips.png")
        g.get_by_role("button", name="Remove empty.txt").click()
        g.get_by_role("button", name="Remove build.log").click()
        expect(chips).to_have_count(1)
        step("upload, progress, error, retry, remove")

        data = base64.b64encode(png).decode()
        dropped = g.evaluate_handle(carried, ["dropped.png", "image/png", data])
        g.dispatch_event("article .scroll", "dragenter", {"dataTransfer": dropped})
        expect(g.get_by_text("Drop to attach")).to_be_visible()
        g.screenshot(path="composer-drop.png")
        g.dispatch_event("article .scroll", "drop", {"dataTransfer": dropped})
        expect(g.get_by_text("Drop to attach")).to_have_count(0)
        expect(chips).to_have_count(2)
        notes = g.evaluate_handle(carried, ["notes.txt", "text/plain", base64.b64encode(b"notes").decode()])
        box.evaluate("(e, t) => e.dispatchEvent(new ClipboardEvent('paste', {clipboardData: t, bubbles: true, cancelable: true}))", notes)
        expect(chips).to_have_count(3)
        expect(g.locator("li.done")).to_have_count(3)
        step("drop and paste")

        # They stay with their conversation
        g.locator(".home").click()
        g.locator("nav a.row[href^='#/s/']").click()
        expect(chips).to_have_count(3)
        box.fill("look at these")
        box.press("Enter")
        expect(chips).to_have_count(0)
        expect(g.locator(".user", has_text="look at these")).to_be_visible()
        expect(g.locator(".outgoing")).to_have_count(0)
        expect(g.locator(".answer", has_text="notes.txt")).to_be_attached()
        g.wait_for_function("[...document.querySelectorAll('.images img')].filter(i=>i.naturalWidth===640).length>0")
        g.screenshot(path="composer-sent.png")
        step("sent with the prompt")

        g.locator("footer input[type=file]").set_input_files([image])
        expect(g.locator("li.done")).to_have_count(1)
        send.click()
        expect(chips).to_have_count(0)
        expect(g.locator(".outgoing")).to_have_count(0)
        expect(g.locator(".problem")).to_have_count(0)
        step("an image alone")

        touch = b.new_context(viewport={"width": 390, "height": 780}, has_touch=True, is_mobile=True, color_scheme="dark")
        phone = touch.new_page()
        watch(phone)
        phone.goto(g.url)
        # Everything in the box, on one line, also while the keyboard is up
        tall = phone.locator(".pill.tall")
        expect(tall.locator(".controls")).to_be_visible()
        phone.get_by_label("Prompt", exact=True).tap()
        expect(tall.locator(".controls")).to_be_visible()
        middles = tall.evaluate("""e => ['.attach', '.controls', '.send, .stop'].map(q => e.querySelector(q).getBoundingClientRect()).map(r => r.top + r.height / 2)""")
        assert max(middles) - min(middles) <= 2, middles
        assert tall.locator(".prompt-field").bounding_box()["y"] < middles[0] - 30
        phone.wait_for_timeout(700)
        phone.screenshot(path="composer-phone-traditional.png")
        # As TermuxPP has it in its theme: flat, with a round attach button; framed in the others
        looks = """() => { const paint = new OffscreenCanvas(1, 1).getContext('2d', { willReadFrequently: true })
            const color = (e) => { paint.clearRect(0, 0, 1, 1); paint.fillStyle = getComputedStyle(e).backgroundColor; paint.fillRect(0, 0, 1, 1); return [...paint.getImageData(0, 0, 1, 1).data] }
            const box = document.querySelector('.pill.tall'), style = getComputedStyle(box)
            return { box: color(box), knob: color(box.querySelector('.attach')), shadow: style.boxShadow } }"""
        assert phone.evaluate(looks)["shadow"] != "none"
        phone.evaluate("document.documentElement.dataset.theme = 'termuxpp'")
        phone.wait_for_timeout(400)
        flat = phone.evaluate(looks)
        phone.screenshot(path="composer-phone-termuxpp.png")
        phone.evaluate("delete document.documentElement.dataset.theme")
        assert flat["shadow"] == "none", flat
        assert all(abs(a - b) <= 1 for a, b in zip(flat["box"] + flat["knob"], [35, 31, 39, 255, 54, 50, 58, 255])), flat
        # The compact one, for the rest
        phone.evaluate("localStorage.setItem('prompt-box', 'compact')")
        phone.reload()
        field = phone.get_by_label("Prompt", exact=True)
        foot = phone.locator("footer")
        expect(foot.locator(".controls")).to_be_visible()
        phone.wait_for_timeout(700)
        phone.screenshot(path="composer-phone-idle.png")
        # TermuxPP's measures, and the messages behind the prompt's round top
        # In one look: the agent's own draft may stand in the box for a moment, and then there is no microphone
        sizes = """() => { const [plus, mic, send] = ['attach', 'mic', 'send'].map(c => document.querySelector(`.pill .${c}`)?.offsetWidth)
            const seen = JSON.stringify([plus, mic, send, document.querySelector('.prompt-field').textContent])
            if (window.seen !== seen) console.info('prompt', window.seen = seen)
            return plus === 36 && mic === 40 && send === 40 }"""
        phone.on("console", lambda m: print(m.text) if m.text.startswith("prompt") else None)
        phone.wait_for_function(sizes, timeout=10000)
        # The theme's violet grey, not a brown
        tone = phone.evaluate("""() => { const root = document.documentElement, was = root.dataset.theme; root.dataset.theme = 'termuxpp'
            const paint = new OffscreenCanvas(1, 1).getContext('2d'); paint.fillStyle = getComputedStyle(document.querySelector('.pill form')).backgroundColor; paint.fillRect(0, 0, 1, 1)
            if (was) root.dataset.theme = was; else delete root.dataset.theme
            return [...paint.getImageData(0, 0, 1, 1).data] }""")
        assert all(abs(a - b) <= 1 for a, b in zip(tone, [35, 31, 39, 255])), tone
        box_top = phone.locator(".pill form").bounding_box()["y"]
        scroll = phone.locator("article .scroll").bounding_box()
        assert scroll["y"] + scroll["height"] >= box_top + 20
        idle = foot.bounding_box()["height"]
        field.tap()
        expect(foot.locator(".controls")).to_be_hidden()
        typing = foot.bounding_box()["height"]
        print("phone composer:", idle, typing)
        assert idle <= 90 and typing <= 62, (idle, typing)
        # The copy button is below the answer, not on it
        expect(phone.get_by_role("button", name="Copy answer").last).to_be_visible()
        over = phone.evaluate("""[...document.querySelectorAll('.copy')].filter(c => c.offsetParent)
            .map(c => c.getBoundingClientRect().top - c.parentNode.querySelector('.answer').getBoundingClientRect().bottom)""")
        assert over and min(over) >= -4, over
        # Sending keeps the keyboard, and the button does not move away under the finger
        field.fill("short")
        phone.get_by_role("button", name="Send").tap()
        expect(phone.locator(".outgoing, .prompt").last).to_be_visible()
        expect(field).to_have_text("")
        expect(field).to_be_focused()
        expect(phone.locator(".answer").last).to_contain_text("short")
        # Lines, and what is pasted, are plain text
        field.press_sequentially("one")
        field.press("Enter")
        field.press("Enter")
        field.press_sequentially("two")
        field.evaluate("""f => { const d = new DataTransfer(); d.setData('text/plain', ' <b>three</b>\\nfour'); d.setData('text/html', '<b>three</b>')
            f.dispatchEvent(new ClipboardEvent('paste', { clipboardData: d, bubbles: true, cancelable: true })) }""")
        assert field.evaluate("f => !f.querySelector('b')")
        phone.wait_for_function("Object.entries(localStorage).some(([k, v]) => k.startsWith('draft:') && v === 'one\\n\\ntwo <b>three</b>\\nfour')")
        field.fill("")
        # An image of the keyboard's clipboard. Chrome offers it to this kind of field only
        assert field.evaluate("f => f.contentEditable") == "true"
        field.evaluate("""async f => { const c = new OffscreenCanvas(40, 30); c.getContext('2d').fillRect(0, 0, 40, 30)
            const d = new DataTransfer(); d.items.add(new File([await c.convertToBlob()], 'image.png', { type: 'image/png' }))
            f.dispatchEvent(new ClipboardEvent('paste', { clipboardData: d, bubbles: true, cancelable: true })) }""")
        expect(phone.locator("li.done")).to_contain_text("image.png")
        phone.screenshot(path="composer-phone-attach.png")
        phone.get_by_role("button", name="Remove image.png").tap()
        # No menu, which would close the keyboard
        with phone.expect_file_chooser():
            phone.get_by_role("button", name="Attach files").tap()
        expect(phone.get_by_role("menu")).to_have_count(0)
        field.fill("")
        phone.locator("footer input[type=file]").set_input_files([image, log])
        expect(phone.locator("li.done")).to_have_count(2)
        field.tap()
        field.press_sequentially("see @src/")
        row = phone.get_by_role("option").filter(has_text="login.rs")
        expect(row).to_be_visible()
        phone.screenshot(path="composer-phone.png")
        row.tap()
        assert field.evaluate("f => f.textContent") == "see @src/login.rs "
        expect(field).to_be_focused()
        assert phone.evaluate("document.documentElement.scrollWidth<=innerWidth")
        phone.emulate_media(color_scheme="light")
        field.press_sequentially("/")
        expect(phone.get_by_role("option").first).to_be_visible()
        time.sleep(0.6)
        phone.screenshot(path="composer-phone-light.png")
        touch.close()
        # An iPhone's field takes text only
        apple = b.new_context(viewport={"width": 390, "height": 780}, has_touch=True, is_mobile=True, color_scheme="dark", user_agent="Mozilla/5.0 (iPhone; CPU iPhone OS 19_0 like Mac OS X)")
        phone = apple.new_page()
        watch(phone)
        phone.goto(url)
        phone.goto(g.url)
        phone.get_by_label("Prompt", exact=True).tap()
        apple.grant_permissions(["clipboard-read", "clipboard-write"])
        phone.evaluate("""async () => {
            const c = new OffscreenCanvas(40, 30); c.getContext('2d').fillRect(0, 0, 40, 30)
            await navigator.clipboard.write([new ClipboardItem({ 'image/png': await c.convertToBlob() })])
        }""")
        phone.get_by_role("button", name="Attach files").tap()
        expect(phone.get_by_role("menuitem", name="Photos and files")).to_be_visible()
        phone.wait_for_timeout(500)
        phone.get_by_role("menuitem", name="Paste image").tap()
        expect(phone.locator("li.done")).to_contain_text("pasted.png")
        phone.get_by_role("button", name="Remove pasted.png").tap()
        phone.evaluate("navigator.clipboard.writeText('words')")
        phone.get_by_role("button", name="Attach files").tap()
        phone.get_by_role("menuitem", name="Paste image").tap()
        expect(phone.get_by_text("No image in the clipboard")).to_be_visible()
        expect(phone.locator("li.done")).to_have_count(0)
        apple.close()
        g.emulate_media(color_scheme="light")
        g.locator("footer input[type=file]").set_input_files([image, log])
        expect(g.locator("li.done")).to_have_count(2)
        box.fill("")
        box.press_sequentially("@")
        expect(options.first).to_be_visible()
        time.sleep(0.6)
        g.screenshot(path="composer-light.png")
        step("touch, phone, light")
        print("console errors:", errs)
        b.close()
        sys.exit(bool(errs))


def hosts(url):
    """Three other hosts: `far` and `far-mosh` are the same machine, `asleep` never answers."""
    import subprocess

    from playwright.sync_api import expect, sync_playwright

    expect.set_options(timeout=20000)
    far = pathlib.Path(sys.argv[3])
    errs = []

    def step(name):
        print("ok hosts:", name, flush=True)

    def cut_ssh():
        """Ends the connections of this gateway, not those of a test that runs beside this one."""
        subprocess.run(["pkill", "-f", f"ControlPath={far.parent}/run/.*ControlMaster=yes"], check=True)

    def viewers(field="#{client_name}"):
        """The clients of that host's tmux; its sessions stay the user's."""
        env = {**os.environ, "TMUX_TMPDIR": str(far)}
        env.pop("TMUX", None)
        names = subprocess.run(["tmux", "list-sessions", "-F", "#{session_name}"], env=env, capture_output=True, text=True)
        assert names.stdout.split() == ["main"], names
        out = subprocess.run(["tmux", "list-clients", "-F", field], env=env, capture_output=True, text=True)
        return out.stdout.split()

    def tmux(*args):
        env = {k: v for k, v in os.environ.items() if k != "TMUX"} | {"TMUX_TMPDIR": str(far)}
        return subprocess.run(["tmux", *args], env=env, check=True, capture_output=True, text=True).stdout

    def settle(count):
        for _ in range(100):
            if len(viewers()) == count:
                return
            time.sleep(0.1)
        raise AssertionError((count, viewers()))

    with sync_playwright() as p:
        b = p.chromium.launch()
        g = b.new_page(viewport={"width": 1280, "height": 860}, color_scheme="dark")
        g.on("pageerror", lambda e: errs.append(str(e)))
        g.goto(url)
        # Here, and twice the machine that goes by two names
        expect(g.locator("nav a.row[href^='#/s/']")).to_have_count(3)
        expect(g.locator("nav .away")).to_have_count(1)
        expect(g.locator("nav .away")).to_have_text("asleep is offline")
        expect(g.locator("nav .away")).to_have_attribute("title", re.compile("No route to host"))
        expect(g.locator("nav a.row[href^='#/t/']")).to_have_count(3)
        computers = g.get_by_role("region", name="Hosts").locator(".host")
        expect(computers).to_have_count(4)
        expect(computers.last).to_contain_text("Offline")
        # Each has its icon in its colour, and only that is coloured
        colour = lambda what: what.evaluate("e => { const c = document.createElement('canvas').getContext('2d'); c.fillStyle = getComputedStyle(e).color; c.fillRect(0, 0, 1, 1); return [...c.getImageData(0, 0, 1, 1).data].slice(0, 3) }")
        look = lambda n: computers.nth(n).locator(".host-icon")
        red, green, blue = colour(look(1))
        assert red > 200 and green < 150 and blue > 120, (red, green, blue)
        assert colour(computers.nth(1).locator("b")) == colour(computers.nth(2).locator("b"))
        assert colour(look(0)) == colour(look(2)) != colour(look(1))
        expect(computers.nth(1).locator("svg.lucide-laptop")).to_be_visible()
        expect(computers.nth(2).locator("svg.lucide-server")).to_be_visible()
        expect(computers.last.locator("span.glyph")).to_have_text("\uf0a0")
        expect(g.locator("nav a.row .when b svg.lucide-laptop").first).to_be_visible()
        g.locator("main form.start").get_by_role("button", name="Host").click()
        expect(g.get_by_role("menuitemradio", name="far", exact=True).locator("svg.lucide-laptop")).to_be_visible()
        g.wait_for_timeout(400)
        g.screenshot(path="hosts-looks.png")
        g.keyboard.press("Escape")
        computers.nth(1).click(button="right")
        g.get_by_role("menuitem", name="New conversation on far").click()
        expect(g.get_by_role("dialog", name="New conversation").get_by_role("button", name="Host, far", exact=True)).to_be_visible()
        g.get_by_role("dialog", name="New conversation").get_by_role("button", name="Close", exact=True).click()
        time.sleep(0.8)
        g.screenshot(path="hosts-board.png")
        step("listed, and the one that does not answer")

        # Browsers let one WebSocket at a time wait for its server: a host that is off must not hold up the others
        hang = far.parent / "hang"
        hang.touch()
        opens = """async (first) => {
          const at = performance.now(), own = location.origin.replace('http', 'ws')
          const opened = (path) => new Promise((done) => {
            const s = new WebSocket(own + path)
            s.onopen = () => { s.close(); done(performance.now() - at) }
            s.onerror = () => done(-1)
          })
          if (first) void opened(first)
          return await opened('/v1/events')
        }"""
        time.sleep(3.5)
        off = b.new_page(viewport={"width": 1280, "height": 860})
        off.on("pageerror", lambda e: errs.append(str(e)))
        off.goto(url)
        expect(off.locator("nav a.row[href^='#/s/']")).to_have_count(3)
        took = off.evaluate(opens, None)
        assert 0 <= took < 1200, ("the page asks by a plain request first", took)
        took = off.evaluate(opens, "/h/asleep/v1/events")
        assert 0 <= took < 5000, ("and the gateway does not let one wait", took)
        off.close()
        hang.unlink()
        step("one that is off holds up no other")

        # On a phone that is one line at the end of the list
        phone = b.new_context(viewport={"width": 390, "height": 780}, has_touch=True, is_mobile=True, color_scheme="dark")
        m = phone.new_page()
        m.on("pageerror", lambda e: errs.append(str(e)))
        m.goto(url)
        side = sidebar(m)
        line = side.locator("summary.away")
        expect(line).to_have_text("asleep is offline")
        expect(side.locator("a.row[href^='#/t/']")).to_have_count(3)
        time.sleep(0.5)
        m.screenshot(path="hosts-phone.png")
        assert line.bounding_box()["height"] <= 48, line.bounding_box()
        assert line.bounding_box()["y"] > side.locator("a.row").last.bounding_box()["y"]
        why = side.get_by_text("No route to host")
        expect(why).to_be_hidden()
        line.tap()
        expect(why).to_be_visible()
        why.scroll_into_view_if_needed()
        m.screenshot(path="hosts-phone-open.png")
        assert m.evaluate("document.documentElement.scrollWidth<=innerWidth")
        phone.close()
        step("phone: the one that does not answer takes a line at the end")

        # A connection that ends: nothing is said of one that is back soon
        d = b.new_page(viewport={"width": 1280, "height": 860})
        d.on("pageerror", lambda e: errs.append(str(e)))
        cut, streams = [], []

        def stream(ws):
            if cut:
                return ws.close()
            streams.append(ws)
            ws.connect_to_server()

        d.route_web_socket(re.compile("/h/far/v1/events"), stream)
        d.goto(url)
        rows = d.locator("nav a.row[href^='#/s/far%2F']")
        lost = d.locator("nav .away", has_text=re.compile(r"far disconnected\."))
        expect(rows).to_have_count(1)
        expect(d.locator("nav .away")).to_have_count(1)
        streams[-1].close()
        for _ in range(30):
            assert d.locator("nav .away").count() == 1 and rows.count() == 1
            time.sleep(0.1)
        assert len(streams) == 2, streams
        cut.append(True)
        gone = time.monotonic()
        streams[-1].close()
        expect(lost).to_be_visible()
        assert time.monotonic() - gone > 9
        expect(rows).to_have_count(1)
        cut.clear()
        expect(lost).to_have_count(0)
        assert len(streams) == 3, streams
        d.close()
        step("a lost connection is said late, and its conversations stay")

        g.locator("nav a.row[href^='#/s/far%2F']").click()
        expect(g.locator(".answer").last).to_contain_text("What changed")
        box = g.get_by_label("Prompt", exact=True)
        box.fill("hello far")
        box.press("Enter")
        expect(g.locator(".answer").last).to_contain_text("Echo: hello far")
        g.screenshot(path="hosts-chat.png")
        # Completions and uploads are that host's too; the conversation has the same id on both
        box.press_sequentially("@far")
        expect(g.get_by_role("option", name="far-only.txt")).to_be_visible()
        box.press("Escape")
        box.fill("")
        g.locator("footer input[type=file]").set_input_files([{"name": "over-there.txt", "mimeType": "text/plain", "buffer": b"hi"}])
        expect(g.locator("li.done")).to_have_count(1)
        assert list(far.glob("cache/**/*over-there.txt")), "not uploaded to that host"
        g.get_by_role("button", name="Remove over-there.txt").click()
        # Its images come from there too
        g.wait_for_function("[...document.querySelectorAll('.images img')].some(i=>i.src.includes('/h/far/') && i.naturalWidth)")
        g.locator("nav a.row[href^='#/s/claude']").click()
        expect(g.locator(".about")).not_to_contain_text("far-app")
        expect(g.locator(".answer").last).to_be_visible()
        assert g.locator(".user", has_text="hello far").count() == 0
        step("a prompt goes to the right host")

        for name in ["far", "far-mosh"]:
            g.locator(f"nav a.row[href='#/t/{name}/1']").click()
            expect(g.locator(".xterm-screen")).to_be_visible()
            settle(1)
            time.sleep(2)
            expect(g.locator(".over")).to_have_count(0)
            g.keyboard.type(f"touch {name}-$((40+2)); printf '~.\\n'; echo $COLUMNS\n")
            g.keyboard.type("~.")
            time.sleep(1)
            assert (far / f"work/{name}-42").exists(), f"{name}: the shell did not get the keys"
            expect(g.locator(".over")).to_have_count(0)
            if name == "far":
                # Over ssh they come as from here; mosh would leave them out
                g.keyboard.press("Control+u")
                tmux("set-option", "-g", "allow-passthrough", "on")
                terminal_images(g, tmux, far, lambda file: g.screenshot(path=f"far-{file}"), brief=True)
                phone = b.new_context(viewport={"width": 394, "height": 780}, device_scale_factor=2.6, has_touch=True, is_mobile=True)
                p1 = phone.new_page()
                p1.goto(f"{url}#/t/far/1")
                expect(p1.locator(".xterm-screen")).to_be_visible()
                settle(2)
                tmux("send-keys", "-t", "main:1", f"cat {far}/tall.img", "Enter")
                # Over ssh, and on a slow machine
                for _ in range(200):
                    seams = p1.evaluate(SEAMS)
                    if seams["rows"] > 200:
                        break
                    time.sleep(0.1)
                p1.screenshot(path="far-phone.png")
                print("seams", seams)
                assert seams["rows"] > 200 and not seams["thin"], seams
                phone.close()
                settle(1)
                tmux("send-keys", "-t", "main:1", "clear", "Enter")
            g.get_by_role("button", name="Fit window").click()
            time.sleep(1)
            g.screenshot(path=f"hosts-terminal-{name}.png")
            g.keyboard.press("Control+u")
            g.locator(".home").click()
            settle(0)
            step(f"terminal on {name}, and nothing left of it")

        # A terminal whose connection is cut comes back, and takes keys again
        g.locator("nav a.row[href='#/t/far/1']").click()
        expect(g.locator(".xterm-screen")).to_be_visible()
        settle(1)
        before = viewers("#{client_pid}")
        cut_ssh()
        for _ in range(200):
            if len(viewers()) == 1 and viewers("#{client_pid}") != before:
                break
            time.sleep(0.1)
        else:
            g.screenshot(path="hosts-terminal-cut.png")
            raise AssertionError(f"still {before}: {viewers('#{client_pid}')}")
        expect(g.locator(".over")).to_have_count(0)
        time.sleep(1)
        g.locator(".xterm-screen").click()
        g.keyboard.type("touch back-$((40+2))\n")
        for _ in range(50):
            if (far / "work/back-42").exists():
                break
            time.sleep(0.1)
        else:
            raise AssertionError("the keys got lost after the connection was cut")
        g.locator(".home").click()
        settle(0)
        step("a terminal comes back after its connection was cut")

        g.keyboard.press("Control+k")
        g.get_by_role("combobox", name="Search", exact=True).fill("new terminal on far")
        g.keyboard.press("Enter")
        expect(g.locator("nav a.row[href='#/t/far/2']")).to_be_visible()
        g.get_by_role("button", name="New", exact=True).click()
        sheet = g.get_by_role("dialog", name="New conversation")
        expect(sheet.get_by_role("button", name="Start", exact=True)).to_be_enabled()
        g.screenshot(path="hosts-new.png")
        sheet.get_by_role("button", name="Host, far", exact=True).click()
        expect(g.get_by_role("menuitemradio", name="asleep")).to_be_disabled()
        expect(g.get_by_role("menuitemradio", name="far", exact=True)).to_be_checked()
        g.keyboard.press("Escape")
        expect(sheet).to_be_visible()
        sheet.get_by_role("button", name="Close", exact=True).click()
        g.get_by_role("button", name="Resume", exact=True).click()
        sheet = g.get_by_role("dialog", name="Resume conversation")
        rows = sheet.locator(".row")
        # Of all hosts, each with its name
        expect(rows.filter(has=g.locator(".on", has_text=re.compile("^far$")))).not_to_have_count(0)
        expect(rows.filter(has=g.locator(".on", has_text=re.compile("^far-mosh$")))).not_to_have_count(0)
        expect(sheet.locator(".without")).to_contain_text("asleep")
        every = rows.count()
        time.sleep(0.4)
        g.screenshot(path="hosts-resume.png")
        choose(sheet.get_by_role("button", name=re.compile("^Host, ")), "far")
        expect(sheet.locator(".row .on")).to_have_count(0)
        expect(rows).not_to_have_count(every)
        expect(rows).not_to_have_count(0)
        choose(sheet.get_by_role("button", name=re.compile("^Host, ")), "All hosts")
        expect(rows).to_have_count(every)
        g.set_viewport_size({"width": 390, "height": 780})
        expect(rows.first).to_be_visible()
        time.sleep(0.4)
        g.screenshot(path="hosts-resume-phone.png")
        assert g.evaluate("document.documentElement.scrollWidth<=innerWidth")
        sheet.get_by_role("button", name="Close", exact=True).click()
        step("new terminal, new conversation, history of all hosts and of one")
        g.set_viewport_size({"width": 390, "height": 780})
        overview(g)
        time.sleep(0.6)
        g.screenshot(path="hosts-phone.png")
        assert g.evaluate("document.documentElement.scrollWidth<=innerWidth")
        g.set_viewport_size({"width": 1280, "height": 860})
        # The conversation goes on after the connection was cut
        g.goto(url + "#/s/" + "far%2Fclaude%3A" + CONVERSATION)
        expect(g.locator(".answer").last).to_contain_text("Echo: hello far")
        cut_ssh()
        time.sleep(1)
        expect(g.locator("nav a.row[href^='#/s/far%2F']")).to_be_visible()
        box.fill("again")
        box.press("Enter")
        expect(g.locator(".answer").last).to_contain_text("Echo: again")
        step("reconnects")
        print("page errors:", errs)
        b.close()
        sys.exit(bool(errs))


MOVABLE = ["alpha", "beta", "gamma", "delta", "echo"]
# Not open; the folder of the second is gone
RECORDED = ["archive", "lost"]


def solid(width, height, color):
    """A PNG of one colour."""
    chunk = lambda kind, data: struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    rows = (b"\0" + bytes(color) * width) * height
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b"")


# Pixels of each colour on the canvases that lie over the text
COLORS = """() => {
  const sums = { red: 0, green: 0, blue: 0 }
  for (const c of document.querySelectorAll('.xterm-image-layer, .pictures')) {
    if (!c.width || !c.height) continue
    const { data } = c.getContext('2d').getImageData(0, 0, c.width, c.height)
    for (let i = 0; i < data.length; i += 4) {
      if (data[i + 3] < 200) continue
      const [r, g, b] = [data[i] > 200, data[i + 1] > 200, data[i + 2] > 200]
      if (r && !g && !b) sums.red++
      if (g && !r && !b) sums.green++
      if (b && !r && !g) sums.blue++
    }
  }
  return sums
}"""


# The rows of the canvas that the green picture reaches, and those between them where it is not opaque
SEAMS = """() => {
  const c = document.querySelector('.pictures')
  if (!c?.width) return { rows: 0, thin: [] }
  const { data } = c.getContext('2d').getImageData(60, 0, 1, c.height)
  const alpha = Array.from({ length: c.height }, (_, y) => data[y * 4 + 3])
  const [first, last] = [alpha.findIndex((a) => a > 0), alpha.findLastIndex((a) => a > 0)]
  return first < 0 ? { rows: 0, thin: [] } : { rows: last - first + 1, thin: alpha.slice(first + 1, last).filter((a) => a < 255), size: [c.width, c.height, c.clientWidth, c.clientHeight] }
}"""


def terminal_images(g, tmux, home, shot, brief=False):
    """The open terminal shows the shell's window: images that programs draw in it."""
    through = lambda command: b"\x1bPtmux;" + command.replace(b"\x1b", b"\x1b\x1b") + b"\x1b\\"

    def kitty(keys, data):
        data = base64.b64encode(data)
        pieces = [data[i:i + 64] for i in range(0, len(data), 64)]
        out = b""
        for n, piece in enumerate(pieces):
            more = b"m=%d" % (n < len(pieces) - 1)
            out += through(b"\x1b_G" + (keys.encode() + b"," if n == 0 else b"") + more + b";" + piece + b"\x1b\\")
        return out

    def seen(what, wanted):
        for _ in range(60):
            colors = g.evaluate(COLORS)
            if wanted(colors):
                return colors
            time.sleep(0.1)
        g.screenshot(path="pictures-failed.png")
        raise AssertionError(f"{what}: {colors}")

    def sized():
        """The terminal fills its box and tmux knows its size: a resize later on makes tmux forget a Sixel."""
        for _ in range(100):
            room, high, *screen = g.evaluate("(() => { const b = document.querySelector('.box'), s = b.querySelector('.xterm-screen'); return [b.clientWidth - s.clientWidth, b.clientHeight - s.clientHeight, s.clientWidth, s.clientHeight] })()")
            fields = "#{client_width} #{client_height} #{client_cell_width} #{client_cell_height} #{window_width} #{window_height}"
            cols, rows, width, height, *window = map(int, tmux("list-clients", "-F", fields).split())
            fills = 0 <= room < 2 * width and 0 <= high < 2 * height
            if fills and abs(screen[0] - cols * width) < cols and abs(screen[1] - rows * height) < rows and window == [cols, rows - 1]:
                return
            time.sleep(0.1)
        raise AssertionError(f"size: room {room} {high}, screen {screen}, tmux {cols}x{rows} of {width}x{height}, window {window}")

    sixel = b"\x1bPq#1;2;100;0;0" + b"#1!60~-" * 6 + b"\x1b\\\n"
    marks = "\u0305\u030d\u030e\u0310\u0312\u033d"
    # One of the marks that xterm.js takes for a character of its own
    number = 127 << 24 | 0x40FF30
    cells = "".join("\x1b[38;2;64;255;48m" + "".join(f"\U0010eeee{marks[y]}{marks[x]}\u082c" for x in range(6)) + "\x1b[39m\n" for y in range(2))
    tall = "".join("\x1b[38;2;64;255;49m" + "".join(f"\U0010eeee{marks[y]}{marks[x]}" for x in range(6)) + "\x1b[39m\n" for y in range(6))
    files = {
        "tall": kitty(f"a=T,q=2,f=100,U=1,c=6,r=6,i={0x40FF31}", solid(300, 600, (0, 255, 0))) + tall.encode(),
        "sixel": sixel,
        "placed": kitty(f"a=T,q=2,f=100,U=1,c=6,r=2,i={number}", solid(120, 80, (0, 255, 0))) + cells.encode(),
        "cursor": kitty("a=T,q=2,f=100,c=4,r=2", solid(40, 40, (0, 0, 255))) + b"\n\n\n",
        # tmux passes it on without moving the cursor first, so say where: text would cover it
        "iterm": through(b"\x1b[18;1H\x1b]1337;File=inline=1;size=%d:" % len(solid(40, 40, (0, 0, 255))) + base64.b64encode(solid(40, 40, (0, 0, 255))) + b"\x07") + b"\n\n\n",
        # The id would be typed into the shell
        "bad": through(b"\x1b_Ga=q,i=1\ntouch pwned\n;AAAA\x1b\\") + kitty("a=T,f=100,i=9", b"no picture"),
    }
    for name, data in files.items():
        (home / f"{name}.img").write_bytes(data)
    show = lambda name: tmux("send-keys", "-t", "main:1", f"cat {home}/{name}.img", "Enter")
    sized()
    tmux("send-keys", "-t", "main:1", "C-c")
    tmux("send-keys", "-t", "main:1", "clear", "Enter")
    seen("none yet", lambda c: not any(c.values()))
    show("sixel")
    # As large as it is, so tmux knows the size of a cell
    seen("Sixel", lambda c: 2000 < c["red"] <= 2160)
    show("placed")
    seen("placeholders", lambda c: c["red"] > 1000 and c["green"] > 1000)
    time.sleep(0.4)
    placed = g.evaluate(COLORS)
    print("pixels", placed)
    shot("pictures.png")
    # Where tmux left the cursor, which may be over the others
    show("cursor")
    seen("at the cursor", lambda c: c["blue"] > 1000)
    if brief:
        tmux("send-keys", "-t", "main:1", "clear", "Enter")
        return seen("cleared", lambda c: not any(c.values()))
    # tmux draws anew what it knows of
    tmux("select-window", "-t", "main:0")
    seen("another window", lambda c: not any(c.values()))
    tmux("select-window", "-t", "main:1")
    seen("back again", lambda c: c["red"] > 1000 and c["green"] == placed["green"])
    g.get_by_role("button", name="Larger text").click()
    # The number of cells changes with it, so tmux has forgotten the Sixel
    seen("larger", lambda c: c["green"] > placed["green"])
    tmux("send-keys", "-t", "main:1", "clear", "Enter")
    seen("cleared", lambda c: not any(c.values()))
    size = g.viewport_size
    g.set_viewport_size({"width": 1000, "height": 640})
    sized()
    show("sixel")
    show("placed")
    seen("after a resize", lambda c: c["red"] > 1000 and c["green"] > 1000)
    show("iterm")
    seen("iTerm2's", lambda c: c["blue"] > 1000)
    show("bad")
    time.sleep(0.8)
    assert not (home / "work/docs/pwned").exists()
    tmux("send-keys", "-t", "main:1", "C-u")
    tmux("send-keys", "-t", "main:1", "clear", "Enter")
    seen("cleared again", lambda c: not any(c.values()))
    g.set_viewport_size(size)


def conversation(name):
    return f"00000000-0000-4000-8000-00000000000{[*MOVABLE, *RECORDED].index(name) + 1}"


def move_seed(home):
    project = pathlib.Path(home) / ".claude/projects/p"
    project.mkdir(parents=True)
    for name in [*MOVABLE, *RECORDED]:
        turns = [("user", f"Work on {name}"), ("assistant", [{"type": "text", "text": f"Looking into {name} now."}])]
        if name == "archive":
            turns += [("user", "Where is the marmalade?"), ("assistant", [{"type": "text", "text": "In the **cellar**.\n\n```sh\nls cellar\n```"}])]
        lines = [
            {"type": role, "uuid": f"{name}-{n}", "timestamp": "2026-01-01T10:00:00.000Z", "cwd": f"{home}/{'gone' if name == 'lost' else 'work/app'}",
             "sessionId": conversation(name), "message": {"role": role, "content": content}}
            for n, (role, content) in enumerate(turns)
        ]
        file = project / f"{conversation(name)}.jsonl"
        file.write_text("".join(json.dumps(line) + "\n" for line in lines))
        # One that was written just now counts as at work, and is in another group of the list for a while
        os.utime(file, (time.time() - 3600,) * 2)


def resume(b, url, watch, step):
    """Recorded conversations: searched, read, and opened again."""
    import subprocess

    from playwright.sync_api import expect

    phone = b.new_context(viewport={"width": 390, "height": 780}, has_touch=True, is_mobile=True, color_scheme="light")
    m = phone.new_page()
    watch(m)
    m.goto(url)
    new_conversation(m)
    m.get_by_role("dialog", name="New conversation").get_by_role("button", name="Resume", exact=True).tap()
    sheet = m.get_by_role("dialog", name="Resume conversation")
    rows = sheet.locator(".row")
    expect(rows).to_have_count(7)
    time.sleep(0.6)
    m.screenshot(path="resume-phone-list.png")
    assert m.evaluate("document.activeElement.tagName") == "DIALOG"
    rows.filter(has_text="lost").tap()
    expect(sheet.locator(".said")).to_contain_text("Looking into lost")
    expect(sheet).to_contain_text("Folder not found. Read-only.")
    expect(sheet.get_by_role("button", name="Resume", exact=True)).to_have_count(0)
    # Escape is what the back gesture sends: to the list first
    m.keyboard.press("Escape")
    expect(rows.first).to_be_visible()
    rows.filter(has_text="archive").tap()
    expect(sheet.locator(".said")).to_contain_text("cellar")
    time.sleep(0.4)
    m.screenshot(path="resume-phone.png")
    go = sheet.get_by_role("button", name="Resume", exact=True).bounding_box()
    assert go["height"] >= 44 and go["y"] + go["height"] <= 780, go
    assert m.evaluate("document.documentElement.scrollWidth<=innerWidth")
    sheet.get_by_role("button", name="Back").tap()
    expect(rows.first).to_be_visible()
    phone.close()
    step("phone: recorded conversations are read before they are resumed")

    g = b.new_page(viewport={"width": 1440, "height": 900}, color_scheme="dark")
    watch(g)
    g.goto(url)
    expect(g.locator("nav a.row").first).to_be_visible()
    g.keyboard.press("Alt+h")
    sheet = g.get_by_role("dialog", name="Resume conversation")
    rows = sheet.locator(".row")
    expect(rows).to_have_count(7)
    expect(sheet.locator(".said")).to_contain_text("Looking into")
    assert sheet.bounding_box()["width"] >= 1000, sheet.bounding_box()
    search = sheet.get_by_role("searchbox")
    expect(search).to_be_focused()
    # One that is open is gone to
    search.fill("work on beta")
    expect(rows).to_have_count(1)
    expect(sheet.get_by_role("button", name="Open", exact=True)).to_be_visible()
    # What does not match is gone before the daemon has answered
    search.fill("")
    expect(rows).to_have_count(7)
    held = []
    g.route(re.compile(r"/v1/history\?"), lambda route: held.append(route))
    search.fill("work on beta")
    expect(rows).to_have_count(1)
    expect(rows).to_contain_text("beta")
    expect(sheet.get_by_role("status")).to_be_visible()
    g.wait_for_timeout(500)
    assert held, "it asks the daemon as well"
    g.unroute(re.compile(r"/v1/history\?"))
    for route in held:
        try:
            route.continue_()
        except Exception:
            pass
    # Only a message has this word
    search.fill("marmalade")
    expect(rows).to_have_count(1)
    expect(rows.locator(".match mark")).to_have_text("marmalade")
    expect(sheet.locator(".said strong")).to_have_text("cellar")
    time.sleep(0.6)
    g.screenshot(path="resume-search.png")
    search.fill("no such thing")
    expect(sheet).to_contain_text("No matching conversations")
    search.fill("")
    expect(rows).to_have_count(7)
    folder = sheet.get_by_role("button", name=re.compile("^Folder, "))
    folder.click()
    offered = g.get_by_role("menu").get_by_role("menuitemradio")
    expect(offered.first).to_have_text(re.compile("All folders"))
    offered.filter(has_text="gone").click()
    expect(rows).to_have_count(1)
    expect(rows).to_contain_text("lost")
    choose(folder, "All folders")
    expect(rows).to_have_count(7)
    first = sheet.locator(".row.picked").inner_text()
    search.press("ArrowDown")
    expect(sheet.locator(".row.picked")).not_to_have_text(first, use_inner_text=True)
    time.sleep(0.6)
    g.screenshot(path="resume.png")
    rows.filter(has_text="archive").click()
    choose(sheet.get_by_role("button", name=re.compile("^tmux session, ")), "solo")
    sheet.get_by_role("button", name="Resume", exact=True).click()
    expect(sheet).to_have_count(0)
    try:
        expect(g.locator(".answer").last).to_contain_text("cellar")
    except AssertionError:
        print("opened", g.url, g.evaluate("[...document.querySelectorAll('nav a.row')].map((a) => a.hash)"))
        raise
    expect(g).to_have_url(re.compile("00000006"))
    expect(g.locator("header .window")).to_contain_text("solo:")
    step("recorded conversations are searched, filtered and resumed in a tmux session")

    # The palette finds what was said: one that is open opens at the place, and a host that is slow holds nothing up
    f = b.new_page(viewport={"width": 1280, "height": 800}, color_scheme="dark")
    watch(f)
    asked = []

    def slowly(route):
        asked.append(route.request.url)
        time.sleep(0.8)
        route.continue_()

    f.route(re.compile(r"/v1/history\?"), slowly)
    f.goto(url)
    expect(f.locator("nav a.row").first).to_be_visible()
    f.keyboard.press("Control+k")
    box = f.get_by_role("combobox", name="Search", exact=True)
    box.fill("lo")
    time.sleep(0.6)
    assert not asked, asked
    box.fill("")
    box.press_sequentially("marmalade", delay=30)
    said = f.locator("#entries .match mark")
    expect(said).to_have_text("marmalade")
    assert len(asked) <= 2, asked
    f.screenshot(path="palette-messages.png")
    box.press("Enter")
    expect(f).to_have_url(re.compile("00000006"))
    bar = f.get_by_role("search", name="Find in conversation")
    expect(bar.get_by_role("searchbox")).to_have_value("marmalade")
    expect(bar.locator(".count")).to_contain_text("1 of 1")
    # One that is closed is picked in Resume, with the search that found it
    f.keyboard.press("Control+k")
    box.fill("looking into lost")
    expect(said).to_have_text("Looking into lost")
    box.press("Enter")
    sheet = f.get_by_role("dialog", name="Resume conversation")
    expect(sheet.locator(".row.picked")).to_contain_text("lost")
    expect(sheet.locator(".said")).to_contain_text("Looking into lost")
    expect(sheet.get_by_role("searchbox")).to_have_value("looking into lost")
    f.close()
    step("the palette finds what was said, in open and in recorded conversations")

    # What waits in the agent's queue is shown, also to a page that did not send it
    home = pathlib.Path(sys.argv[3]).parent
    transcript = home / f".claude/projects/p/{conversation('archive')}.jsonl"

    def record(**line):
        with transcript.open("a") as f:
            f.write(json.dumps({"timestamp": "2026-01-01T11:00:00.000Z", "sessionId": conversation("archive"), **line}) + "\n")
        # Its screen moves, as Claude's does
        subprocess.run(["tmux", "-S", sys.argv[3], "send-keys", "-t", "solo", "x"], check=True)

    record(type="queue-operation", operation="enqueue", content="And the jam?")
    record(type="queue-operation", operation="enqueue", content="Then the shelves.")
    waits = g.locator(".outgoing", has_text="And the jam?")
    expect(g.locator(".outgoing p")).to_have_text(["And the jam?", "Then the shelves."])
    expect(waits).to_contain_text("Queued")
    g.reload()
    expect(waits).to_contain_text("Queued")
    time.sleep(0.5)
    g.screenshot(path="queued.png")

    # While it works, the line that says so counts them
    def working(ws):
        server = ws.connect_to_server()

        read = reader()

        def passed(message):
            frame = read(message)
            if frame.get("type") == "state":
                frame["state"] = "working"
            ws.send(json.dumps(frame))

        server.on_message(passed)

    busy = b.new_page(viewport={"width": 390, "height": 780}, color_scheme="dark")
    busy.route_web_socket(re.compile(r"/v1/sessions/.*/ws"), working)
    busy.goto(g.url)
    expect(busy.locator(".busy .held")).to_have_text("· 2 queued")
    time.sleep(0.5)
    busy.screenshot(path="queued-phone.png")
    busy.close()
    # The conversation has a prompt before the news of the queue comes: never both
    late = b.new_page(viewport={"width": 390, "height": 780}, color_scheme="dark")
    old = []

    def slow(ws):
        server = ws.connect_to_server()

        read = reader()

        def passed(message):
            frame = read(message)
            if frame.get("type") == "state":
                if frame.get("queue") and not old:
                    old.append(frame["queue"])
                # Says for ever what waited at first
                frame["queue"] = old[0] if old else []
            ws.send(json.dumps(frame))

        server.on_message(passed)

    late.route_web_socket(re.compile(r"/v1/sessions/.*/ws"), slow)
    late.goto(g.url)
    expect(late.locator(".outgoing p")).to_have_text(["And the jam?", "Then the shelves."])
    record(type="queue-operation", operation="remove", content="Then the shelves.")
    record(type="queue-operation", operation="remove", content="And the jam?")
    record(type="attachment", uuid="q1", attachment={"type": "queued_command", "prompt": "And the jam?", "commandMode": "prompt", "origin": {"kind": "human"}})
    expect(g.locator(".user", has_text="And the jam?")).to_have_count(1)
    expect(waits).to_have_count(0)
    expect(late.locator(".user", has_text="And the jam?")).to_have_count(1)
    expect(late.locator(".outgoing p")).to_have_text(["Then the shelves."])
    late.close()
    record(type="queue-operation", operation="remove", content="Then the shelves.")

    # A video sent while it works: the queue has it, though the send was not confirmed
    sends = b.new_page(viewport={"width": 390, "height": 780}, color_scheme="dark", service_workers="block")
    # The refused send is meant
    sends.on("pageerror", lambda e: errs.append(str(e)))

    def unconfirmed(route):
        said = "the prompt left the composer but the transcript does not show it"
        route.fulfill(status=502, json={"code": "delivery_unconfirmed", "message": said, "phase": "after_enter_unknown", "duplicateRisk": True})

    sends.route("**/send", unconfirmed)
    sends.goto(g.url)
    prompt = sends.get_by_role("combobox", name="Prompt")
    expect(prompt).to_be_visible()
    with sends.expect_response("**/upload") as up:
        sends.locator("input[type=file]").set_input_files({"name": "clip one.mp4", "mimeType": "video/mp4", "buffer": b"no real video"})
    clip = up.value.json()["path"]
    prompt.fill("Which jam is that?")
    prompt.press("Enter")
    ours = sends.locator(".outgoing", has_text="Which jam is that?")
    expect(ours).to_contain_text("May not have been sent. The prompt left the composer")
    record(type="queue-operation", operation="enqueue", content=f"{clip}\nWhich jam is that?")
    expect(ours).to_contain_text("Queued")
    expect(ours).to_have_count(1)
    expect(ours).not_to_contain_text("may have arrived")
    expect(ours).to_contain_text("clip one.mp4")
    # Another page did not send it, and shows the file by its name, also once it is taken up
    theirs = g.locator(".outgoing", has_text="Which jam is that?")
    expect(theirs).to_contain_text("clip_one.mp4")
    expect(theirs).not_to_contain_text("/uploads/")
    sends.screenshot(path="queued-file.png")
    record(type="queue-operation", operation="remove", content=f"{clip}\nWhich jam is that?")
    record(type="attachment", uuid="q2", attachment={"type": "queued_command", "prompt": f"{clip}\nWhich jam is that?", "commandMode": "prompt", "origin": {"kind": "human"}})
    for page in (sends, g):
        expect(page.locator(".outgoing")).to_have_count(0)
        expect(page.locator(".user", has_text="Which jam is that?")).to_have_count(1)
        expect(page.locator(".user", has_text="Which jam is that?")).to_contain_text("clip_one.mp4")
        expect(page.locator(".user", has_text="/uploads/")).to_have_count(0)
    sends.close()
    g.close()
    step("a queued prompt is shown until the agent takes it up, also one with a file that was not confirmed")

    phone = b.new_context(viewport={"width": 390, "height": 780}, has_touch=True, is_mobile=True, color_scheme="dark")
    m = phone.new_page()
    watch(m)
    m.goto(url)
    first_talk(m).tap()
    expect(m.locator(".answer").last).to_be_visible()
    time.sleep(0.8)
    cdp = phone.new_cdp_session(m)

    # The fade into it takes no touches
    fading = "document.getAnimations().some((a) => a.effect?.pseudoElement?.startsWith('::view-transition'))"
    for _ in range(100):
        if not m.evaluate(fading):
            break
        time.sleep(0.1)

    # `m.url` lags behind: it is only as new as the last event that was read
    at = lambda: m.evaluate("location.href")

    def swipe(x, to, y=420, down=0, shot=None, rest=0.8):
        cdp.send("Input.dispatchTouchEvent", {"type": "touchStart", "touchPoints": [{"x": x, "y": y}]})
        for i in range(1, 11):
            cdp.send("Input.dispatchTouchEvent", {"type": "touchMove", "touchPoints": [{"x": x + (to - x) * i / 10, "y": y + down * i / 10}]})
            time.sleep(0.03)
        if shot:
            m.screenshot(path=shot)
        cdp.send("Input.dispatchTouchEvent", {"type": "touchEnd", "touchPoints": []})
        m.wait_for_timeout(rest * 1000)

    here = at()
    depth = m.evaluate("history.length")
    # What comes in under the finger has its messages, and nothing changes when it is there
    cdp.send("Input.dispatchTouchEvent", {"type": "touchStart", "touchPoints": [{"x": 300, "y": 420}]})
    for x in (280, 240, 200, 160, 120):
        cdp.send("Input.dispatchTouchEvent", {"type": "touchMove", "touchPoints": [{"x": x, "y": 420}]})
        time.sleep(0.03)
    beside = m.locator(".beside .block").last
    expect(beside).to_be_visible()
    m.screenshot(path="swipe-beside.png")
    coming = beside.inner_text()
    cdp.send("Input.dispatchTouchEvent", {"type": "touchEnd", "touchPoints": []})
    m.wait_for_timeout(800)
    assert coming.strip() and coming in m.locator("article .column").last.inner_text(), coming
    there = at()
    assert there != here, "a swipe to the left goes to the next one"
    swipe(100, 280)
    assert at() == here, (at(), here)
    # What the finger is on goes when the conversation has loaded; the swipe goes on
    held = []
    m.route("**/messages*", lambda route: held.append(route))
    swipe(100, 280, rest=0.3)
    loading = at()
    assert loading not in (here, there) and held, (loading, held)
    # It begins with what was fetched beside the one before
    line = m.locator("article .column .block").last
    expect(line).to_be_visible()
    line = line.bounding_box()
    y = line["y"] + line["height"] / 2
    cdp.send("Input.dispatchTouchEvent", {"type": "touchStart", "touchPoints": [{"x": 300, "y": y}]})
    cdp.send("Input.dispatchTouchEvent", {"type": "touchMove", "touchPoints": [{"x": 260, "y": y}]})
    for route in held[:]:
        route.continue_()
    m.unroute("**/messages*")
    expect(m.locator(".answer").last).to_be_visible()
    time.sleep(0.2)
    for x in (220, 180, 140):
        cdp.send("Input.dispatchTouchEvent", {"type": "touchMove", "touchPoints": [{"x": x, "y": y}]})
    cdp.send("Input.dispatchTouchEvent", {"type": "touchEnd", "touchPoints": []})
    time.sleep(0.8)
    assert at() == here, ("lost while it loaded", at(), here)
    # One right after the other, once the page has glided to its place: neither is lost
    swipe(300, 120, rest=0.3)
    assert at() == there, (at(), there)
    swipe(100, 280, rest=0.3)
    assert at() == here, (at(), here)
    time.sleep(0.6)
    # At first a swipe to the right on a message is a swipe like any other
    prompt = m.get_by_label("Prompt", exact=True)
    said = m.locator(".user .text").last
    said.scroll_into_view_if_needed()
    area = said.bounding_box()
    swipe(area["x"] + 20, area["x"] + 130, y=area["y"] + area["height"] / 2)
    assert at() != here, "to the one before"
    expect(prompt).to_have_text("")
    swipe(300, 120)
    assert at() == here, (at(), here)
    # Chosen in the settings, it quotes
    def gesture(name, on):
        sidebar(m).get_by_role("button", name="Settings").tap()
        look = m.get_by_role("dialog", name="Settings")
        settings_part(look, "Gestures")
        time.sleep(0.4)
        m.screenshot(path="settings-gestures.png")
        if isinstance(on, str):
            look.get_by_role("button", name=name).tap()
            m.get_by_role("menuitemradio", name=on).tap()
            expect(look.get_by_role("button", name=name)).to_contain_text(on)
        else:
            look.get_by_role("switch", name=name).set_checked(on)
        # Back goes to the list of the parts first
        m.keyboard.press("Escape")
        expect(look.get_by_role("navigation")).to_be_visible()
        time.sleep(0.4)
        m.screenshot(path="settings-phone.png")
        look.get_by_role("button", name="Close", exact=True).tap()
        expect(look).to_have_count(0)
        time.sleep(0.5)

    # Without the swipe between conversations there is only the quote
    gesture("Swipe left", "Nothing")
    gesture("Swipe right", "Nothing")
    said.scroll_into_view_if_needed()
    area = said.bounding_box()
    swipe(area["x"] + 20, area["x"] + 130, y=area["y"] + area["height"] / 2)
    swipe(300, 120)
    assert at() == here, (at(), here)
    # Something else than a conversation: it runs, and the page stays where it was
    gesture("Swipe left", "All conversations")
    swipe(300, 120)
    assert at() == here, (at(), here)
    expect(m.get_by_role("dialog", name="Sidebar")).to_be_visible()
    m.keyboard.press("Escape")
    time.sleep(0.5)
    gesture("Swipe left", "Next conversation")
    gesture("Swipe right", "Previous conversation")
    # Up from the prompt box: all conversations, and the finger has them on the way
    box = m.locator("main footer").last.bounding_box()
    low = box["y"] + box["height"] / 2
    sheet = m.get_by_role("dialog", name="Conversations")
    swipe(190, 194, y=low, down=-300, rest=0.2, shot="picker-half.png")
    expect(sheet).to_be_visible()
    time.sleep(0.5)
    m.screenshot(path="picker.png")
    expect(sheet.locator("a[aria-current=page]")).to_have_count(1)
    # Down again, and a short pull does nothing
    top = sheet.bounding_box()["y"]
    swipe(190, 194, y=top + 30, down=300, rest=0.2)
    expect(sheet).to_have_count(0)
    swipe(190, 192, y=low, down=-40, rest=0.3)
    expect(sheet).to_have_count(0)
    swipe(190, 194, y=low, down=-300, rest=0.2)
    expect(sheet).to_be_visible()
    time.sleep(0.4)
    sheet.locator("a:not([aria-current])").first.tap()
    expect(sheet).to_have_count(0)
    expect(m).not_to_have_url(re.compile(re.escape(here) + "$"))
    m.evaluate("a => location.href = a", here)
    expect(m.locator(".answer").last).to_be_visible()
    time.sleep(0.6)
    gesture("Swipe up for all conversations", False)
    swipe(190, 194, y=low, down=-300, rest=0.2)
    expect(sheet).to_have_count(0)
    gesture("Swipe up for all conversations", True)
    step("phone: a pull up from the prompt box shows the conversations")
    gesture("Swipe a message right to quote", True)
    m.reload()
    expect(m.locator(".answer").last).to_be_visible()
    time.sleep(1)
    # A message that is pulled to the right is quoted; much further is the conversation before
    said.scroll_into_view_if_needed()
    words = said.inner_text().splitlines()[0]
    area = said.bounding_box()
    x, y = area["x"] + min(40, area["width"] / 2), area["y"] + area["height"] / 2
    swipe(x, x + 30, y=y)
    expect(prompt).to_have_text("")
    swipe(x, x - 20, y=y)
    swipe(x, x + 100, y=y, shot="swipe-quote-held.png")
    swipe(x, x + 100, y=y)
    assert at() == here, (at(), here)
    expect(prompt).to_have_text(re.compile("^\\s*> " + re.escape(words)))
    m.screenshot(path="swipe-quoted.png")
    assert not said.evaluate("e => e.closest('.user').style.translate"), "it goes back to its place"
    assert m.locator("article > .scroll").evaluate("e => e.scrollLeft") == 0
    # Of a long answer only the paragraph
    prompt.fill("")
    answer = m.locator(".answer").last
    answer.evaluate("e => { const [p, long] = [0, 1].map(() => document.createElement('p')); p.textContent = 'Just this one.'; long.textContent = 'word '.repeat(200); e.prepend(p, long); p.scrollIntoView({ block: 'center' }) }")
    m.wait_for_timeout(600)
    answer.get_by_text("Just this one.").evaluate("e => e.scrollIntoView({ block: 'center' })")
    m.wait_for_timeout(300)
    part = answer.get_by_text("Just this one.").bounding_box()
    swipe(part["x"] + 30, part["x"] + 130, y=part["y"] + part["height"] / 2)
    expect(prompt).to_have_text("> Just this one.")
    prompt.fill("")
    m.evaluate("localStorage.removeItem('swipe-quote')")
    m.reload()
    expect(m.locator(".answer").last).to_be_visible()
    time.sleep(1)
    depth = m.evaluate("history.length")
    step("phone: a message that is pulled to the right is quoted")
    # Up and down, too short, or from the edge: nothing
    swipe(300, 260, down=200)
    swipe(200, 170)
    swipe(5, 250)
    assert at() == here, (at(), here)
    assert m.evaluate("history.length") == depth
    expect(m.locator("article.sliding")).to_have_count(0)
    # A picture ends the touch in Chromium, so of one that nothing hangs on
    swipe(300, 120, shot="swipe.png")
    overview(m)
    expect(first_talk(m)).to_be_visible()
    step("phone: a swipe goes to the conversation before or after")

    # In the list it closes
    time.sleep(1)
    mine = m.locator(f'nav.phone a[href="#/s/claude%3A{conversation("archive")}"]')
    count = m.locator("nav.phone a[href^='#/s/']").count()
    away = []
    m.on("request", lambda r: away.append(r.url) if r.url.endswith("/close") else None)

    def row(x, to, **more):
        area = mine.bounding_box()
        swipe(x, to, y=area["y"] + area["height"] / 2, **more)

    row(300, 215)
    row(300, 260, down=120)
    row(300, 200, shot="swipe-away-near.png")
    expect(mine).to_be_visible()
    assert not away and "#/s/" not in at(), (away, at())
    assert m.evaluate("document.querySelectorAll('.going').length") == 0
    row(320, 90)
    expect(mine).to_have_count(0)
    expect(m.locator("nav.phone a[href^='#/s/']")).to_have_count(count - 1)
    assert len(away) == 1, away
    m.screenshot(path="swipe-away.png")
    m.get_by_role("button", name="Reopen").tap()
    expect(m.locator("nav.phone a[href^='#/s/']")).to_have_count(count)
    phone.close()
    step("phone: a conversation is swiped away in the list, and reopened")

    # The sidebar of a tablet, once it is unfolded
    tablet = b.new_context(viewport={"width": 900, "height": 1100}, has_touch=True, is_mobile=True, color_scheme="dark")
    m = tablet.new_page()
    watch(m)
    m.goto(url)
    m.get_by_role("button", name="Expand sidebar").tap()
    card = m.locator(f'nav a.row[href="#/s/claude%3A{conversation("archive")}"]')
    expect(card).to_be_visible()
    time.sleep(1.5)
    cdp = tablet.new_cdp_session(m)
    area = card.bounding_box()
    x, y = area["x"] + area["width"] / 2, area["y"] + area["height"] / 2
    swipe(x, x - 60, y=y)
    expect(card).to_be_visible()
    swipe(x, x - 170, y=y)
    expect(card).to_have_count(0)
    m.get_by_role("button", name="Reopen").tap()
    expect(card).to_be_visible()
    step("tablet: a row is swiped away, and reopened")

    # And what tells of it: a short swipe leaves it, a longer one does not
    expect(m.locator(".toast")).to_have_count(0)
    for side in (1, -1):
        time.sleep(1.5)
        area = card.bounding_box()
        swipe(area["x"] + area["width"] / 2, area["x"] + area["width"] / 2 - 170, y=area["y"] + area["height"] / 2)
        expect(card).to_have_count(0)
        note = m.locator(".toast", has_text="Closed")
        expect(note).to_be_visible()
        time.sleep(0.5)
        area = note.bounding_box()
        x, y = area["x"] + area["width"] / 2, area["y"] + area["height"] / 2
        swipe(x, x + side * 40, y=y, shot=f"swipe-toast{side}.png")
        time.sleep(0.5)
        assert abs(note.bounding_box()["x"] - area["x"]) < 1, (note.bounding_box(), area)
        if side == 1:
            m.get_by_role("button", name="Reopen").tap()
            expect(card).to_be_visible()
            continue
        swipe(x, x + side * 130, y=y)
        # Long before it would go by itself
        expect(note).to_have_count(0, timeout=3000)
        expect(card).to_have_count(0)
    tablet.close()
    step("tablet: a notification is swiped away")


def hop(url):
    """Conversations that go to another computer, and back."""
    import subprocess

    from playwright.sync_api import expect, sync_playwright

    expect.set_options(timeout=20000)
    base = pathlib.Path(sys.argv[3])
    errs = []

    def step(name):
        print("ok hop:", name, flush=True)

    def windows(host):
        out = subprocess.run(["tmux", "-S", str(base / host / "tmux.sock"), "list-windows", "-t", "main", "-F", "#{window_name}"], capture_output=True, text=True, check=True)
        return out.stdout.split()

    def row(page, host, name):
        return page.locator(f'nav a.row[href="#/s/{host + "%2F" if host else ""}claude%3A{conversation(name)}"]')

    def sheet(page):
        """Where it can go, in the dialog that manages it."""
        # A note may lie over it on a phone
        page.locator("header .window").evaluate("e => e.click()")
        manage = page.get_by_role("dialog", name="Manage conversation")
        manage.get_by_role("button", name=re.compile("^Window .*Move$")).click()
        return manage

    with sync_playwright() as p:
        b = p.chromium.launch()
        g = b.new_page(viewport={"width": 1280, "height": 860}, color_scheme="dark")
        g.on("pageerror", lambda e: errs.append(str(e)))
        g.goto(url)
        row(g, "", "beta").click()
        expect(g.locator(".answer").last).to_contain_text("Looking into beta")
        move = sheet(g)
        there = move.get_by_role("button", name="there")
        expect(there).to_be_enabled()
        time.sleep(0.4)
        g.screenshot(path="hop-sheet.png")
        there.click()
        # Nothing to ask: it goes at once, and the page goes along
        expect(move).to_have_count(0)
        expect(g).to_have_url(re.compile(r"there%2Fclaude"))
        expect(g.locator(".toast")).to_contain_text("Moved to there")
        expect(g.locator(".answer").last).to_contain_text("Looking into beta")
        expect(row(g, "", "beta")).to_have_count(0)
        assert (windows("here"), windows("there")) == (["shell", "alpha"], ["shell", "beta"]), (windows("here"), windows("there"))
        box = g.get_by_label("Prompt", exact=True)
        box.fill("still you?")
        box.press("Enter")
        expect(g.locator(".answer").last).to_contain_text("Echo: still you?")
        step("goes to another computer and on from there")

        # What stays behind is said first; on a phone
        phone = b.new_context(viewport={"width": 390, "height": 780}, has_touch=True, is_mobile=True, color_scheme="light")
        m = phone.new_page()
        m.on("pageerror", lambda e: errs.append(str(e)))
        m.goto(url)
        m.locator(f"nav.phone a[href='#/s/claude%3A{conversation('alpha')}']").tap()
        expect(m.locator(".answer").last).to_contain_text("Looking into alpha")
        move = sheet(m)
        move.get_by_role("button", name="there").tap()
        expect(move).to_contain_text("1 uncommitted file will stay here")
        move.locator("summary").tap()
        expect(move).to_contain_text("draft.txt")
        time.sleep(0.4)
        m.screenshot(path="hop-notes.png")
        go = move.get_by_role("button", name="Move", exact=True).bounding_box()
        assert go["height"] >= 44 and go["y"] + go["height"] <= 780, go
        move.get_by_role("button", name="Back").tap()
        expect(move.get_by_role("button", name="there")).to_be_visible()
        assert windows("here") == ["shell", "alpha"], windows("here")
        # While it works, the move waits, and can be called off
        m.keyboard.press("Escape")
        box = m.get_by_label("Prompt", exact=True)
        box.fill("ask")
        m.get_by_role("button", name="Send", exact=True).tap()
        expect(m.get_by_role("region", name="Agent question")).to_be_visible()
        sheet(m)
        move.get_by_role("button", name="there").tap()
        expect(move).to_contain_text("Moves after this turn")
        move.get_by_role("button", name="Move", exact=True).tap()
        note = m.get_by_role("region", name="Moving to another host")
        expect(note).to_contain_text("Waiting for this turn to finish")
        # It can still be answered, and takes nothing else
        expect(m.get_by_role("region", name="Agent question")).to_be_visible()
        expect(m.locator("footer .readonly")).to_contain_text("New prompts are paused")
        time.sleep(0.4)
        m.screenshot(path="hop-waits.png")
        # It must not hide what the agent waits for
        low, asks = note.bounding_box(), m.get_by_role("region", name="Agent question").bounding_box()
        assert low["y"] + low["height"] <= asks["y"], (low, asks)
        note.get_by_role("button", name="Cancel").tap()
        expect(note).to_have_count(0)
        expect(m.locator("footer .readonly")).to_have_count(0)
        sheet(m)
        move.get_by_role("button", name="there").tap()
        move.get_by_role("button", name="Move", exact=True).tap()
        expect(note).to_contain_text("Waiting for this turn to finish")
        # The page is not needed for it
        phone.close()
        subprocess.run(["tmux", "-S", str(base / "here/tmux.sock"), "send-keys", "-t", "main:alpha", "1"], check=True)
        expect(row(g, "there", "alpha")).to_be_visible()
        expect(row(g, "", "alpha")).to_have_count(0)
        assert (windows("here"), windows("there")) == (["shell"], ["shell", "beta", "alpha"]), (windows("here"), windows("there"))
        step("what stays is told, it waits for the agent, and needs no page")

        # Back again, with what was said there
        move = sheet(g)
        move.locator(".list button").first.click()
        expect(g).to_have_url(re.compile(r"#/s/claude"))
        expect(g.locator(".answer").last).to_contain_text("Echo: still you?")
        assert (windows("here"), windows("there")) == (["shell", "beta"], ["shell", "alpha"]), (windows("here"), windows("there"))
        step("and back")
        b.close()
    print("errors:", errs)
    sys.exit(bool(errs))


def move(url):
    """Conversations in an order of one's own and in other tmux sessions, by drag and by the dialog, and files dropped on them."""
    import subprocess

    from playwright.sync_api import expect, sync_playwright

    expect.set_options(timeout=20000)
    socket_path = sys.argv[3]
    errs = []
    # What the pages asked for, to tell why an order is another
    ranked = []

    def step(name):
        print("ok move:", name, flush=True)

    def windows(session):
        out = subprocess.run(["tmux", "-S", socket_path, "list-windows", "-t", session, "-F", "#{window_name}"], capture_output=True, text=True, check=True)
        return out.stdout.split()

    def real(**want):
        """tmux itself has the windows in this order."""
        for _ in range(150):
            if all(windows(session) == names.split() for session, names in want.items()):
                return
            time.sleep(0.1)
        raise AssertionError({s: windows(s) for s in want})

    def watch(page):
        page.on("pageerror", lambda e: errs.append(str(e)))
        page.on("response", lambda r: ranked.append((r.url[-7:-6], r.request.post_data, r.status)) if r.url.endswith("/label") else None)
        # The refused move is meant
        page.on("console", lambda m: errs.append(f"{m.text} {m.location.get('url')}") if m.type == "error" and "409" not in m.text and not reopening(m) else None)

    def card(page, name):
        """On the start page of a phone, which lists all of them."""
        return page.locator(f'nav.phone a[href="#/s/claude%3A{conversation(name)}"]')

    def row(page, name):
        return page.locator(f'nav a.row[href="#/s/claude%3A{conversation(name)}"]')

    def listed(page):
        """The conversations of the sidebar from top to bottom."""
        ids = page.locator("nav a.row[href^='#/s/']").evaluate_all("all => all.map(e => decodeURIComponent(e.hash).split(':').pop())")
        return [n for i in ids for n in MOVABLE if conversation(n) == i]

    def order(page, names):
        """The sidebar has them in this order."""
        for _ in range(150):
            if (have := listed(page)) == names:
                return
            time.sleep(0.1)
        groups = page.locator("nav .slot[data-key]").evaluate_all("all => all.map(e => [e.dataset.key.slice(-1), e.dataset.sort])")
        raise AssertionError((names, have, groups, ranked))

    def moving(page, name=None):
        """The dialog's part that moves, from a row by key or from the open conversation."""
        manage = page.get_by_role("dialog", name="Manage conversation")
        if name:
            row(page, name).focus()
            page.keyboard.press("m")
        else:
            page.locator("header .window").click()
        manage.get_by_role("button", name=re.compile("^Window .*Move$")).click()
        return manage

    def centre(locator, side=0.5):
        area = locator.bounding_box()
        return area["x"] + area["width"] * side, area["y"] + area["height"] / 2

    def chip(page, name):
        return page.locator("[data-tmux]", has_text=name)

    def drag(page, source, to, shot=None, side=0.5, end="drop"):
        """`to` may be a function: the tmux sessions are only offered during the drag."""
        # The rows of the last move still glide
        time.sleep(0.6)
        start = centre(source)
        target = None if callable(to) else centre(to, side)
        page.mouse.move(*start)
        page.mouse.down()
        page.mouse.move(start[0] + 12, start[1] + 12, steps=3)
        if callable(to):
            target = centre(to())
        page.mouse.move(*target, steps=12)
        if shot:
            time.sleep(0.6)
            page.screenshot(path=shot)
        if end == "escape":
            page.keyboard.press("Escape")
        page.mouse.up()

    with sync_playwright() as p:
        b = p.chromium.launch()
        g = b.new_page(viewport={"width": 1280, "height": 860}, color_scheme="dark")
        watch(g)
        g.goto(url)
        expect(g.locator("nav a.row[href^='#/s/']")).to_have_count(5)
        time.sleep(1)
        expect(g.locator("nav .slot.working")).to_have_count(0)
        first = listed(g)
        assert sorted(first) == sorted(MOVABLE), first
        home = g.url
        g.screenshot(path="move-list.png")

        # The first one to the place of the third: an order of the list, not of tmux
        drag(g, row(g, first[0]), row(g, first[2]), shot="move-dragging.png")
        now = [first[1], first[2], first[0], *first[3:]]
        order(g, now)
        assert g.url == home, g.url
        real(main="shell alpha beta gamma", work="delta", solo="echo")
        g.reload()
        order(g, now)
        step("reorder by drag, which stays")

        drag(g, row(g, now[0]), row(g, now[2]), end="escape")
        order(g, now)
        expect(g.locator(".ghost, .lifted")).to_have_count(0)
        time.sleep(1.2)
        order(g, now)
        assert g.url == home, g.url
        step("escape cancels, and no click follows")

        row(g, now[0]).focus()
        g.keyboard.press("Shift+ArrowDown")
        now[:2] = now[1::-1]
        order(g, now)
        step("a row moves by key")

        drag(g, row(g, "gamma"), lambda: chip(g, "work"), shot="move-targets.png")
        real(main="shell alpha beta", work="delta gamma")
        order(g, now)
        assert g.url == home, g.url
        expect(g.locator("[data-tmux]")).to_have_count(0)
        step("a row of the sidebar onto a tmux session")

        drag(g, row(g, "echo"), lambda: chip(g, "main"))
        expect(g.locator(".toast")).to_contain_text("Couldn't move: the last window")
        real(solo="echo", main="shell alpha beta")
        step("a refused move goes back and says why")

        sheet = moving(g, "gamma")
        expect(sheet.get_by_role("button", name="Last")).to_be_disabled()
        time.sleep(0.6)
        g.screenshot(path="move-sheet.png")
        sheet.get_by_role("button", name=re.compile("^main")).click()
        expect(sheet).to_have_count(0)
        real(main="shell alpha beta gamma", work="delta")
        step("the dialog moves to another tmux session")

        row(g, "gamma").click()
        expect(g.locator(".answer").last).to_contain_text("Looking into gamma")
        g.keyboard.press("Control+k")
        g.get_by_role("combobox", name="Search", exact=True).fill("move to another")
        g.keyboard.press("Enter")
        sheet.get_by_role("button", name="First").click()
        real(main="gamma shell alpha beta")
        moving(g).get_by_role("button", name="Right").click()
        real(main="shell gamma alpha beta")
        step("palette and header open the dialog: first, right")

        g.locator(".home").click()
        home = g.url

        def carried(name):
            return g.evaluate_handle("""name => {
                const transfer = new DataTransfer()
                transfer.items.add(new File(['dropped'], name, { type: 'text/plain' }))
                return transfer
            }""", name)

        def refused(selector, transfer):
            """A file over what takes none: held back, so the browser does not open it."""
            return g.evaluate("""([selector, t]) => ['dragover', 'drop'].map(type =>
                !document.querySelector(selector).dispatchEvent(new DragEvent(type, { dataTransfer: t, bubbles: true, cancelable: true })))""", [selector, transfer])

        stray = carried("stray.txt")
        assert refused("main h2", stray) == [True, True]
        assert g.url == home, g.url
        step("a file dropped elsewhere does not replace the page")

        dropped = carried("on-card.txt")
        g.set_viewport_size({"width": 390, "height": 780})
        card(g, "alpha").dispatch_event("dragenter", {"dataTransfer": dropped})
        expect(card(g, "alpha")).to_have_attribute("data-receiving", "")
        g.screenshot(path="move-drop-card.png")
        card(g, "alpha").dispatch_event("drop", {"dataTransfer": dropped})
        expect(g.locator(".answer").last).to_contain_text("Looking into alpha")
        chips = g.get_by_role("list", name="Attachments").get_by_role("listitem")
        expect(g.locator("li.done")).to_have_count(1)
        expect(chips.first).to_contain_text("on-card.txt")
        g.set_viewport_size({"width": 1280, "height": 860})
        step("files onto a conversation of the start page")

        # With a conversation open, which takes files itself
        dropped = carried("on-row.txt")
        # A DataTransfer made by a script keeps no dropEffect of its own
        effect = row(g, "delta").evaluate("""(row, t) => {
            Object.defineProperty(t, 'dropEffect', { value: 'none', writable: true })
            row.dispatchEvent(new DragEvent('dragover', { dataTransfer: t, bubbles: true, cancelable: true }))
            return t.dropEffect
        }""", dropped)
        assert effect == "copy", effect
        expect(row(g, "delta")).to_have_attribute("data-receiving", "")
        expect(g.get_by_text("Drop to attach")).to_have_count(0)
        # The view still changes to the conversation
        time.sleep(0.6)
        g.screenshot(path="move-drop-row.png")
        row(g, "delta").dispatch_event("drop", {"dataTransfer": dropped})
        expect(g.locator(".answer").last).to_contain_text("Looking into delta")
        expect(g.locator("li.done")).to_have_count(1)
        expect(chips.first).to_contain_text("on-row.txt")
        expect(row(g, "delta")).not_to_have_attribute("data-receiving", "")
        row(g, "alpha").click()
        expect(g.locator(".answer").last).to_contain_text("Looking into alpha")
        expect(chips).to_have_count(1)
        expect(chips.first).to_contain_text("on-card.txt")
        step("files onto a row, each conversation keeps its own")

        g.locator(".home").click()
        g.emulate_media(color_scheme="light")
        g.mouse.move(*centre(row(g, "alpha")))
        g.mouse.down()
        g.mouse.move(*centre(row(g, "delta")), steps=10)
        assert g.evaluate("String(getSelection())") == "", "the drag selected text"
        time.sleep(0.6)
        g.screenshot(path="move-light.png")
        g.keyboard.press("Escape")
        g.mouse.up()
        moving(g, "gamma")
        time.sleep(0.6)
        g.screenshot(path="move-sheet-light.png")
        g.keyboard.press("Escape")
        expect(sheet).to_have_count(0)
        step("light")

        # A tablet: the sidebar and a finger
        tablet = b.new_context(viewport={"width": 900, "height": 1100}, has_touch=True, is_mobile=True, color_scheme="dark")
        t = tablet.new_page()
        watch(t)
        t.goto(url)
        t.get_by_role("button", name="Expand sidebar").tap()
        order(t, now)
        touch = tablet.new_cdp_session(t)

        def finger(kind, at=None):
            touch.send("Input.dispatchTouchEvent", {"type": kind, "touchPoints": [] if at is None else [{"x": at[0], "y": at[1]}]})

        def swipe(a, z, hold):
            finger("touchStart", a)
            time.sleep(hold)
            for i in range(1, 11):
                finger("touchMove", (a[0] + (z[0] - a[0]) * i / 10, a[1] + (z[1] - a[1]) * i / 10))
                time.sleep(0.02)

        time.sleep(0.6)
        a, z = centre(row(t, now[0])), centre(row(t, now[1]))
        # Up and down: to the side it would close the conversation
        swipe(a, (a[0], a[1] + 150), 0)
        finger("touchEnd")
        time.sleep(0.8)
        expect(t.locator(".lifted, .ghost")).to_have_count(0)
        order(t, now)
        swipe(a, z, 0.7)
        expect(t.locator(".lifted")).to_have_count(1)
        time.sleep(0.5)
        t.screenshot(path="move-touch.png")
        finger("touchEnd")
        now[:2] = now[1::-1]
        order(t, now)
        time.sleep(0.5)
        assert "#/s/" not in t.url, t.url
        row(t, "alpha").tap()
        expect(t.locator(".answer").last).to_contain_text("Looking into alpha")
        tablet.close()
        step("touch: a swipe scrolls, a long press drags, a tap opens")

        phone = b.new_context(viewport={"width": 390, "height": 780}, has_touch=True, is_mobile=True, color_scheme="dark")
        m = phone.new_page()
        watch(m)
        m.goto(url)
        card(m, "alpha").tap()
        expect(m.locator(".answer").last).to_contain_text("Looking into alpha")
        sheet = moving(m)
        time.sleep(0.6)
        m.screenshot(path="move-phone.png")
        sheet.get_by_role("button", name=re.compile("^work")).tap()
        real(main="shell gamma beta", work="delta alpha")
        expect(m.locator("header .window")).to_contain_text("work:")
        assert m.evaluate("document.documentElement.scrollWidth<=innerWidth")
        phone.close()
        step("phone: the dialog from the conversation")
        resume(b, url, watch, step)
        print("console errors:", errs)
        b.close()
        sys.exit(bool(errs))


def reader():
    """Reads the frames of one of the daemon's WebSockets, which are compressed for the page."""
    inflate = zlib.decompressobj(-15)
    return lambda message: json.loads(inflate.decompress(message) if isinstance(message, bytes) else message)


def daemon(socket_path, method, path, body=None):
    import http.client
    import socket

    connection = http.client.HTTPConnection("localhost")
    connection.sock = socket.socket(socket.AF_UNIX)
    connection.sock.connect(socket_path)
    connection.request(method, path, body and json.dumps(body), {"Content-Type": "application/json"})
    answer = connection.getresponse().read()
    connection.close()
    return json.loads(answer) if answer else None


def phone_list(b, url, errs):
    """The accounts in the list: how their limits are drawn, and what a long press offers."""
    from playwright.sync_api import expect

    ctx = b.new_context(viewport={"width": 390, "height": 780}, has_touch=True, is_mobile=True, color_scheme="dark")
    m = ctx.new_page()
    m.on("pageerror", lambda e: errs.append(str(e)))
    usage = [
        {"agentId": "claude", "primaryPercent": 40, "weeklyPercent": 68.0, "pace": 8.2, "reset": "2:10 AM"},
        {"agentId": "codex", "primaryPercent": 12, "weeklyPercent": 91.0, "pace": -3.6},
        {"agentId": "agy", "weeklyPercent": 16.4, "pace": 14.0, "weeklyResetAt": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(time.time() + 3 * 86400))},
        {"agentId": "opencode", "primaryPercent": 74},
    ]
    m.route("**/v1/usage", lambda r: r.fulfill(json={"usage": usage}))
    agents = [{"id": "claude", "kind": "claude", "label": "Claude", "color": "#f5a582"}, {"id": "codex", "kind": "codex", "label": "Codex", "color": "#48cdb9"},
              {"id": "agy", "kind": "agy", "label": "Antigravity", "color": "#8bb5ff"}]
    m.route("**/v1/agents", lambda r: r.fulfill(json={"agents": agents}))
    m.goto(url)
    sidebar(m)
    lines = m.locator("dialog.drawer .limits details")
    expect(lines).to_have_count(4)

    # In the configured colours, whether a conversation is open or not
    def ink(label):
        paint = """(e) => { const c = new OffscreenCanvas(1, 1).getContext('2d'); c.fillStyle = getComputedStyle(e).color; c.fillRect(0, 0, 1, 1); return [...c.getImageData(0, 0, 1, 1).data].slice(0, 3) }"""
        return lines.filter(has_text=label).locator("summary svg").first.evaluate(paint)

    red, _, blue = ink("Claude")
    assert red > blue + 40, ("Claude is orange", ink("Claude"))
    red, green, blue = ink("Codex")
    assert green > red + 40, ("Codex is green", ink("Codex"))
    red, _, blue = ink("Antigravity")
    assert blue > red + 40, ("Antigravity is blue", ink("Antigravity"))
    # The pace until something else is chosen
    expect(lines.first).to_contain_text("+14")
    expect(m.locator("dialog.drawer .limits summary").get_by_role("meter")).to_have_count(4)
    look = m.get_by_role("dialog", name="Settings")
    meters = lines.get_by_role("meter")

    def choose(name, count):
        m.locator("dialog.drawer").get_by_role("button", name="Settings").tap()
        settings_part(look, "Usage limits")
        look.locator(".styles label", has_text=name).last.tap()
        if name == "Both":
            look.locator(".usage").scroll_into_view_if_needed()
            time.sleep(0.4)
            m.screenshot(path="usage-settings.png")
        close_settings(look)
        sidebar(m)
        expect(m.locator("dialog.drawer .limits summary").get_by_role("meter")).to_have_count(count)
        time.sleep(0.5)
        lines.last.scroll_into_view_if_needed()
        m.screenshot(path=f"usage-{name.split()[-1].lower()}.png")

    choose("Text", 0)
    expect(lines.first).to_contain_text("wk 16%")
    choose("Week", 4)
    choose("5 hours", 4)
    choose("Both", 6)
    choose("Pace", 4)
    assert m.locator("dialog.drawer .limits summary").first.bounding_box()["height"] <= 44
    m.reload()
    sidebar(m)
    expect(m.locator("dialog.drawer .limits summary").get_by_role("meter")).to_have_count(4)

    # Opened: every bar is of one length, and nothing is cut off
    lines.first.locator("summary").tap()
    bars = m.locator("dialog.drawer .limits .full .track")
    expect(bars.first).to_be_visible()
    boxes = [(round(x["x"]), round(x["width"])) for x in (one.bounding_box() for one in bars.all())]
    assert len(boxes) == 6 and len(set(boxes)) == 1 and boxes[0][1] > 180, boxes
    assert m.locator("dialog.drawer .scroll").evaluate("e => e.scrollWidth <= e.clientWidth")
    lines.last.scroll_into_view_if_needed()
    time.sleep(0.4)
    m.screenshot(path="usage-open.png")
    lines.first.locator("summary").tap()
    expect(bars.first).to_be_hidden()

    # Held: its menu, and the line stays closed
    codex = m.locator("dialog.drawer summary", has_text="Codex")
    codex.scroll_into_view_if_needed()
    area = codex.bounding_box()
    cdp = ctx.new_cdp_session(m)
    time.sleep(0.5)
    cdp.send("Input.dispatchTouchEvent", {"type": "touchStart", "touchPoints": [{"x": area["x"] + 60, "y": area["y"] + 20}]})
    time.sleep(0.8)
    cdp.send("Input.dispatchTouchEvent", {"type": "touchEnd", "touchPoints": []})
    menu = m.get_by_role("menu")
    expect(menu).to_be_visible()
    time.sleep(0.4)
    m.screenshot(path="usage-menu.png")
    assert m.locator("dialog.drawer details[open]").count() == 0
    menu.get_by_role("menuitem", name="New conversation with Codex").tap()
    expect(m.get_by_role("dialog", name="New conversation").get_by_role("radio", name="Codex")).to_be_checked()
    time.sleep(0.4)
    m.screenshot(path="usage-new.png")
    ctx.close()


def saved_resets(b, url, errs):
    """Saved resets of the limits: shown with them, and used once, after a question."""
    from playwright.sync_api import expect

    usage = [
        {"agentId": "claude", "primaryPercent": 40, "weeklyPercent": 68.0},
        {"agentId": "codex", "primaryPercent": 100, "weeklyPercent": 63.0, "reset": "2:10 AM", "resets": {"available": 2, "list": [
            {"id": "c1", "title": "Usage reset", "description": "Resets your Codex usage limits", "left": 1, "expiresAt": "2027-01-05T00:00:00Z"},
            {"id": "c2", "title": "Usage reset", "description": "Resets your Codex usage limits", "left": 1, "expiresAt": "2027-02-01T00:00:00Z"}]}},
        {"agentId": "agy", "primaryPercent": 42, "weeklyPercent": 16.4, "resets": {"available": 3, "list": [
            {"id": "r5", "title": "5-hour reset", "left": 2, "expiresAt": "2027-01-10T12:00:00Z", "usable": True,
             "refills": ["Gemini Models: 5 hours"], "keeps": ["Gemini Models: week", "Claude and GPT models: week"]},
            {"id": "rw", "title": "Weekly reset", "left": 1, "usable": False, "whyNot": "Not enough of the limit is used up yet", "refills": ["Gemini Models: week"]}]}},
    ]
    agents = [{"id": "claude", "kind": "claude", "label": "Claude", "color": "#f5a582"}, {"id": "codex", "kind": "codex", "label": "Codex", "color": "#48cdb9"},
              {"id": "agy", "kind": "agy", "label": "Antigravity", "color": "#8bb5ff"}]
    asked, answers = [], []

    def use(route):
        asked.append((route.request.url.split("/v1/")[1], route.request.post_data_json))
        status, body = answers.pop(0)
        if status is None:
            return route.abort()
        route.fulfill(status=status, json=body)

    def page(width, height, scheme, phone=False):
        ctx = b.new_context(viewport={"width": width, "height": height}, color_scheme=scheme, has_touch=phone, is_mobile=phone)
        m = ctx.new_page()
        m.on("pageerror", lambda e: errs.append(str(e)))
        m.route("**/v1/usage", lambda r: r.fulfill(json={"usage": usage}))
        m.route("**/v1/agents", lambda r: r.fulfill(json={"agents": agents}))
        m.route("**/v1/usage/*/reset", use)
        m.goto(url)
        return ctx, m

    for name, size, scheme, phone in (("dark", (1440, 900), "dark", False), ("light", (1440, 900), "light", False), ("phone", (390, 780), "dark", True), ("phone-light", (390, 780), "light", True)):
        ctx, m = page(*size, scheme, phone)
        press = (lambda x: x.tap()) if phone else (lambda x: x.click())
        if phone:
            sidebar(m)
            place = m.locator("dialog.drawer .limits")
            press(place.locator("summary", has_text="Codex"))
        else:
            place = m.locator("nav .limits")
            press(place.locator("summary", has_text="Codex"))
        expect(place.locator("details", has_text="Claude").get_by_role("button", name="Use reset")).to_have_count(0)
        codex = place.locator("details", has_text="Codex")
        expect(codex).to_contain_text("2 saved resets, first expires")
        codex.scroll_into_view_if_needed()
        time.sleep(0.4)
        m.screenshot(path=f"resets-list-{name}.png")
        # The longest name with a count beside it keeps its number inside the line
        spills = place.locator("summary").evaluate_all("all => all.filter(s => [...s.querySelectorAll('*')].some(e => e.getBoundingClientRect().right > s.getBoundingClientRect().right - 4)).map(s => s.textContent)")
        assert not spills, spills
        press(codex.get_by_role("button", name="Use reset"))
        ask = m.get_by_role("dialog", name="Use a saved reset?")
        expect(ask).to_contain_text("Resets your Codex usage limits")
        expect(ask.get_by_role("radio")).to_have_count(0)
        assert not asked, "nothing is used by opening the question"
        time.sleep(0.4)
        m.screenshot(path=f"resets-ask-{name}.png")
        box = ask.bounding_box()
        assert box["x"] >= 0 and box["x"] + box["width"] <= size[0] and box["y"] + box["height"] <= size[1], box
        # Enter does not use it, and neither does a press outside
        m.keyboard.press("Enter")
        if not phone:
            expect(ask).to_be_hidden()
        else:
            m.touchscreen.tap(200, 20)
            expect(ask).to_be_hidden()
        press(place.locator("details", has_text="Antigravity").get_by_role("button", name="Use reset"))
        expect(ask).to_contain_text("Not affected")
        expect(ask).to_contain_text("No limit reached yet")
        expect(ask.get_by_role("radio", name="Weekly reset")).to_be_disabled()
        expect(ask).to_contain_text("Not enough of the limit is used up yet")
        time.sleep(0.4)
        m.screenshot(path=f"resets-kinds-{name}.png")
        press(ask.get_by_role("button", name="Cancel"))
        assert not asked
        ctx.close()
    print("ok controls: saved resets, shown and asked about on four screens", flush=True)

    ctx, m = page(1440, 900, "dark")
    m.locator("nav .limits summary", has_text="Codex").click()
    use_one = m.locator("nav .limits details", has_text="Codex").get_by_role("button", name="Use reset")
    ask = m.get_by_role("dialog", name="Use a saved reset?")
    go = ask.get_by_role("button", name="Use reset")
    said = lambda text: expect(m.get_by_text(text)).to_be_visible()

    # The answer gets lost, twice: the same use is asked for again
    unknown = {"code": "outcome_unknown", "message": "the reset may have been used", "duplicateRisk": True}
    answers += [(None, None), (502, unknown), (200, {"outcome": "reset", "resets": {"available": 1}})]
    use_one.click()
    go.click()
    said("limits reset, 1 saved reset left")
    expect(ask).to_be_hidden()
    assert [a[0] for a in asked] == ["usage/codex/reset"] * 3, asked
    assert len({a[1]["operationId"] for a in asked}) == 1, asked
    assert asked[0][1]["available"] == 2 and asked[0][1]["id"] == "c1", asked

    # Another use has another name
    first = asked[0][1]["operationId"]
    asked.clear()
    for outcome, text in (("nothingToReset", "No reset was used"), ("noneLeft", "no saved resets left")):
        answers.append((200, {"outcome": outcome}))
        use_one.click()
        go.click()
        said(text)
    assert len({first, *(a[1]["operationId"] for a in asked)}) == 3, asked

    # Refused: it says so, and stays open
    asked.clear()
    answers.append((409, {"code": "resets_changed", "message": "changed", "duplicateRisk": False}))
    use_one.click()
    go.click()
    expect(ask.get_by_role("alert")).to_contain_text("None was used")
    m.screenshot(path="resets-changed.png")
    answers.append((409, {"code": "reset_refused", "message": "the Codex app-server is not connected", "duplicateRisk": False}))
    go.click()
    expect(ask.get_by_role("alert")).to_contain_text("not connected")
    assert asked[0][1]["operationId"] != asked[1][1]["operationId"], asked

    # A try that got no answer may have used one: nothing claims otherwise
    asked.clear()
    answers += [(502, unknown), (409, {"code": "resets_changed", "message": "changed", "duplicateRisk": False})]
    go.click()
    expect(ask.get_by_role("alert")).to_contain_text("one may already have been used")
    # Refused after one: it stays the same use
    answers += [(502, unknown), (409, {"code": "reset_refused", "message": "no Codex app-server is connected", "duplicateRisk": False})]
    go.click()
    expect(ask.get_by_role("alert")).to_contain_text("No Codex app-server")
    answers.append((200, {"outcome": "nothingToReset"}))
    ask.get_by_role("button", name="Retry").click()
    expect(ask).to_be_hidden()
    ids = [a[1]["operationId"] for a in asked]
    assert ids[0] == ids[1] != ids[2] and ids[2] == ids[3] == ids[4] and len(ids) == 5, ids
    use_one.click()

    # It never becomes known: asking again is the same use
    asked.clear()
    answers += [(502, unknown)] * 6
    go.click()
    again = ask.get_by_role("button", name="Retry")
    expect(again).to_be_visible(timeout=60000)
    expect(ask).to_contain_text("never uses a second reset")
    m.screenshot(path="resets-unknown.png")
    answers.append((200, {"outcome": "reset", "resets": {"available": 0}}))
    again.click()
    said("no saved resets left")
    assert len(asked) == 7 and len({a[1]["operationId"] for a in asked}) == 1, asked
    ctx.close()
    print("ok controls: a saved reset is used once, whatever happens to the answer", flush=True)


def controls(url):
    """Model, mode, context, usage limits and installing, against a daemon of its own."""
    from playwright.sync_api import expect, sync_playwright

    expect.set_options(timeout=20000)
    socket_path = sys.argv[3]
    errs = []

    def step(name):
        print("ok controls:", name, flush=True)

    found = []
    for _ in range(100):
        try:
            found = daemon(socket_path, "GET", "/v1/sessions")["sessions"]
        except OSError:
            pass
        if found:
            break
        time.sleep(0.2)

    def idle():
        """For a second: the daemon may not have noticed yet what was written last."""
        quiet = 0
        for _ in range(300):
            quiet = 0 if daemon(socket_path, "GET", "/v1/sessions")["sessions"][0].get("state") == "working" else quiet + 1
            if quiet > 5:
                return
            time.sleep(0.2)
        raise AssertionError("still working")

    now = int(time.time())
    status = {
        "context_window": {"used_percentage": 42, "context_window_size": 200000},
        "rate_limits": {
            "five_hour": {"used_percentage": 12, "resets_at": now + 3600},
            "seven_day": {"used_percentage": 81, "resets_at": now + 2 * 86400},
        },
        "effort": {"level": "high"},
        "cost": {"total_cost_usd": 0.42},
    }
    daemon(socket_path, "POST", "/v1/statusline", {"pane_id": found[0]["paneId"], "status": status})
    # The other account's numbers are fetched once somebody asked
    for _ in range(100):
        if len(daemon(socket_path, "GET", "/v1/usage")["usage"]) == 2:
            break
        time.sleep(0.2)

    with sync_playwright() as p:
        b = p.chromium.launch()
        c = b.new_context(viewport={"width": 1280, "height": 860}, color_scheme="dark")
        g = c.new_page()
        # The browser logs a refused switch and the refused POST on its own
        g.on("console", lambda m: errs.append(f"{m.text} {m.location.get('url')}") if m.type == "error" and not re.search("40[459]", m.text) else None)
        g.on("pageerror", lambda e: errs.append(str(e)))

        def shot(name):
            time.sleep(0.6)
            g.screenshot(path=name)

        g.goto(url)
        # Beside the page they are in the list too, and fold there
        beside = g.locator("nav .limits")
        expect(beside.locator("summary").first).to_be_visible()
        shot("controls-sidebar-usage.png")
        low, foot = beside.bounding_box(), g.locator("nav footer").bounding_box()
        assert 0 <= foot["y"] - low["y"] - low["height"] < 24, (low, foot)
        beside.get_by_role("button", name="Usage").click()
        expect(beside.locator("summary").first).to_be_hidden()
        beside.get_by_role("button", name="Usage").click()
        expect(beside.locator("summary").first).to_be_visible()
        cards = g.locator("main").get_by_role("region", name="Usage limits")
        expect(cards).to_contain_text("81%")
        expect(cards).to_contain_text("93%")
        expect(cards.locator("article")).to_have_count(2)
        shot("controls-board.png")
        step("usage on the start page")

        # As the agent does it in its pane
        topic = lambda *words: subprocess.run([os.environ["HARNESS"], "topic", "--socket", socket_path, "--pane", found[0]["paneId"], *words], capture_output=True, text=True, check=True).stdout.strip()
        first = g.locator("nav a.row").first
        before = first.locator(".title").inner_text()
        topic("Fallback for the web UI")
        expect(first.locator(".title")).to_have_text("Fallback for the web UI")
        assert topic() == "Fallback for the web UI"
        shot("controls-topic.png")
        first.click()
        name = g.locator("article header h2")
        expect(name).to_contain_text("Fallback for the web UI")
        # The user's own name outranks it
        name.locator("button").first.click()
        manage = g.get_by_role("dialog", name="Manage conversation")
        rename = lambda: manage.get_by_role("button", name="Rename").click()
        rename()
        manage.get_by_label("Name", exact=True).fill("Mine")
        manage.get_by_role("button", name="Save").click()
        expect(name).to_contain_text("Mine")
        topic("Something else")
        assert topic() == "Something else"
        expect(name).to_contain_text("Mine")
        rename()
        manage.get_by_role("button", name="Use agent's title").click()
        expect(name).to_contain_text("Something else")
        manage.get_by_role("button", name="Close", exact=True).click()
        topic("--clear")
        expect(name).to_contain_text(before)
        step("the topic the agent gave is the title")
        bar = g.get_by_role("group", name="Agent settings")
        model = bar.locator(".model")
        expect(model).to_contain_text("Test 1")
        # The mode is in the conversation's dialog only
        expect(bar).not_to_contain_text("Default")
        mode = manage.locator(".picks button", has_text=re.compile("Mode(?!l)"))
        open_manage = lambda: g.locator("article header .window").click()
        close_manage = lambda: manage.get_by_role("button", name="Close", exact=True).click()
        expect(bar).to_contain_text("high", ignore_case=True)
        expect(bar).to_contain_text("42%")
        expect(bar).to_contain_text("81%")
        # In the prompt box unless one chose the flat one, which has them below it
        expect(g.locator(".pill.tall .controls")).to_have_count(1)
        shot("controls-chat.png")
        g.get_by_role("button", name="Settings").click()
        look = g.get_by_role("dialog", name="Settings")
        settings_part(look, "Prompt box")
        look.locator(".styles label", has_text="Compact").click()
        look.get_by_role("button", name="Close", exact=True).click()
        expect(g.locator(".pill.tall, .pill .controls")).to_have_count(0)
        expect(bar).to_contain_text("81%")
        expect(bar).not_to_contain_text("Default")
        shot("controls-chat-compact.png")
        g.get_by_role("button", name="Settings").click()
        settings_part(look, "Prompt box")
        look.locator(".styles label", has_text="Traditional").click()
        look.get_by_role("button", name="Close", exact=True).click()
        expect(g.locator(".pill.tall .controls")).to_have_count(1)
        step("shown in the conversation, with both prompt boxes")

        bar.get_by_role("button", name="Context and usage limits").click()
        sheet = g.get_by_role("dialog", name="Context and limits")
        expect(sheet).to_contain_text("$0.42")
        expect(sheet).to_contain_text("Week")
        shot("controls-usage.png")
        g.keyboard.press("Escape")
        expect(sheet).to_have_count(0)

        open_manage()
        expect(mode).to_contain_text("Default")
        mode.click()
        sheet = g.get_by_role("dialog", name="Permission mode")
        shot("controls-mode.png")
        sheet.get_by_role("button", name="Plan").click()
        expect(sheet).to_have_count(0)
        expect(mode).to_contain_text("Plan")
        step("mode switched")
        mode.click()
        sheet.get_by_role("button", name="Bypass").click()
        expect(sheet.get_by_role("alert")).to_contain_text("not in this session's Shift-Tab cycle")
        shot("controls-refused.png")
        sheet.get_by_role("button", name="Close", exact=True).click()
        expect(sheet).to_have_count(0)
        close_manage()
        step("a refused mode says why")

        idle()
        g.keyboard.press("Control+k")
        g.get_by_role("combobox", name="Search", exact=True).fill("mode accept")
        g.keyboard.press("Enter")
        open_manage()
        expect(mode).to_contain_text("Accept edits")
        close_manage()
        step("mode from the palette")

        idle()
        g.keyboard.press("Control+k")
        g.get_by_role("combobox", name="Search", exact=True).fill("switch model")
        g.keyboard.press("Enter")
        sheet = g.get_by_role("dialog", name="Model")
        expect(sheet.locator(".rows button").first).to_be_visible()
        shot("controls-model.png")
        sheet.get_by_label("Model name").fill("opus")
        sheet.get_by_role("button", name="Switch", exact=True).click()
        expect(sheet).to_have_count(0)
        expect(model).to_contain_text("next: opus", ignore_case=True)
        box = g.get_by_label("Prompt", exact=True)
        box.fill("after the switch")
        box.press("Enter")
        expect(g.locator(".answer").last).to_contain_text("Echo: after the switch")
        expect(model).to_contain_text("opus", ignore_case=True)
        expect(model).not_to_contain_text("next")
        step("model switched, and named once the agent answers with it")

        # While it works a model is switched as well, a mode is not
        def working(ws):
            server = ws.connect_to_server()
            read = reader()

            def passed(message):
                frame = read(message)
                if frame.get("type") == "state":
                    frame["state"] = "working"
                ws.send(json.dumps(frame))

            server.on_message(passed)

        w = c.new_page()
        w.on("pageerror", lambda e: errs.append(str(e)))
        w.route_web_socket(re.compile(r"/v1/sessions/.*/ws"), working)
        w.goto(g.url)
        expect(w.locator(".busy")).to_be_visible()
        during = w.get_by_role("group", name="Agent settings")
        w.locator("article header .window").click()
        about = w.get_by_role("dialog", name="Manage conversation")
        about.locator(".picks button", has_text=re.compile("Mode(?!l)")).click()
        sheet = w.get_by_role("dialog", name="Permission mode")
        expect(sheet).to_contain_text("Available when Claude has finished")
        expect(sheet.get_by_role("button", name="Plan")).to_be_disabled()
        sheet.get_by_role("button", name="Close").click()
        about.get_by_role("button", name="Close", exact=True).click()
        during.locator(".model").click()
        sheet = w.get_by_role("dialog", name="Model")
        expect(sheet).not_to_contain_text("Available when Claude has finished")
        sheet.get_by_label("Model name").fill("sonnet")
        with w.expect_response("**/model") as switched:
            sheet.get_by_role("button", name="Switch", exact=True).click()
        assert switched.value.status == 204, switched.value.status
        expect(sheet).to_have_count(0)
        w.close()
        step("a model is switched while the agent works")

        # Its settings are read-only, so the typed command is refused and the slider does it, for this session
        g.route("**/v1/agents", lambda route: route.fulfill(json={"agents": [{"id": "claude", "kind": "claude", "label": "Claude",
            "models": [{"id": m, "label": m, "efforts": ["low", "medium", "high", "xhigh"]} for m in ("claude-test-1", "opus", "sonnet")]}]}))
        idle()
        g.reload()
        effort = bar.locator(".effort")

        def slide(level, at):
            effort.click()
            picker = g.get_by_role("dialog", name="Effort")
            picker.get_by_role("slider").fill(str(at))
            with g.expect_response("**/effort") as switched:
                picker.get_by_role("button", name=f"Switch to {level}").click()
            assert switched.value.status == 204, (switched.value.status, switched.value.text())
            expect(picker).to_have_count(0)
            assert (pathlib.Path(socket_path).parent / "effort").read_text() == f"{level} for this session\n"

        def reports(level):
            status["effort"]["level"] = level
            daemon(socket_path, "POST", "/v1/statusline", {"pane_id": found[0]["paneId"], "status": status})

        slide("low", 0)
        expect(effort).to_contain_text("next: Low")
        shot("controls-effort-next.png")
        reports("low")
        expect(effort).to_have_text("Low")
        step("an effort that Claude cannot save is set for the session")
        # The agent goes on as before, whatever it said: the label does not stay for ever
        slide("medium", 1)
        expect(effort).to_contain_text("next: Medium")
        # The turn that it came in does not count
        idle()
        box = g.get_by_label("Prompt", exact=True)
        box.fill("still at the old one")
        box.press("Enter")
        expect(g.locator(".answer").last).to_contain_text("Echo: still at the old one")
        expect(g.get_by_text("Couldn't switch to Medium: the agent still uses Low.")).to_be_visible(timeout=60000)
        expect(effort).to_have_text("Low")
        reports("high")
        expect(effort).to_have_text("High")
        g.unroute("**/v1/agents")
        step("a switch that never shows is given up, and says so")

        assert g.evaluate("fetch('/v1/usage', {method: 'POST'}).then(r => r.status)") in (404, 405)
        # The daemon has no way to use one of Claude's, and says so
        refused = g.evaluate("""fetch('/v1/usage/claude/reset', {method: 'POST', headers: {'Content-Type': 'application/json'},
            body: JSON.stringify({operationId: 'e2e-1', available: 1})}).then(async r => [r.status, (await r.json()).code])""")
        assert refused == [409, "unsupported"], refused

        g.set_viewport_size({"width": 390, "height": 780})
        shot("controls-phone.png")
        assert g.evaluate("document.documentElement.scrollWidth<=innerWidth")
        model.click()
        shot("controls-phone-model.png")
        g.keyboard.press("Escape")
        g.locator("article header .window").click()
        manage = g.get_by_role("dialog", name="Manage conversation")
        used = manage.get_by_role("region", name="Statistics").get_by_role("group", name="Usage limits")
        expect(used).to_contain_text("81%")
        expect(manage.locator("dl div", has_text="Context")).to_contain_text("42%")
        # Each on one line, side by side, once the sheet is up
        time.sleep(0.6)
        picks = [p.bounding_box() for p in manage.locator(".picks button").all()]
        assert len({round(p["y"]) for p in picks}) == 1 and max(p["height"] for p in picks) < 66, picks
        shot("controls-phone-manage.png")
        manage.get_by_role("button", name="Close", exact=True).click()
        limits = sidebar(g).get_by_role("region", name="Usage limits")
        limits.scroll_into_view_if_needed()
        expect(limits).to_be_visible()
        shot("controls-phone-limits.png")
        first = limits.locator("details").first
        assert first.bounding_box()["height"] <= 44, first.bounding_box()
        first.locator("summary").click()
        # A tap unfolds all of them
        for one in limits.locator("details").all():
            expect(one.get_by_role("meter").last).to_be_visible()
        shot("controls-phone-list.png")
        g.keyboard.press("Escape")
        phone_list(b, url, errs)
        saved_resets(b, url, errs)
        step("phone: usage as bars, and a new conversation from an account")
        assert g.evaluate("document.documentElement.scrollWidth<=innerWidth")
        g.set_viewport_size({"width": 1280, "height": 860})
        g.emulate_media(color_scheme="light")
        g.locator("nav a.row").first.click()
        shot("controls-light.png")

        # At a limit: the way to a saved reset is right there, or to the terminal that knows of one
        def hook(**event):
            daemon(socket_path, "POST", "/v1/hook", {"pane_id": found[0]["paneId"], "event": {
                "session_id": found[0]["id"].split(":", 1)[1], "transcript_path": found[0]["transcriptPath"], **event}})

        hook(hook_event_name="StopFailure", error="rate_limit")
        hit = g.locator("footer").get_by_role("status").filter(has_text="Limit reached")
        expect(hit).to_be_visible()
        expect(g.locator("footer").get_by_role("link", name="/limit-reset")).to_have_attribute("href", re.compile("^#/t/"))
        shot("resets-limit-claude.png")
        for name, size in (("desk", (1280, 860)), ("phone", (390, 780))):
            m = b.new_context(viewport={"width": size[0], "height": size[1]}, color_scheme="dark").new_page()
            m.on("pageerror", lambda e: errs.append(str(e)))
            m.route("**/v1/usage", lambda r: r.fulfill(json={"usage": [{"agentId": found[0].get("agentId", "claude"), "primaryPercent": 100, "resets": {"available": 1}}]}))
            m.goto(g.url)
            expect(m.locator("footer").get_by_role("status").filter(has_text="Limit reached")).to_be_visible()
            use = m.locator("footer").get_by_role("button", name="Use a saved reset")
            area, told = use.bounding_box(), m.locator("footer").get_by_role("status").filter(has_text="Limit reached").bounding_box()
            assert area["x"] + area["width"] <= size[0] - 8 and told["x"] + told["width"] <= area["x"], (told, area)
            use.click()
            ask = m.get_by_role("dialog", name="Use a saved reset?")
            expect(ask).to_contain_text("Not specified by the agent")
            expect(ask).to_contain_text("None")
            ask.get_by_role("button", name="Cancel").click()
            assert m.evaluate("document.documentElement.scrollWidth<=innerWidth")
            time.sleep(0.4)
            m.screenshot(path=f"resets-limit-{name}.png")
            m.context.close()
        hook(hook_event_name="UserPromptSubmit", prompt="go on")
        expect(hit).to_be_hidden()
        hook(hook_event_name="Stop")
        step("a saved reset beside a limit that is reached")
        g.goto(url)
        expect(cards).to_contain_text("81%")
        shot("controls-board-light.png")

        manifest = g.evaluate("fetch('/app.webmanifest').then(async r => ({type: r.headers.get('content-type'), body: await r.json()}))")
        assert manifest["type"] == "application/manifest+json", manifest["type"]
        for icon in manifest["body"]["icons"]:
            got = g.evaluate("async src => { const r = await fetch(src); return [r.status, r.headers.get('content-type')] }", icon["src"])
            assert got == [200, icon["type"]], (icon, got)
        cdp = c.new_cdp_session(g)
        found = cdp.send("Page.getInstallabilityErrors")["installabilityErrors"]
        print("installability:", found)
        # Playwright's contexts are private ones, which install nothing
        assert not [e for e in found if e["errorId"] != "in-incognito"], found
        step("installable")

        g.goto(url)
        kept = """async () => {
            const names = (await (await caches.open('shell')).keys()).map((r) => new URL(r.url).pathname)
            return names.includes('/') && names.some((n) => n.endsWith('.js')) && names.some((n) => n.endsWith('.woff2')) && names
        }"""
        g.wait_for_function(kept)
        names = g.evaluate(kept)
        assert all(n in ("/", "/logo.svg") or n.startswith("/assets/") for n in names), names
        c.grant_permissions(["notifications"], origin=url.rstrip("/"))
        n = c.new_page()
        n.on("pageerror", lambda e: errs.append(str(e)))
        streams = []
        crowd = many()
        n.route_web_socket(re.compile("/v1/events"), lambda ws: (streams.append(ws), ws.send(json.dumps(crowd))))
        n.goto(url)
        expect(n.locator("nav a.row")).not_to_have_count(0)
        n.get_by_role("button", name="Notifications").click()
        expect(n.locator(".toasts")).to_contain_text("Notifications on")
        n.evaluate("Object.defineProperty(document, 'hidden', { get: () => true })")
        # A headless browser shows none and takes its permission back, so the call is what can be seen
        n.evaluate("""() => {
            Object.defineProperty(Notification, 'permission', { get: () => 'granted' })
            window.notes = []
            ServiceWorkerRegistration.prototype.showNotification = async (title, { data }) => void notes.push([title, data.id])
        }""")
        asks = {**crowd["sessions"][3], "state": "waiting", "since": time.time()}
        streams[0].send(json.dumps({"type": "session.updated", "session": asks}))
        for _ in range(50):
            if n.evaluate("window.notes.length"):
                break
            time.sleep(0.1)
        assert n.evaluate("window.notes") == [[asks["title"], asks["id"]]], n.evaluate("window.notes")
        # What the service worker says after a click on it
        n.evaluate("id => navigator.serviceWorker.dispatchEvent(new MessageEvent('message', { data: { open: id } }))", asks["id"])
        n.wait_for_url(re.compile(r"#/s/x%3A3$"))
        n.close()
        step("notification from the service worker")
        lost = len(errs)
        c.set_offline(True)
        g.reload()
        # With the list as it was
        expect(g.locator("nav .lost")).to_contain_text("No connection. Last update")
        expect(g.locator("nav a.row")).not_to_have_count(0)
        assert g.evaluate("fetch('/v1/health').then(() => false, () => true)")
        shot("controls-offline.png")
        # In a conversation too, where it cannot be missed: a banner above the messages
        before = g.evaluate("location.hash")
        g.locator("nav a.row").first.click()
        banner = g.locator("article > .away-banner")
        expect(banner).to_contain_text("No connection.")
        above, below = banner.bounding_box(), g.locator("article .scroll").bounding_box()
        assert above["width"] >= below["width"] - 1 and above["y"] + above["height"] <= below["y"] + 1, (above, below)
        shot("chat-offline.png")
        g.set_viewport_size({"width": 390, "height": 780})
        shot("chat-offline-phone.png")
        g.set_viewport_size({"width": 1280, "height": 860})
        c.set_offline(False)
        expect(banner).to_have_count(0)
        g.evaluate("(hash) => { location.hash = hash }", before)
        # The browser's own words about the network that was gone
        errs[lost:] = [e for e in errs[lost:] if "ERR_INTERNET_DISCONNECTED" not in e]
        expect(g.locator("nav a.row")).not_to_have_count(0)
        step("starts offline, and comes back")

        # As the system does it for the installed app: a POST that only the service worker sees
        share = """async (kind) => { const form = new FormData(); if (kind !== 'passage') form.append('title', 'Seen'); form.append('text', { text: 'see https://example.org', passage: 'One\\nTwo' }[kind] ?? '')
            if (kind === 'image') { const c = new OffscreenCanvas(40, 30); c.getContext('2d').fillRect(0, 0, 40, 30); form.append('files', new File([await c.convertToBlob()], 'Schöner Schirm.png', { type: 'image/png' })) }
            return (await fetch('/share', { method: 'POST', body: form })).redirected }"""
        p1 = c.new_page()
        p1.on("pageerror", lambda e: errs.append(str(e)))
        p1.set_viewport_size({"width": 390, "height": 780})
        p1.goto(url)
        p1.wait_for_function("!!navigator.serviceWorker.controller")
        assert p1.evaluate(share, "image")
        p1.reload()
        sheet = p1.get_by_role("dialog", name="Add to conversation")
        expect(sheet).to_contain_text("Schöner Schirm.png")
        expect(sheet.locator(".talks button")).not_to_have_count(0)
        time.sleep(0.5)
        p1.screenshot(path="controls-share.png")
        sheet.locator(".talks button").first.click()
        expect(sheet).to_have_count(0)
        expect(p1.locator("footer li.done")).to_contain_text("Schöner Schirm.png")
        assert not p1.evaluate("caches.has('shared')"), "nothing stays behind"
        picked = p1.url
        p1.goto(url)
        p1.evaluate(share, "text")
        p1.reload()
        sheet.get_by_role("button", name="Close", exact=True).click()
        p1.wait_for_function("caches.has('shared').then(has => !has)")
        p1.evaluate(share, "text")
        p1.reload()
        sheet.locator(".talks button").first.click()
        assert p1.url == picked, "the one that was open last comes first"
        expect(p1.locator("footer .prompt-field")).to_have_value("Seen\nsee https://example.org")
        # Text without a link is something to answer
        p1.evaluate(share, "passage")
        p1.reload()
        expect(sheet.get_by_role("checkbox", name="Add as quote")).to_be_checked()
        time.sleep(0.5)
        p1.screenshot(path="controls-share-text.png")
        sheet.locator(".talks button").first.click()
        expect(p1.locator("footer .prompt-field")).to_have_value("Seen\nsee https://example.org\n\n> One\n> Two\n\n")
        p1.close()
        step("shared from another app")
        print("console errors:", errs)
        b.close()
        sys.exit(bool(errs))


BUILD = """#!/bin/sh
seq -f 'test case_%g ... ok' 6000
printf '\\033[1;32mok\\033[0m \\033[38;5;208mwarning\\033[0m: \\033[38;2;120;170;255mtruecolor\\033[0m \\033[7m inverse \\033[0m \\033[41m on red \\033[0m\\n'
printf '<img src=x onerror="window.pwned=1">\\n'
n=0
while :; do n=$((n+1)); printf 'tick %s\\n' $n; sleep 0.4; done
"""

AGAIN = """#!/bin/sh
n=0
while :; do
  clear; n=$((n+1)); sleep 1
  for i in $(seq -w 40); do printf '├─ row %s round %s ─────────────────────────────┤\\n' $i $n; done
  sleep 4
done
"""


def panels(url):
    """Panels opened with the real CLI in a tmux of their own."""
    import subprocess

    from playwright.sync_api import expect, sync_playwright

    expect.set_options(timeout=20000)
    home, cli, gateway = pathlib.Path(sys.argv[3]), sys.argv[4], sys.argv[5:]
    work = home / "work"
    errs = []
    assert os.environ["TMUX"].startswith(str(home)), "never the user's tmux"

    def step(name):
        print("ok panels:", name, flush=True)

    def run(*args, **more):
        return subprocess.run(args, cwd=work, check=True, capture_output=True, text=True, **more).stdout.strip()

    agent = run("tmux", "list-panes", "-a", "-F", "#{pane_id}")
    far = os.environ["FAR"]

    def panel(*args):
        return run(cli, "panel", *args, env={**os.environ, "TMUX_PANE": agent})

    git = ["git", "-c", "user.name=t", "-c", "user.email=t@example.org"]
    source = "".join(f"fn f{i}() -> u32 {{\n    {i} // number {i}\n}}\n" for i in range(60))
    (work / "lib.rs").write_text(source)
    run(*git, "init", "-q")
    run(*git, "add", "lib.rs")
    run(*git, "commit", "-qm", "one")
    (work / "lib.rs").write_text(source.replace("    7 //", "    700 //").replace("    40 //", "    4000 //"))
    (work / "chart.png").write_bytes(base64.b64decode(picture(900, 500, (70, 160, 120))["source"]["data"]))
    (work / "build.sh").write_text(BUILD)

    with sync_playwright() as p:
        b = p.chromium.launch()
        g = b.new_page(viewport={"width": 1280, "height": 860}, color_scheme="dark")
        g.on("pageerror", lambda e: errs.append(str(e)))
        g.on("console", lambda m: errs.append(f"{m.text} {m.location.get('url')}") if "Content Security Policy" in m.text else None)

        def shot(name):
            time.sleep(0.7)
            g.screenshot(path=name)

        g.goto(url)
        g.locator("nav a.row[href^='#/s/claude']").click()
        expect(g.locator(".answer").last).to_contain_text("What changed")

        panel("progress", "--title", "Deploy", "--steps", "Fetch sources", "Run the tests", "Build the image", "Roll out")
        button = background(g)
        drawer = g.locator("section.drawer")
        lines = drawer.locator("li:has(.label)")

        def go_to(title, page=g):
            """Goes to a panel by way of the list."""
            shown = page.locator("section.drawer")
            if shown.count():
                back = shown.get_by_role("button", name="All panels and tasks")
                if back.count():
                    back.click()
            else:
                background(page).click()
            shown.locator("li button", has_text=title).click()
            expect(shown.locator("header h3")).to_contain_text(title)

        expect(button).to_have_accessible_name(re.compile("step 1 of 4"))
        expect(button.locator(".bar i")).to_have_count(4)
        time.sleep(1.2)
        panel("progress", "next")
        expect(button).to_have_accessible_name(re.compile("step 2 of 4"))
        expect(button.locator(".bar i.past")).to_have_count(1)
        # The only one there is opens at once
        button.click()
        expect(drawer).to_contain_text("Run the tests")
        button.click()
        expect(drawer).to_have_count(0)
        step("progress in the header")

        panel("diff")
        panel("open", "--title", "cargo test", "--", "sh", str(work / "build.sh"))
        panel("image", "chart.png")
        panel("file", "lib.rs:100")
        expect(button).to_have_accessible_name(re.compile("2 running"))
        button.click()
        expect(lines).to_have_count(5)
        expect(lines.locator(".label", has_text="cargo test")).to_be_visible()
        order = lines.locator(".label").all_inner_texts()
        assert set(order[:2]) == {"Deploy", "cargo test"}, ("what runs comes first", order)
        expect(lines.filter(has_text="Deploy")).to_contain_text("Run the tests")
        shot("panels-list.png")
        step("five panels in one list")

        go_to("cargo test")
        log = drawer.get_by_role("log")
        expect(log).to_contain_text("case_6000 ... ok")
        expect(log).to_contain_text("tick 3")
        rows = log.locator(".lines > div")
        assert rows.count() > 4900, rows.count()
        assert log.locator("img").count() == 0 and g.evaluate("window.pwned") is None
        below = lambda: log.evaluate("e=>e.scrollHeight-e.scrollTop-e.clientHeight")
        time.sleep(1)
        assert below() < 24, below()
        beside = drawer.evaluate("e=>e.getBoundingClientRect().left > document.querySelector('.scroll').getBoundingClientRect().left + 100")
        assert beside, "the drawer belongs beside the conversation on a wide screen"
        for look in [".f2.bold", ".inverse", ".b1"]:
            assert log.locator(look).count() == 1, look
        assert log.locator("span[style]").count() == 2, "256 and true colour"
        shot("panels-log.png")
        log.evaluate("e=>e.scrollTop=0")
        expect(drawer.get_by_role("button", name="Follow")).to_be_visible()
        shot("panels-log-top.png")
        time.sleep(1.5)
        assert log.evaluate("e=>e.scrollTop") < 200, "stays where one reads"
        drawer.get_by_role("button", name="Follow").click()
        time.sleep(0.8)
        assert below() < 24, below()
        step("log: live, long, inert, stays at its end")

        width = lambda: drawer.evaluate("e=>e.getBoundingClientRect().width")
        was = width()
        handle = drawer.get_by_role("separator")
        handle.focus()
        g.keyboard.press("ArrowLeft")
        g.keyboard.press("ArrowLeft")
        assert width() > was + 40, (was, width())
        box = handle.bounding_box()
        g.mouse.move(box["x"] + 4, box["y"] + 200)
        g.mouse.down()
        g.mouse.move(box["x"] + 150, box["y"] + 200, steps=5)
        g.mouse.up()
        assert width() < was, (was, width())
        kept = g.evaluate("localStorage.getItem('panel:width')")
        assert kept and int(kept) < 46, kept
        g.keyboard.press("ArrowLeft")
        step("resized by keys and pointer")

        subprocess.run(["pkill", "-f", f"^[^ ]*/tmux-harness-web .*{home}/w.sock"], check=True)
        expect(drawer).to_contain_text("Reconnecting")
        back = subprocess.Popen(gateway)
        try:
            expect(drawer).not_to_contain_text("Reconnecting")
            last = int(re.findall(r"tick (\d+)", log.inner_text())[-1])
            expect(log).to_contain_text(f"tick {last + 3}")
            step("stream reconnects")

            go_to("Deploy")
            expect(drawer).to_contain_text("Step 2 of 4")
            time.sleep(1)
            panel("progress", "next")
            expect(drawer).to_contain_text("Step 3 of 4")
            expect(drawer).to_contain_text("left")
            shot("panels-progress.png")

            go_to("git diff")
            expect(drawer.locator("header")).to_contain_text("+2 −2")
            expect(drawer.locator(".plus", has_text="700")).to_be_visible()
            shot("panels-diff.png")
            go_to("lib.rs")
            expect(drawer.locator("header")).to_contain_text("line 100")
            expect(drawer.locator(".mark")).to_be_in_viewport()
            assert drawer.locator(".hljs-keyword").count() > 0
            shot("panels-file.png")
            go_to("chart.png")
            image = drawer.locator(".picture img")
            expect(image).to_be_visible()
            expect(image).to_have_js_property("naturalWidth", 900)
            shot("panels-image.png")
            drawer.locator(".picture").click()
            viewer = g.get_by_role("dialog", name="Images")
            expect(viewer).to_be_visible()
            g.keyboard.press("Escape")
            expect(viewer).to_have_count(0)
            expect(drawer).to_be_visible()
            drawer.locator(".picture").focus()
            g.keyboard.press("Escape")
            expect(drawer).to_have_count(0)
            expect(button).to_be_focused()
            step("diff, file, image; Escape hides")

            g.set_viewport_size({"width": 390, "height": 780})
            go_to("Deploy")
            shot("panels-phone-progress.png")
            go_to("cargo test")
            expect(log).to_contain_text("tick")
            time.sleep(0.4)
            # A sheet over the conversation, behind which nothing takes the keyboard
            area = drawer.bounding_box()
            assert abs(area["y"] + area["height"] - 780) <= 1 and 390 < area["height"] < 600, area
            assert g.evaluate("[...document.querySelectorAll('article > footer, article > header')].every(e => e.inert)")
            shot("panels-phone-log.png")
            go_to("git diff")
            expect(drawer.locator(".plus").first).to_be_visible()
            shot("panels-phone-diff.png")
            assert g.evaluate("document.documentElement.scrollWidth<=innerWidth")
            here = g.url
            g.go_back()
            expect(drawer).to_have_count(0)
            assert g.url == here, "back closed the panel only"
            assert not g.evaluate("document.querySelector('article > footer').inert")
            go_to("git diff")
            wide = lambda: drawer.locator("pre.diff").evaluate("e=>e.scrollWidth-e.clientWidth")
            fold = drawer.get_by_role("button", name="Wrap lines")
            expect(drawer.locator(".plus").first).to_be_visible()
            if fold.get_attribute("aria-pressed") != "true":
                fold.click()
            assert wide() <= 0, wide()
            shot("panels-phone-wrap.png")
            # A press beside it hides it
            g.mouse.click(200, 30)
            expect(drawer).to_have_count(0)
            # Each open panel has an entry of its own, and leaves none behind
            overview(g)
            # The other host has one of the same id
            row = g.locator("nav.phone a[href^='#/s/claude']")
            expect(row).to_be_visible()
            before = g.evaluate("history.length")
            for _ in range(2):
                row.click()
                go_to("git diff")
                expect(drawer.locator(".plus").first).to_be_visible()
                g.go_back()
                expect(drawer).to_have_count(0)
                overview(g)
                expect(row).to_be_visible()
                assert g.evaluate("location.hash") in ("", "#/"), g.url
            assert g.evaluate("history.length") <= before + 2, "back does not pile up entries"
            row.click()
            expect(button).to_be_visible()
            step("back from an open panel, and to the start page")
            touch = b.new_context(viewport={"width": 390, "height": 780}, has_touch=True, is_mobile=True, color_scheme="dark")
            m = touch.new_page()
            m.on("pageerror", lambda e: errs.append(str(e)))
            m.goto(g.url)
            finger = touch.new_cdp_session(m)
            sheet = m.locator("section.drawer")

            def pull(grip, dy, ms, hold=False):
                """The times are told, not taken: a busy machine sends late."""
                time.sleep(0.6)
                at = grip.bounding_box()
                x, y = at["x"] + min(at["width"] / 2, 120), at["y"] + at["height"] / 2
                start = time.time()

                def touch_at(kind, part):
                    points = [] if kind == "touchEnd" else [{"x": x, "y": y + dy * part}]
                    finger.send("Input.dispatchTouchEvent", {"type": kind, "touchPoints": points, "timestamp": start + ms * part / 1000})

                touch_at("touchStart", 0)
                for i in range(1, 9):
                    touch_at("touchMove", i / 8)
                if hold:
                    m.screenshot(path="panels-phone-pulled.png")
                touch_at("touchEnd", 1)

            go_to("Deploy", m)
            title, bar = sheet.locator("header h3"), sheet.get_by_role("button", name=re.compile("^(Full|Half) height$"))
            expect(title).to_be_visible()
            time.sleep(0.6)
            tall = sheet.bounding_box()
            pull(title, 50, 900, hold=True)
            time.sleep(0.4)
            assert sheet.bounding_box() == tall, ("springs back", tall, sheet.bounding_box())
            # Slowly past the middle of its half height
            pull(title, 240, 1000)
            expect(sheet).to_have_count(0)
            go_to("Deploy", m)
            pull(title, 70, 60)
            expect(sheet).to_have_count(0)
            # A tap right after a flick only stops it, everywhere in Chrome
            time.sleep(1)
            go_to("Deploy", m)
            pull(bar, -120, 700)
            time.sleep(0.4)
            assert sheet.bounding_box()["height"] > tall["height"] + 60, ("the bar sizes it", tall, sheet.bounding_box())
            pull(bar, 100, 900)
            expect(sheet).to_have_count(1)
            # A flick: from its full height to the half, and from there away
            pull(bar, 90, 60)
            time.sleep(0.4)
            assert sheet.bounding_box() == tall, ("back to its half", tall, sheet.bounding_box())
            pull(bar, 90, 60)
            expect(sheet).to_have_count(0)
            # A tap right after a flick only stops it, everywhere in Chrome
            time.sleep(1)
            # Slowly, until less than it can have is left
            go_to("Deploy", m)
            expect(title).to_be_visible()
            pull(bar, sheet.bounding_box()["height"] - 60, 700)
            expect(sheet).to_have_count(0)
            assert m.evaluate("location.hash") == g.evaluate("location.hash")
            step("pulled down by a finger")

            # With a place of its own there is no sheet: the conversation stays in reach
            for where in ("tabs", "top"):
                m.evaluate("(w) => localStorage.setItem('panel-place', w)", where)
                m.reload()
                go_to("git diff", m)
                time.sleep(0.5)
                box, talk, foot = (m.locator(s).bounding_box() for s in ("section.drawer", "article .scroll", "article footer"))
                above, below = (box, talk) if where == "top" else (talk, box)
                assert above["y"] + above["height"] <= below["y"] + 1 and below["y"] + below["height"] <= foot["y"] + (30 if where == "top" else 1), (where, box, talk, foot)
                assert m.locator("article > header").bounding_box()["y"] < above["y"] and talk["height"] > 100, (where, talk)
                expect(m.locator(".scrim")).to_have_count(0)
                expect(m.get_by_label("Prompt", exact=True)).to_be_enabled()
                m.screenshot(path=f"panels-phone-{where}.png")
                # The others are tabs beside it
                sheet.locator(".others").get_by_role("button", name="Panel: Deploy").tap()
                expect(title).to_have_text("Deploy")
                was = sheet.bounding_box()["height"]
                pull(bar, 80 if where == "top" else -80, 600)
                time.sleep(0.4)
                assert abs(sheet.bounding_box()["height"] - was - 80) < 12, (where, was, sheet.bounding_box())
                sheet.get_by_role("button", name="Hide panel").tap()
                expect(sheet).to_have_count(0)
            touch.close()
            step("with a place of its own, below and above the conversation")
            g.emulate_media(color_scheme="light")
            go_to("Deploy")
            shot("panels-phone-light.png")
            g.set_viewport_size({"width": 1280, "height": 860})
            shot("panels-light.png")
            go_to("cargo test")
            shot("panels-light-log.png")
            g.emulate_media(color_scheme="dark")
            step("phone and light")

            drawer.get_by_role("button", name="Stop").click()
            expect(drawer.get_by_role("button", name="Confirm stop")).to_be_visible()
            shot("panels-stop.png")
            expect(drawer.locator(".outcome")).to_have_text("Running")
            drawer.get_by_role("button", name="Confirm stop").click()
            expect(drawer.locator(".outcome")).to_have_text(re.compile("Ended|Exit"))
            expect(button).to_have_accessible_name(re.compile("panel failed"))
            step("stop, asked twice")
            # Where Stop was, it takes no press at first
            gone = drawer.get_by_role("button", name="Remove")
            expect(gone).to_be_enabled()
            gone.click()
            # What is left comes next
            expect(lines).to_have_count(4)
            time.sleep(10)
            expect(lines).to_have_count(4)
            panel("close", "--kind", "all")
            expect(button).to_have_count(0)
            step("remove")

            # A command that clears its pane and prints as many lines anew, in rows wider than the phone
            (work / "again.sh").write_text(AGAIN)
            panel("open", "--title", "again", "--", "sh", str(work / "again.sh"))
            g.set_viewport_size({"width": 390, "height": 780})
            expect(button).to_be_visible()
            # The list may still be open from before
            if drawer.count():
                go_to("again")
            else:
                button.click()
            expect(rows.first).to_contain_text("row 01 round")
            expect(rows).to_have_count(40)
            round_of = lambda row: int(re.search(r"round (\d+)", row.inner_text())[1])
            g.evaluate("""() => {
              const lines = document.querySelector('section.drawer .lines')
              window.fewest = 99
              new MutationObserver(() => { fewest = Math.min(fewest, lines.childElementCount) }).observe(lines, { childList: true })
            }""")
            for _ in range(2):
                expect(rows.first).to_contain_text(f"round {round_of(rows.first) + 1} ", timeout=20000)
            assert abs(round_of(rows.first) - round_of(rows.last)) <= 1, (rows.first.inner_text(), rows.last.inner_text())
            assert g.evaluate("fewest") >= 40, ("it is not shown empty in between", g.evaluate("fewest"))
            heights = rows.evaluate_all("all => [...new Set(all.map(e => Math.round(e.getBoundingClientRect().height)))]")
            assert len(heights) == 1 and heights[0] < 24, ("each row on one line", heights)
            assert log.evaluate("e => e.scrollWidth <= e.clientWidth"), "and all of it to be seen"
            shot("panels-phone-again.png")
            g.set_viewport_size({"width": 1280, "height": 860})
            panel("close", "--kind", "all")
            expect(button).to_have_count(0)
            step("a redraw loop: fresh from top to bottom, never empty, not wrapped")

            # The same pane ids on another host
            (pathlib.Path(far) / "work/far-app/chart.png").write_bytes((work / "chart.png").read_bytes())
            env = {**os.environ, "TMUX": f"{far}/tmux-{os.getuid()}/default,0,0", "XDG_STATE_HOME": f"{far}/state"}
            env["TMUX_PANE"] = subprocess.run(["tmux", "list-panes", "-t", "main:0", "-F", "#{pane_id}"], env=env, check=True, capture_output=True, text=True).stdout.split()[0]
            run(cli, "panel", "open", "--title", "far log", "--", "sh", "-c", "echo from the other host; sleep 600", env=env)
            run(cli, "panel", "image", f"{far}/work/far-app/chart.png", env=env)
            g.locator("nav a.row[href^='#/s/far%2F']").click()
            expect(button).to_be_visible()
            go_to("far log")
            expect(log).to_contain_text("from the other host")
            go_to("chart.png")
            expect(drawer.locator(".picture img")).to_have_js_property("naturalWidth", 900)
            assert "/h/far/" in drawer.locator(".picture img").get_attribute("src")
            drawer.get_by_role("button", name="All panels and tasks").click()
            lines.filter(has_text="far log").click(button="right")
            item = g.get_by_role("menu").get_by_role("menuitem")
            item.filter(has_text="Remove").click()
            item.filter(has_text="Confirm stop and remove").click()
            expect(lines).to_have_count(1)
            run(cli, "panel", "close", "--kind", "all", env=env)
            expect(button).to_have_count(0)
            step("on another host")
        finally:
            back.terminate()
        print("page errors:", errs)
        b.close()
        sys.exit(bool(errs))


def menus(url):
    """The context menus: pointer, keys and a long press."""
    import subprocess

    from playwright.sync_api import expect, sync_playwright

    expect.set_options(timeout=20000)
    home, cli = pathlib.Path(sys.argv[3]), sys.argv[4]
    assert os.environ["TMUX"].startswith(str(home)), "never the user's tmux"
    errs = []
    agent = subprocess.run(
        ["tmux", "list-panes", "-a", "-F", "#{pane_id}"], check=True, capture_output=True, text=True
    ).stdout.split()[0]

    def step(name):
        print("ok menus:", name, flush=True)

    def watch(page):
        page.on("pageerror", lambda e: errs.append(str(e)))
        page.on("console", lambda m: errs.append(f"{m.text} {m.location.get('url')}") if m.type == "error" and not reopening(m) else None)

    with sync_playwright() as p:
        b = p.chromium.launch()
        c = b.new_context(viewport={"width": 1280, "height": 860}, color_scheme="dark")
        c.grant_permissions(["clipboard-read", "clipboard-write"])
        g = c.new_page()
        watch(g)

        def shot(name, page=g):
            time.sleep(0.6)
            page.screenshot(path=name)

        menu = g.get_by_role("menu")
        item = lambda name: menu.get_by_role("menuitem", name=name, exact=True)
        copied = lambda: g.evaluate("navigator.clipboard.readText()")
        # Whether the page took the right click for itself
        taken = """([node, shift]) => !node.dispatchEvent(new MouseEvent('contextmenu',
            { bubbles: true, cancelable: true, shiftKey: shift, clientX: 5, clientY: 5 }))"""

        def right(locator, **more):
            locator.click(button="right", **more)
            expect(menu).to_be_visible()
            box = g.locator("dialog.context").bounding_box()
            size = g.viewport_size
            assert box["x"] >= 0 and box["y"] >= 0, box
            assert box["x"] + box["width"] <= size["width"] + 1 and box["y"] + box["height"] <= size["height"] + 1, box

        def gone():
            expect(menu).to_have_count(0)

        g.goto(url)
        row = g.locator("nav a.row[href^='#/s/']")
        right(row)
        expect(item("Open in new tab")).to_be_visible()
        shot("menus-row.png")
        g.keyboard.press("Escape")
        gone()
        right(row)
        item("Copy working directory").click()
        gone()
        expect(g.locator(".toast")).to_contain_text("Copied")
        assert copied().endswith("/work/app")
        assert g.evaluate("location.hash") in ("", "#/")
        step("a row, copy")

        row.focus()
        g.keyboard.press("Shift+F10")
        expect(item("Open")).to_be_focused()
        g.keyboard.press("ArrowDown")
        expect(item("Open in new tab")).to_be_focused()
        g.keyboard.press("End")
        expect(item("Close conversation")).to_be_focused()
        g.keyboard.press("Home")
        g.keyboard.type("copy l")
        expect(item("Copy link")).to_be_focused()
        g.keyboard.press("Escape")
        gone()
        expect(row).to_be_focused()
        g.keyboard.press("ContextMenu")
        expect(item("Open")).to_be_focused()
        g.keyboard.press("Enter")
        expect(g.locator(".answer").last).to_contain_text("What changed")
        step("keys: open, walk, type, leave, choose")

        assert not g.locator(".answer").last.evaluate(f"(n) => ({taken})([n, true])"), "Shift gives the browser's menu"
        assert not g.get_by_label("Prompt", exact=True).evaluate(f"(n) => ({taken})([n, false])"), "fields keep theirs"
        step("Shift and fields keep the browser's menu")

        answer = g.locator(".answer").last
        right(answer.locator("table"))
        shot("menus-message.png")
        item("Copy as Markdown").click()
        assert "## What changed" in copied()
        right(answer.locator("table"))
        item("Copy as plain text").click()
        g.wait_for_timeout(200)
        assert "What changed" in copied() and "##" not in copied() and "Copy code" not in copied(), copied()
        right(answer.locator("pre code"))
        shot("menus-code.png")
        item("Copy code").click()
        g.wait_for_timeout(200)
        assert copied().strip() == "let zone = utc();", copied()
        right(answer.locator("a[href]"))
        item("Copy link address").click()
        g.wait_for_timeout(200)
        assert copied() == "https://example.org/x"
        answer.locator("li").first.select_text()
        right(answer.locator("li").first)
        item("Copy selection").click()
        g.wait_for_timeout(200)
        assert "login.rs" in copied()
        g.evaluate("getSelection().removeAllRanges()")
        step("an answer: markdown, text, code, link, selection")

        right(g.locator(".user").last)
        item("Insert into prompt").click()
        box = g.get_by_label("Prompt", exact=True)
        expect(box).to_have_value(re.compile("Why does the login test"))
        expect(box).to_be_focused()
        box.fill("")
        step("a prompt goes back into the composer")

        work = g.locator(".block > details").last
        work.locator("summary").first.click()
        tool = work.locator("details").first
        right(tool.locator("summary"))
        item("Copy output").click()
        for _ in range(50):
            if "THE END" in copied():
                break
            time.sleep(0.1)
        assert "THE END" in copied(), "the whole output, not the cut one"
        right(tool.locator("summary"))
        item("Expand").click()
        expect(tool.locator("pre.output")).to_be_visible()
        right(tool.locator("summary"))
        item("Collapse").click()
        expect(tool.locator("pre.output")).to_have_count(0)
        step("a tool step: copy, expand, collapse")

        picture_link = g.locator(".images a").first
        picture_link.scroll_into_view_if_needed()
        right(picture_link)
        shot("menus-image.png")
        with g.expect_download():
            item("Download").click()
        right(picture_link)
        item("Copy image").click()
        expect(g.locator(".toast", has_text="Image copied")).to_be_visible()
        right(picture_link)
        item("Open in viewer").click()
        viewer = g.get_by_role("dialog", name="Images")
        expect(viewer).to_be_visible()
        # Over the viewer, and only the menu goes away again
        right(viewer.locator(".stage img"))
        g.keyboard.press("Escape")
        gone()
        expect(viewer).to_be_visible()
        g.keyboard.press("Escape")
        expect(viewer).to_have_count(0)
        step("an image, in the chat and the viewer")

        g.locator("input[type=file]").set_input_files({"name": "notes.txt", "mimeType": "text/plain", "buffer": b"hi"})
        chip = g.get_by_role("listitem", name="notes.txt")
        expect(chip).to_contain_text("2 B")
        right(chip)
        item("Remove").click()
        expect(chip).to_have_count(0)
        step("an attachment")

        subprocess.run(
            [cli, "panel", "open", "--title", "ticking", "--", "sh", "-c", "sleep 60"],
            check=True, capture_output=True, env={**os.environ, "TMUX_PANE": agent},
        )
        expect(background(g)).to_have_accessible_name(re.compile("1 running"))
        # The only one opens at once
        background(g).click()
        panel = g.locator("section.drawer")
        expect(panel.locator("header")).to_contain_text("ticking")
        right(panel.locator("header h3"))
        shot("menus-panel.png")
        item("Remove").click()
        expect(item("Confirm stop and remove")).to_be_visible()
        expect(panel).to_have_count(1)
        item("Confirm stop and remove").click()
        expect(panel).to_have_count(0)
        step("a panel, closing asked twice")

        right(g.locator("article > header h2"))
        item("Permission mode").click()
        expect(g.get_by_role("dialog", name="Permission mode")).to_be_visible()
        g.get_by_role("button", name="Close", exact=True).click()
        # One that has answered is on the start page
        box.fill("on the start page")
        box.press("Enter")
        expect(g.locator(".answer").last).to_contain_text("Echo: on the start page")
        g.goto(url)
        card = g.locator("main :is(.ask, .item, .answer)")
        right(card)
        time.sleep(0.6)
        expect(g.locator("html.dragging")).to_have_count(0)
        shot("menus-card.png")
        item("Manage").click()
        manage = g.get_by_role("dialog", name="Manage conversation")
        expect(manage.get_by_role("button", name=re.compile("^Window .*Move$"))).to_be_visible()
        manage.get_by_role("button", name="Close", exact=True).click()
        right(card)
        item("Switch model").click()
        expect(g.get_by_role("dialog", name="Model")).to_be_visible()
        g.get_by_role("button", name="Close", exact=True).click()
        step("header and card: the sheets of mode and model")

        # An empty part of the board and of the sidebar
        right(g.locator("main .page > .scroll"), position={"x": 600, "y": 8})
        shot("menus-page.png")
        item("Settings").click()
        look = g.get_by_role("dialog", name="Settings")
        look.get_by_text("Light", exact=True).click()
        look.get_by_role("button", name="Close", exact=True).click()
        assert g.evaluate("document.documentElement.dataset.scheme") == "light"
        right(card)
        shot("menus-light.png")
        # A right click outside closes it and opens the one of what is there
        g.mouse.click(160, 640, button="right")
        expect(item("Turn on notifications")).to_be_visible()
        g.mouse.click(900, 40)
        gone()
        right(g.locator("main .page > .scroll"), position={"x": 600, "y": 8})
        item("New conversation").click()
        expect(g.get_by_role("dialog", name="New conversation").get_by_role("button", name="Start", exact=True)).to_be_enabled()
        g.get_by_role("dialog", name="New conversation").get_by_role("button", name="Close", exact=True).click()
        shell = g.locator("nav a.row[href^='#/t/']")
        right(shell)
        item("Copy link").click()
        g.wait_for_timeout(200)
        assert "#/t/" in copied()
        right(shell, position={"x": 40, "y": 10})
        g.set_viewport_size({"width": 1100, "height": 860})
        gone()
        g.set_viewport_size({"width": 1280, "height": 860})
        step("empty parts, terminal row, outside click, resize")

        shell.click()
        screen = g.locator(".xterm-screen")
        expect(screen).to_be_visible()
        time.sleep(1)
        assert not screen.evaluate(f"(n) => ({taken})([n, false])"), "without a selection the browser's menu"
        g.keyboard.type("clear; echo selectme\n")
        time.sleep(0.8)
        area = screen.bounding_box()
        # Shift selects in the page where tmux takes the mouse for itself
        g.keyboard.down("Shift")
        g.mouse.move(area["x"] + 1, area["y"] + 6)
        g.mouse.down()
        g.mouse.move(area["x"] + 200, area["y"] + 6, steps=5)
        g.mouse.up()
        g.keyboard.up("Shift")
        right(screen, position={"x": 40, "y": 6})
        shot("menus-terminal.png")
        item("Copy").click()
        g.wait_for_timeout(200)
        assert "selectme" in copied(), copied()
        g.evaluate("navigator.clipboard.writeText('touch pasted\\n')")
        right(screen, position={"x": 40, "y": 6})
        item("Paste").click()
        for _ in range(50):
            if (home / "work/docs/pasted").exists():
                break
            time.sleep(0.1)
        assert (home / "work/docs/pasted").exists(), "the shell did not get the paste"
        step("a terminal: copy a selection, paste")

        g.locator("nav a.row[href^='#/s/']").click()
        box.fill("ask")
        box.press("Enter")
        expect(g.get_by_role("region", name="Agent question")).to_be_visible()
        g.goto(url)
        # A menu holds what was there when it opened
        expect(card.locator("code")).to_have_text("touch hello.txt")
        # In a turn, swiping it away asks first
        phone = b.new_context(viewport={"width": 390, "height": 780}, has_touch=True, is_mobile=True, color_scheme="light")
        m = phone.new_page()
        m.goto(url)
        waiting = m.locator("nav.phone .ask")
        expect(waiting).to_be_visible()
        time.sleep(1.2)
        cdp = phone.new_cdp_session(m)
        area = waiting.bounding_box()
        y = area["y"] + 20
        cdp.send("Input.dispatchTouchEvent", {"type": "touchStart", "touchPoints": [{"x": 330, "y": y}]})
        for x in range(310, 80, -20):
            cdp.send("Input.dispatchTouchEvent", {"type": "touchMove", "touchPoints": [{"x": x, "y": y}]})
            time.sleep(0.03)
        cdp.send("Input.dispatchTouchEvent", {"type": "touchEnd", "touchPoints": []})
        sure = m.get_by_role("dialog").filter(has_text="waiting for your answer")
        expect(sure).to_be_visible()
        time.sleep(0.4)
        m.screenshot(path="swipe-away-asks.png")
        sure.get_by_role("button", name="Cancel").tap()
        expect(waiting).to_be_visible()
        assert abs(waiting.bounding_box()["x"] - area["x"]) < 1
        phone.close()
        step("phone: swiped away in a turn, it asks first")

        right(card)
        expect(menu.locator("code")).to_have_text("touch hello.txt")
        shot("menus-allow.png")
        item("Allow").click()
        # Answered, it is idle, and those are in the sidebar only
        expect(card).to_have_count(0)
        entry = g.locator("nav a.row[href^='#/s/']")
        expect(g.locator("nav .slot.idle a.row")).to_have_count(1)
        entry.click()
        expect(g.locator(".answer").last).to_contain_text("You pressed 1")
        step("allow from the card")

        right(entry)
        item("Close conversation").click()
        g.get_by_role("dialog").get_by_role("button", name="Close conversation").click()
        expect(card).to_have_count(0)
        g.get_by_role("button", name="Reopen").click()
        expect(g.locator(".answer").last).to_contain_text("You pressed 1")
        step("close and reopen from the menu")

        # Away and back before the view transition has drawn: the view is a new one, as after Reopen
        g.evaluate("""() => new Promise(done => {
            const there = location.hash
            document.querySelector('article').dataset.old = ''
            addEventListener('hashchange', () => { location.hash = there; done() }, { once: true })
            location.hash = '#/'
        })""")
        expect(g.locator("article[data-old]")).to_have_count(0)
        expect(g.locator(".answer").last).to_contain_text("You pressed 1")
        step("back before the view changed")

        # Listed and yet unknown, as just after Reopen: it asks again without being told to
        there = g.evaluate("location.hash")
        g.goto(url + "#/")
        expect(g.locator("article")).to_have_count(0)
        refused = []

        def unknown(route):
            if len(refused) < 2:
                refused.append(route.request.url)
                route.fulfill(status=404, body="no such session")
            else:
                route.continue_()

        g.route("**/messages?*", unknown)
        g.evaluate("to => { location.hash = to }", there)
        expect(g.locator(".answer").last).to_contain_text("You pressed 1")
        # What it had when it was open stands there meanwhile
        for _ in range(100):
            if len(refused) == 2:
                break
            g.wait_for_timeout(100)
        assert len(refused) == 2, refused
        g.wait_for_timeout(500)
        expect(g.locator("article .problem")).to_have_count(0)
        g.unroute("**/messages?*")
        step("unknown for a moment")

        touch = b.new_context(viewport={"width": 390, "height": 780}, has_touch=True, is_mobile=True, color_scheme="dark")
        phone = touch.new_page()
        watch(phone)
        phone.goto(url)
        finger = touch.new_cdp_session(phone)
        sheet = phone.get_by_role("menu")

        def press(locator, hold):
            area = locator.bounding_box()
            point = {"x": area["x"] + area["width"] / 2, "y": area["y"] + min(area["height"] / 2, 30)}
            finger.send("Input.dispatchTouchEvent", {"type": "touchStart", "touchPoints": [point]})
            time.sleep(hold)
            finger.send("Input.dispatchTouchEvent", {"type": "touchEnd", "touchPoints": []})

        entry = first_talk(phone)
        expect(entry).to_be_visible()
        time.sleep(0.8)
        press(entry, 0.9)
        expect(sheet).to_be_visible()
        time.sleep(0.6)
        expect(sheet).to_be_visible()
        assert phone.evaluate("location.hash") in ("", "#/"), "a long press must not open the row"
        area = phone.locator("dialog.context").bounding_box()
        assert area["width"] >= 389 and abs(area["y"] + area["height"] - 780) < 2, area
        assert sheet.get_by_role("menuitem").first.bounding_box()["height"] >= 44
        shot("menus-phone.png", phone)
        expect(sheet.get_by_role("menuitem", name="Open", exact=True)).to_have_count(0)
        expect(sheet.get_by_role("menuitem", name="Open in new tab")).to_have_count(0)
        expect(sheet.get_by_role("menuitem", name="Close conversation")).to_be_visible()
        sheet.get_by_role("menuitem", name="Copy…").tap()
        expect(sheet.get_by_role("menuitem", name="Copy title")).to_be_visible()
        phone.keyboard.press("Escape")
        expect(sheet).to_have_count(0)
        entry.tap()
        expect(phone.locator(".answer").last).to_be_visible()
        step("phone: a long press opens a sheet, not the row")
        time.sleep(0.8)
        said = phone.locator(".user").last
        said.scroll_into_view_if_needed()
        # Holding text is the browser's, which selects a word there; the test's one has no such gesture on every system
        phone.evaluate("addEventListener('contextmenu', e => window.ours = e.defaultPrevented)")
        press(said.locator("[data-text]"), 0.9)
        time.sleep(0.4)
        expect(sheet).to_have_count(0)
        assert not phone.evaluate("window.ours"), "the browser was kept from selecting"
        assert said.locator("[data-text]").evaluate("e => getComputedStyle(e).userSelect") == "text"
        bar = phone.get_by_role("toolbar", name="Selected text")
        part = said.locator("[data-text]").evaluate("e => { const t = e.firstChild; getSelection().setBaseAndExtent(t, 0, t, 3); return t.data.slice(0, 3) }")
        bar.get_by_role("button", name="More").tap()
        expect(sheet.get_by_role("menuitem", name="Copy selection")).to_be_visible()
        expect(sheet.get_by_role("menuitem", name="Copy prompt")).to_be_visible()
        time.sleep(0.5)
        shot("menus-selection.png", phone)
        phone.keyboard.press("Escape")
        expect(sheet).to_have_count(0)
        said.locator("[data-text]").evaluate("e => { const t = e.firstChild; getSelection().setBaseAndExtent(t, 0, t, 3) }")
        time.sleep(0.3)
        shot("menus-selected.png", phone)
        # At the text, but clear of what the system draws there: its menu above, the handles below
        spot = bar.bounding_box()
        text = phone.evaluate("(({ top, bottom }) => ({ top, bottom }))(getSelection().getRangeAt(0).getBoundingClientRect())")
        gap = spot["y"] - text["bottom"] if spot["y"] > text["top"] else text["top"] - spot["y"] - spot["height"]
        assert (30 if spot["y"] > text["top"] else 64) <= gap <= 90, (spot, text)
        assert spot["x"] >= 0 and spot["x"] + spot["width"] <= 390, spot
        bar.get_by_role("button", name="Quote").tap()
        expect(bar).to_have_count(0)
        field = phone.get_by_label("Prompt", exact=True)
        assert f"> {part.strip()}" in field.evaluate("e => e.value ?? e.innerText"), field.evaluate("e => e.innerText")
        field.fill("")
        phone.evaluate("document.activeElement.blur()")
        press(phone.locator(".answer table").last, 0.1)
        time.sleep(0.6)
        expect(sheet).to_have_count(0)
        step("phone: selecting by hand stays possible, a tap opens nothing")

        # With the sidebar beside the page, a finger drags its rows after a long press
        phone.set_viewport_size({"width": 1100, "height": 800})
        phone.goto(url)
        tile = phone.locator("nav a.row[href^='#/s/']")
        expect(tile).to_be_visible()
        time.sleep(0.8)
        area = tile.bounding_box()
        start = {"x": area["x"] + area["width"] / 2, "y": area["y"] + 20}
        lifted = phone.locator("nav .slot.lifted")
        finger.send("Input.dispatchTouchEvent", {"type": "touchStart", "touchPoints": [start]})
        time.sleep(0.9)
        expect(lifted).to_have_count(1)
        expect(sheet).to_have_count(0)
        finger.send("Input.dispatchTouchEvent", {"type": "touchEnd", "touchPoints": []})
        expect(sheet.get_by_role("menuitem", name="Manage")).to_be_visible()
        expect(lifted).to_have_count(0)
        assert phone.evaluate("location.hash") in ("", "#/"), "a held row must not open"
        shot("menus-tablet.png", phone)
        phone.keyboard.press("Escape")
        expect(sheet).to_have_count(0)
        # Dragged off and let go, it is a drag and no menu
        finger.send("Input.dispatchTouchEvent", {"type": "touchStart", "touchPoints": [start]})
        time.sleep(0.9)
        finger.send("Input.dispatchTouchEvent", {"type": "touchMove", "touchPoints": [{"x": start["x"] + 20, "y": start["y"] + 60}]})
        finger.send("Input.dispatchTouchEvent", {"type": "touchEnd", "touchPoints": []})
        time.sleep(0.4)
        expect(sheet).to_have_count(0)
        expect(lifted).to_have_count(0)
        step("a row held by a finger: drag, or the menu when let go")
        touch.close()
        print("menus console errors:", errs)
        b.close()
        sys.exit(bool(errs))


def tasks(url):
    """What runs beside the agent: a subagent and a command whose files grow while one looks."""
    from playwright.sync_api import expect, sync_playwright

    expect.set_options(timeout=15000)
    home = pathlib.Path(sys.argv[3])
    transcript = home / f".claude/projects/p/{CONVERSATION}.jsonl"
    beside = transcript.with_suffix("") / "subagents"
    beside.mkdir(parents=True, exist_ok=True)
    output = home / "agent/tasks/b1.output"
    output.parent.mkdir(parents=True, exist_ok=True)
    errs = []

    def step(name):
        print("ok tasks:", name, flush=True)

    def now():
        return time.strftime("%Y-%m-%dT%H:%M:%S.000Z", time.gmtime())

    def record(kind, content, file=transcript, **more):
        message = {"role": kind, "content": content}
        if kind == "assistant":
            message["model"] = "claude-test-1"
        line = {"type": kind, "uuid": f"x-{time.time_ns()}", "timestamp": now(), "message": message, **more}
        with file.open("a") as f:
            f.write(json.dumps(line) + "\n")
        if file == transcript:
            # Its screen moves, as Claude's does
            subprocess.run(["tmux", "-S", home / "tmux.sock", "send-keys", "-t", "main:0", "x"], check=True)

    def call(id, name, **given):
        return [{"type": "tool_use", "id": id, "name": name, "input": given}]

    def result(id, text, **more):
        record("user", [{"type": "tool_result", "tool_use_id": id, "content": text}], **more)

    def ended(task, call, status):
        record("user", f"<task-notification>\n<task-id>{task}</task-id>\n<tool-use-id>{call}</tool-use-id>\n<status>{status}</status>\n<summary>Over</summary>\n</task-notification>", origin={"kind": "task-notification"})

    def agent(id, call, kind, prompt):
        (beside / f"agent-{id}.meta.json").write_text(json.dumps({"agentType": kind, "toolUseId": call}))
        file = beside / f"agent-{id}.jsonl"
        record("user", prompt, file, isSidechain=True, agentId=id)
        return lambda content, kind="assistant": record(kind, content, file, isSidechain=True, agentId=id)

    # Both started a while ago; the subagent is waited for, so only its own files name it
    record("user", "Survey the parser and build it.")
    output.write_text("".join(f"\x1b[32mCompiling\x1b[0m part {i}\n" for i in range(200)))
    record("assistant", call("bg1", "Bash", command="make -j8 all", description="Build", run_in_background=True))
    result("bg1", "Command running in background", toolUseResult={"backgroundTaskId": "b1", "backgroundOutputPath": str(output)})
    record("assistant", call("ag1", "Agent", description="Survey the parser", subagent_type="Explore", prompt="Find every caller of the parser."))
    says = agent("a1", "ag1", "Explore", "Find every caller of the **parser**.")
    says([{"type": "text", "text": "I will search for it."}])
    says(call("s1", "Grep", pattern="parse\\("))
    says([{"type": "tool_result", "tool_use_id": "s1", "content": "src/a.rs:4: parse(x)"}], "user")

    with sync_playwright() as p:
        b = p.chromium.launch()
        g = b.new_page(viewport={"width": 1280, "height": 860}, color_scheme="dark")

        def watch(page):
            page.on("pageerror", lambda e: errs.append(str(e)))
            page.on("console", lambda m: errs.append(f"{m.text} {m.location.get('url')}") if m.type == "error" else None)

        def shot(name, page=g):
            time.sleep(0.6)
            page.screenshot(path=name)

        watch(g)
        g.goto(url)
        row = g.locator("nav a.row[href^='#/s/claude']")
        expect(row.locator(".count")).to_contain_text("2")
        expect(g.locator("main .item .count")).to_contain_text("2")
        shot("tasks-board.png")
        step("a count in the list and on the start page")

        row.click()
        button = background(g)
        expect(button).to_have_text("2")
        expect(button).to_have_accessible_name("Panels and background tasks: 2 running")
        shot("tasks-indicator.png")

        # One button for them and the panels, also on a phone
        def with_panel(ws):
            server = ws.connect_to_server()

            read = reader()

            def adds(message):
                frame = read(message)
                for s in frame.get("sessions", []) + [frame[k] for k in ["session"] if k in frame]:
                    s["panels"] = [{"paneId": "%99", "kind": "progress", "title": "Deploy", "running": True, "exitStatus": None, "progress": {"steps": [{"title": t} for t in "abcd"], "current": 0}}]
                ws.send(json.dumps(frame))

            server.on_message(adds)

        # Without hooks an agent works as long as its transcript changes, and a slow machine takes longer than that
        still = threading.Event()

        def stir():
            while not still.wait(1):
                transcript.touch()
                subprocess.run(["tmux", "-S", home / "tmux.sock", "send-keys", "-t", "main:0", "x"])

        mover = threading.Thread(target=stir, daemon=True)
        mover.start()
        for width in [390, 1280]:
            narrow = b.new_page(viewport={"width": width, "height": 780}, color_scheme="dark")
            watch(narrow)
            narrow.route_web_socket(re.compile("/v1/events"), with_panel)
            narrow.goto(g.url)
            busy = narrow.locator(".busy")
            expect(busy).to_contain_text("Working for")
            both = background(narrow)
            expect(both).to_have_count(1)
            # The two tasks and the progress panel
            expect(both).to_have_text("3")
            expect(both).to_have_accessible_name("Panels and background tasks: 3 running, step 1 of 4")
            expect(both.locator(".bar i")).to_have_count(4)
            shot(f"tasks-button-{width}.png", narrow)
            area, name = both.bounding_box(), narrow.locator("article > header .about").bounding_box()
            assert name["x"] + name["width"] <= area["x"] + 1 and area["x"] + area["width"] <= width, (width, name, area)
            assert busy.bounding_box()["height"] < 40, ("one line", width, busy.bounding_box())
            both.click()
            expect(narrow.locator("section.drawer li:has(.label)")).to_have_count(3)
            assert narrow.locator("section.drawer li.sort").all_inner_texts()[0] == "Panels"
            narrow.close()
        still.set()
        mover.join()
        step("one button for the tasks and the panels")
        button.click()
        drawer = g.locator("section.drawer")
        lines = drawer.locator("li:has(.label)")
        expect(lines).to_have_count(2)
        # By type, the subagents before the commands
        expect(drawer.locator("li.sort")).to_have_text(["Subagents", "Commands"])
        expect(lines.nth(0)).to_contain_text("Survey the parser")
        expect(lines.nth(0)).to_contain_text("Running")
        expect(lines.nth(1)).to_contain_text("Build")
        shot("tasks-list.png")
        step("indicator and list")

        lines.filter(has_text="Survey the parser").get_by_role("button").click()
        talk = drawer.get_by_role("log")
        expect(talk.locator(".user")).to_contain_text("Find every caller")
        expect(talk).to_contain_text("I will search for it.")
        expect(talk.locator("details")).to_have_count(1)
        says([{"type": "text", "text": "There are **three** callers."}])
        expect(talk.locator("strong", has_text="three")).to_be_visible()
        shot("tasks-agent.png")
        for i in range(30):
            says([{"type": "text", "text": f"Caller {i} is in its own file."}])
        expect(talk).to_contain_text("Caller 29")
        time.sleep(0.5)
        below = lambda: talk.evaluate("e=>e.scrollHeight-e.scrollTop-e.clientHeight")
        assert below() < 48, below()
        talk.evaluate("e=>e.scrollTop=0")
        expect(drawer.get_by_role("button", name="Follow")).to_be_visible()
        says([{"type": "text", "text": "One more."}])
        expect(talk).to_contain_text("One more.")
        assert talk.evaluate("e=>e.scrollTop") < 100, "stays where one reads"
        step("a subagent's conversation, live")

        # On a slow line: its shape until it is there, a page at a time, and never waiting for the live stream
        slow = b.new_context(viewport={"width": 390, "height": 780}, color_scheme="dark", has_touch=True, is_mobile=True).new_page()
        watch(slow)
        stuck, held, streams, pages = [True], [], [], []

        def stalls(ws):
            streams.append(ws.url)
            if not stuck[0]:
                ws.connect_to_server()

        def first(route):
            pages.append(route.request.url)
            if len(pages) == 1:
                return held.append(route)
            route.continue_()

        slow.route_web_socket(re.compile("/tasks/.*/stream"), stalls)
        slow.route(re.compile("/tasks/.*/items"), first)
        slow.goto(g.url)
        sheet = slow.locator("section.drawer")
        survey = sheet.locator("li:has(.label)").filter(has_text="Survey the parser").get_by_role("button")
        background(slow).click()
        expect(survey).to_be_visible()
        for _ in range(50):
            if pages:
                break
            slow.wait_for_timeout(100)
        assert len(pages) == 1 and "limit=20" in pages[0], ("read ahead by the list", pages)
        survey.click()
        soon = sheet.get_by_role("status").filter(has_text="Loading activity")
        expect(soon).to_be_visible()
        expect(soon).not_to_contain_text("Slow")
        shot("tasks-agent-loading.png", slow)
        expect(soon).to_contain_text("Loading. Slow connection")
        shot("tasks-agent-slow.png", slow)
        assert len(pages) == 1, ("the one that is on its way is the one", pages)
        held[0].continue_()
        read = sheet.get_by_role("log")
        expect(read).to_contain_text("One more.")
        expect(soon).to_have_count(0)
        expect(read).not_to_contain_text("I will search for it.")
        assert "last=20" in streams[0], streams
        # What was before comes by itself, and what one reads stays in place
        read.evaluate("e => { e.dispatchEvent(new WheelEvent('wheel')); e.scrollTop = 5 }")
        expect(read).to_contain_text("I will search for it.")
        assert any("before=" in p for p in pages), pages
        assert read.evaluate("e => e.scrollTop") > 300, "what one reads stays"
        expect(read.get_by_text("Caller 14 is", exact=False)).to_have_count(1)
        expect(sheet.get_by_role("button", name="Show earlier messages")).to_have_count(0)
        back = sheet.get_by_role("button", name="All panels and tasks")
        back.click()
        # Again: at once, and live as soon as the stream is there
        stuck[0] = False
        survey.click()
        expect(read).to_contain_text("One more.", timeout=2000)
        expect(soon).to_have_count(0)
        says([{"type": "text", "text": "And another."}])
        expect(read).to_contain_text("And another.")
        expect(read.get_by_text("One more.")).to_have_count(1)
        slow.context.close()
        step("a subagent on a slow line")

        drawer.get_by_role("button", name="All panels and tasks").click()
        lines.filter(has_text="Build").get_by_role("button").click()
        log = drawer.get_by_role("log")
        expect(log).to_contain_text("part 199")
        assert log.locator(".f2").count() > 100, "colours"
        with output.open("a") as f:
            f.write("linking 10%\rlinking 90%\r")
        expect(log).to_contain_text("linking 90%")
        expect(log).not_to_contain_text("linking 10%")
        shot("tasks-output.png")
        step("a command's output, live")

        # What ended stays, and its step in the conversation still opens it
        says([{"type": "text", "text": "Three callers, all in `src`."}])
        result("ag1", "Three callers.", toolUseResult={"status": "completed", "agentId": "a1"})
        ended("b1", "bg1", "failed")
        expect(drawer.locator(".outcome")).to_have_text("Failed")
        expect(button).to_have_text("")
        expect(row.locator(".count")).to_have_count(0)
        drawer.get_by_role("button", name="All panels and tasks").click()
        # What is over is folded
        expect(drawer.locator("li.failed")).to_have_count(0)
        drawer.get_by_role("button", name="Show 2 finished").click()
        expect(drawer.locator("li.failed")).to_have_count(1)
        expect(drawer.locator("li.completed")).to_contain_text("Done")
        shot("tasks-ended.png")
        drawer.get_by_role("button", name="Hide list").click()
        expect(drawer).to_have_count(0)
        record("assistant", [{"type": "text", "text": "All looked at."}])
        expect(g.locator(".answer").last).to_contain_text("All looked at.")
        opens = g.locator(".scroll button.open")
        g.locator(".scroll details > summary", has_text="agent").last.click()
        expect(opens).to_have_count(2)
        opens.last.click()
        expect(talk).to_contain_text("Three callers, all in src.")
        shot("tasks-step.png")
        g.emulate_media(color_scheme="light")
        shot("tasks-light.png")
        g.keyboard.press("Escape")
        expect(drawer).to_have_count(0)
        step("what ended stays and opens from its step")

        # One that goes on has not failed, and however long what is said of it is, it stays on its line
        record("user", "<task-notification>\n<task-id>a1</task-id>\n<summary>Agent \"Survey the parser and all that calls it, wherever it is\" is working again: another agent (a5325b8bf7047492c) sent it a message after it had stopped</summary>\n</task-notification>", origin={"kind": "task-notification"})
        expect(button).to_have_accessible_name("Panels and background tasks: 1 running")
        ended("a1", "ag1", "completed")
        expect(button).to_have_text("")
        record("user", "<task-notification>\n<task-id>b9</task-id>\n<status>failed</status>\n<summary>Background command \"Build it\" failed because the machine it ran on went away in the middle of the night and nobody noticed</summary>\n</task-notification>", origin={"kind": "task-notification"})

        phone = b.new_context(viewport={"width": 390, "height": 780}, has_touch=True, is_mobile=True, color_scheme="dark")
        m = phone.new_page()
        watch(m)
        record("assistant", call("bg2", "Bash", command="sleep 600", run_in_background=True))
        result("bg2", "Command running in background", toolUseResult={"backgroundTaskId": "b2"})
        record("assistant", [{"type": "text", "text": "Waiting for it."}])
        m.goto(url)
        line = first_talk(m)
        expect(line.locator(".count")).to_contain_text("1")
        shot("tasks-phone-list.png", m)
        line.tap()
        aside = m.get_by_role("button", name="Panels and background tasks: 1 running")
        expect(aside).to_be_visible()
        expect(m.locator(".answer").last).to_be_visible()
        again = m.locator(".task.running")
        expect(again.locator("small")).to_have_text("working again")
        for note in [again, m.locator(".task.failed").last]:
            note.scroll_into_view_if_needed()
            inside = note.evaluate("e => [e, ...e.children].map(c => c.getBoundingClientRect()).every(r => r.left >= 0 && r.right <= innerWidth)")
            assert inside, ("over the edge", note.inner_text())
        dots = m.locator(".task i").evaluate_all("all => all.map(i => Math.round(i.getBoundingClientRect().left))")
        assert len(set(dots)) == 1, ("not in line", dots)
        shot("tasks-phone-notes.png", m)
        m.locator(".answer").last.scroll_into_view_if_needed()
        shot("tasks-phone.png", m)
        aside.tap()
        sheet = m.locator("section.drawer")
        expect(sheet.locator("li.running")).to_have_count(1)
        sheet.get_by_role("button", name="Show 2 finished").tap()
        expect(sheet.locator("li:has(.label)")).to_have_count(3)
        # Without a file there is nothing to open
        expect(sheet.locator("li.running").get_by_role("button")).to_have_count(0)
        shot("tasks-phone-tasks.png", m)
        sheet.locator("li.completed").get_by_role("button").tap()
        expect(sheet.get_by_role("log")).to_contain_text("Three callers")
        shot("tasks-phone-agent.png", m)
        m.emulate_media(color_scheme="light")
        shot("tasks-phone-light.png", m)
        assert m.evaluate("document.documentElement.scrollWidth<=innerWidth")
        here = m.url
        m.go_back()
        expect(sheet).to_have_count(0)
        assert m.url == here, "back closed the drawer only"
        step("on a phone")
        print("tasks page errors:", errs)
        b.close()
        sys.exit(bool(errs))

def board(url):
    """The start page of a laptop: what it says of each, its room, and what is new."""
    from playwright.sync_api import expect, sync_playwright

    with sync_playwright() as p:
        b = p.chromium.launch()
        errs = []
        look_at_board(b, url, errs, expect)
        look_at_leaving(b, url, errs, expect)
        print("board page errors:", errs)
        b.close()
        sys.exit(bool(errs))


def look_at_board(b, url, errs, expect):

    def page(width, height, count, scheme="dark", theme="", hosts=()):
        c = b.new_context(viewport={"width": width, "height": height}, color_scheme=scheme)
        g = c.new_page()
        g.on("pageerror", lambda e: errs.append(str(e)))
        if theme:
            g.add_init_script(f"localStorage.setItem('theme', '{theme}')")
        sockets = []
        snapshot = busy(count)

        def events(ws):
            sockets.append(ws)
            if "/h/asleep/" in ws.url:
                return ws.close()
            there = snapshot if "/h/" not in ws.url else snapshot | {"host": "far", "sessions": busy(2)["sessions"]}
            ws.send(json.dumps(there))

        g.route_web_socket(re.compile("/v1/events"), events)
        if hosts:
            g.route("**/hosts", lambda r: r.fulfill(json={"here": "", "hosts": [{"name": h, "label": h} for h in ["", *hosts]]}))
            g.route("**/h/far/v1/health", lambda r: r.fulfill(json={}))
            g.route("**/h/asleep/**", lambda r: r.fulfill(status=502, body="No route to host"))
        g.goto(url)
        expect(g.locator("main :is(.ask, .item, .answer)").first).to_be_visible()
        g.wait_for_timeout(700)
        return g, sockets, snapshot

    def places(g, what=".ask, .item, .answer"):
        return g.locator(f"main :is({what})").evaluate_all("all => all.map(e => { const r = e.getBoundingClientRect(); return [r.x, r.y, r.width, r.height].map(Math.round).join() })")

    # The page's own list, and in it by the conversation's id
    card = lambda g, i: g.locator("main .page :is(.ask, .item, .answer)", has=g.locator(f"xpath=self::a[@href='#/s/x%3A{i}'] | descendant::a[@href='#/s/x%3A{i}']"))
    for width, height in [(1280, 720), (1440, 900), (900, 700)]:
        for count in [1, 3, 11, 25]:
            g, _, _ = page(width, height, count)
            assert g.evaluate("(e => e.scrollWidth <= e.clientWidth)(document.querySelector('main .scroll'))"), (width, count)
            # The box to start one stands below the list, whole
            box = g.locator("main form.start").bounding_box()
            scroll = g.locator("main .scroll").bounding_box()
            assert box["y"] >= scroll["y"] + scroll["height"] - 1 and box["y"] + box["height"] <= height, (width, count, box, scroll)
            # Side by side they are of one height
            rows = {}
            for x, y, w, h in (map(int, place.split(",")) for place in places(g, ".item, .answer")):
                rows.setdefault(y, set()).add(h)
            assert all(len(heights) == 1 for heights in rows.values()), (width, count, rows)
            g.screenshot(path=f"start-{width}-{count}.png")
            g.context.close()
    for name, scheme, theme in [("light", "light", ""), ("termuxpp", "dark", "termuxpp"), ("termuxpp-light", "light", "termuxpp")]:
        g, _, _ = page(1440, 900, 11, scheme, theme)
        g.screenshot(path=f"start-{name}.png")
        g.context.close()
    g, _, _ = page(1440, 900, 11, hosts=["far", "asleep"])
    computers = g.get_by_role("region", name="Hosts").locator(".host")
    expect(computers).to_have_count(3)
    expect(computers.nth(1)).to_contain_text("2 open")
    expect(computers.nth(2)).to_contain_text("Offline")
    expect(computers.nth(2).get_by_role("button")).to_be_disabled()
    # What runs over there is in the same groups, with its name
    expect(g.locator("main .item", has_text="far")).to_have_count(1)
    expect(g.locator("main .ask", has_text="far")).to_have_count(1)
    g.wait_for_timeout(500)
    g.screenshot(path="start-hosts.png")
    g.context.close()

    g, sockets, snapshot = page(1440, 900, 11)
    assert g.locator("main section h2").all_inner_texts()[:4] == ["Needs input", "Failed", "Working", "Latest answers"]
    expect(card(g, 0)).to_contain_text("Run the whole test suite")
    expect(card(g, 0)).to_contain_text(re.compile(r"1 min 1\d s"))
    expect(card(g, 4)).to_contain_text("Read transcript.rs")
    expect(card(g, 1)).to_contain_text("Bash command")
    expect(card(g, 1)).to_contain_text("cargo test --workspace")
    expect(card(g, 1).get_by_role("button")).to_have_text(["Allow", "Deny"])
    expect(card(g, 2)).to_contain_text("Shall I deploy it?")
    expect(card(g, 6)).to_contain_text("API Error")
    new = g.locator("main").get_by_role("img", name="Unread", exact=True)
    expect(new).to_have_count(2)
    # Whatever is said, the rows stay where they are
    before = places(g)
    g.evaluate("() => { window.shift = 0; new PerformanceObserver(l => { for (const e of l.getEntries()) window.shift += e.value }).observe({ type: 'layout-shift' }) }")
    for text in ["x", "a longer text " * 20]:
        s = snapshot["sessions"][4] | {"step": None, "lastSnippet": text}
        sockets[0].send(json.dumps({"type": "session.updated", "session": s}))
        expect(card(g, 4)).to_contain_text(text.strip()[:20])
        assert places(g) == before
    # A clock that gets a digit more is all that moves
    assert g.evaluate("window.shift") < 0.001, g.evaluate("window.shift")
    # Opened, it is no longer new; not after a reload either
    card(g, 2).click()
    expect(g).to_have_url(re.compile("#/s/x"))
    g.wait_for_timeout(300)
    g.goto(url + "#/")
    expect(new).to_have_count(1)
    g.reload()
    expect(card(g, 6).get_by_role("img", name="Unread", exact=True)).to_have_count(1)
    expect(card(g, 2).get_by_role("img", name="Unread", exact=True)).to_have_count(0)
    g.context.close()


def look_at_leaving(b, url, errs, expect):
    """The sidebar while another conversation is opened, one is closed and one is put aside, slowed down."""
    for name, width, height in [("wide", 1280, 820), ("slim", 1280, 820), ("phone", 390, 844)]:
        touch = name == "phone"
        c = b.new_context(viewport={"width": width, "height": height}, has_touch=touch, is_mobile=touch, color_scheme="dark")
        g = c.new_page()
        g.on("pageerror", lambda e: errs.append(str(e)))
        if name == "slim":
            g.add_init_script("localStorage.setItem('sidebar', 'slim')")
        sockets, late, snapshot = [], [], busy(9) | {"shelf": []}
        g.route_web_socket(re.compile("/v1/events"), lambda ws: (sockets.append(ws), ws.send(json.dumps(snapshot))))
        gone = lambda i: sockets[-1].send(json.dumps({"type": "session.removed", "id": f"x:{i}"}))

        def shelve(route):
            aside = {"id": "x:5", "agent": "claude", "title": "Conversation number 5", "cwd": "/home/me/project-5", "tmuxSession": "main", "shelvedAt": time.time()}

            def tell():
                gone(5)
                sockets[-1].send(json.dumps({"type": "shelf.changed", "shelf": [aside]}))

            # The answer may be faster than the events; the row leaves the same way
            if touch:
                late.append(tell)
            else:
                tell()
            route.fulfill(json=aside)

        g.route("**/sessions/*/shelve", shelve)
        g.goto(url + "#/s/x%3A0")
        cdp = c.new_cdp_session(g)
        cdp.send("Animation.enable")
        pace = lambda rate: cdp.send("Animation.setPlaybackRate", {"playbackRate": rate})

        def frames(what, count, every=350):
            for n in range(count):
                g.wait_for_timeout(every)
                g.screenshot(path=f"leaving-{name}-{what}-{n}.png")

        side = g.locator("dialog.drawer nav" if touch else "nav")
        row = lambda i: side.locator(f"a[href='#/s/x%3A{i}']")
        mark = lambda i: row(i).locator(".picked") if name == "slim" else side.locator(f".slot:has(a[href='#/s/x%3A{i}'])").locator(".picked")
        if touch:
            g.get_by_role("button", name=re.compile("^Sidebar")).tap()
        expect(mark(0)).to_be_visible()
        g.wait_for_timeout(700)

        # The mark of what is open goes to its new row, and there is one again in the end
        pace(0.1)
        row(3).dispatch_event("click")
        frames("open", 5)
        pace(1)
        g.wait_for_timeout(900)
        if touch:
            expect(side).to_have_count(0)
            g.get_by_role("button", name=re.compile("^Sidebar")).tap()
        expect(side.locator(".picked")).to_have_count(1)
        expect(mark(3)).to_be_visible()
        g.wait_for_timeout(500)

        # Closed, it goes to the side and says so; the rows below close up
        rows = side.locator("a[href^='#/s/']")
        many = rows.count()
        row(7).scroll_into_view_if_needed()
        pace(0.1)
        gone(7)
        if name != "slim":
            expect(side.locator(".slot.closed")).to_have_count(1)
        frames("close", 5)
        pace(1)
        expect(rows).to_have_count(many - 1)
        g.wait_for_timeout(500)

        # Put aside, it drops to the shelf
        row(5).scroll_into_view_if_needed()
        if touch:
            row(5).dispatch_event("contextmenu")
        else:
            row(5).click(button="right")
        pace(0.1)
        g.get_by_role("menuitem", name="Shelve").dispatch_event("click")
        expect(side.locator(".parting")).to_have_count(1)
        for tell in late:
            tell()
        frames("shelve", 7)
        pace(1)
        expect(rows).to_have_count(many - 2)
        if name != "slim":
            expect(side.locator("[data-shelf]")).to_contain_text("1")
        expect(side.locator("[inert]")).to_have_count(0)
        c.close()
        print("ok leaving:", name, flush=True)


def push(url):
    """What the service worker makes of the gateway's notices, against a real question of an agent."""
    from playwright.sync_api import expect, sync_playwright

    home = sys.argv[3]
    socket_path = f"{home}/d.sock"
    errs = []

    def step(name):
        print("ok push:", name, flush=True)

    def session():
        for _ in range(100):
            try:
                if found := daemon(socket_path, "GET", "/v1/sessions")["sessions"]:
                    return found[0]
            except OSError:
                pass
            time.sleep(0.2)
        raise AssertionError("no session")

    # No push service answers a headless browser, so its part and the way to the gateway are stood in for
    browser = """
        Object.defineProperty(Notification, 'permission', { get: () => 'granted' })
        Notification.requestPermission = async () => 'granted'
        let held = null
        PushManager.prototype.getSubscription = async () => held
        PushManager.prototype.subscribe = async ({ userVisibleOnly, applicationServerKey }) => {
            const raw = Uint8Array.from(atob(applicationServerKey.replace(/-/g, '+').replace(/_/g, '/')), (c) => c.charCodeAt(0))
            return held = { endpoint: 'https://push.example/1', options: { applicationServerKey: raw.buffer }, toJSON: () => ({ userVisibleOnly, size: raw.length }), unsubscribe: async () => { held = null; return true } }
        }
        window.posts = []
        const real = window.fetch
        window.fetch = (path, init) => String(path).startsWith('/push/') ? (posts.push([path, JSON.parse(init.body)]), Promise.resolve(new Response(null, { status: 204 }))) : real(path, init)
    """
    with sync_playwright() as p:
        b = p.chromium.launch()
        c = b.new_context(viewport={"width": 1100, "height": 800})
        c.add_init_script(browser)
        g = c.new_page()
        g.on("pageerror", lambda e: errs.append(str(e)))
        g.goto(url)
        g.wait_for_function("navigator.serviceWorker.ready.then(() => true)")
        g.get_by_role("button", name="Notifications").click()
        expect(g.locator(".toasts")).to_contain_text("even when this page is closed")
        assert g.evaluate("posts") == [["/push/subscribe", {"userVisibleOnly": True, "size": 65}]], g.evaluate("posts")
        g.get_by_role("button", name="Settings").click()
        look = g.get_by_role("dialog", name="Settings")
        settings_part(look, "Notifications")
        look.get_by_role("button", name="Send", exact=True).click()
        expect(look.get_by_role("status")).to_contain_text("Notification sent")
        look.get_by_role("status").scroll_into_view_if_needed()
        g.screenshot(path="push-settings.png")
        g.set_viewport_size({"width": 390, "height": 780})
        look.get_by_role("status").scroll_into_view_if_needed()
        g.screenshot(path="push-settings-phone.png")
        expect(look.get_by_role("heading", name="Notifications")).to_be_visible()
        assert g.evaluate("posts.at(-1)") == ["/push/test", {"endpoint": "https://push.example/1"}]
        g.reload()
        # A page that comes back says again that it wants them
        g.wait_for_function("posts.length === 1 && posts[0][0] === '/push/subscribe'")
        g.set_viewport_size({"width": 1100, "height": 800})
        g.get_by_role("button", name="Notifications").click()
        g.wait_for_function("posts.at(-1)[0] === '/push/unsubscribe'")
        step("the bell subscribes and unsubscribes")

        worker = c.service_workers[0]
        worker.evaluate("""() => {
            self.shown = []
            self.opened = []
            ServiceWorkerRegistration.prototype.showNotification = async (title, more) => void shown.push({ title, ...more })
            Clients.prototype.openWindow = async (url) => void opened.push(url)
            self.press = (action) => {
                let done
                const event = Object.assign(new ExtendableEvent('notificationclick'), { action, notification: { close() {}, data: shown.at(-1).data }, waitUntil: (p) => (done = p) })
                dispatchEvent(event)
                return done
            }
        }""")
        cdp = c.new_cdp_session(g)
        known = []
        cdp.on("ServiceWorker.workerRegistrationUpdated", lambda e: known.extend(r["registrationId"] for r in e["registrations"]))
        cdp.send("ServiceWorker.enable")
        for _ in range(50):
            if known:
                break
            g.wait_for_timeout(100)

        def deliver(**notice):
            cdp.send("ServiceWorker.deliverPushMessage", {"origin": url.rstrip("/"), "registrationId": known[0], "data": json.dumps(notice)})
            g.wait_for_timeout(500)
            return worker.evaluate("shown")

        assert deliver(id="claude:x", title="A", body="B") == [], "a page that is looked at rings by itself"
        assert deliver(title="Notifications work", body="B", test=True)[0]["title"] == "Notifications work"
        # Its connection stays, but it is no page of ours any more
        g.goto("about:blank")
        shown = deliver(id="claude:x", title="A", body="B")
        assert (shown[-1]["tag"], shown[-1]["renotify"], shown[-1]["actions"]) == ("claude:x", True, []), shown
        worker.evaluate("press('')")
        assert worker.evaluate("opened") == ["/#/s/claude%3Ax"], worker.evaluate("opened")
        step("shown while no page is looked at, and opens the conversation")

        subprocess.run(["tmux", "-S", f"{home}/tmux.sock", "send-keys", "-t", "main", "ask", "Enter"], check=True)
        for _ in range(100):
            asks = session()
            if asks.get("dialog"):
                break
            time.sleep(0.1)
        verdicts = [{"title": "Allow", "action": "option:1"}, {"title": "Deny", "action": "option:2"}]
        shown = deliver(id=asks["id"], title="A", body="touch hello.txt", dialog="another", verdicts=verdicts)
        assert [a["title"] for a in shown[-1]["actions"]] == ["Allow", "Deny"], shown
        worker.evaluate("press('option:1')")
        assert len(worker.evaluate("opened")) == 2, "it opens the conversation instead"
        time.sleep(1)
        assert session()["dialog"]["id"] == asks["dialog"]["id"], "the question is still open"
        step("Allow does not answer another question")
        deliver(id=asks["id"], title="A", body="touch hello.txt", dialog=asks["dialog"]["id"], verdicts=verdicts)
        worker.evaluate("press('option:1')")
        said = lambda: "".join(f.read_text() for f in pathlib.Path(home, ".claude/projects/p").glob("*.jsonl"))
        for _ in range(50):
            if "You pressed" in said():
                break
            time.sleep(0.2)
        assert "You pressed 1." in said(), session()
        assert len(worker.evaluate("opened")) == 2, "nothing opens"
        step("Allow answers the question that was shown")
        print("console errors:", errs)
        b.close()
        sys.exit(bool(errs))



def start(url):
    """A new conversation with its first message, sent once the agent takes it."""
    import subprocess

    from playwright.sync_api import expect, sync_playwright

    expect.set_options(timeout=20000)
    home = pathlib.Path(sys.argv[3])
    errs = []

    def step(name):
        print("ok start:", name, flush=True)

    def arrived(text):
        """How often the agents got that prompt."""
        lines = [json.loads(l) for f in home.glob(".claude/projects/p/*.jsonl") for l in f.read_text().splitlines()]
        return sum(l["type"] == "user" and l["message"]["content"] == text for l in lines)

    with sync_playwright() as p:
        b = p.chromium.launch()

        def page(width, height, touch=False):
            c = b.new_context(viewport={"width": width, "height": height}, has_touch=touch, is_mobile=touch, color_scheme="dark")
            g = c.new_page()
            g.on("pageerror", lambda e: errs.append(str(e)))
            g.goto(url)
            return g

        def begin(g, folder, text):
            g.evaluate("f => localStorage.setItem('folder', f)", str(home / "work" / folder))
            g.get_by_role("button", name="New", exact=True).click()
            sheet = g.get_by_role("dialog", name="New conversation")
            expect(sheet.get_by_role("button", name="Start", exact=True)).to_be_enabled()
            expect(sheet.locator(".where b")).to_have_text(folder)
            sheet.get_by_label("Prompt", exact=True).fill(text)
            return sheet

        g = page(1280, 860)
        begin(g, "app", "tidy up the login")
        g.screenshot(path="start-new.png")
        g.keyboard.press("Control+Enter")
        waits = g.locator(".draft", has_text="Sends when")
        expect(waits).to_contain_text("tidy up the login")
        expect(g.get_by_label("Prompt", exact=True)).to_have_value("")
        g.wait_for_timeout(700)
        g.screenshot(path="start-waits.png")
        expect(g.locator(".answer").last).to_contain_text("Echo: tidy up the login")
        expect(waits).to_have_count(0)
        expect(g.locator(".user", has_text="tidy up the login")).to_have_count(1)
        assert arrived("tidy up the login") == 1, arrived("tidy up the login")
        assert g.evaluate("Object.keys(localStorage).filter(k => /^first:|^new message/.test(k))") == []
        step("the first message goes out once")

        # A long one is cut at the edge of the box, which does not grow with it
        # (one line in the stub's terminal, which does not wrap as a real one does)
        long = "tidy up " + "every corner of the login page and " * 3 + "stop"
        begin(g, "app", long)
        g.keyboard.press("Control+Enter")
        expect(waits).to_contain_text("tidy up every corner")
        g.set_viewport_size({"width": 390, "height": 780})
        # The page takes a moment to become a phone's
        for _ in range(50):
            g.wait_for_timeout(200)
            parts = [waits, waits.locator("span"), waits.get_by_role("button"), g.get_by_label("Prompt", exact=True)]
            wide = [p and (p["x"], p["x"] + p["width"]) for p in [part.bounding_box() for part in parts]]
            if fits := all(w and w[0] >= 0 and w[1] <= 390 for w in wide):
                break
        g.screenshot(path="start-waits-long.png")
        assert fits, wide
        assert g.evaluate("document.documentElement.scrollWidth") <= 390
        g.set_viewport_size({"width": 1280, "height": 860})
        expect(waits).to_have_count(0, timeout=30000)
        step("a long first message stays in its box")

        begin(g, "asks", "what is in here")
        g.get_by_role("button", name="Start", exact=True).click()
        expect(g.locator("section[aria-label='Agent question']")).to_contain_text("Trust this folder?")
        prompt = g.get_by_label("Prompt", exact=True)
        expect(prompt).to_have_value("what is in here")
        expect(g.get_by_role("alert")).to_contain_text("answer the question first")
        g.wait_for_timeout(1500)
        assert arrived("what is in here") == 0
        g.screenshot(path="start-asks.png")
        # The message is still there after a reload, and goes when one says so
        g.reload()
        expect(prompt).to_have_value("what is in here")
        subprocess.run(["tmux", "-S", str(home / "tmux.sock"), "send-keys", "-t", "main:$", "Enter"], check=True)
        send = g.get_by_role("button", name="Send", exact=True)
        expect(send).to_be_enabled()
        send.click()
        expect(g.locator(".answer").last).to_contain_text("Echo: what is in here")
        assert arrived("what is in here") == 1
        step("it waits in the prompt while the agent asks")

        begin(g, "app", "not like this")
        g.get_by_role("button", name="Start", exact=True).click()
        g.get_by_role("button", name="Edit", exact=True).click()
        expect(prompt).to_have_value("not like this")
        g.wait_for_timeout(5000)
        assert arrived("not like this") == 0
        step("it can be taken back")

        # The folder of the newest conversation leads
        g.get_by_role("button", name="New", exact=True).click()
        folders = g.get_by_role("group", name="Recent folders").get_by_role("button")
        expect(folders).to_have_text(["Quick chat", "app", "asks"])
        g.get_by_role("dialog").get_by_label("Prompt", exact=True).fill("kept for later")
        g.keyboard.press("Escape")
        g.get_by_role("button", name="New", exact=True).click()
        expect(g.get_by_role("dialog").get_by_label("Prompt", exact=True)).to_have_value("kept for later")
        g.get_by_role("dialog", name="New conversation").get_by_role("button", name="Close", exact=True).click()
        step("folders by last use, the text stays")

        for width, height in [(390, 844), (360, 640)]:
            m = page(width, height, True)
            new_conversation(m)
            sheet = m.get_by_role("dialog", name="New conversation")
            go = sheet.get_by_role("button", name="Start", exact=True)
            expect(go).to_be_enabled()
            assert m.evaluate("document.activeElement.tagName") == "DIALOG", "the keyboard came up"
            assert sheet.get_by_role("button", name="Resume", exact=True).bounding_box()["height"] <= 48
            words = sheet.get_by_label("Prompt", exact=True)
            words.scroll_into_view_if_needed()
            assert float(words.evaluate("e => parseFloat(getComputedStyle(e).fontSize)")) >= 16
            words.fill("line\n" * 12)
            box, field = go.bounding_box(), words.bounding_box()
            assert box["y"] + box["height"] <= height and field["y"] + field["height"] <= box["y"] + 1, (box, field)
            assert m.evaluate("document.documentElement.scrollWidth<=innerWidth")
            m.wait_for_timeout(400)
            m.screenshot(path=f"start-phone-{width}.png")
            m.context.close()
        step("on a phone")

        quick_chats(page, home, arrived)
        step("quick chats run aside, and can be kept")

        # What waits in the agent's queue comes back into the prompt, with its files
        subprocess.run(["tmux", "-S", str(home / "tmux.sock"), "new-window", "-d", "-t", "main:", "-n", "queues", "-c", str(home / "work/queues"), "claude"], check=True)
        g.locator("nav a.row", has_text="Work on it for long").first.click()
        expect(g.locator(".user", has_text="Work on it for long")).to_be_visible()
        waits = g.locator(".outgoing")
        edit = waits.get_by_role("button", name=re.compile("^Edit"))

        def queue(text, count):
            prompt.fill(text)
            prompt.press("Enter")
            expect(waits).to_have_count(count)
            expect(waits.last).to_contain_text("Queued")

        queue("First the login", 1)
        expect(edit).to_have_text("Edit")
        g.locator("footer input[type=file]").set_input_files({"name": "dot.png", "mimeType": "image/png", "buffer": base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==")})
        expect(g.locator("li.done")).to_have_count(1)
        queue("Then this\nin two lines", 2)
        # One button for all of them, as Claude gives them back together
        expect(edit).to_have_count(1)
        expect(edit).to_have_text("Edit all")
        g.wait_for_timeout(600)
        g.screenshot(path="queue-edit.png")
        light = b.new_context(viewport={"width": 390, "height": 844}, has_touch=True, is_mobile=True, color_scheme="light").new_page()
        light.goto(g.url)
        expect(light.locator(".outgoing").get_by_role("button", name="Edit all")).to_be_visible()
        light.wait_for_timeout(600)
        light.screenshot(path="queue-edit-phone.png")
        assert light.evaluate("document.documentElement.scrollWidth<=innerWidth")
        light.context.close()
        prompt.fill("Already here")
        edit.click()
        expect(prompt).to_have_value("Already here\nFirst the login\n\nThen this\nin two lines")
        expect(waits).to_have_count(0)
        expect(g.locator("li.done")).to_have_count(1)
        g.wait_for_timeout(500)
        g.screenshot(path="queue-edited.png")
        # Nothing is left behind in the terminal, and the turn goes on
        screen = subprocess.run(["tmux", "-S", str(home / "tmux.sock"), "capture-pane", "-p", "-t", "main:queues"], check=True, capture_output=True, text=True).stdout
        assert "First the login" not in screen and "esc to interrupt" in screen, screen
        assert not (home / "queues.interrupted").exists()
        g.get_by_role("button", name="Remove dot.png").click()
        # Up in the empty prompt, as in the agent's own; an answer that gets lost is asked for again
        prompt.fill("")
        queue("Only this", 1)
        asked = []

        def lost(route):
            asked.append(route.request.post_data_json["operationId"])
            if len(asked) > 1:
                return route.continue_()
            route.fetch()
            route.abort()

        g.route("**/queue/take", lost)
        # The daemon has to have told of it: until then there is nothing to take back
        expect(edit).to_be_visible()
        prompt.press("ArrowUp")
        expect(prompt).to_have_value("Only this")
        expect(waits).to_have_count(0)
        assert len(asked) == 2 and asked[0] == asked[1], asked
        # The agent was faster: that is said, and what is written stays
        g.unroute("**/queue/take")
        prompt.fill("")
        queue("Too late", 1)
        g.route("**/queue/take", lambda r: r.fulfill(status=409, json={"code": "nothing_queued", "message": "no prompt waits in the queue", "phase": "before_write", "duplicateRisk": False}))
        prompt.fill("Mine")
        edit.click()
        expect(g.locator(".toasts")).to_contain_text("Couldn't edit")
        clear_of_prompt(g, "toast.png")
        size = g.viewport_size
        g.set_viewport_size({"width": 390, "height": 780})
        clear_of_prompt(g, "toast-phone.png")
        g.set_viewport_size(size)
        expect(prompt).to_have_value("Mine")
        g.unroute("**/queue/take")
        edit.click()
        expect(prompt).to_have_value("Mine\nToo late")
        expect(waits).to_have_count(0)
        g.route("**/queue/take", lost)
        # Nothing waits: the key does nothing
        prompt.fill("")
        prompt.press("ArrowUp")
        g.wait_for_timeout(500)
        assert len(asked) == 2 and prompt.input_value() == ""
        step("what is queued can be edited")

        # Somebody has begun to type in the terminal, and the cursor is inside of that
        g.unroute("**/queue/take")
        tmux = ["tmux", "-S", str(home / "tmux.sock")]
        subprocess.run([*tmux, "send-keys", "-t", "main:queues", "-l", "half a thought at the desk"], check=True)
        subprocess.run([*tmux, "send-keys", "-N", "9", "-t", "main:queues", "Left"], check=True)
        expect(g.locator(".draft")).to_contain_text("half a thought at the desk")
        prompt.fill("Go over it")
        prompt.press("Enter")
        refused = g.locator(".refused")
        expect(refused).to_contain_text("The terminal has an unsent draft.")
        expect(refused).to_contain_text("half a thought at the desk")
        expect(prompt).to_have_value("Go over it")
        g.screenshot(path="force-send.png")
        g.set_viewport_size({"width": 390, "height": 780})
        g.wait_for_timeout(400)
        g.screenshot(path="force-send-phone.png")
        g.set_viewport_size(size)
        refused.get_by_role("button", name="Replace draft and send").click()
        expect(waits.filter(has_text="Go over it")).to_have_count(1)
        expect(refused).to_have_count(0)
        expect(prompt).to_have_value("")
        expect(g.locator(".toasts")).to_contain_text("Draft in the terminal replaced")
        expect(g.locator(".toasts").get_by_role("button", name="Copy draft")).to_be_visible()
        screen = subprocess.run([*tmux, "capture-pane", "-p", "-t", "main:queues"], check=True, capture_output=True, text=True).stdout
        assert "half a thought" not in screen and "Go over it" in screen, screen
        step("a draft in the terminal can be sent over")
        print("start page errors:", errs)
        b.close()
        sys.exit(bool(errs))


def quick_chats(page, home, arrived):
    """A question in between: no folder to choose, and the page stays where it is."""
    from playwright.sync_api import expect

    def tmux(*args):
        return subprocess.run(["tmux", "-S", str(home / "tmux.sock"), *args], check=True, capture_output=True, text=True).stdout

    g = page(1280, 860)
    box = g.locator("main form.start")
    box.get_by_role("button", name="Folder").click()
    g.get_by_role("menuitemradio", name=re.compile("^Quick chat")).click()
    expect(box.get_by_role("button", name="Folder")).to_contain_text("Quick chat")
    box.get_by_role("textbox").fill("why is the sky blue?")
    before = g.url
    g.screenshot(path="quick-box.png")
    g.keyboard.press("Enter")
    expect(g.locator(".toasts")).to_contain_text("Quick chat started")
    expect(box.get_by_role("textbox")).to_have_value("")
    # The agent asked whether to trust its folder, which nobody had to answer
    listed = g.locator("nav .slot", has_text="why is the sky blue?")
    expect(listed).to_contain_text("Echo: why is the sky blue?")
    assert g.url == before and arrived("why is the sky blue?") == 1, g.url
    expect(g.locator("nav").get_by_role("button", name="Quick chats")).to_be_visible()
    expect(g.locator("main section[aria-label='Quick chats']")).to_contain_text("why is the sky blue?")
    assert "adhoc" in tmux("list-sessions")
    g.wait_for_timeout(400)
    g.screenshot(path="quick-list.png")

    # From the dialog, which has chosen it again
    g.get_by_role("button", name="New", exact=True).click()
    sheet = g.get_by_role("dialog", name="New conversation")
    expect(sheet.locator(".where b")).to_have_text("Quick chat")
    go = sheet.get_by_role("button", name="Start", exact=True)
    expect(go).to_be_disabled()
    sheet.get_by_label("Prompt", exact=True).fill("and at night?")
    g.wait_for_timeout(300)
    g.screenshot(path="quick-new.png")
    go.click()
    expect(sheet).to_have_count(0)
    expect(g.locator("nav .slot", has_text="and at night?")).to_contain_text("Echo")
    assert g.url == before

    # Kept, it is among the others, and so is its window
    listed.locator("a").click()
    expect(g.locator(".user", has_text="why is the sky blue?")).to_be_visible()
    keep = g.locator("main header").get_by_role("button", name="Keep")
    g.wait_for_timeout(500)
    g.screenshot(path="quick-open.png")
    keep.click()
    expect(keep).to_have_count(0)
    expect(g.locator(".toasts")).to_contain_text("Kept as")
    assert "why is the sky blue?" in tmux("list-windows", "-t", "=main:")
    g.context.close()

    # On a phone
    m = page(390, 844, True)
    expect(m.locator("nav.phone section[aria-label='Quick chats']")).to_contain_text("and at night?")
    m.screenshot(path="quick-phone.png")
    m.locator("nav.phone a", has_text="and at night?").click()
    expect(m.locator("main header").get_by_role("button", name="Keep")).to_be_visible()
    assert m.evaluate("document.documentElement.scrollWidth<=innerWidth")
    m.wait_for_timeout(500)
    m.screenshot(path="quick-phone-open.png")
    m.context.close()

    # An ordinary one can start aside too
    g = page(1280, 860)
    g.get_by_role("button", name="New", exact=True).click()
    sheet = g.get_by_role("dialog", name="New conversation")
    sheet.get_by_role("group", name="Recent folders").get_by_role("button", name="app").click()
    sheet.get_by_label("Open automatically").uncheck()
    sheet.get_by_label("Prompt", exact=True).fill("tidy up aside")
    sheet.get_by_role("button", name="Start", exact=True).click()
    expect(g.locator(".toasts")).to_contain_text("started")
    expect(g.locator("nav .slot", has_text="tidy up aside")).to_contain_text("Echo")
    assert g.url == before and arrived("tidy up aside") == 1
    g.context.close()


def clear_of_prompt(g, shot):
    """A notice stands above the prompt box, in the middle of its column."""
    g.wait_for_timeout(500)
    g.screenshot(path=shot)
    note, foot, main = (g.locator(what).bounding_box() for what in (".toast >> nth=-1", "main footer", "main"))
    middle = lambda box: box["x"] + box["width"] / 2
    assert foot["y"] - 70 < note["y"] + note["height"] <= foot["y"], (note, foot)
    assert abs(middle(note) - middle(main)) < 2, (note, main)


def updated(b, url, errs):
    """A page that stayed open over an update still opens a terminal."""
    from playwright.sync_api import expect

    code = re.compile(r"/assets/terminal-[^/]+\.js$")
    shown = lambda g: expect(g.locator(".xterm-screen").first).to_be_visible()

    def page():
        # The worker would answer from what it keeps
        g = b.new_context(viewport={"width": 1100, "height": 700}, service_workers="block").new_page()
        g.on("pageerror", lambda e: errs.append(str(e)))
        return g

    # Loaded ahead, so that nothing is missing when the files are gone
    g = page()
    with g.expect_response(code):
        g.goto(url)
    g.wait_for_load_state("networkidle")
    g.route("**/assets/**", lambda r: r.fulfill(status=404))
    g.evaluate("location.hash = '#/t/0'")
    shown(g)
    g.context.close()
    print("ok blank: the terminal is there before it is asked for", flush=True)

    # Gone before that: the page is an old one, and loads anew by itself
    g = page()
    loads = []
    g.on("request", lambda r: r.resource_type == "document" and loads.append(1))
    g.route(code, lambda r: r.fulfill(status=404) if len(loads) < 2 else r.continue_())
    g.route(re.compile(r"^https?://[^/]+/$"), lambda r: r.fulfill(body='<script type="module" src="/assets/index-newer.js"></script>') if r.request.resource_type == "fetch" else r.continue_())
    g.goto(f"{url}#/t/0")
    shown(g)
    assert len(loads) == 2, loads
    # Not again and again
    g.route(code, lambda r: r.fulfill(status=404))
    g.reload()
    said = g.get_by_role("alert").filter(has_text="Couldn't load the terminal.")
    expect(said.get_by_role("button", name="Reload")).to_be_visible()
    g.screenshot(path="terminal-gone.png")
    g.wait_for_timeout(500)
    assert len(loads) == 3, loads
    g.context.close()
    print("ok blank: an old page loads anew, once", flush=True)


def blank(url):
    """A terminal whose GPU draws nothing is noticed, and drawn without it."""
    from playwright.sync_api import expect, sync_playwright

    expect.set_options(timeout=20000)
    errs = []
    with sync_playwright() as p:
        b = p.chromium.launch(args=["--use-angle=swiftshader", "--enable-unsafe-swiftshader"])
        gpu = ".xterm-screen canvas:not([class])"

        def page(broken):
            c = b.new_context(viewport={"width": 1100, "height": 700})
            if broken:
                c.add_init_script("WebGL2RenderingContext.prototype.drawElementsInstanced = function () {}")
            g = c.new_page()
            g.on("pageerror", lambda e: errs.append(str(e)))
            g.goto(f"{url}#/t/0")
            expect(g.locator(gpu)).to_have_count(1)
            return g

        well, bad = page(False), page(True)
        # Then the rows are elements with the text in them
        expect(bad.locator(gpu)).to_have_count(0)
        expect(bad.locator(".xterm-rows")).to_contain_text("$")
        bad.screenshot(path="blank-healed.png")
        for _ in range(50):
            if "Unpainted" in (said := pathlib.Path("start-web.log").read_text()):
                break
            time.sleep(0.1)
        assert "a terminal stayed blank" in said and "Unpainted" in said, said[-500:]
        print("ok blank: drawn without the GPU, and the gateway's log says why", flush=True)
        # Looked at as well by now, and left alone, the layer for images included
        well.wait_for_timeout(2000)
        expect(well.locator(gpu)).to_have_count(1)
        assert well.evaluate("!!document.querySelector('.xterm-screen .pictures').getContext('2d')"), "images have no layer to draw on"
        print("ok blank: one that is drawn stays as it is", flush=True)
        updated(b, url, errs)
        print("blank page errors:", errs)
        b.close()
        sys.exit(bool(errs))


class Slow:
    """The gateway behind a line that can be slow, and a page that can be a newer one."""

    def __init__(self, url):
        from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

        slow = self
        self.wait, self.broken, self.more = 0, False, ""

        class Pass(BaseHTTPRequestHandler):
            def do_GET(self):
                page = self.path == "/"
                if page:
                    time.sleep(slow.wait)
                if self.path == "/assets/newer.js":
                    status, kind, body = 200, "text/javascript", b""
                elif page and slow.broken:
                    status, kind, body = 502, "text/html", b"<title>502</title>"
                else:
                    try:
                        with urllib.request.urlopen(url.rstrip("/") + self.path) as got:
                            status, kind, body = got.status, got.headers["content-type"], got.read()
                    except urllib.error.HTTPError as e:
                        status, kind, body = e.code, "text/plain", b""
                if page and not slow.broken:
                    body = body.replace(b"</head>", slow.more.encode() + b"</head>")
                try:
                    self.send_response(status)
                    self.send_header("content-type", kind or "text/plain")
                    self.send_header("content-length", str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                except OSError:
                    pass  # The browser took the kept one

            def log_message(self, *_):
                pass

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Pass)
        self.server.daemon_threads = True
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.url = f"http://localhost:{self.server.server_address[1]}/"


def opening(b, url, errs):
    """What is there before the page is, and the kept page when the server is slow."""
    from playwright.sync_api import expect

    def there(what):
        for _ in range(200):
            if g.evaluate(what):
                return
            g.wait_for_timeout(50)
        raise AssertionError(what)

    for motion in ("no-preference", "reduce"):
        c = b.new_context(viewport={"width": 390, "height": 780}, color_scheme="dark", reduced_motion=motion, service_workers="block")
        g = c.new_page()
        g.on("pageerror", lambda e: errs.append(str(e)))
        held = []
        g.route(re.compile("/assets/index-.*js"), lambda r: held.append(r))
        g.goto(url, wait_until="commit")
        logo = g.get_by_role("status", name="Loading")
        expect(logo).to_be_visible()
        g.wait_for_timeout(800)
        box = g.locator("#start svg").bounding_box()
        assert abs(box["x"] + box["width"] / 2 - 195) < 2 and abs(box["y"] + box["height"] / 2 - 390) < 2, box
        ground = "getComputedStyle(document.querySelector('#start')).backgroundColor"
        assert g.evaluate(ground) == "oklch(0.245 0.024 258)", g.evaluate(ground)
        moving = g.evaluate("document.getAnimations().filter((a) => a.playState === 'running').length")
        assert (moving > 0) == (motion != "reduce"), (motion, moving)
        g.screenshot(path=f"opening-{motion}.png")
        while not held:
            g.wait_for_timeout(50)
        held[0].continue_()
        expect(g.locator("#start")).to_have_count(0)
        expect(g.locator("a[href^='#/s/']:visible").first).to_be_visible()
        # The colours that were chosen are there from the start
        g.evaluate("localStorage.setItem('theme', 'termuxpp'); localStorage.setItem('scheme', 'light')")
        held.clear()
        g.reload(wait_until="commit")
        expect(logo).to_be_visible()
        there(ground + " === 'rgb(252, 248, 255)'")
        c.close()
    print("ok opening: the logo until the page is there", flush=True)

    line = Slow(url)
    c = b.new_context(viewport={"width": 1100, "height": 700})
    g = c.new_page()
    g.on("pageerror", lambda e: errs.append(str(e)))
    g.goto(line.url)

    there("caches.open('shell').then((c) => c.match('/')).then((r) => !!r && !!navigator.serviceWorker.controller)")
    line.wait, line.more = 5, '<meta name="newer"><script src="/assets/newer.js"></script>'
    began = time.time()
    g.goto(line.url, wait_until="commit")
    there("!document.querySelector('#start') && !!document.querySelector('#app')?.firstElementChild")
    took = time.time() - began
    assert took < 3, f"it waits for a slow server: {took:.1f} s"
    assert not g.locator("meta[name=newer]").count()
    there("caches.open('shell').then((c) => Promise.all([c.match('/').then((r) => r.text()), c.match('/assets/newer.js')])).then(([t, f]) => t.includes('newer') && !!f)")
    line.more = ""
    g.goto(line.url, wait_until="commit")
    there("!document.querySelector('#start')")
    assert g.locator("meta[name=newer]").count(), "what came late is not there the next time"
    # Chromium asks for one address once at a time: until the slow answers are through
    g.wait_for_timeout(11000)
    line.wait, line.broken = 0, True
    g.goto(line.url)
    there("!document.querySelector('#start')")
    assert g.title() != "502", "the proxy's error page"
    line.broken = False
    g.goto(line.url)
    assert not g.locator("meta[name=newer]").count(), "a quick server's page is not taken"
    c.close()
    line.server.shutdown()


def alone(part, says):
    """A part of its own that only looks, and what it says when it is through."""

    def start(url):
        from playwright.sync_api import expect, sync_playwright

        expect.set_options(timeout=20000)
        errs = []
        with sync_playwright() as p:
            b = p.chromium.launch()
            part(b, url, errs)
            print("ok", says, flush=True)
            print(f"{part.__name__} page errors:", errs)
            b.close()
            sys.exit(bool(errs))

    return start


if __name__ == "__main__":
    # scripts/android-e2e has the same conversation, and no Playwright
    if not sys.argv[1].endswith("seed"):
        unfolded()
    {"seed": seed, "test": test, "board": board, "hosts": hosts, "controls": controls, "panels": panels, "composer": composer, "move-seed": move_seed, "move": move, "hop": hop, "menus": menus, "tasks": tasks, "push": push, "start": start, "blank": blank,
     "talk": alone(talk, "the open conversation, on three screens"),
     "layouts": alone(layouts, "dense list, bar, sheets, keys, tablet and landscape"),
     "reading": alone(reading, "fonts, the buttons and long answers"),
     "opening": alone(opening, "the kept page when the server is slow"),
     "hearing": lambda url: hearing(url, sys.argv[3]),
     "speaking": alone(speaking, "what is said becomes a prompt"),
     "finding": alone(finding, "text is found in the open conversation, and the next that asks is a tap away")}[sys.argv[1]](sys.argv[2])
