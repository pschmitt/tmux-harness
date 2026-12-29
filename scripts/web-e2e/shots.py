#!/usr/bin/env python3
"""The pictures of docs/web.md, of a setup that does not exist.

Everything the page asks for is answered here: no daemon, no tmux, no agent and
no host is involved, so nothing real can get into a picture. A request that has
no answer here fails the run. Build the page first, then:

  nix develop .#web-e2e -c python3 scripts/web-e2e/shots.py docs/images
"""

import functools
import http.server
import json
import re
import sys
import threading
import time
from pathlib import Path

DIST = Path(__file__).resolve().parents[2] / "crates/tmux-harness-web/web/dist"
HOME = "/home/ada/code"
CLAUDE = {"agent": "claude", "agentId": "claude", "label": "Claude", "color": "#f5a582", "model": "claude-opus-5-6", "effort": "high", "permissionMode": "default"}
CODEX = {"agent": "codex", "agentId": "codex", "label": "Codex", "color": "#48cdb9", "model": "gpt-6-codex", "effort": "medium"}
AGY = {"agent": "agy", "agentId": "agy", "label": "Antigravity", "color": "#8bb5ff", "model": "gemini-4-neon-medium"}
OPENCODE = {"agent": "opencode", "agentId": "opencode", "label": "OpenCode", "color": "#c3c9d6", "model": "claude-sonnet-5-6"}


def ago(minutes):
    return time.time() - 60 * minutes


def ahead(hours):
    return time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(time.time() + 3600 * hours))


def talk(n, agent, project, title, state, minutes, **more):
    return agent | {
        "id": f"{agent['agent']}:{n}", "tmuxSession": "$0", "tmuxSessionName": "main", "windowId": f"@{n}", "windowIndex": n,
        "windowName": project, "paneId": f"%{n}", "cwd": f"{HOME}/{project}", "title": title, "state": state, "since": ago(minutes),
    } | more


APPROVAL = {
    "id": "d2", "title": "Bash command", "question": "Do you want to proceed?",
    "detail": ["cargo publish --dry-run", "Check the crate"],
    "options": [{"key": "1", "label": "Yes", "selected": True}, {"key": "2", "label": "No", "selected": False}],
}
HERE = [
    talk(1, CLAUDE, "tide-clock", "Tides are an hour off in summer", "working", 4,
         step={"name": "Bash", "summary": "Bash: Run the tests of the tide tables", "startedAt": ago(0.6) * 1000},
         tokens={"total": 184_000, "context": 76_000, "window": 200_000, "contextPercent": 38, "cost": 1.92},
         tasks=[{"id": "t1", "kind": "shell", "label": "Serve the preview", "detail": "just preview", "status": "running", "startedAt": ago(12) * 1000}]),
    talk(2, CODEX, "seed-catalog", "Publish the first release", "waiting", 2, dialog=APPROVAL),
    talk(3, CLAUDE, "recipes", "Scale recipes to the number of guests", "done", 9,
         lastWords="Amounts now follow the number of guests, and eggs are rounded to whole ones. All 86 tests pass."),
    talk(4, AGY, "garden-planner", "Colours for the bed plan", "idle", 95, lastSnippet="The palette has eight colours that stay apart for colour-blind readers."),
]
BUILD = [
    talk(1, OPENCODE, "star-map", "Load the star catalogue faster", "working", 11,
         step={"name": "Read", "summary": f"Read: {HOME}/star-map/src/catalog/index.ts", "startedAt": ago(0.1) * 1000}),
    talk(2, CLAUDE, "bird-calls", "Tell a blackbird from a thrush", "done", 31,
         lastWords="The model tells them apart in 94 of 100 recordings; the rest are mostly wind."),
]
HOSTS = [
    {"name": "", "label": "desk", "color": "#7aa2f7", "icon": "desktop"},
    {"name": "build", "label": "build", "color": "#bb9af7", "icon": "server"},
    {"name": "laptop", "label": "laptop", "color": "#9ece6a", "icon": "laptop"},
]
USAGE = [
    {"agentId": "claude", "primaryPercent": 34, "weeklyPercent": 52, "pace": 4, "reset": "4:10 PM", "weeklyResetAt": ahead(80)},
    {"agentId": "codex", "primaryPercent": 12, "weeklyPercent": 27, "pace": -9, "reset": "5:30 PM", "weeklyResetAt": ahead(60)},
    {"agentId": "agy", "primaryPercent": 8, "weeklyPercent": 16, "pace": -3, "reset": "6:00 PM", "weeklyResetAt": ahead(110)},
]
EFFORTS = ["low", "medium", "high", "max"]
AGENTS = [
    {"id": "claude", "kind": "claude", "label": "Claude", "color": CLAUDE["color"], "defaultModel": "opus", "models": [
        {"id": "opus", "label": "Opus 5.6", "resolved": "claude-opus-5-6", "efforts": EFFORTS},
        {"id": "sonnet", "label": "Sonnet 5.6", "resolved": "claude-sonnet-5-6", "efforts": EFFORTS}]},
    {"id": "codex", "kind": "codex", "label": "Codex", "color": CODEX["color"], "models": [{"id": "gpt-6-codex", "label": "GPT-6 Codex", "efforts": EFFORTS[:3]}]},
    {"id": "agy", "kind": "agy", "label": "Antigravity", "color": AGY["color"], "models": []},
    {"id": "opencode", "kind": "opencode", "label": "OpenCode", "color": OPENCODE["color"], "models": []},
]
FOLDERS = ["bird-calls", "garden-planner", "recipes", "seed-catalog", "star-map", "tide-clock"]


