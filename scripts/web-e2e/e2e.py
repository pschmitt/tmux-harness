"""The browser side of run.sh: `seed DIR` prints the transcript the stub starts
with, `test URL` drives the page."""

import json
import pathlib
import re
import sys
import time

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
    turns += [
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
        """The view stays at the end."""
        time.sleep(0.3)
        left = g.locator(".scroll").last.evaluate("e=>e.scrollHeight-e.scrollTop-e.clientHeight")
        assert left < 5, (when, left)

    with sync_playwright() as p:
        b = p.chromium.launch()
        c = b.new_context(viewport={"width": 1280, "height": 860}, color_scheme="dark")
        g = c.new_page()
        g.on("console", lambda m: errs.append(m.text) if m.type == "error" else None)
        g.on("pageerror", lambda e: errs.append(str(e)))
        g.goto(url)
        row = g.locator("nav .row").first
        expect(row).to_be_visible()
        step("session listed")
        row.click()
        ans = g.locator(".answer").last
        expect(ans).to_contain_text("What changed")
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
        k = g.locator(".user").count()
        s.evaluate("e=>e.scrollTop=0")
        g.get_by_role("button", name="Show earlier").click()
        expect(g.locator(".user").nth(k + 5)).to_be_attached()
        assert s.evaluate("e=>e.scrollTop") > 200
        step("older page keeps place")
        g.locator(".rail button").first.hover()
        expect(g.locator(".rail button").first.locator("span")).to_be_visible()
        g.get_by_role("button", name="Go to latest").click()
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
        card = g.get_by_role("region", name="The agent asks")
        expect(card).to_contain_text("Do you want to proceed?")
        expect(g.locator("h2.urgent")).to_be_visible()
        expect(g).to_have_title(re.compile(r"^\(1\)"))
        gap("ask")
        shot("ask.png")
        card.get_by_role("button", name="Yes").click()
        expect(g.locator(".answer").last).to_contain_text("You pressed 1")
        expect(card).to_have_count(0)
        gap("approve")
        assert g.get_by_role("button", name="Approve").count() == 0
        step("approve")
        g.set_viewport_size({"width": 390, "height": 780})
        shot("phone.png")
        g.get_by_label("All conversations").click()
        expect(g.locator("nav")).to_be_visible()
        shot("phone-list.png")
        assert g.evaluate("document.documentElement.scrollWidth<=innerWidth")
        g.locator("nav .row").first.click()
        g.set_viewport_size({"width": 1280, "height": 860})
        g.get_by_role("button", name="New", exact=True).click()
        expect(g.locator(".entries button").first).to_be_visible()
        shot("new.png")
        g.get_by_role("button", name="Cancel").click()
        expect(g.locator("dialog[open]")).to_have_count(0)
        g.get_by_role("button", name="History", exact=True).click()
        expect(g.locator("dialog .list button").first).to_be_visible()
        shot("history.png")
        g.get_by_role("button", name="Done").click()
        g.get_by_role("button", name="Close", exact=True).click()
        g.get_by_role("button", name="Close conversation").click()
        g.get_by_role("button", name="Reopen").click()
        expect(g.locator(".answer").last).to_contain_text("You pressed 1")
        step("close, reopen")
        assert g.locator(".answer .hljs-keyword").count() >= 1
        g.keyboard.press("Control+k")
        expect(g.get_by_role("option")).not_to_have_count(0)
        shot("palette.png")
        g.get_by_role("combobox").fill("theme violet")
        g.keyboard.press("Enter")
        assert g.evaluate("document.documentElement.dataset.theme") == "violet"
        shot("violet.png")
        box.fill("ask")
        box.press("Enter")
        expect(card).to_be_visible()
        g.keyboard.press("Control+k")
        g.get_by_role("combobox").fill("overview")
        g.keyboard.press("Enter")
        expect(g.locator("[data-window]")).to_have_count(1)
        expect(g.locator(".signal")).to_have_count(1)
        shot("board.png")
        g.keyboard.press("Alt+ArrowDown")
        card.get_by_role("button", name="Yes").click()
        expect(card).to_have_count(0)
        g.keyboard.press("Control+k")
        g.get_by_role("combobox").fill("theme slate")
        g.keyboard.press("Enter")
        step("palette, themes, board, keys")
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
        g.get_by_role("button", name="Fit window").click()
        g.get_by_role("button", name="Larger text").click()
        step("terminal")
        expect(g.locator("nav .row")).to_have_count(2)
        time.sleep(6)
        expect(g.locator("nav .row")).to_have_count(2)
        step("a terminal is no second conversation")
        g.get_by_role("button", name="New terminal").click()
        expect(g.locator("nav a.row")).to_have_count(3)
        expect(g.locator(".picked")).to_have_count(1)
        g.locator("nav .row").first.click()
        g.get_by_role("link", name="Terminal", exact=True).click()
        expect(g.get_by_role("button", name="Chat")).to_be_visible()
        time.sleep(1)
        shot("agent-terminal.png")
        g.get_by_role("button", name="Chat").click()
        expect(g.locator(".answer").last).to_be_visible()
        touch = b.new_context(viewport={"width": 390, "height": 780}, has_touch=True, is_mobile=True, color_scheme="dark")
        phone = touch.new_page()
        phone.on("pageerror", lambda e: errs.append(str(e)))
        phone.goto(url + "#/t/1")
        expect(phone.locator(".xterm-screen")).to_be_visible()
        expect(phone.get_by_role("button", name="Esc")).to_be_visible()
        time.sleep(1)
        phone.screenshot(path="phone-terminal.png")
        assert phone.evaluate("document.documentElement.scrollWidth<=innerWidth")
        touch.close()
        step("new terminal, to the chat and back, on a phone")
        crowd = b.new_page(viewport={"width": 1440, "height": 900})
        crowd.on("pageerror", lambda e: errs.append(str(e)))
        crowd.route_web_socket(re.compile("/v1/events"), lambda ws: ws.send(json.dumps(many())))
        crowd.goto(url)
        expect(crowd.locator("[data-window]")).to_have_count(11)
        expect(crowd.locator("svg g path:first-child")).to_have_count(11 + crowd.locator("svg.lucide g path:first-child").count())
        time.sleep(0.6)
        crowd.screenshot(path="crowd.png")
        crowd.close()
        step("board with many windows")
        g.emulate_media(color_scheme="light")
        shot("light.png")
        print("console errors:", errs)
        b.close()
        sys.exit(bool(errs))


if __name__ == "__main__":
    {"seed": seed, "test": test}[sys.argv[1]](sys.argv[2])
