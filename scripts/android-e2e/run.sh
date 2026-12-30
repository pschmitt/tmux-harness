#!/usr/bin/env bash
# The Android app on an Android that adb reaches (an emulator or a container; $ANDROID_SERIAL), against the real
# daemon and gateway with invented data, a stand-in for the OpenID Connect provider, and TLS from a certificate that
# only this run and its build of the app know. It removes and installs the app's test build, and changes the browser and
# more on the device; on a phone in use, set PHONE=1 (drive.py). With APK=FILE nothing is built; NEWER=FILE is the build
# that the app is updated to then. SHIZUKU=FILE is its APK, with which updates without a question are tested too; never
# on a phone in use.
# Screenshots land in $OUT (default: ./android-e2e-out). Run it on an rworker:
#   nix develop .#android-e2e -c scripts/android-e2e/run.sh [TEST...]
set -euo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
repo=$(cd "$here/../.." && pwd)
out=${OUT:-$PWD/android-e2e-out}
target=${CARGO_TARGET_DIR:-$repo/target}
port=${PORT:-8443}

[[ -n ${APK:-} || -f $repo/crates/tmux-harness-web/web/dist/index.html ]] || {
  echo "build the page first: npm ci && npm run build in crates/tmux-harness-web/web" >&2
  exit 1
}

mkdir -p "$out"
out=$(cd "$out" && pwd)
# Kept between runs, as the app is built with it
tls=$repo/android/app/build/e2e-tls
raw=$repo/android/app/src/e2e/res/raw
if [[ ! -f $tls/server.pem || ! -f $raw/test_ca.pem ]]; then
  mkdir -p "$tls" "$raw"
  openssl req -x509 -newkey rsa:2048 -nodes -days 30 -subj "/CN=tmux-harness test" -keyout "$tls/ca.key" -out "$tls/ca.pem" 2>/dev/null
  openssl req -newkey rsa:2048 -nodes -subj "/CN=localhost" -keyout "$tls/server.key" -out "$tls/server.csr" 2>/dev/null
  openssl x509 -req -in "$tls/server.csr" -CA "$tls/ca.pem" -CAkey "$tls/ca.key" -CAcreateserial -days 30 \
    -extfile <(printf 'subjectAltName=DNS:localhost\nextendedKeyUsage=serverAuth') -out "$tls/server.pem" 2>/dev/null
  rm -f "$tls/ca.key"
  cp "$tls/ca.pem" "$raw/test_ca.pem"
fi

apk=${APK:-}
newer=${NEWER:-}
if [[ -z $apk ]]; then
  (cd "$repo" && cargo build -q -p tmux-harnessd -p tmux-harness-web -p tmux-harness) &
  apk=$repo/android/app/build/outputs/apk/e2e/app-e2e.apk
  newer=$repo/android/app/build/e2e-newer.apk
  # What the first one is updated to
  gradle -p "$repo/android" --console=plain -q assembleE2e -PnewerBy=1
  cp "$apk" "$newer"
  gradle -p "$repo/android" --console=plain -q assembleE2e
  wait
fi

dir=$(mktemp -d /tmp/tmp.XXXXXXXXXX)
pids=()
cleanup() {
  # One that is gone already must not keep the others alive
  set +e
  ((${#pids[@]})) && kill "${pids[@]}" 2>/dev/null
  # The tests stop it and start it again
  [[ ! -f $dir/nginx.pid ]] || kill "$(<"$dir/nginx.pid")" 2>/dev/null
  tmux -S "$dir/tmux.sock" kill-server 2>/dev/null
  rm -rf "$dir"
}
trap cleanup EXIT

mkdir -p "$dir"/{bin,run,work/app}
{ echo "#!$(readlink -f "$(command -v bash)")"; tail -n +2 "$repo/scripts/web-e2e/claude"; } >"$dir/bin/claude"
chmod +x "$dir/bin/claude"
(
  # Nothing of whoever runs this: their agents' folders and settings would show up on the phone
  while read -r name; do
    [[ $name == PATH ]] || export -n "$name"
  done < <(awk 'BEGIN { for (name in ENVIRON) print name }')
  export HOME=$dir PATH=$dir/bin:$PATH SHELL=/bin/sh LANG=C.UTF-8 XDG_RUNTIME_DIR=$dir/run
  export XDG_STATE_HOME=$dir/state XDG_DATA_HOME=$dir/data XDG_CACHE_HOME=$dir/cache
  python3 "$repo/scripts/web-e2e/e2e.py" seed "$dir/work/app" >"$dir/seed.jsonl"
  env -u TMUX tmux -S "$dir/tmux.sock" -f /dev/null new-session -d -s main -x 120 -y 40 -c "$dir/work/app" claude
  TMUX=$dir/tmux.sock,0,0 exec "$target/debug/tmux-harnessd" --socket "$dir/d.sock" 2>"$out/daemon.log"
) &
pids+=($!)
python3 "$here/provider.py" $((port + 1)) &
pids+=($!)
STATE_DIRECTORY=$dir "$target/debug/tmux-harness-web" --daemon "$dir/d.sock" --tmux "$dir/tmux.sock" --socket "$dir/w.sock" --user alice \
  --oidc-issuer "http://127.0.0.1:$((port + 1))" --oidc-client tmux-harness --oidc-group agents --app-sign-in 2>"$out/web.log" &
pids+=($!)
cat >"$dir/nginx.conf" <<EOF
daemon off;
pid $dir/nginx.pid;
error_log $out/nginx.log;
events {}
http {
  access_log off;
  client_body_temp_path $dir/nginx-body;
  proxy_temp_path $dir/nginx-proxy;
  fastcgi_temp_path $dir/nginx-f;
  uwsgi_temp_path $dir/nginx-u;
  scgi_temp_path $dir/nginx-s;
  client_max_body_size 0;
  map \$http_upgrade \$connection_upgrade { default upgrade; '' close; }
  server {
    listen 127.0.0.1:$port ssl;
    ssl_certificate $tls/server.pem;
    ssl_certificate_key $tls/server.key;
    location / {
      proxy_pass http://unix:$dir/w.sock;
      proxy_http_version 1.1;
      proxy_set_header Host \$http_host;
      proxy_set_header X-Forwarded-Proto https;
      proxy_set_header Upgrade \$http_upgrade;
      proxy_set_header Connection \$connection_upgrade;
    }
  }
}
EOF
nginx -e "$out/nginx.log" -c "$dir/nginx.conf" &
pids+=($!)

OUT=$out PORT=$port APK=$apk NEWER=$newer CA=$tls/ca.pem TMUX_SOCKET=$dir/tmux.sock WORK=$dir HARNESS=$target/debug/tmux-harness python3 "$here/drive.py" "$@"
