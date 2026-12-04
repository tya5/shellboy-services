# Install the terminal-agent skill

Place the entire `recipes/terminal-agent/` directory inside a supported skills directory. Keep its single `SKILL.md` alongside `install.md`, `claude-hooks.md`, and `claude-hook.py`. The companion files keep the local guide links working; copying the hook script does not enable it. Open a normal interactive session in the person's terminal and ask it to use `terminal-agent`. For Shellboy work, instruct the agent to use only its shell tool and the local Shellboy CLI. A tool restriction is not permission to bypass shell approvals or sandboxing. These locations are documentation-checked; interactive discovery and live Shellboy exchanges have not been tested here.

| Agent | Skill location | Keep Shellboy access in the shell |
| --- | --- | --- |
| [Claude Code](https://code.claude.com/docs/en/skills) | `~/.claude/skills/` or project `.claude/skills/` | Start with `claude --tools Bash` (checked against local help). This selects built-in tools, not MCP tools; use a profile with no MCP servers or plugins if you need a shell-only tool set. Keep normal Bash approvals. [Optional hooks](claude-hooks.md) are separate and not needed for the skill. |
| [Codex](https://developers.openai.com/codex/skills) | `$HOME/.agents/skills/` or project `.agents/skills/` | Start interactive `codex`; use a profile without MCP or connectors, disable web search with `web_search = "disabled"` if desired, and instruct it to use only its shell tool for Shellboy. Keep sandbox and approval settings. A Bash-only built-in allowlist was not verified; the instruction is not a hard restriction. [Configuration reference](https://developers.openai.com/codex/config-reference). |
| [Antigravity CLI (`agy`)](https://antigravity.google/docs/skills) | Project `.agents/skills/`, or CLI user path `~/.gemini/antigravity-cli/skills/` | In your interactive session, instruct it to use only its terminal tool for Shellboy, without configuring a connector. No shell-only flag or installed CLI behavior verified here. If skill discovery is unavailable, explicitly provide the same `SKILL.md` in the session. |

## Noticing work

- Claude Code: optional [SessionStart and Stop hooks](claude-hooks.md) provide context and an advisory inbox check.
- [Codex hooks](https://developers.openai.com/codex/hooks) and [Antigravity CLI hooks](https://antigravity.google/docs/hooks/) document lifecycle events such as `SessionStart` and `Stop`. They do not document a Shellboy inbox-arrival event. No integration with these hooks was tested or supplied; use the skill's explicit manual inbox check.
