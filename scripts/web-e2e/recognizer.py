"""A stand-in for tmux-harness-speech (docs/speech.md): hears a word in each second that is loud."""
import json
import os
import socket
import struct
import sys
import threading

RATE = 16_000
WORDS = "please check why the build failed".split()


def talk(connection):
    with connection, connection.makefile("rwb") as stream:
        ask = json.loads(stream.readline())

        def say(**what):
            stream.write(json.dumps(what).encode() + b"\n")
            stream.flush()

        say(type="ready")
        loud = 0
        while sound := stream.read(RATE // 5 * 2):
            samples = struct.unpack(f"<{len(sound) // 2}h", sound[: len(sound) // 2 * 2])
            before = loud // RATE
            loud += sum(abs(s) > 500 for s in samples) and len(samples)
            if loud // RATE > before:
                say(type="partial", text=" ".join(WORDS[: loud // RATE]))
        if loud:
            say(type="final", text=" ".join(WORDS[: max(1, loud // RATE)]) + f" {'+'.join(ask['languages'])}")
        say(type="end")


def listen(connection):
    try:
        talk(connection)
    except (BrokenPipeError, ConnectionResetError):
        pass  # Cancelled


listener = socket.socket(socket.AF_UNIX)
listener.bind(sys.argv[1])
os.chmod(sys.argv[1], 0o600)
listener.listen()
while True:
    threading.Thread(target=listen, args=listener.accept()[:1], daemon=True).start()
