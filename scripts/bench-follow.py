"""Read the session WebSocket through a Unix socket for the idle benchmark."""

import base64
import json
import os
import socket
import struct
import sys
from pathlib import Path
from urllib.parse import quote


def read_exact(stream, length):
    data = stream.read(length)
    if len(data) != length:
        raise EOFError("session WebSocket disconnected")
    return data


def follow(socket_path, pane, ready_path):
    with socket.socket(socket.AF_UNIX) as connection:
        connection.connect(socket_path)
        key = base64.b64encode(os.urandom(16)).decode()
        request = (
            f"GET /v1/sessions/{quote(pane, safe='')}/ws HTTP/1.1\r\n"
            "Host: localhost\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n"
            f"Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        )
        connection.sendall(request.encode())
        with connection.makefile("rb") as stream:
            status = stream.readline()
            if status.split()[1:2] != [b"101"]:
                raise RuntimeError(f"session WebSocket upgrade failed: {status!r}")
            while True:
                line = stream.readline()
                if line == b"\r\n":
                    break
                if not line:
                    raise EOFError("incomplete WebSocket upgrade")
            while True:
                first, second = read_exact(stream, 2)
                length = second & 127
                if length == 126:
                    length = struct.unpack("!H", read_exact(stream, 2))[0]
                elif length == 127:
                    length = struct.unpack("!Q", read_exact(stream, 8))[0]
                payload = read_exact(stream, length)
                opcode = first & 15
                if opcode == 1 and json.loads(payload).get("type") == "ready":
                    Path(ready_path).touch()
                elif opcode == 8:
                    raise EOFError("session WebSocket closed")
                elif opcode == 9:
                    mask = os.urandom(4)
                    masked = bytes(byte ^ mask[i % 4] for i, byte in enumerate(payload))
                    connection.sendall(bytes([0x8A, 0x80 | length]) + mask + masked)


if __name__ == "__main__":
    follow(*sys.argv[1:])
