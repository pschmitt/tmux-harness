"""Moves of conversations between two hosts of its own, on a slow line, and with every part of it killed in every step.

moves.py DIR TARGET PORT: DIR is empty, TARGET has debug/, PORT is free. Never touches another tmux server.
"""
import base64
import http.client
import json
import os
import pathlib
import re
import shutil
import signal
import socket
import subprocess
import sys
import threading
import time
import uuid

base, target, port = pathlib.Path(sys.argv[1]).resolve(), pathlib.Path(sys.argv[2]), int(sys.argv[3])
SIGNALS = [getattr(signal, name) for name in os.environ.get("SIGNALS", "SIGKILL").split()]
PATIENCE = 60


def until(what, check, patience=PATIENCE):
    end = time.time() + patience
    while True:
        answer = check()
        if answer:
            return answer
        if time.time() > end:
            raise AssertionError(f"not in time: {what}")
        time.sleep(0.1)


class Relay:
    """Between the gateway and a daemon: as slow as `rate` bytes a second, and holding back what has `hold` in its path."""

    def __init__(self, at, to):
        self.at, self.to, self.rate, self.hold = at, to, None, None
        # Called with each path before it goes on
        self.sees = lambda path: None
        server = socket.socket(socket.AF_UNIX)
        server.bind(str(at))
        server.listen(64)
        threading.Thread(target=self.serve, args=(server,), daemon=True).start()

    def serve(self, server):
        while True:
            one, _ = server.accept()
            threading.Thread(target=self.carry, args=(one,), daemon=True).start()

    def carry(self, one):
        try:
            first = one.recv(65536)
            path = first.split(b" ", 2)[1].decode() if first.count(b" ") > 1 else ""
            while self.hold and self.hold in path:
                time.sleep(0.05)
            self.sees(path)
            other = socket.socket(socket.AF_UNIX)
            other.connect(str(self.to))
        except OSError:
            return one.close()
        slow = path.startswith("/v1/transfers?")

        def pump(a, b, part, slow):
            try:
                while part:
                    b.sendall(part)
                    if slow and self.rate:
                        time.sleep(len(part) / self.rate)
                    part = a.recv(16384 if slow and self.rate else 65536)
                b.shutdown(socket.SHUT_WR)
            except OSError:
                for s in (a, b):
                    try:
                        s.shutdown(socket.SHUT_RDWR)
                    except OSError:
                        pass

        def answer():
            try:
                pump(other, one, other.recv(65536), False)
            except OSError:
                # Closing alone is not seen while the other thread reads
                try:
                    one.shutdown(socket.SHUT_RDWR)
                except OSError:
                    pass

        back = threading.Thread(target=answer, daemon=True)
        back.start()
        pump(one, other, first, slow)
        back.join()
        one.close()
        other.close()


def ask(sock, method, path, body=None):
    link = http.client.HTTPConnection("localhost", timeout=30)
    link.sock = socket.socket(socket.AF_UNIX)
    link.sock.settimeout(30)
    link.sock.connect(str(sock))
    headers = {"Content-Type": "application/json", "Origin": "http://localhost"}
    try:
        link.request(method, path, None if body is None else json.dumps(body), headers)
    except BrokenPipeError:
        # Refused before the body was there; the answer says why
        pass
    answer = link.getresponse()
    text = answer.read()
    link.close()
    try:
        return answer.status, json.loads(text)
    except ValueError:
        return answer.status, text.decode()


