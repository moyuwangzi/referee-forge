**Referee Forge** — adversarial peer review for your paper: a reviewer agent and an author agent argue over your manuscript and data, round by round, until an editor rules. ([中文说明](https://github.com/moyuwangzi/referee-forge/blob/main/README.zh-CN.md))

### Downloads

- `Referee_Forge-*-x86_64.AppImage` — the desktop app (and the CLI via `--cli`). `chmod +x` and run. x86-64 Linux, glibc ≥ 2.35 (Ubuntu 22.04+, Debian 12+, Fedora 36+, Arch…).
- `referee-forge-*-x86_64-linux.tar.gz` — the two plain binaries.
- `SHA256SUMS`

You also need at least one agent: Claude Code, Codex, Antigravity (agy) or pi installed and logged in — or an LLM API key (DeepSeek, Anthropic, OpenAI, Gemini, OpenRouter, Ollama, …).

### New in 0.2.0

- **Final comparison** in the Decision tab: a compiled `latexdiff` PDF for LaTeX papers; for Markdown/text a rendered page with changed words, table rows and formulas marked (MathJax) and figures shown
- **Apply to paper folder**: write the final version back in one click; replaced files are kept as `name.ext.bak`, and files you edited during the debate are flagged
- Per-step **token usage and cost** next to the duration
- Always-visible, draggable **scrollbars**
- **Settings** page (language, database location; moving the database copies existing sessions and asks before deleting the old folder)
- CLI: `compare` and `apply` commands

### Fixes

- Steps always showed **0m 0s** and the time the session was opened — durations and start times are now correct
- **Ubuntu/GNOME:** agents showed as "not installed" when the app was started from a desktop launcher; the window had no title bar and couldn't be moved or closed (thanks @KitfungChan, #1)