def window(n, name, command, project):
    return {"id": f"@{n}", "index": n, "session": "$0", "sessionName": "main", "command": command, "panes": 1, "cwd": f"{HOME}/{project}", "name": name}


WINDOWS = {
    "": [*(window(s["windowIndex"], s["windowName"], s["agent"], s["windowName"]) for s in HERE), window(5, "shell", "zsh", "tide-clock"), window(6, "logs", "journalctl", "recipes")],
    "build": [window(s["windowIndex"], s["windowName"], s["agent"], s["windowName"]) for s in BUILD],
}
DIFF = """@@ -18,7 +18,8 @@ pub fn high_water(station: &Station, day: Date) -> Vec<Tide> {
     let table = station.table(day.year());
     table
         .on(day)
-        .map(|t| Tide { at: t.at.assume_offset(station.offset), height: t.height })
+        // The tables are in standard time all year
+        .map(|t| Tide { at: t.at.assume_utc().to_zone(station.zone), height: t.height })
         .collect()
 }"""
ANSWER = """The tables are in **standard time all year**, but the clock added the station's
offset as if they followed summer time. I now read them as UTC and convert them with the station's zone:

| Day | Before | After |
| --- | --- | --- |
| 14 January | 06:12 | 06:12 |
| 14 July | 07:48 | 08:48 |

The two July tests failed before the change. I am running the others now."""


def tool(n, name, summary, told, output=None, status="ok"):
    return {"kind": "tool_call", "id": f"c{n}", "name": name, "summary": f"{name}: {summary}", "status": status, "input": json.dumps(told)} | ({"output": output} if output else {})


ITEMS = [
    {"kind": "user", "id": "u0", "text": "What does `Station::offset` stand for?"},
    {"kind": "assistant", "id": "a0", "markdown": "The station's distance from UTC in winter. It is only used when a table is read."},
    {"kind": "user", "id": "u1", "text": "In July the clock shows high water an hour too early. Can you find out why, and add a test?"},
    tool(1, "Grep", "Find where the offset is used", {"pattern": "assume_offset", "description": "Find where the offset is used"}, "src/tides.rs:21"),
    tool(2, "Read", f"{HOME}/tide-clock/src/tides.rs", {"file_path": f"{HOME}/tide-clock/src/tides.rs"}),
    {"kind": "diff", "id": "d1", "path": f"{HOME}/tide-clock/src/tides.rs", "diff": DIFF, "status": "ok", "added": 2, "removed": 1},
    tool(3, "Bash", "Run the summer tests", {"command": "cargo test summer", "description": "Run the summer tests"}, "test result: ok. 2 passed"),
    {"kind": "assistant", "id": "a1", "markdown": ANSWER},
    {"kind": "user", "id": "u2", "text": "Good. Run all of them, please."},
    tool(4, "Bash", "Run the tests of the tide tables", {"command": "cargo test --workspace", "description": "Run the tests of the tide tables"}, status="running"),
]
ASKED = [
    {"kind": "user", "id": "u0", "text": "Is the crate ready for its first release?"},
    tool(1, "Bash", "cargo package --list", {"command": "cargo package --list"}, "Cargo.toml\nREADME.md\nsrc/lib.rs"),
    {"kind": "assistant", "id": "a0", "markdown": "Nearly. The description was missing, so I added one. Next I would like to do a **dry run**, which uploads nothing."},
]


