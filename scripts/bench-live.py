#!/usr/bin/env python3
"""CPU and data usage of the running tmux-harness services, read-only.

`bench-idle.sh` compares builds in an isolated setup. This one looks at the
services as they run now, with the real agents, and answers two questions:

  CPU   what each service costs, *with the processes it starts*: the daemon
        itself is cheap, a CLI it runs may not be. Processes are named by
        their command name only, never by their arguments.
  Data  what a client receives: this script connects like one (`/v1/events`,
        and the conversation of a pane with --pane) and counts the bytes on
        the socket per type of frame, compressed as for the web UI (--plain:
        not), then the size of the main responses, plain and with gzip. The
        body of a frame is never printed.

A connected client is what the daemon works for, so watching data changes the
CPU a little, and may start the refresh of the usage limits. --no-client
measures the CPU alone.

Usage: scripts/bench-live.py [--duration 60] [--pane %5] [--plain] [--json]
"""

import argparse
import base64
import collections
import gzip
import http.client
import json
import os
import socket
import struct
import subprocess
import sys
import threading
import time
import zlib
from pathlib import Path
from urllib.parse import quote

HZ = os.sysconf("SC_CLK_TCK")
PAGE = os.sysconf("SC_PAGE_SIZE")
SERVICES = ("tmux-harnessd", "tmux-harness-web")
# How often the processes a service starts are looked at. One that lives
# shorter is missing from the list by name, not from the total.
SAMPLE = 0.05


def stat(pid):
    """Name and the fields of /proc/PID/stat after it (state is field 0)."""
    text = Path(f"/proc/{pid}/stat").read_text()
    end = text.rindex(")")
    return text[text.index("(") + 1 : end], text[end + 2 :].split()


def children(pid):
    found = []
    try:
        for task in os.listdir(f"/proc/{pid}/task"):
            found += Path(f"/proc/{pid}/task/{task}/children").read_text().split()
    except OSError:
        pass
    return found


def io_bytes(pid):
    """Bytes through read and write calls: files, pipes and most sockets. The
    kernel adds those of the children a process has reaped."""
    try:
        rows = dict(l.split(": ") for l in Path(f"/proc/{pid}/io").read_text().splitlines())
        return int(rows["rchar"]), int(rows["wchar"])
    except (OSError, KeyError, ValueError):
        return 0, 0


def main_pid(unit):
    """The daemon is a user service, the gateway mostly one of the system."""
    for scope in (["--user"], []):
        run = subprocess.run(
            ["systemctl", *scope, "show", unit, "-p", "MainPID", "--value"],
            capture_output=True, text=True, check=False,
        )
        pid = run.stdout.strip()
        if pid.isdigit() and pid != "0":
            return int(pid)
    return None


class Service:
    def __init__(self, name, pid):
        self.name, self.pid = name, pid
        self.started = stat(pid)[1][19]
        self.seen = {}  # (pid, start time) -> [name, first CPU, last CPU, first io, last io]
        self.alive = True
        self.sample(first=True)
        self.first = self.last = self.read()

    def read(self):
        fields = stat(self.pid)[1]
        if fields[19] != self.started:
            raise ProcessLookupError(self.pid)
        own, reaped = (sum(map(int, fields[i : i + 2])) / HZ for i in (11, 13))
        return {"own": own, "reaped": reaped, "rss": int(fields[21]) * PAGE,
                "io": io_bytes(self.pid), "threads": int(fields[17])}

    def sample(self, first=False):
        """Notes the CPU of every process below the service."""
        todo = children(self.pid)
        while todo:
            pid = todo.pop()
            try:
                name, fields = stat(pid)
            except (OSError, ValueError):
                continue
            todo += children(pid)
            # Its own time: the children it reaped are listed for themselves
            cpu = sum(map(int, fields[11:13])) / HZ
            io = io_bytes(pid)
            entry = self.seen.setdefault(
                (pid, fields[19]),
                [name, cpu if first else 0.0, cpu, io if first else (0, 0), io])
            entry[0], entry[2] = name, cpu
            if any(io):
                entry[4] = io

    def tick(self):
        if not self.alive:
            return
        try:
            self.sample()
            self.last = self.read()
        except (OSError, ValueError):
            self.alive = False

    def report(self, seconds):
        by_name = collections.defaultdict(lambda: [0, 0.0, 0, 0])
        for name, cpu0, cpu1, io0, io1 in self.seen.values():
            row = by_name[name]
            row[0] += 1
            row[1] += cpu1 - cpu0
            row[2] += io1[0] - io0[0]
            row[3] += io1[1] - io0[1]
        named = sum(row[1] for row in by_name.values())
        # Reaped children count once they ended, living ones only by sample
        below = max(named, self.last["reaped"] - self.first["reaped"])
        own = self.last["own"] - self.first["own"]
        return {
            "service": self.name, "pid": self.pid, "restarted": not self.alive,
            "seconds": round(seconds, 1),
            "ownCpu": round(own, 2), "startedCpu": round(below, 2),
            "percentOfCore": round((own + below) / seconds * 100, 2),
            "rssBytes": self.last["rss"], "threads": self.last["threads"],
            "readBytes": self.last["io"][0] - self.first["io"][0],
            "writtenBytes": self.last["io"][1] - self.first["io"][1],
            "started": [
                {"name": n, "processes": c, "cpu": round(cpu, 2),
                 "readBytes": r, "writtenBytes": w}
                for n, (c, cpu, r, w) in sorted(by_name.items(), key=lambda x: -x[1][1])
            ],
        }


