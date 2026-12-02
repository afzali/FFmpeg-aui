<div align="center">

# ffmpeg-aui

**Drop a file. Say what you want. Get the tool for it.**

A fast, native desktop app that turns plain requests into ready-to-run FFmpeg tools,<br>
most of the time without AI and without an internet connection.

[![License: MIT](https://img.shields.io/badge/license-MIT-8B7CFF)](LICENSE)
[![Rust](https://img.shields.io/badge/Rust-1.80%2B-B7410E)](https://www.rust-lang.org)
[![Made with Slint](https://img.shields.io/badge/Made%20with-Slint-2379F4)](https://slint.dev)
[![Powered by FFmpeg](https://img.shields.io/badge/powered%20by-FFmpeg-007808)](https://ffmpeg.org)

**English** · [فارسی](README.fa.md)

<img src="docs/images/live-edit.png" alt="A Cut + Compress tool open at full height. The end time was just changed by a typed request and is highlighted." width="880">

</div>

## Why

FFmpeg can do almost anything with audio and video, but you have to know the right command.
GUI front-ends fix that with big windows full of settings. ffmpeg-aui takes a different path:

1. **Drop a file.** The app reads it and suggests what people usually do with a file like it.
2. **Say what you want**, or tap a suggestion: *“cut from 0:15 to 1:25 and make it 720p”*.
3. **A small tool appears, already set up.** Change anything by hand, or keep talking (*“end at 1:30”*, *“smaller”*), and watch the tool change.
4. **Run it.** One FFmpeg command, a progress bar, and a result card that tells you what you got.
5. **Save it as a button.** Next time, drop a file and click it.

## Highlights

- **A living canvas.** There are no menus and no sidebar. Small tools show up inside the conversation, and tools with a timeline take the full height. When a request changes a setting, the control is highlighted so you can see what moved.
- **Works without AI.** A local parser understands everyday requests: cut, compress, convert, extract audio, GIF, frame, rotate, speed, loudness, mute. It shows what it understood while you type.
- **One job, one FFmpeg command.** Chained steps (for example, cut, then compress) are compiled into a single filter graph, so no temporary files are written.
- **Helpful errors.** Settings are checked before anything runs. Problems come with a one-click fix, and FFmpeg errors are turned into plain hints.
- **Talk to it.** Press the mic and speak. Dictation runs entirely on your computer with [tinyasr](https://github.com/dkaraush/tinyasr). The text appears as you speak and is only sent when you press Enter.
- **Nothing to install first.** If FFmpeg is missing, the app offers to download it in one click. It shows the version and size, verifies the checksum, and resumes interrupted downloads.
- **Same tools for people, scripts and AI agents.** Every tool can also run from the command line or over a JSON protocol.
- **Your colors.** Dark theme with a choice of accent colors.

<table>
<tr>
<td><img src="docs/images/start.png" alt="Start screen: What are we making?"></td>
<td><img src="docs/images/suggestions.png" alt="A dropped file with suggested jobs"></td>
<td><img src="docs/images/result.png" alt="Result card with Show in folder and Save as a button"></td>
</tr>
<tr>
<td align="center">Start</td>
<td align="center">Suggestions for a dropped file</td>
<td align="center">Result, ready to save as a button</td>
</tr>
</table>

## Tools

| Tool | What it does |
|---|---|
| Cut | Keep a time range. Fast mode copies the streams without quality loss; frame-accurate mode re-encodes. |
| Compress | Make a video smaller: quality preset, resolution, H.264 or H.265. |
| Extract audio | Save the sound as MP3, AAC, Opus, FLAC or WAV, or copy it without re-encoding. |
| Convert format | MP4, MKV, MOV, WebM, AVI, TS. Streams are copied whenever the new format allows it. |
| Save a frame | One moment as a PNG or JPEG. |
| Make a GIF | A few looping seconds, with an optimized color palette. |
| Rotate and flip | Fix sideways or mirrored videos. |
| Change speed | 0.25× to 4×, with natural-sounding audio. |
| Even out loudness | Streaming, podcast or broadcast loudness targets. |
| Remove sound | Drop the audio track; the video is copied untouched. |
| `filter.<name>` | Any one-input, one-output filter of your FFmpeg build, with a form generated from FFmpeg's own help. |

Tools can be chained into one tool. See [`widgets/cut-and-compress.json`](widgets/cut-and-compress.json).

## Getting started

### Requirements

- **Rust** 1.85 or newer to build. If your toolchain is older than the newest Slint needs, [`.cargo/config.toml`](.cargo/config.toml) makes Cargo pick compatible versions.
- **FFmpeg** is optional. ffmpeg-aui looks for it in this order:
  1. the `FFMPEG_AUI_FFMPEG` and `FFMPEG_AUI_FFPROBE` environment variables
  2. a copy it downloaded itself
  3. your `PATH`

  If none is found, the app offers a one-click download. From the command line, run `ffmpeg-aui setup` (or `setup 8.1`, `setup --list`). Builds come from [BtbN/FFmpeg-Builds](https://github.com/BtbN/FFmpeg-Builds) for Windows and Linux. On macOS, use `brew install ffmpeg`.

Tested on Windows 11. macOS and Linux should work, since everything is cross-platform Rust and Slint, but they haven't been tested yet.

### Build and run

```sh
git clone https://github.com/afzali/FFmpeg-aui.git
cd FFmpeg-aui
cargo build --release
```

```sh
# Desktop app (you can pass files to open)
target/release/ffmpeg-aui-gui path/to/video.mp4
```

**Voice dictation** is included by default. On first use the app downloads a 33 MB English speech model (plus Silero VAD) from the tinyasr repository. To build without dictation, and without its GPL code:

```sh
cargo build --release -p ffmpeg-aui-gui --no-default-features
```

## Understanding requests: patterns or AI

Click the status pill at the top right to choose how requests are understood:

| Mode | What it is |
|---|---|
| **Off** (default) | Built-in patterns, no AI. While you type you see phrases that work, and inside a tool you get examples for that tool. Every tool is also one click away in the **+** menu. |
| **Built-in** | A small model run on your computer by llama.cpp (Qwen3.5 2B, Qwen3.5 0.8B, or the experimental FunctionGemma 270M). Downloaded once, checksum-verified, offline afterwards. |
| **Local** | Your own OpenAI-compatible server: Ollama, LM Studio, llama.cpp, vLLM. You enter the address and model; ffmpeg-aui doesn't install anything. |
| **Online** | An online service such as OpenRouter. The API key is kept in your system's credential store. |

The model doesn't run commands. It calls one function per tool, with each tool's parameters as a JSON Schema generated from the tool's manifest. Its answer fills in a tool that you can see and change. Invalid values are rejected by the same validation as clicks, and nothing runs until you press Run.

## Privacy

- With AI off or built-in, everything stays on your computer.
- With Local or Online, only your request text and file details (name, duration, resolution, codec, size) are sent, never the files.
- Network traffic otherwise is only the one-time downloads you start yourself: FFmpeg, the speech model and the built-in AI model.

## Command line and agents

The same tools run headless:

```sh
ffmpeg-aui widgets                                   # list tools
ffmpeg-aui inspect talk.mp4                          # what's inside a file
ffmpeg-aui run media.video.cutter -s input=talk.mp4 -s start=0:15 -s end=1:25
ffmpeg-aui run user.cut_and_compress -s input=talk.mp4 -s cut.end=40 --plan   # show the FFmpeg command only
ffmpeg-aui run filter.eq -s input=talk.mp4 -s saturation=1.4
ffmpeg-aui filters --search denoise                  # FFmpeg filters in your build
```

For AI agents and other programs:

```sh
ffmpeg-aui tools media.video.cutter     # tool definitions with JSON Schema
ffmpeg-aui serve media.video.cutter     # JSON-lines protocol on stdin/stdout
```

```json
{"id":1,"action":"set_many","origin":"ai","args":{"input":"talk.mp4","start":"0:15","end":85}}
{"id":2,"action":"validate"}
{"id":3,"action":"execute"}
```

When something is wrong, `validate` returns issues. Each issue can carry a ready-to-send fix command.

## How it works

```
crates/aui-core      widget contract (params, actions, views), command bus, media graph IR
crates/aui-ffmpeg    the only crate that knows FFmpeg: discovery, probe, graph → command, run, error hints
crates/aui-widgets   tools, local intent parser, suggestions, recipes, composites, sessions
apps/gui             the desktop app (Slint + Material Components)
apps/cli             the command line and the JSON protocol
```

- **Widgets are data.** Each tool has a manifest: parameters, actions and simple or advanced layouts. The desktop app draws any manifest, including generated and chained ones, without custom UI code.
- **One command bus.** Clicks, typed requests, scripts and agents all send the same commands. Every change is validated and can be undone.
- **A media graph, not command strings.** Tools add filters and streams to a graph, and the FFmpeg layer compiles it. FFmpeg's own rules are checked before running, for example "a filtered stream can't be stream-copied".

## Languages

English and Persian (فارسی) are built in: the whole interface (right-to-left layout, Vazirmatn font), the way requests are understood ("از ۰:۱۵ تا ۱:۲۵ را ببر"), and voice dictation. Pick the language from the appearance menu; it follows your system language on first start. Translations live in `lang/<code>/LC_MESSAGES/ffmpeg-aui-gui.po`, and a test fails when a new string has no translation.

## Roadmap

- Dictation in more languages (tinyasr also has Spanish, French, German, Chinese and more)
- An optional AI layer for requests the local parser can't map (see [Privacy](#privacy))
- Playback and scrubbing in the preview
- Joining several files into one
- More tools: subtitles, crop editor, watermark, screen capture
- More UI languages (all text lives in one `.po` file per language under `lang/`)
- Installers for Windows, macOS and Linux

Ideas and pull requests are welcome.

## License

ffmpeg-aui is released under the [MIT License](LICENSE).

### Third-party software

- **FFmpeg.** ffmpeg-aui does not include or link FFmpeg. It runs the `ffmpeg` and `ffprobe` programs installed on your system. FFmpeg is licensed under the LGPL or GPL, depending on how it was built. If you ship FFmpeg binaries together with ffmpeg-aui, follow [FFmpeg's license terms](https://ffmpeg.org/legal.html) for them.
- **Slint.** The UI is built with [Slint](https://slint.dev), which is available under the GPLv3, a royalty-free license for desktop, mobile and web applications, or a commercial license; see [Slint's licensing](https://github.com/slint-ui/slint#license). The royalty-free license asks for attribution, which the “Made with Slint” badge above provides. Keep it if you distribute builds.
- **Slint Material Components** 1.1.0 (MIT) is included in [`vendor/material-1.1.0`](vendor/material-1.1.0) together with its license.
- **tinyasr** (GPL-3.0-or-later, including its models) powers voice dictation. Its sources are in [`vendor/tinyasr`](vendor/tinyasr) and are used only by the optional `voice` feature, which is on by default. The ffmpeg-aui source code stays MIT, but a binary built with `voice` is distributed under the GPLv3 as a whole. Build with `--no-default-features` for a binary without any GPL code.
- Rust crates are used under their own licenses, mostly MIT or Apache-2.0.
