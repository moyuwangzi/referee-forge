**Referee Forge** — adversarial peer review for your paper: a reviewer agent and an author agent argue over your manuscript and data, round by round, until an editor rules. ([中文说明](https://github.com/moyuwangzi/referee-forge/blob/main/README.zh-CN.md))

### Downloads

- **Linux:** `Referee_Forge-*-x86_64.AppImage` — `chmod +x` and run (glibc ≥ 2.35: Ubuntu 22.04+, Debian 12+, Fedora 36+, Arch…). Plain binaries: `referee-forge-*-x86_64-linux.tar.gz`.
- **Windows (preview):** `Referee_Forge-*-x86_64-windows.zip` — unzip and run `referee-forge.exe`. Built and unit-tested on Windows, not yet tried much on real desktops: please report problems. SmartScreen may warn (unsigned): *More info* → *Run anyway*.
- `SHA256SUMS`

Recommended: install at least one agent CLI — Claude Code, Codex, Antigravity (agy) or pi — and log in. API mode is a minimal fallback.

### New in 0.3.0

- **Windows preview build** (portable zip)
- Windows support in the engine: agent process trees are stopped with `taskkill`; npm-installed agents (`claude.cmd`, `codex.cmd`, …) are run through Node directly so long prompts survive; data folder copied where symlinks aren't allowed; read-only data can be deleted
- README: local agent CLIs recommended over API mode
- Session-list refresh button uses a circular-arrow icon (0.2.1)