def terminal():
    """A shell with a few commands, as tmux draws it."""
    def e(code, text):
        return f"\x1b[{code}m{text}\x1b[0m"

    prompt = lambda path: f"{e('1;34', path)} {e('32', 'main')} {e('1;35', '❯')} "
    lines = [
        prompt("~/code/tide-clock") + "git log --oneline -4",
        f"{e('33', '9c41f07')} {e('1;32', '(HEAD -> main)')} Tides follow the station's zone",
        f"{e('33', '51be2aa')} Tests for the days the clocks change",
        f"{e('33', 'e08d6c3')} Draw the moon beside the hands",
        f"{e('33', '27f9b10')} Read the tables of all stations at once",
        prompt("~/code/tide-clock") + "cargo test",
        f"{e('1;32', '   Compiling')} tide-clock v0.4.0 (/home/ada/code/tide-clock)",
        f"{e('1;32', '    Finished')} `test` profile in 3.18s",
        "",
        "running 6 tests",
        *(f"test {name} ... {e('32', 'ok')}" for name in ["moon::full", "moon::new", "tables::all_stations", "tides::summer_time", "tides::winter_time", "tides::neap"]),
        "",
        f"test result: {e('32', 'ok')}. 6 passed; 0 failed; 0 ignored; finished in 0.04s",
        "",
        prompt("~/code/tide-clock"),
    ]
    return ("\x1b[2J\x1b[H" + "\r\n".join(lines)).encode()


class Quiet(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *_):
        pass


