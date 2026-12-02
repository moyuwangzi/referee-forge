<p align="center">
  <img src="packaging/referee-forge.png" width="112" alt="Referee Forge icon">
</p>

<h1 align="center">Referee Forge</h1>

<p align="center">
  <b>English</b> · <a href="README.zh-CN.md">简体中文</a>
</p>

<p align="center">
  Put your draft through peer review before a journal does.<br>
  One AI agent plays the <b>referee</b>, another plays the <b>author</b>, and they argue over your paper — and your data — round after round until an <b>editor</b> rules.
</p>

---

![The debate view](docs/screenshots/debate.png)

## What it does

Give Referee Forge a manuscript (LaTeX, Markdown or plain text) and, optionally, the data behind it. It then runs an adversarial loop:

1. **Reviewer** — judges the work the way a referee would:
   - *research quality*: are the methods valid, is the data sound, do the conclusions follow and are they interpreted fairly?
   - *novelty and significance*: is it original, does it matter, does it fit the target venue?
   - *improvements*: unclear text or figures, missing experiments or analyses, missing key references;
   - *recommendation*: accept / minor revision / major revision / reject, with scores and a confidential note to the editor.

   The reviewer can **run Python on your data** to check the numbers in the paper.
2. **Author** — answers every point: revises the manuscript where the reviewer is right, or rebuts with evidence where they are not. New analyses go into scripts next to the paper; nothing may be invented — missing citations are marked `[CITATION NEEDED]`, and anything that needs new data is flagged for you.
3. **Re-review** — the reviewer checks each reply and marks every issue *resolved*, *partly resolved*, *unresolved* or *rebuttal accepted*, without moving the goalposts.
4. **Editor** — when the debate ends, writes `decision.md`: the decision, how the paper changed, a ruling on every contested point, and what only you, the real author, can decide.

The debate ends when the reviewer recommends acceptance or the round limit is reached. Optionally it also ends early on a **stalemate** (the same major issues unresolved two rounds running) or once **only minor issues** remain.

Everything happens on a copy of your paper inside the session folder — the original is never touched.

## Features

- **Uses the agents you already have.** Drives installed coding-agent CLIs headlessly — no extra API keys needed for those:

  | Agent | Status |
  |---|---|
  | Claude Code (`claude`) | supported |
  | Codex (`codex`) | supported |
  | Antigravity (`agy`) | supported |
  | pi (`pi`) — any provider pi supports | supported, runs inside a `bwrap` sandbox |
  | OpenCode (`opencode`) — any provider OpenCode supports | supported, runs inside a `bwrap` sandbox |
  | Gemini CLI, GitHub Copilot CLI, Cursor CLI, Qwen Code, Kimi CLI, Amp, Droid, Goose, Crush | listed and detected; not yet supported |

  Models and reasoning effort are picked from drop-downs filled from each CLI.