class Host:
    def __init__(self, name):
        self.name, self.home = name, base / name
        (self.home / "run").mkdir(parents=True)
        (self.home / "bin").mkdir()
        # A clone takes as long as we want
        git = shutil.which("git")
        stub = self.home / "bin/git"
        stub.write_text(f'#!/bin/sh\ncase " $* " in *" clone "*) while [ -e "$HOME/slow-git" ]; do sleep 0.1; done ;; esac\nexec {git} "$@"\n')
        stub.chmod(0o755)
        self.env = {k: v for k, v in os.environ.items() if k not in ("TMUX", "TMUX_PANE")} | {
            "HOME": str(self.home), "XDG_RUNTIME_DIR": str(self.home / "run"), "XDG_STATE_HOME": str(self.home / "state"),
            "XDG_DATA_HOME": str(self.home / "data"), "XDG_CACHE_HOME": str(self.home / "cache"), "XDG_CONFIG_HOME": str(self.home / "config"),
            "PATH": f"{self.home / 'bin'}:{os.environ['PATH']}", "GIT_CONFIG_COUNT": "1", "GIT_CONFIG_KEY_0": "protocol.file.allow", "GIT_CONFIG_VALUE_0": "always"}
        self.tmux("new-session", "-d", "-s", "main", "-n", "shell", "-x", "120", "-y", "40", "-c", str(base), "PS1='$ ' sh")
        self.log = open(f"moves-{name}.log", "ab")
        self.start()
        self.relay = Relay(self.home / "relay.sock", self.home / "d.sock")

    def tmux(self, *args):
        return subprocess.run(["tmux", "-S", str(self.home / "tmux.sock"), "-f", "/dev/null", *args], env=self.env, capture_output=True, text=True, check=True).stdout.rstrip("\n")

    def start(self):
        env = self.env | {"TMUX": f"{self.home / 'tmux.sock'},0,0"}
        self.process = subprocess.Popen([target / "debug/tmux-harnessd", "--socket", self.home / "d.sock"], env=env, stderr=self.log)
        until(f"the daemon of {self.name}", self.up)

    def up(self):
        try:
            return ask(self.home / "d.sock", "GET", "/v1/health")[0] == 200
        except OSError:
            return False

    def kill(self, how):
        self.process.send_signal(how)
        self.process.wait()

    def windows(self):
        return self.tmux("list-windows", "-t", "main", "-F", "#{window_name}").split()

    def ask(self, method, path, body=None):
        return ask(self.home / "d.sock", method, path, body)

    def session(self, of):
        found = [s for s in self.ask("GET", "/v1/sessions")[1]["sessions"] if of in (s["id"], s["windowName"])]
        return found[0] if found else None

    def flag(self, name, on=True):
        path = self.home / name
        path.write_text("") if on else path.unlink(missing_ok=True)

    def transcript(self, id):
        found = list(self.home.glob(f".claude/projects/*/{id}.jsonl"))
        return found[0] if found else None


class Gateway:
    def __init__(self, here, there):
        self.here, self.sock = here, base / "w.sock"
        script = base / "ssh"
        script.write_text(f'''while [ $# -gt 1 ]; do
  [ "$1" = -L ] && {{ ln -s "{there.home}/relay.sock" "${{2%%:*}}"; exit; }}
  shift
done
exec sh -c "$1"
''')
        self.log = open("moves-web.log", "ab")
        self.start()

    def start(self):
        env = self.here.env | {"RUNTIME_DIRECTORY": str(self.here.home / "run"), "STATE_DIRECTORY": str(base)}
        self.sock.unlink(missing_ok=True)
        self.process = subprocess.Popen(
            [target / "debug/tmux-harness-web", "--daemon", self.here.home / "relay.sock", "--tmux", self.here.home / "tmux.sock", "--socket", self.sock, "--ssh", f"sh {base}/ssh", "--remote", "there"],
            env=env, stderr=self.log)
        until("the gateway", self.up)

    def up(self):
        try:
            return self.ask("GET", "/hosts")[0] == 200
        except OSError:
            return False

    def kill(self, how):
        self.process.send_signal(how)
        self.process.wait()

    def ask(self, method, path, body=None):
        return ask(self.sock, method, path, body)

    def move(self, session):
        found = [m for m in self.ask("GET", "/moves")[1] if m["session"] == session]
        return found[-1] if found else None


def project(name, remote):
    """A checkout whose origin can be cloned."""
    folder = base / "work" / name
    git = lambda *args, at=base: subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@example.org", *args], cwd=at, check=True, capture_output=True)
    git("init", "-q", "-b", "main", str(folder))
    git("commit", "-q", "--allow-empty", "-m", "one", at=folder)
    git("init", "-q", "--bare", str(remote))
    git("remote", "add", "origin", f"https://example.invalid/{name}.git", at=folder)
    git("push", "-q", str(remote), "main", at=folder)
    git("update-ref", "refs/remotes/origin/main", "HEAD", at=folder)
    return folder


class OnlyHere:
    """Both hosts have the same disk, so the checkout goes away whenever the other one looks for it."""

    def __init__(self, folder, here, there):
        self.folder, self.away = folder, folder.with_name(folder.name + "-away")
        self.log = []
        self.packing = 0
        here.relay.sees = lambda path: self.show() if re.search(r"/transfer(/archive)?(\?closed=1)?$", path) else None
        there.relay.sees = lambda path: self.hide() if re.match(r"/v1/transfers(/check|\?)", path) else None

    def show(self):
        if self.away.exists() and not self.folder.exists():
            self.away.rename(self.folder)
            self.log.append("shown")

    def hide(self):
        if self.folder.exists() and not self.away.exists():
            # Small ones are packed up by then
            time.sleep(self.packing)
            self.folder.rename(self.away)
            self.log.append("hidden")


