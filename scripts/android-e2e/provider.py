#!/usr/bin/env python3
"""A stand-in for an OpenID Connect provider: whoever presses the button is alice.

usage: provider.py PORT
"""

import base64
import hashlib
import json
import sys
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlencode, urlsplit

from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat

PORT = int(sys.argv[1])
ISSUER = f"http://127.0.0.1:{PORT}"
KEY = Ed25519PrivateKey.generate()
codes = {}


def b64(raw):
    return base64.urlsafe_b64encode(raw).rstrip(b"=").decode()


def signed(claims):
    parts = [b64(json.dumps(p).encode()) for p in ({"alg": "EdDSA", "kid": "k"}, claims)]
    text = ".".join(parts)
    return f"{text}.{b64(KEY.sign(text.encode()))}"


class Provider(BaseHTTPRequestHandler):
    def answer(self, body, kind="application/json", status=200, to=None):
        data = body.encode() if isinstance(body, str) else json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(data)))
        if to:
            self.send_header("Location", to)
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        url = urlsplit(self.path)
        ask = {k: v[0] for k, v in parse_qs(url.query).items()}
        if url.path == "/.well-known/openid-configuration":
            self.answer({
                "issuer": ISSUER, "authorization_endpoint": f"{ISSUER}/authorize", "token_endpoint": f"{ISSUER}/token",
                "jwks_uri": f"{ISSUER}/keys", "response_types_supported": ["code"], "subject_types_supported": ["public"],
                "id_token_signing_alg_values_supported": ["EdDSA"],
            })
        elif url.path == "/keys":
            x = b64(KEY.public_key().public_bytes(Encoding.Raw, PublicFormat.Raw))
            self.answer({"keys": [{"kty": "OKP", "crv": "Ed25519", "alg": "EdDSA", "use": "sig", "kid": "k", "x": x}]})
        elif url.path == "/authorize":
            page = (
                "<!doctype html><meta name=viewport content='width=device-width'><title>Test provider</title>"
                f"<h1>Test provider</h1><p><a id=go style='font-size:2rem' href='/yes?{url.query}'>Sign in as alice</a>"
            )
            self.answer(page.replace("&", "&amp;"), "text/html")
        elif url.path == "/yes":
            code = b64(hashlib.sha256(f"{time.time()}{ask['state']}".encode()).digest())
            codes[code] = ask
            self.answer("", "text/plain", 302, f"{ask['redirect_uri']}?{urlencode({'code': code, 'state': ask['state']})}")
        else:
            self.answer({}, status=404)

    def do_POST(self):
        form = {k: v[0] for k, v in parse_qs(self.rfile.read(int(self.headers["Content-Length"])).decode()).items()}
        ask = codes.pop(form.get("code"), None)
        if not ask or b64(hashlib.sha256(form["code_verifier"].encode()).digest()) != ask["code_challenge"]:
            return self.answer({"error": "invalid_grant"}, status=400)
        now = int(time.time())
        token = signed({
            "iss": ISSUER, "aud": ask["client_id"], "sub": "1", "nonce": ask["nonce"], "iat": now, "exp": now + 60,
            "preferred_username": "alice", "groups": ["agents"],
        })
        self.answer({"access_token": "a", "token_type": "Bearer", "id_token": token})

    def log_message(self, *_):
        pass


ThreadingHTTPServer(("127.0.0.1", PORT), Provider).serve_forever()