- **Or any LLM API** (fallback). A minimal built-in tool loop (read/write files, run Python) for OpenAI-compatible endpoints and the Anthropic API. Presets for DeepSeek, Anthropic, OpenAI, Gemini, xAI, OpenRouter, Moonshot (Kimi), Qwen (DashScope), GLM, Doubao (Ark), SiliconFlow and Ollama; *Fetch models* lists what the endpoint offers. Keys are read from environment variables and never stored.
- **Mix and match.** The reviewer and the author can be different agents or models (e.g. Claude Code reviewing, Codex revising).
- **Stay in the loop.** Pause between rounds, read the issues and the diff, and give either side instructions as the real author.
- **Issue tracker** across rounds, **coloured diffs** and `latexdiff` output for every revision, **score history**, and per-step **duration, tokens and cost**.
- **Final comparison.** When the debate is over, compare the original with the final version: for LaTeX a compiled `latexdiff` PDF, for Markdown/text a rendered page with every changed word marked.
- **Apply to your paper.** Write the final version back into your paper folder in one click; every replaced file is first kept as `name.ext.bak`, and you're warned if you edited the original during the debate.
- **Safe by default.** Agents get file edits plus an allow-list of commands (Python, LaTeX tools, …); "fully automatic" mode is opt-in. pi has no permission system of its own, so it runs in a sandbox that can only write to the session folder. Agent CLIs don't keep these runs in their own history unless you ask them to.
- **Resumable.** All state is on disk; a stopped or crashed session picks up where it left off.
- **Native and fast.** Built in Rust with [GPUI](https://www.gpui.rs/) (the UI framework behind the Zed editor) — not a web app.
- **Interface in 5 languages:** English, 简体中文, Español, Français, Русский. Reports can be written in the paper's language, English or Chinese.
- **Headless CLI** for scripts and servers.

| New debate | Issue tracker |
|---|---|
| ![New debate](docs/screenshots/new-debate.png) | ![Issues](docs/screenshots/issues.png) |

## Install

### Linux: AppImage (recommended)

Download `Referee_Forge-<version>-x86_64.AppImage` from the [latest release](https://github.com/moyuwangzi/referee-forge/releases/latest), then:

```bash
chmod +x Referee_Forge-*-x86_64.AppImage
./Referee_Forge-*-x86_64.AppImage
```

It runs on x86-64 Linux with glibc 2.35 or newer (Ubuntu 22.04+, Debian 12+, Fedora 36+, Arch, …) under Wayland or X11, and needs a working GPU driver (Vulkan recommended). The same file contains the command-line runner: `./Referee_Forge-*.AppImage --cli --help`.

If your system lacks FUSE, add `--appimage-extract-and-run`.

### Windows (preview)

Download `Referee_Forge-<version>-x86_64-windows.zip` from the [latest release](https://github.com/moyuwangzi/referee-forge/releases/latest), unzip it anywhere and double-click `referee-forge.exe` — no installation needed. The zip also contains `referee-forge-cli.exe`.

The Windows build is a **preview**: it is compiled and unit-tested automatically on Windows, but hasn't been tried much on real Windows desktops yet — please [report problems](https://github.com/moyuwangzi/referee-forge/issues). Because it isn't code-signed, SmartScreen may warn on first start: click *More info* → *Run anyway*. The bwrap sandbox (for pi, and for Python in API mode) is Linux-only.

### You also need

- **At least one agent CLI — recommended.** Install one of the supported coding agents (Claude Code, Codex, Antigravity or pi) and log in. Referee Forge doesn't implement an agent itself; it drives these mature tools, which bring the real work: reading and editing a whole LaTeX project, running and debugging analysis scripts, managing long contexts, retrying, permissions. That is what makes the reviews and revisions good.
- *API mode is a fallback* for models without a matching CLI. Its built-in tool loop is deliberately minimal (read/write files and run Python), so expect shallower checks and rougher revisions than with an agent CLI. If you want a particular model, prefer a CLI that supports it — e.g. pi works with DeepSeek, OpenRouter, Ollama and many more.
- **Python 3** with the usual scientific packages (numpy, pandas, scipy, …) if you want the agents to check your data.
- Optional: `bubblewrap` (`bwrap`) for pi and for sandboxing Python in API mode; `latexdiff` for LaTeX diffs; `git` for text diffs.

### Build from source

```bash
git clone https://github.com/moyuwangzi/referee-forge.git
cd referee-forge
cargo run --release -p rf-app        # the desktop app
cargo run --release -p rf-cli -- --help
```

The Rust toolchain version is pinned in `rust-toolchain.toml` (rustup installs it automatically). On Debian/Ubuntu you need `libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libvulkan-dev libx11-xcb-dev libfontconfig1-dev`. `packaging/build-appimage.sh` builds the AppImage.

## Usage

### Desktop app

1. **New debate** → choose the manuscript (for `.tex`, the whole paper folder is copied: figures, `.bib`, sub-files) and, optionally, the data folder.
2. Fill in the target venue and field — they set the reviewer's expectations and expertise.
3. Pick an agent (or API) for each side, the number of rounds and the report language.
4. **Start debate** and watch both sides work. Open **Issues**, **Revisions** and **Decision** at any time.
5. When it's done, the **Decision** tab offers the original-vs-final comparison and **Apply to paper folder…**.

Try it with the bundled example: `examples/sleep_study/paper.md` with `examples/sleep_study/data/`. The paper deliberately overstates its own data (it reports r = 0.71; the CSV gives 0.43) and makes causal claims from a survey; a good reviewer catches both.

### Command line

```bash
referee-forge-cli run paper/main.tex --data paper/data \
    --reviewer claude --author codex --rounds 3 --lang en \
    --venue "Physical Review D" --field "cosmology"

referee-forge-cli list            # sessions
referee-forge-cli resume <dir>    # continue a stopped session
referee-forge-cli compare <dir>   # build the original-vs-final comparison
referee-forge-cli apply <dir>     # copy the final version into the paper folder (asks first; originals → .bak)
```

Agents: `claude`, `codex`, `agy`, `pi`, `deepseek` (API, `DEEPSEEK_API_KEY`), `anthropic-api` (`ANTHROPIC_API_KEY`). Run `referee-forge-cli run --help` for all options.

### Where things are stored

- **Database** — all sessions, by default `~/paper-rf/sessions`. Change it under *Settings*; existing sessions are copied to the new place and you are asked whether to delete the old ones. `$PAPER_RF_HOME` overrides it.
- **Settings** — `~/.config/paper-rf/settings.json`.

Each session folder holds the paper versions (`versions/v0`, `v1`, …), every round's review and response (`rounds/rN/…`, as Markdown and JSON), diffs, the agents' raw logs and the editor's `decision.md`.

## Caveats

AI referees are useful but not authoritative. They can miss things, be confidently wrong, or suggest references that need checking. Treat the result as a hard pre-submission review, not a verdict — the editor's summary lists everything that needs your own judgement. Running agents costs money (the demo above cost about $0.30 with DeepSeek through pi).

## Status

Early but working (v0.3). Linux is the main platform; Windows is a preview (see above); macOS builds haven't been tried. Issues and pull requests are welcome — adapters for more agent CLIs especially.