def talk(host, name, cwd=None, megabytes=0):
    """Another conversation in a window of its own; returns its id."""
    id = str(uuid.uuid4())
    # Its window is somewhere else: it would follow a folder that is renamed
    window = base / "work/app"
    named = re.sub("[^A-Za-z0-9]", "-", str(cwd)) if cwd else "p"
    cwd = cwd or window
    lines = [("user", f"Work on {name}"), ("assistant", [{"type": "text", "text": f"Looking into {name} now."}])]
    folder = host.home / ".claude/projects" / named
    folder.mkdir(parents=True, exist_ok=True)
    file = folder / f"{id}.jsonl"
    file.write_text("".join(json.dumps({"type": role, "uuid": f"{name}-{n}", "timestamp": "2026-01-01T10:00:00.000Z", "cwd": str(cwd), "sessionId": id, "message": {"role": role, "content": content}}) + "\n" for n, (role, content) in enumerate(lines)))
    if megabytes:
        own = folder / id / "subagents"
        own.mkdir(parents=True)
        (own / "agent-1.jsonl").write_bytes(base64.b64encode(os.urandom(megabytes * 750_000)))
    os.utime(file, (time.time() - 3600,) * 2)
    host.tmux("new-window", "-d", "-t", "main:", "-n", name, "-c", str(window), f"claude --resume {id}")
    until(f"{name} on {host.name}", lambda: host.session(f"claude:{id}"))
    return id


def options(host, window):
    return host.tmux("show-options", "-w", "-t", f"main:{window}"), host.tmux("show-options", "-p", "-t", f"main:{window}"), host.tmux("display-message", "-p", "-t", f"main:{window}", "#{pane_input_off}")


def refused(host, session):
    status, answer = host.ask("POST", f"/v1/sessions/{session}/send", {"text": "too late"})
    return status == 409 and answer["code"] == "moving"


def step(name):
    print("ok moves:", name, flush=True)


def restarts(here, there, gateway):
    """Whatever ends in whatever step: it arrives once, whole, and nothing stays locked."""

    def hold(phase, id, name):
        if phase == "waiting":
            here.tmux("send-keys", "-t", f"main:{name}", "ask", "Enter")
            until("the question", lambda: (here.session(f"claude:{id}") or {}).get("state") == "waiting")
        elif phase == "copying":
            there.relay.rate = 700_000
        elif phase == "cloning":
            there.flag("slow-git")
        elif phase == "starting":
            there.flag("slow")
        elif phase == "asking":
            there.flag("asks")
        elif phase == "closing":
            here.relay.hold = "/transfer/done"
            # Trusted for the user on the way there
            there.flag("trusts")

    def let_go(phase, name):
        there.relay.rate = here.relay.hold = None
        for flag in ("slow-git", "slow", "asks", "trusts"):
            there.flag(flag, False)
        if phase == "waiting":
            here.tmux("send-keys", "-t", f"main:{name}", "1")
        elif phase == "asking":
            def answered():
                s = there.session(name)
                if not s or not s.get("dialog"):
                    return False
                status, _ = there.ask("POST", f"/v1/sessions/{s['paneId'].replace('%', '%25')}/respond", {"action": "option:2", "dialogId": s["dialog"]["id"]})
                return status < 300
            until("the answer over there", answered)

    parts = {"gateway": gateway, "here": here, "there": there}
    chosen = os.environ.get("CASES", "").split()
    for phase in ("waiting", "copying", "cloning", "starting", "asking", "closing"):
        for victim, part in parts.items():
            for how in SIGNALS:
                name = f"{phase}-{victim}"
                if chosen and name not in chosen:
                    continue
                if len(SIGNALS) > 1:
                    name += f"-{how.name[3:].lower()}"
                if phase == "cloning":
                    cwd = project(name, base / f"{name}.git")
                    (there.home / ".gitconfig").write_text(f'[url "{base}/{name}.git"]\n insteadOf = https://example.invalid/{name}.git\n')
                else:
                    cwd = None
                id = talk(here, name, cwd, megabytes=3)
                session = f"claude:{id}"
                if cwd:
                    seen = OnlyHere(cwd, here, there)
                hold(phase, id, name)
                want = {"from": "", "to": "there", "session": session, "accepted": []}
                if cwd:
                    want["accepted"] = ["clone"]
                status, answer = gateway.ask("POST", "/moves", want)
                assert status == 200, (name, answer)
                until(f"{name}: held", lambda: (gateway.move(session) or {}).get("phase") == phase)
                until(f"{name}: told", lambda: (here.session(session).get("moving") or {}).get("phase") == phase)
                assert refused(here, session), name
                locked = "0" if phase == "waiting" else "1"
                assert options(here, name)[2] == locked, (name, options(here, name))
                part.kill(how)
                time.sleep(0.5)
                part.start()
                # Known again, and still read-only
                until(f"{name}: known again", lambda: (here.session(session) or {}).get("moving"))
                assert refused(here, session), name
                assert options(here, name)[2] == locked, name
                if phase == "asking":
                    assert not there.session(session), "it was opened without an answer"
                original = here.transcript(id).read_bytes()
                let_go(phase, name)
                try:
                    moved = until(f"{name}: over", lambda: (m := gateway.move(session)) and m["phase"] in ("done", "failed") and m)
                except AssertionError:
                    print(name, gateway.move(session), here.session(session), there.session(session), here.windows(), there.windows(), (base / "moves.json").read_text(), sep="\n", flush=True)
                    for host in (here, there):
                        if name in host.windows():
                            print(host.name, host.tmux("capture-pane", "-p", "-t", f"main:{name}").strip(), sep="\n", flush=True)
                    raise
                assert moved["phase"] == "done" and not moved.get("message"), (name, moved)
                assert moved["arrived"] == session, (name, moved)
                assert name not in here.windows(), (name, here.windows())
                assert there.windows().count(name) == 1, (name, there.windows())
                if phase != "waiting":
                    assert there.transcript(id).read_bytes().startswith(original), name
                big = here.transcript(id).with_suffix("").relative_to(here.home) / "subagents/agent-1.jsonl"
                assert (there.home / big).read_bytes() == (here.home / big).read_bytes(), name
                assert options(there, name)[1:] == ("", "0"), (name, options(there, name))
                assert not list((there.home / "state/tmux-harness/transfers/receipts").glob("*")), name
                if cwd:
                    assert (cwd / ".git").is_dir() and cwd.with_name(name + "-away").exists(), (name, [p.name for p in cwd.parent.iterdir()], seen.log)
                    assert not list(cwd.parent.glob(".*tmux-harness*")), name
                there.tmux("kill-window", "-t", f"main:{name}")
                step(f"{phase}, {victim} gets {how.name}")