class Client(threading.Thread):
    """A WebSocket client that counts what arrives, by the frame's type."""

    def __init__(self, sock_path, path):
        super().__init__(daemon=True)
        self.path, self.error = path, None
        self.inflate = zlib.decompressobj(-15)  # all binary messages are one stream
        self.types = collections.defaultdict(lambda: [0, 0])
        self.first = {}  # the frames of the first second: what connecting costs
        self.lock = threading.Lock()
        self.connection = socket.socket(socket.AF_UNIX)
        self.connection.settimeout(10)
        self.connection.connect(sock_path)
        key = base64.b64encode(os.urandom(16)).decode()
        self.connection.sendall(
            f"GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: Upgrade\r\n"
            f"Upgrade: websocket\r\nSec-WebSocket-Key: {key}\r\n"
            "Sec-WebSocket-Version: 13\r\n\r\n".encode())
        self.stream = self.connection.makefile("rb")
        answer = self.stream.readline()
        if answer.split()[1:2] != [b"101"]:
            raise RuntimeError(f"{path}: {answer.decode(errors='replace').strip()}")
        while self.stream.readline() not in (b"\r\n", b""):
            pass
        self.connection.settimeout(None)

    def exact(self, length):
        data = self.stream.read(length)
        if len(data) != length:
            raise EOFError("disconnected")
        return data

    def run(self):
        try:
            while True:
                first, length = self.exact(2)
                head = 2
                if length == 126:
                    length, head = struct.unpack("!H", self.exact(2))[0], 4
                elif length == 127:
                    length, head = struct.unpack("!Q", self.exact(8))[0], 10
                body, opcode = self.exact(length), first & 15
                if opcode == 9:  # a ping wants its pong
                    mask = os.urandom(4)
                    pong = bytes(b ^ mask[i % 4] for i, b in enumerate(body))
                    self.connection.sendall(bytes([0x8A, 0x80 | length]) + mask + pong)
                kind = {8: "(close)", 9: "(ping)"}.get(opcode, "(other)")
                if opcode == 2:
                    body = self.inflate.decompress(body)
                if opcode in (1, 2):
                    kind = str(json.loads(body).get("type", "(untyped)"))
                with self.lock:
                    self.types[kind][0] += 1
                    self.types[kind][1] += head + length
                if opcode == 8:
                    raise EOFError("closed by the server")
        except (OSError, EOFError, ValueError, zlib.error) as e:
            self.error = str(e) or type(e).__name__

    def settle(self):
        """What arrived so far is the cost of connecting, not of staying."""
        with self.lock:
            self.first = {k: list(v) for k, v in self.types.items()}
            self.types.clear()

    def report(self, seconds):
        def rows(types):
            return [{"type": k, "frames": n, "bytes": b}
                    for k, (n, b) in sorted(types.items(), key=lambda x: -x[1][1])]
        with self.lock:
            total = sum(b for _, b in self.types.values())
            return {"path": self.path, "error": self.error,
                    "connectBytes": sum(b for _, b in self.first.values()),
                    "bytes": total, "bytesPerHour": round(total / seconds * 3600),
                    "connect": rows(self.first), "frames": rows(self.types)}


class UnixHTTP(http.client.HTTPConnection):
    def __init__(self, path):
        super().__init__("localhost", timeout=20)
        self.unix = path

    def connect(self):
        self.sock = socket.socket(socket.AF_UNIX)
        self.sock.settimeout(self.timeout)
        self.sock.connect(self.unix)


def get(sock_path, path, zipped=False):
    connection = UnixHTTP(sock_path)
    try:
        connection.request("GET", path, headers={"Accept-Encoding": "gzip"} if zipped else {})
        answer = connection.getresponse()
        body = answer.read()
        if answer.status != 200:
            raise RuntimeError(f"HTTP {answer.status}")
        return body, answer.getheader("Content-Encoding") == "gzip"
    finally:
        connection.close()


