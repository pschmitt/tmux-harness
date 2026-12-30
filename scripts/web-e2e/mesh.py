"""Two gateways behind one address: the page goes on when the first one ends, and when its whole host is gone.

mesh.py DIR TARGET PORT: DIR is empty, TARGET has debug/, PORT and the two after it are free. The hosts reach each
other through an sshd each. Never touches another tmux server.
"""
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

from playwright.sync_api import expect, sync_playwright

from e2e import unfolded

base, target, port = pathlib.Path(sys.argv[1]).resolve(), pathlib.Path(sys.argv[2]), int(sys.argv[3])
base.mkdir(parents=True)
# What ssh makes at first for a shared connection; without it the hosts just do not find each other
assert len(f"{base}/build/run/tmux-harness-web/build.ctl.0123456789abcdef") < 108, f"{base} is too long for sockets"
CLEAN = {k: v for k, v in os.environ.items() if k not in ("TMUX", "TMUX_PANE", "RUNTIME_DIRECTORY")}


def until(what, check, patience=60):
    end = time.time() + patience
    while not (answer := check()):
        assert time.time() < end, f"not in time: {what}"
        time.sleep(0.1)
    return answer


def listens(address):
    try:
        with socket.socket(socket.AF_INET if isinstance(address, tuple) else socket.AF_UNIX) as s:
            s.connect(address if isinstance(address, tuple) else str(address))
        return True
    except OSError:
        return False


def family(pid):
    """It and all that it started: an sshd's connections outlive it."""
    children = {}
    for stat in pathlib.Path("/proc").glob("[0-9]*/stat"):
        try:
            children.setdefault(int(stat.read_text().rsplit(")", 1)[1].split()[1]), []).append(int(stat.parent.name))
        except OSError:
            pass
    found = [pid]
    for one in found:
        found += children.get(one, [])
    return found


def key(name):
    subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", str(base / name)], check=True)