def leftovers(here, there, gateway):
    """One that comes to nothing leaves nothing, and says why."""
    id = talk(here, "vain", megabytes=1)
    session = f"claude:{id}"
    before = options(here, "vain")
    there.flag("ends")
    windows = there.windows()
    want = {"from": "", "to": "there", "session": session, "accepted": []}
    assert gateway.ask("POST", "/moves", want)[0] == 200
    failed = until("it fails", lambda: (m := gateway.move(session)) and m["phase"] == "failed" and m)
    assert "ended right after its start" in failed["message"] and "exit status 3" in failed["message"], failed
    assert failed["said"] == ["Error: there is no such model"], failed
    assert there.windows() == windows and not there.transcript(id), there.windows()
    assert not (there.home / f".claude/projects/p/{id}").exists()
    until("it is free again", lambda: not here.session(session).get("moving"))
    assert options(here, "vain") == before, (before, options(here, "vain"))
    there.flag("ends", False)
    # Called off while it asks over there
    there.flag("asks")
    status, again = gateway.ask("POST", f"/moves/{failed['id']}/again")
    assert status == 200, again
    asks = until("it asks", lambda: (m := gateway.move(session)) and m["phase"] == "asking" and m)
    assert asks["message"] == "This session is 18h old and 560.4k tokens.", asks
    assert gateway.ask("POST", f"/moves/{again['id']}/cancel")[0] == 204
    until("nothing is left", lambda: there.windows() == windows and not there.transcript(id))
    until("it is free again", lambda: options(here, "vain") == before)
    there.flag("asks", False)
    # Called off while it is copied
    there.relay.rate = 200_000
    assert until("the last one is cleared up", lambda: (r := gateway.ask("POST", "/moves", want)) and r[0] == 200)
    until("it is copied", lambda: gateway.move(session)["phase"] == "copying" and gateway.move(session)["bytes"] > 0)
    assert gateway.ask("POST", f"/moves/{gateway.move(session)['id']}/cancel")[0] == 204
    there.relay.rate = None
    until("it is free again", lambda: options(here, "vain") == before)
    time.sleep(1)
    assert there.windows() == windows and not there.transcript(id)
    status, answer = here.ask("POST", f"/v1/sessions/{session}/send", {"text": "hello"})
    assert status == 200, answer
    step("a failed or cancelled one leaves nothing behind and is free again")


