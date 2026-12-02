Referee Forge — Windows preview
================================

referee-forge.exe       the desktop app (double-click)
referee-forge-cli.exe   the command-line runner (referee-forge-cli.exe --help)

No installation needed: keep both files together anywhere you like.

First start: Windows SmartScreen may say "Windows protected your PC" because
the program isn't code-signed. Click "More info" -> "Run anyway".

You need at least one coding agent installed and logged in, e.g.
  Claude Code:  https://docs.claude.com/en/docs/claude-code
  Codex:        npm install -g @openai/codex
Python 3 (python.org) lets the agents check your data.

This Windows build is a PREVIEW: it is built and tested automatically but has
not been tried much on real Windows desktops yet. Please report problems at
https://github.com/moyuwangzi/referee-forge/issues

Data is stored in %USERPROFILE%\paper-rf\sessions (change it in Settings).
Not available on Windows: the bwrap sandbox for pi and for Python in API mode.
