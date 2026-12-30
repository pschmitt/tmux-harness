# Speech to text

Dictation in the page works with what the phone or the browser has. As another
way, a program of yours can turn speech into text on one of your hosts: no audio
goes to anybody else, it knows the words of the conversation, and Firefox, which
has no recognition of its own, can dictate too. **It is optional and off**: without it the
gateway has no route for it, and the page does not mention it.

`tmux-harness-speech` runs [Parakeet
Ultra](https://huggingface.co/handy-computer/parakeet-ultra-gguf) (740 MB, CC BY
4.0, 25 European languages, German and English among them) with
[transcribe.cpp](https://github.com/handy-computer/transcribe.cpp) (MIT) on the
processor; a graphics card is not needed.

## Setting it up

With the [NixOS module](nix.md), on the host that is to do the work:

```nix
services.tmux-harness.speech.enable = true;
```

The web UI of that host offers it then. One on another host needs
`web.speechHost = "build"`, a name of `web.remotes`; the audio goes there through
its SSH connection. With [two gateways](web.md#two-gateways) set it on the one
without the model.

By hand:

```sh
tmux-harness-speech --model parakeet-ultra-Q8_0.gguf --socket /run/user/1000/speech.sock
tmux-harness-web --speech /run/user/1000/speech.sock …        # here
tmux-harness-web --speech build:/run/user/1000/speech.sock …  # on the --remote "build"
```

`nix build github:pschmitt/tmux-harness#tmux-harness-speech` builds the program, or
`cargo build --release` in `speech/` (needs CMake and a C++ compiler).

## What it takes

Measured on a server processor of 2024 (AMD EPYC 9005):

| Threads | 3 s of speech | 10 s | 30 s |
| --- | --- | --- | --- |
| 4 | 0.25 s | 0.74 s | 2.3 s |
| 8 | 0.15 s | 0.44 s | 1.3 s |

- **Memory**: about 1.2 GB while somebody dictates and for ten minutes after
  that (`idleMinutes`). Then the program ends, and systemd starts it for the next one,
  which takes about half a second when the file is still cached.
- **Processor**: up to `threads` of them while somebody speaks, at a low
  priority. Silence costs nothing.

## What happens to the audio

The page records only while its bar is open, and only after *Your server* or *Automatic* was chosen
in *Settings* (*Voice typing*, *Speech recognition*). Until then no audio is sent to your server. The audio goes over the page's own connection to the
gateway and from there through a Unix socket to the program. Nobody writes it or the text to a disk or
a log: the module gives the program no network, no home, no swap and no core dumps.

## The protocol

Another program can take the place of `tmux-harness-speech`: give its socket to `--speech`, or its
command to `speech.command`. One connection is one dictation.

The gateway sends one line of JSON, then audio (16-bit samples, little-endian, 16,000 a
second, one channel, silence too) and closes its side at the end:

```json
{"languages": ["de", "en"], "terms": ["tmux", "rebase"]}
```

`languages` are those the user speaks, `terms` are words that are likely to come up, the
most likely first. Both may be missing, and unknown keys are to be ignored.

The program answers in lines of JSON:

| Line | |
| --- | --- |
| `{"type":"ready"}` | right after the first line, within five seconds, before the model is loaded |
| `{"type":"partial","text":"…"}` | the sentence so far; replaces the last `partial` |
| `{"type":"final","text":"…"}` | the sentence is over and will not change |
| `{"type":"end"}` | all is said; after the audio's end |
| `{"type":"error","code":"busy"}` | or `failed`, and it closes the connection |

The page talks to the gateway at `/speech/ws` in the same way, with a text message for the first
line, binary ones of at most 64 KiB for the audio, and the text `stop` at the end. More codes
come from there: `unavailable` (the program or its host is away), `bad_request`,
`silent` (no audio for 20 seconds). A dictation takes at most ten minutes, and four can run at the same time.