def page(here, there):
    """What one sees of it."""
    from playwright.sync_api import expect, sync_playwright

    expect.set_options(timeout=20000)
    errs = []
    url = f"http://127.0.0.1:{port}/"
    talk(here, "bystander")
    id = talk(here, "traveller", megabytes=6)
    session = f"claude:{id}"
    link = f"#/s/claude%3A{id}"
    with sync_playwright() as p:
        b = p.chromium.launch()
        g = b.new_page(viewport={"width": 1280, "height": 860}, color_scheme="dark")
        phone = b.new_context(viewport={"width": 390, "height": 780}, has_touch=True, is_mobile=True, color_scheme="light", reduced_motion="reduce")
        m = phone.new_page()
        for one in (g, m):
            one.on("pageerror", lambda e: errs.append(str(e)))
            one.set_default_timeout(20000)
        g.goto(url + link)
        m.goto(url)
        time.sleep(4)
        g.screenshot(path="moves-first.png")
        box = g.get_by_label("Prompt", exact=True)
        box.fill("a draft")
        there.relay.rate = 450_000
        there.flag("asks")
        g.locator("header .window").click()
        manage = g.get_by_role("dialog", name="Manage conversation")
        manage.get_by_role("button", name=re.compile("^Window .*Move$")).click()
        manage.get_by_role("button", name="there").click()
        banner = g.get_by_role("region", name="Moving to another computer")
        expect(banner).to_contain_text(re.compile(r"Copying, \d+%"))
        expect(banner).to_contain_text(re.compile(r"MB of .* MB, .*/s, \d+ s left"))
        expect(banner).to_contain_text("Read-only here until it runs on there")
        expect(box).to_have_count(0)
        expect(g.locator("footer .readonly")).to_contain_text("Your draft goes along")
        assert g.locator(".toast").count() == 0
        g.screenshot(path="moves-chat.png")
        # The row of this one has it, no other one, and also on another client
        expect(g.locator("nav a.row", has_text="traveller").get_by_role("progressbar")).to_be_visible()
        expect(g.locator("nav").get_by_role("progressbar")).to_have_count(1)
        expect(m.locator("main, nav.phone, .app").get_by_role("progressbar").first).to_be_visible()
        assert m.get_by_role("progressbar").count() == 1
        m.screenshot(path="moves-phone-start.png")
        g.reload()
        expect(banner).to_contain_text(re.compile(r"Copying, \d+%"))
        # tmux says it too, in its window only
        g.keyboard.press("Alt+t")
        expect(g.locator(".stage")).to_be_visible()
        expect(banner).to_be_visible()
        time.sleep(1)
        g.screenshot(path="moves-terminal.png")
        assert "read-only here" in here.tmux("display-message", "-p", "-t", "main:traveller", "#{E:pane-border-format}")
        assert "pane-border" not in here.tmux("show-options", "-w", "-t", "main:bystander")
        g.locator("nav a.row", has_text="bystander").click()
        expect(g.locator(".answer").last).to_contain_text("Looking into bystander")
        assert banner.count() == 0 and g.locator(".toast").count() == 0
        g.locator("nav a.row", has_text="traveller").click()
        expect(banner).to_be_visible()
        m.goto(url + link)
        expect(m.get_by_role("region", name="Moving to another computer")).to_be_visible()
        time.sleep(0.5)
        m.screenshot(path="moves-phone-chat.png")
        there.relay.rate = None
        step("the progress is at the conversation, in rows, chat, terminal and tmux, after a reload and for others")

        expect(banner).to_contain_text("Waiting for your answer on there")
        expect(banner).to_contain_text("This session is 18h old")
        g.screenshot(path="moves-asks.png")
        m.screenshot(path="moves-phone-asks.png")
        there.flag("asks", False)
        banner.get_by_role("button", name="Answer there").click()
        question = g.get_by_role("region", name="The agent asks")
        expect(question).to_contain_text("This session is 18h old")
        question.get_by_role("button", name="Resume full session as-is").click()
        expect(g.locator(f'nav a.row[href="#/s/there%2Fclaude%3A{id}"]')).to_be_visible()
        expect(g.locator(f'nav a.row[href="{link}"]')).to_have_count(0)
        expect(g.locator(".toast")).to_contain_text("Moved to there")
        # The other one was looking at it and goes along
        expect(m).to_have_url(re.compile(r"there%2Fclaude"))
        expect(m.locator(".answer").last).to_contain_text("Looking into traveller")
        g.locator(f'nav a.row[href="#/s/there%2Fclaude%3A{id}"]').click()
        expect(g.get_by_label("Prompt", exact=True)).to_have_value("a draft")
        step("a question over there is answered in the page, and it goes on")

        there.flag("ends")
        id = talk(here, "unlucky")
        g.goto(url + f"#/s/claude%3A{id}")
        expect(g.locator(".answer").last).to_contain_text("Looking into unlucky")
        g.locator("header .window").click()
        manage.get_by_role("button", name=re.compile("^Window .*Move$")).click()
        manage.get_by_role("button", name="there").click()
        lost = g.get_by_role("region", name="Not moved")
        expect(lost).to_contain_text("ended right after its start")
        expect(lost).to_contain_text("there is no such model")
        # Who looks at it sees that; the others are told
        expect(m.locator(".toast", has_text="was not moved")).to_be_visible()
        assert g.locator(".toast", has_text="was not moved").count() == 0
        expect(g.get_by_label("Prompt", exact=True)).to_be_visible()
        time.sleep(0.4)
        g.screenshot(path="moves-failed.png")
        m.goto(url + f"#/s/claude%3A{id}")
        expect(m.get_by_role("region", name="Not moved")).to_be_visible()
        time.sleep(0.4)
        m.screenshot(path="moves-phone-failed.png")
        there.flag("ends", False)
        lost.get_by_role("button", name="Try again").click()
        expect(g).to_have_url(re.compile(r"there%2Fclaude"))
        expect(lost).to_have_count(0)
        step("a failed one says why at the conversation, and can be tried again")

        cwd = project("changed", base / "changed.git")
        (there.home / ".gitconfig").write_text(f'[url "{base}/changed.git"]\n insteadOf = https://example.invalid/changed.git\n')
        git = lambda *args: subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@example.org", *args], cwd=cwd, check=True, capture_output=True, text=True).stdout.strip()
        (cwd / "a.txt").write_text("one\n")
        git("add", "a.txt")
        git("commit", "-qm", "two")
        head = git("rev-parse", "HEAD")
        (cwd / "a.txt").write_text("one\ntwo\n")
        (cwd / "new.txt").write_text("new\n")
        id = talk(here, "changed", cwd)
        seen = OnlyHere(cwd, here, there)
        g.goto(url + f"#/s/claude%3A{id}")
        expect(g.locator(".answer").last).to_contain_text("Looking into changed")
        g.locator("header .window").click()
        manage.get_by_role("button", name=re.compile("^Window .*Move$")).click()
        manage.get_by_role("button", name="there").click()
        goes = "1 commit that is not pushed and 2 files that are not committed go along."
        expect(manage).to_contain_text(goes)
        switch = manage.get_by_role("checkbox", name="Take the project's changes along")
        expect(switch).to_be_checked()
        manage.get_by_text("Show them").click()
        expect(manage).to_contain_text("new.txt")
        time.sleep(0.4)
        g.screenshot(path="moves-changes.png")
        switch.uncheck()
        expect(manage).to_contain_text("not committed and will stay here")
        expect(manage).not_to_contain_text(goes)
        switch.check()
        expect(manage).to_contain_text(goes)
        seen.packing = 1
        manage.get_by_role("button", name="Clone and move").click()
        expect(g).to_have_url(re.compile(r"there%2Fclaude"), timeout=60000)
        assert "hidden" in seen.log and (cwd / ".git").is_dir(), seen.log
        assert git("rev-parse", "HEAD") == head
        assert (cwd / "a.txt").read_text() == "one\ntwo\n" and (cwd / "new.txt").read_text() == "new\n"
        here.relay.sees = there.relay.sees = lambda path: None
        step("the project's commits and changes go along, unless they are not to")
        b.close()
    assert not errs, errs


