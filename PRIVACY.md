# Privacy policy — Kernway Studio

_Last updated: 2 December 2026_

Kernway Studio is a desktop application that runs on your computer. **It collects no personal data and sends nothing about you or your work to its authors.** There is no account, no telemetry, no analytics and no advertising.

## What stays on your computer

- Your projects, settings, run configurations, Local History and logs are stored on your computer (in each project's `.kernway/` folder and in your user configuration folder).
- Passwords, hosts and tokens you save are kept in an encrypted file (`.kernway/secrets.json`); its key is protected by your operating system's credential store.
- If the application crashes, the error is written to a local file (`crash.log` in the configuration folder). It is not sent anywhere.

## When Kernway Studio uses the network

Only for things you ask it to do:

- **Connections you configure** — databases, HTTP requests, SSH/SFTP servers, Git remotes, Docker. Data goes only to the servers you choose.
- **Developer tools on demand** — when a feature needs a tool that is not installed (a language server, a debug adapter), it is downloaded from its official source or kernway's mirror on GitHub, checked against a pinned SHA-256 hash, and stored on your computer. These requests carry no information about you beyond what any download does (such as your IP address, seen by the download server).
- **AI agents** — if you start an AI agent (for example Claude Code or an OpenAI-compatible model), Kernway Studio runs the agent you chose; what you send it is governed by that provider's own terms and privacy policy.

## Children

Kernway Studio is a developer tool and is not directed at children.

## Changes and contact

Changes to this policy are published in this file. Questions: open an issue on the project's GitHub repository.