def main(out):
    from playwright.sync_api import expect, sync_playwright

    out.mkdir(parents=True, exist_ok=True)
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), functools.partial(Quiet, directory=DIST))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    url = f"http://127.0.0.1:{server.server_port}/"
    wrong = []

    def answer(route):
        """What the gateway and the daemons would say."""
        path = route.request.url.removeprefix(url.rstrip("/")).split("?")[0]
        there = re.match(r"/h/([^/]+)(/.*)", path)
        host, path = there.groups() if there else ("", path)
        ok = lambda data: route.fulfill(json=data)
        if host == "laptop":
            return route.fulfill(status=502, json={"message": "No route to host"})
        if path == "/hosts":
            return ok({"here": "desk", "hosts": HOSTS})
        if path == "/auth/session":
            return ok({"user": "ada"})
        if path in ("/auth/apps", "/moves"):
            return ok([])
        if path == "/push":
            return ok({"key": None})
        if path == "/v1/health":
            return ok({})
        if path == "/v1/usage":
            return ok({"usage": USAGE if not host else USAGE[:1]})
        if path == "/v1/agents":
            return ok({"agents": AGENTS})
        if path == "/v1/dirs":
            return ok({"current": f"{HOME}/tide-clock", "displayPath": "~/code/tide-clock", "parent": HOME,
                       "entries": [{"name": f, "path": f"{HOME}/{f}", "isGitRepo": True} for f in FOLDERS]})
        if path == "/v1/history":
            return ok({"items": []})
        if path == "/term/windows":
            return ok(WINDOWS[host])
        if found := re.fullmatch(r"/v1/sessions/([^/]+)/messages", path):
            here = {"claude%3A1": (HERE[0], ITEMS), "codex%3A2": (HERE[1], ASKED)}
            session, items = here.get(found[1], (HERE[2], ITEMS[:2])) if not host else (BUILD[0], ITEMS[:2])
            return ok({"session": session, "items": items, "byteOffset": 0, "total": 48})
        wrong.append(f"{route.request.method} {host}{path}")
        return route.fulfill(status=404, json={"message": "not in this picture"})

    def events(ws):
        if "/h/laptop/" in ws.url:
            return ws.close()
        build = "/h/build/" in ws.url
        ws.send(json.dumps({"type": "snapshot", "host": "build" if build else "desk", "sessions": BUILD if build else HERE, "shelf": []}))

    def conversation(ws):
        ws.send(json.dumps({"type": "ready", "byteOffset": 0}))
        mine = next((s for s in HERE if s["id"].replace(":", "%3A") in ws.url and "/h/" not in ws.url), HERE[2])
        ws.send(json.dumps({"type": "state", "state": mine["state"], "dialog": mine.get("dialog")}))

    def shell(ws):
        ws.send(json.dumps({"window": "@5", "prefix": "C-b"}))
        ws.send(terminal())

    with sync_playwright() as p:
        # Without WebGL: an emulated pixel ratio gives xterm.js a canvas of the wrong size
        browser = p.chromium.launch(args=["--disable-3d-apis"])

        def page(width, height, at="", phone=False, theme="slate", light=False):
            c = browser.new_context(
                viewport={"width": width, "height": height}, device_scale_factor=2 if phone else 1.5, has_touch=phone, is_mobile=phone,
                color_scheme="light" if light else "dark", reduced_motion="reduce", locale="en-GB", timezone_id="UTC", service_workers="block",
            )
            g = c.new_page()
            g.on("pageerror", lambda e: wrong.append(str(e)))
            g.add_init_script(f"localStorage.setItem('theme', '{theme}')")
            g.route(re.compile(re.escape(url) + r"(hosts|moves|push|auth/|v1/|h/|term/)"), answer)
            g.route_web_socket(re.compile(r"/v1/events"), events)
            g.route_web_socket(re.compile(r"/v1/sessions/.*/ws"), conversation)
            g.route_web_socket(re.compile(r"/term/.*/ws"), shell)
            g.goto(url + at)
            return g

        def shot(g, name):
            g.wait_for_timeout(1200)
            g.screenshot(path=out / f"{name}.png")
            g.context.close()

        g = page(1360, 850)
        # Those of both computers are there
        expect(g.locator("main :is(.ask, .item, .answer)", has_text="Load the star catalogue faster")).to_be_visible()
        shot(g, "start")

        g = page(1360, 850, "#/s/claude%3A1")
        expect(g.locator("table")).to_be_visible()
        g.locator(".block.work > details > summary").first.click()
        shot(g, "conversation")

        g = page(1360, 850, "#/s/claude%3A1")
        g.locator("article > header h2 button").click()
        expect(g.get_by_role("dialog", name="Manage conversation")).to_be_visible()
        shot(g, "manage")

        g = page(1360, 850)
        g.get_by_role("button", name=re.compile("^New")).first.click()
        box = g.get_by_role("dialog").get_by_role("textbox").first
        box.fill("Show the next low water as well, below the hands.")
        shot(g, "new")

        g = page(1360, 850, "#/t/5")
        expect(g.locator(".xterm-screen")).to_be_visible()
        shot(g, "terminal")

        g = page(1360, 850, "#/s/claude%3A1", light=True)
        expect(g.locator("table")).to_be_visible()
        shot(g, "light")

        for name, at in [("phone-start", ""), ("phone-conversation", "#/s/claude%3A1"), ("phone-question", "#/s/codex%3A2"), ("phone-terminal", "#/t/5")]:
            shot(page(390, 800, at, phone=True), name)
        browser.close()
    server.shutdown()
    if wrong:
        sys.exit("not answered, or an error of the page:\n" + "\n".join(sorted(set(wrong))))


if __name__ == "__main__":
    main(Path(sys.argv[1]))