def shelf(host):
    return {i["id"]: i for i in host.ask("GET", "/v1/shelf")[1]["items"]}


def put_aside(host, name, megabytes=0, cwd=None):
    id = talk(host, name, cwd, megabytes)
    pane = host.session(f"claude:{id}")["paneId"].replace("%", "%25")
    assert host.ask("POST", f"/v1/sessions/{pane}/label", {"title": f"Mine: {name}", "pinned": True})[0] == 200
    status, answer = host.ask("POST", f"/v1/sessions/{pane}/shelve", {})
    assert status == 200, answer
    until("it is on the shelf", lambda: f"claude:{id}" in shelf(host) and not host.session(f"claude:{id}"))
    return id


def closed(here, there, gateway):
    """Without a window, from shelf to shelf: also this survives whatever ends."""
    windows = there.windows()
    for phase in ("copying", "cloning", "closing"):
        for victim, part in {"gateway": gateway, "here": here, "there": there}.items():
            name = f"closed-{phase}-{victim}"
            cwd = None
            if phase == "cloning":
                cwd = project(name, base / f"{name}.git")
                (there.home / ".gitconfig").write_text(f'[url "{base}/{name}.git"]\n insteadOf = https://example.invalid/{name}.git\n')
            id = put_aside(here, name, 3, cwd)
            session = f"claude:{id}"
            before = shelf(here)[session]
            if cwd:
                OnlyHere(cwd, here, there)
            there.relay.rate = 700_000 if phase == "copying" else None
            there.flag("slow-git", phase == "cloning")
            here.relay.hold = "/transfer/done" if phase == "closing" else None
            want = {"from": "", "to": "there", "session": session, "accepted": ["clone"], "closed": True}
            status, answer = gateway.ask("POST", "/moves", want)
            assert status == 200, (name, answer)
            until(f"{name}: held", lambda: (gateway.move(session) or {}).get("phase") == phase)
            until(f"{name}: told", lambda: (shelf(here)[session].get("moving") or {}).get("phase") == phase)
            part.kill(signal.SIGKILL)
            time.sleep(0.5)
            part.start()
            until(f"{name}: known again", lambda: shelf(here)[session].get("moving"))
            assert here.ask("POST", f"/v1/shelf/{session}/resume", {})[0] == 409, name
            there.relay.rate = here.relay.hold = None
            there.flag("slow-git", False)
            moved = until(f"{name}: over", lambda: (m := gateway.move(session)) and m["phase"] in ("done", "failed") and m)
            assert moved["phase"] == "done" and not moved.get("message") and moved["kept"], (name, moved)
            assert session not in shelf(here) and shelf(there)[session] == before, (name, before, shelf(there))
            assert there.windows() == windows, (name, there.windows())
            assert there.transcript(id).read_bytes() == here.transcript(id).read_bytes(), name
            assert not list((there.home / "state/tmux-harness/transfers/receipts").glob("*")), name
            assert there.ask("DELETE", f"/v1/shelf/{session}")[0] < 300
            step(f"on the shelf, {phase}, {victim} gets SIGKILL")

    id = put_aside(here, "stays", 3)
    session = f"claude:{id}"
    want = {"from": "", "to": "there", "session": session, "accepted": [], "closed": True}
    there.relay.rate = 300_000
    assert gateway.ask("POST", "/moves", want)[0] == 200
    until("it is copied", lambda: (shelf(here)[session].get("moving") or {}).get("bytes", 0) > 0)
    assert gateway.ask("POST", f"/moves/{gateway.move(session)['id']}/cancel")[0] == 204
    there.relay.rate = None
    until("it is free again", lambda: not shelf(here)[session].get("moving"))
    assert session not in shelf(there) and not there.transcript(id)
    # Opened here at the last moment: it stays, and the copy goes
    here.relay.hold = "/transfer/done"
    assert until("the last one is cleared up", lambda: (a := gateway.ask("POST", "/moves", want)) and a[0] == 200)
    until("it is there", lambda: session in shelf(there) and gateway.move(session)["phase"] == "closing")
    here.tmux("new-window", "-d", "-t", "main:", "-n", "byhand", "-c", str(base / "work/app"), f"claude --resume {id}")
    until("it is open", lambda: here.session(session))
    here.relay.hold = None
    lost = until("it fails", lambda: (m := gateway.move(session)) and m["phase"] == "failed" and m)
    assert "open" in lost["message"], lost
    until("nothing is left", lambda: session not in shelf(there) and not there.transcript(id))
    here.tmux("kill-window", "-t", "main:byhand")
    step("a shelved one that is called off or opened meanwhile stays here")


