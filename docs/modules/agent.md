# Agent chat

## How to use

Talk to a coding agent — Claude Code, Codex, ACP agents (Gemini CLI, Goose, OpenCode…) or a local / hosted model (Ollama, LM Studio, OpenRouter) — in a window right of the editor.

* **View ▸ Agent Chat**. Pick the agent, the model and the mode: *Agent* (asks before edits and commands), *Agent · auto-edit*, *Agent · auto* (decides on its own), *Ask* (read-only).
* The open file and the selection go with your message (`# file` chips).
* The agent uses kernway's tools (debug, run, HTTP, databases…). kernway asks *Allow agent action?* the first time in a project; after **Allow**, later actions there run without asking (agent menu ▸ *Ask before agent actions* to be asked again).
* Each turn's edits are one Local History entry, so they can be looked at and undone together.
* *Many agents*: what Claude Code runs in the background (workflow runs and their agents, background agents, shell jobs) is followed in the **Events** window — pick one to see its log as it is written, its state, k/N, elapsed time and time left (see the Debug module's page).

<!-- GENERATED below by scripts/module-docs.py from the running kernway: do not edit by hand -->

## Where to find it

* **Agent chat** — tool window, right side
* View ▸ **Agent Chat**

## For agents (MCP)

Every action above is also a tool, so an agent connected to kernway can do it. State: `agent_state`. Read tools only look; Edit tools change files or settings; Run tools start something.

| Tool | Risk | What it does |
|---|---|---|
| `agent_state` | Read | The Agent chat: the agents kernway found (id, label, why one is unavailable), the one chosen, and whether it is answering. |
| `agent_show` | Read | Show the Agent chat window (right of the editor) to the user. |
| `agent_chat` | Run | Send a message to the agent chat inside kernway (opens the Agent window). agent = id from the picker (agent_state lists them: claude, codex, gemini, ollama…; default: the selected one). Returns immediately; the conversation shows in the window (agent_transcript reads it). |
| `agent_transcript` | Read | The conversation in kernway's agent chat: busy flag and the messages / tool calls (tail). |

_Module `agent` 1.0.0._
