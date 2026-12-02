# Vault (encrypted settings)

## How to use

The project's secrets — database passwords, SSH hosts, tokens — are kept encrypted in `.kernway/secrets.json`, so the file can be committed and shared.

* **File ▸ Set master password…** the first time; anyone who opens the project needs it. It is stored nowhere: if it is lost, the settings must be entered again.
* *Remember on this computer* keeps the key (not the password) in the system keychain, so the project opens unlocked for you.
* Change the password, or lock the settings again, from the same menu.
* Agents never see or unlock the secrets.

<!-- GENERATED below by scripts/module-docs.py from the running kernway: do not edit by hand -->

## Where to find it

* File ▸ **Set master password…**

## For agents (MCP)

Every action above is also a tool, so an agent connected to kernway can do it. State: `vault_state`. Read tools only look; Edit tools change files or settings; Run tools start something.

| Tool | Risk | What it does |
|---|---|---|
| `vault_state` | Read | The project's encrypted settings (.kernway/secrets.json): `status` is `no project`, `none` (no master password yet), `locked`, `opened without` (the person declined to unlock) or `unlocked`; `remembered`: this computer keeps the key (the project opens unlocked); `dialog`: the master-password dialog shown to the person (unlock / set / change), if any. Never contains a password or a secret. |
| `vault_unlock_dialog` | Read | Ask the person to unlock the project's settings: shows the Unlock Project Settings dialog (only they can type the master password). Use it when a tool answered that the settings are locked; then wait for `vault_state` to say `unlocked`. |
| `vault_set_password_dialog` | Read | Ask the person to set the project's first master password: shows the Set Master Password dialog (status must be `none`). |
| `vault_change_password_dialog` | Read | Ask the person to change the master password: shows the Change Master Password dialog (status must be `unlocked`). |
| `vault_lock` | Edit | Lock the project's settings again: open database sessions close and tools needing secrets answer `locked` until the person unlocks them. |
| `vault_forget` | Edit | Forget the master password this computer remembers (its key in the OS keychain): the next time the project opens, the person is asked for it again. `remembered` in vault_state says whether one is kept. |

_Module `vault` 1.0.0._