def closed_page(here, there):
    from playwright.sync_api import expect, sync_playwright

    expect.set_options(timeout=20000)
    errs = []
    url = f"http://127.0.0.1:{port}/"
    first, second = put_aside(here, "shelved", 6), put_aside(here, "other")
    recorded = {name: talk(here, name, megabytes=4) for name in ("recorded", "reopened")}
    for name in recorded:
        here.tmux("kill-window", "-t", f"main:{name}")
    until("they are closed", lambda: not any(here.session(f"claude:{id}") for id in recorded.values()))
    windows = there.windows()
    with sync_playwright() as p:
        b = p.chromium.launch()
        g = b.new_page(viewport={"width": 1280, "height": 860}, color_scheme="dark")
        phone = b.new_context(viewport={"width": 390, "height": 780}, has_touch=True, is_mobile=True, color_scheme="light", reduced_motion="reduce")
        m = phone.new_page()
        for one in (g, m):
            one.on("pageerror", lambda e: errs.append(str(e)))
            one.set_default_timeout(20000)
            one.goto(url)
        mine = lambda on, name: on.get_by_role("region", name="Shelf").first.locator(".shelved", has_text=f"Mine: {name}")
        fold = g.get_by_role("region", name="Shelf").first.get_by_role("button", name=re.compile("^Shelf"))
        fold.click()
        expect(mine(g, "other")).to_be_visible()
        there.relay.rate = 450_000
        mine(g, "shelved").click(button="right")
        g.get_by_role("menuitem", name="Move to another computer").click()
        away = g.get_by_role("dialog", name="Move “Mine: shelved”")
        expect(away).to_contain_text("from this shelf to the one there")
        time.sleep(0.4)
        g.screenshot(path="moves-shelf-where.png")
        away.get_by_role("button", name="there").click()
        expect(away).to_have_count(0)
        expect(mine(g, "shelved")).to_contain_text(re.compile(r"\d+%"))
        expect(g.get_by_role("region", name="Shelf").first.get_by_role("progressbar")).to_have_count(1)
        expect(m.get_by_role("progressbar").first).to_be_visible()
        assert g.locator(".toast").count() == 0
        g.screenshot(path="moves-shelf.png")
        m.screenshot(path="moves-phone-shelf.png")
        # It cannot be opened meanwhile, and its menu calls the move off
        mine(g, "shelved").click(force=True)
        time.sleep(0.5)
        assert not here.session(f"claude:{first}")
        mine(g, "shelved").click(button="right", force=True)
        expect(g.get_by_role("menuitem")).to_have_text(["Cancel the move"])
        g.keyboard.press("Escape")
        there.relay.rate = None
        expect(g.locator(".toast")).to_contain_text("Moved to there")
        until("it is on the other shelf", lambda: f"claude:{first}" in shelf(there) and list(shelf(here)) == [f"claude:{second}"])
        expect(mine(g, "shelved")).to_contain_text("there")
        assert there.windows() == windows, there.windows()
        step("from shelf to shelf, with its progress on the entry")

        there.relay.rate = 450_000
        g.keyboard.press("Alt+h")
        history = g.get_by_role("dialog", name="Resume a conversation")
        history.locator(".row", has_text="Work on recorded").click()
        history.get_by_role("button", name="Move", exact=True).click()
        away = g.get_by_role("dialog", name=re.compile("^Move “"))
        box = away.get_by_role("checkbox", name="Open it there")
        expect(box).not_to_be_checked()
        time.sleep(0.4)
        g.screenshot(path="moves-recorded-where.png")
        away.get_by_role("button", name="there").click()
        banner = history.get_by_role("region", name="Moving to another computer")
        expect(banner).to_contain_text(re.compile(r"Copying, \d+%"))
        expect(banner).to_contain_text(re.compile(r"MB of .* MB"))
        expect(banner).to_contain_text("stays closed here")
        expect(history.get_by_role("button", name="Resume", exact=True)).to_be_disabled()
        g.screenshot(path="moves-recorded.png")
        there.relay.rate = None
        expect(history).to_contain_text("It was moved to there")
        assert there.transcript(recorded["recorded"]) and there.windows() == windows, there.windows()
        history.locator(".row", has_text="Work on reopened").click()
        history.get_by_role("button", name="Move", exact=True).click()
        away.get_by_role("checkbox", name="Open it there").check()
        away.get_by_role("button", name="there").click()
        until("it runs there", lambda: there.session(f"claude:{recorded['reopened']}"))
        expect(history).to_contain_text("It was moved to there")
        assert there.windows() == [*windows, "app"], there.windows()
        step("a recorded one goes and stays closed, or opens there")
        b.close()
    assert not errs, errs


(base / "work/app").mkdir(parents=True)
hosts = [Host("here"), Host("there")]
gateway = Gateway(*hosts)
relay = subprocess.Popen(["socat", f"TCP-LISTEN:{port},bind=127.0.0.1,fork,reuseaddr", f"UNIX-CONNECT:{gateway.sock}"])
try:
    until("the other host", lambda: gateway.ask("GET", "/h/there/v1/health")[0] == 200)
    parts = os.environ.get("PARTS", "page closed-page leftovers closed restarts").split()
    if "page" in parts:
        page(*hosts)
    if "closed-page" in parts:
        closed_page(*hosts)
    if "closed" in parts:
        closed(*hosts, gateway)
    if "leftovers" in parts:
        leftovers(*hosts, gateway)
    if "restarts" in parts:
        restarts(*hosts, gateway)
finally:
    for one in [gateway.process, relay, *(h.process for h in hosts)]:
        one.kill()
    for h in hosts:
        subprocess.run(["tmux", "-S", str(h.home / "tmux.sock"), "kill-server"], capture_output=True)