def responses(sock_path, pane):
    # Not /v1/usage or /v1/agents: asking may start the agents' CLIs
    paths = ["/v1/sessions"]
    if pane:
        messages = f"/v1/sessions/{quote(pane, safe='')}/messages"
        paths += [messages, messages + "?compact=1"]
    rows = []
    for path in paths:
        try:
            plain, _ = get(sock_path, path)
            packed, is_packed = get(sock_path, path, zipped=True)
            if is_packed:
                gzip.decompress(packed)  # it is what it says
            rows.append({"path": path, "bytes": len(plain), "gzipBytes": len(packed)})
        except (OSError, RuntimeError, http.client.HTTPException) as e:
            rows.append({"path": path, "error": str(e)})
    return rows


def size(n):
    for unit in ("B", "KB", "MB"):
        if abs(n) < 1000:
            return f"{n:.0f} {unit}" if unit == "B" else f"{n:.1f} {unit}"
        n /= 1000
    return f"{n:.2f} GB"


def show(result):
    for s in result["services"]:
        note = " (it ended or restarted meanwhile: incomplete)" if s["restarted"] else ""
        print(f"\n{s['service']}  {s['percentOfCore']}% of a core over {s['seconds']} s{note}")
        print(f"  itself     {s['ownCpu']:8.2f} s CPU   {size(s['rssBytes'])} RSS, "
              f"{s['threads']} threads")
        print(f"  it started {s['startedCpu']:8.2f} s CPU")
        print(f"  both read {size(s['readBytes'])}, wrote {size(s['writtenBytes'])} "
              "(files, pipes and sockets)")
        for c in s["started"][:12]:
            print(f"    {c['name']:<16} {c['processes']:5}x {c['cpu']:7.2f} s   "
                  f"read {size(c['readBytes'])}, wrote {size(c['writtenBytes'])}")
    for c in result["clients"]:
        print(f"\nclient of {c['path']}: {size(c['connectBytes'])} to connect, then "
              f"{size(c['bytes'])} ({size(c['bytesPerHour'])}/h)"
              + (f"  [{c['error']}]" if c["error"] else ""))
        for title, rows in (("connect", c["connect"]), ("live", c["frames"])):
            for f in rows:
                print(f"  {title:<8} {f['type']:<20} {f['frames']:5}x {size(f['bytes']):>10}")
    if result["responses"]:
        print("\nresponses                                    plain       gzip")
    for r in result["responses"]:
        sizes = r.get("error") or f"{size(r['bytes']):>10} {size(r['gzipBytes']):>10}"
        print(f"  {r['path']:<38} {sizes}")


def main():
    runtime = os.environ.get("XDG_RUNTIME_DIR", f"/run/user/{os.getuid()}")
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--duration", type=float, default=60, help="seconds (default 60)")
    p.add_argument("--pane", help="also follow the conversation of this tmux pane (%%5)")
    p.add_argument("--no-client", action="store_true", help="only the CPU: do not connect")
    p.add_argument("--plain", action="store_true", help="do not ask for compressed streams")
    p.add_argument("--pid", type=int, action="append", default=[],
                   help="measure this process instead of the services (repeatable)")
    p.add_argument("--socket", default=os.environ.get("TMUX_HARNESS_SOCKET")
                   or f"{runtime}/tmux-harness/default.sock")
    p.add_argument("--json", action="store_true", help="for comparing runs")
    args = p.parse_args()
    if args.duration <= 0:
        p.error("--duration must be positive")

    try:
        targets = [(stat(pid)[0], pid) for pid in args.pid]
    except OSError as e:
        sys.exit(f"cannot read the process: {e}")
    for name in SERVICES if not args.pid else ():
        if pid := main_pid(name):
            targets.append((name, pid))
        else:
            print(f"{name}: not running", file=sys.stderr)
    if not targets:
        sys.exit("nothing to measure")

    clients = []
    if not args.no_client:
        packed = "" if args.plain else "&deflate=1"
        # What the web UI asks for
        paths = [f"/v1/events?steps=1&windows=1{packed}"]
        if args.pane:
            paths.append(f"/v1/sessions/{quote(args.pane, safe='')}/ws?compact=1&maxBody=600{packed}")
        try:
            clients = [Client(args.socket, path) for path in paths]
        except (OSError, RuntimeError) as e:
            sys.exit(f"cannot connect to the daemon: {e}")
        for c in clients:
            c.start()
        time.sleep(1)
        for c in clients:
            c.settle()

    services = [Service(name, pid) for name, pid in targets]
    start = time.monotonic()
    try:
        while time.monotonic() - start < args.duration:
            time.sleep(SAMPLE)
            for s in services:
                s.tick()
    except KeyboardInterrupt:
        pass
    seconds = max(time.monotonic() - start, SAMPLE)
    result = {
        "services": [s.report(seconds) for s in services],
        "clients": [c.report(seconds) for c in clients],
        # Last, so that asking is not part of what was measured
        "responses": [] if args.no_client else responses(args.socket, args.pane),
    }
    if args.json:
        print(json.dumps(result, indent=2))
    else:
        show(result)


if __name__ == "__main__":
    main()