class Host:
    def __init__(self, name, other, ssh, talk):
        self.name, self.other, self.home, self.ssh = name, other, base / name, ssh
        self.work, self.run = self.home / "work", self.home / "run"
        for folder in (self.work, self.run / "tmux-harness", self.home / "keep"):
            folder.mkdir(parents=True)
        seed = pathlib.Path(__file__).with_name("e2e.py")
        with open(self.home / "seed.jsonl", "w") as f:
            subprocess.run([sys.executable, seed, "seed", self.work], stdout=f, check=True)
        self.env = CLEAN | {
            "HOME": str(self.home), "XDG_RUNTIME_DIR": str(self.run), "XDG_STATE_HOME": str(self.home / "state"),
            "XDG_DATA_HOME": str(self.home / "data"), "XDG_CACHE_HOME": str(self.home / "cache")}
        self.tmux("new-session", "-d", "-s", "main", "-x", "120", "-y", "40", "-c", str(self.work), f"claude --resume {talk}")
        self.talk = self.home / f".claude/projects/p/{talk}.jsonl"
        (base / f"{name}.sshd").write_text(f"""ListenAddress 127.0.0.1:{ssh}
HostKey {base}/hostkey
AuthorizedKeysFile {base}/key.pub
StrictModes no
UsePAM no
PidFile none
SetEnv PATH={os.environ['PATH']} XDG_RUNTIME_DIR={self.run} __NIXOS_SET_ENVIRONMENT_DONE=1
""")
        self.running = {}
        self.on()

    def tmux(self, *args):
        return subprocess.run(["tmux", "-S", self.home / "tmux.sock", "-f", "/dev/null", *args], env=self.env, check=True, capture_output=True, text=True).stdout

    def start(self, what, *command, **env):
        log = open(f"mesh-{self.name}-{what}.log", "ab")
        self.running[what] = subprocess.Popen(command, env=self.env | env, stderr=log)

    def on(self):
        self.start("daemon", target / "debug/tmux-harnessd", "--socket", self.run / "tmux-harness/default.sock", TMUX=f"{self.home}/tmux.sock,0,0")
        until("the daemon", lambda: listens(self.run / "tmux-harness/default.sock"))
        self.start("sshd", os.path.realpath(shutil.which("sshd")), "-D", "-e", "-f", base / f"{self.name}.sshd")
        until("the sshd", lambda: listens(("127.0.0.1", self.ssh)))
        assert self.running["sshd"].poll() is None, f"something else has port {self.ssh}"
        self.serve()

    def serve(self):
        self.start(
            "web", target / "debug/tmux-harness-web", "--daemon", self.run / "tmux-harness/default.sock", "--tmux", self.home / "tmux.sock",
            "--socket", self.home / "w.sock", "--ssh", f"ssh -F {base}/ssh_config", "--name", self.name, "--unnamed", "desk",
            "--remote", self.other, "--peer", self.other, STATE_DIRECTORY=str(self.home / "keep"))
        until("the gateway", lambda: listens(self.home / "w.sock"))

    def kill(self, *which):
        for what in which or list(self.running):
            process = self.running.pop(what)
            for pid in family(process.pid):
                try:
                    os.kill(pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
            process.wait()

    def said(self, text):
        return text in self.talk.read_text()


class Switch:
    """Stands in for the load balancer: the first host that answers."""

    def __init__(self, hosts):
        self.hosts = hosts
        server = socket.create_server(("127.0.0.1", port), backlog=64)
        threading.Thread(target=self.serve, args=(server,), daemon=True).start()

    def serve(self, server):
        while True:
            one, _ = server.accept()
            threading.Thread(target=self.carry, args=(one,), daemon=True).start()

    def carry(self, one):
        for host in self.hosts:
            other = socket.socket(socket.AF_UNIX)
            try:
                other.connect(str(host.home / "w.sock"))
                break
            except OSError:
                other.close()
        else:
            return one.close()

        def pump(a, b):
            try:
                while part := a.recv(65536):
                    b.sendall(part)
            except OSError:
                pass
            for s in (a, b):
                try:
                    s.shutdown(socket.SHUT_RDWR)
                except OSError:
                    pass

        threading.Thread(target=pump, args=(other, one), daemon=True).start()
        pump(one, other)


def step(what):
    print("ok mesh:", what, flush=True)


def drive(desk, build, errs):
    url = f"http://127.0.0.1:{port}/"
    with sync_playwright() as p:
        b = p.chromium.launch()

        def talk(row, host):
            """Opens it; the one before slides away meanwhile."""
            row.click()
            expect(g.locator("article > header .host")).to_have_text(host)
            expect(shown).to_have_count(1)

        def opened():
            g = b.new_page(viewport={"width": 1280, "height": 860})
            g.on("pageerror", lambda e: errs.append(str(e)))
            g.goto(url)
            rows = [g.locator(f"nav a.row[href^='#/s/{at}']") for at in ("claude", "build")]
            return g, g.locator("nav footer span[title='Current server']"), *rows, g.get_by_label("Prompt", exact=True), g.locator("article .scroll")

        g, serves, ours, theirs, box, shown = opened()
        expect(serves).to_have_text("desk")
        expect(ours).to_have_count(1)
        expect(theirs).to_have_count(1)
        # Gone after a reload
        g.evaluate("window.same = true")
        talk(ours, "desk")
        expect(shown).to_contain_text("Older answer 69.")
        # The lists are kept a few seconds after a change
        kept = """([store, least]) => new Promise((done) => { const o = indexedDB.open('tmux-harness'); o.onerror = () => done(false); o.onsuccess = () => {
            const db = o.result; if (!db.objectStoreNames.contains(store)) { db.close(); return done(false) }
            const all = db.transaction(store).objectStore(store).getAll(); all.onsuccess = () => { db.close(); done(all.result.length >= least) } } })"""
        until("the lists are kept", lambda: g.evaluate(kept, ["lists", 2]), 30)

        desk.kill("web")
        expect(serves).to_have_text("build")
        box.fill("over the other gateway")
        box.press("Enter")
        until("the prompt arrives", lambda: desk.said("Echo: **over the other gateway**"))
        expect(shown).to_contain_text("Echo: over the other gateway")
        assert g.evaluate("window.same"), "the page was loaded again"
        expect(g.locator(".away-banner")).to_have_count(0)
        expect(g.locator("nav p.away")).to_have_count(0)
        step("the first gateway ends, and the open page goes on over the other one")

        # The gateway comes back, then all of the host goes. Another browser: this one keeps its connections
        desk.serve()
        g.close()
        g, serves, ours, theirs, box, shown = opened()
        expect(serves).to_have_text("desk")
        until("the lists are kept", lambda: g.evaluate(kept, ["lists", 2]), 30)
        talk(ours, "desk")
        expect(shown).to_contain_text("Echo: over the other gateway")
        until("the conversation is kept", lambda: g.evaluate(kept, ["talks", 1]), 30)
        g.evaluate("location.hash = '#/'")
        g.evaluate("window.same = true")
        desk.kill()
        expect(serves).to_have_text("build")
        expect(g.locator("nav p.away")).to_contain_text("desk")
        expect(ours).to_have_class(re.compile("stale"))
        expect(theirs).not_to_have_class(re.compile("stale"))
        expect(g.locator(".away-banner")).to_have_count(0)
        assert g.evaluate("window.same"), "the page was loaded again"
        g.screenshot(path="mesh-away.png")
        step("a host that is off is away as any other, and its conversations stay to be read")

        g.reload()
        expect(serves).to_have_text("build")
        expect(theirs).to_have_count(1)
        expect(ours).to_have_class(re.compile("stale"))
        expect(g.locator("form.start").get_by_role("button", name="Host")).to_contain_text("build")
        talk(theirs, "build")
        box.fill("to the one that is there")
        box.press("Enter")
        until("the prompt arrives", lambda: build.said("Echo: **to the one that is there**"))
        talk(ours, "desk")
        expect(shown).to_contain_text("Echo: over the other gateway")
        box.fill("for later")
        box.press("Enter")
        expect(shown).to_contain_text("for later")
        time.sleep(2)
        assert not desk.said("for later")
        g.screenshot(path="mesh-waits.png")
        step("a page opened now works, and a prompt for the host that is off waits")

        desk.on()
        until("the prompt goes out", lambda: desk.said("Echo: **for later**"), 90)
        expect(ours).not_to_have_class(re.compile("stale"))
        expect(g.locator("nav p.away")).to_have_count(0)
        step("it is sent once the host is back")
        b.close()


key("key")
key("hostkey")
(base / "ssh_config").write_text("\n".join(
    f"Host {name}\n  HostName 127.0.0.1\n  Port {port + n}\n  IdentityFile {base}/key\n  IdentitiesOnly yes" for n, name in ((1, "desk"), (2, "build"))
) + f"\nHost *\n  StrictHostKeyChecking no\n  UserKnownHostsFile {base}/known_hosts\n")
hosts = []
errs = []
try:
    hosts.append(Host("desk", "build", port + 1, "00000000-0000-4000-8000-000000000001"))
    hosts.append(Host("build", "desk", port + 2, "00000000-0000-4000-8000-000000000002"))
    Switch(hosts)
    unfolded()
    expect.set_options(timeout=40000)
    drive(*hosts, errs)
finally:
    for host in hosts:
        host.kill()
        host.tmux("kill-server")
print("mesh page errors:", errs)
sys.exit(bool(errs))
