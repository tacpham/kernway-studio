# Making a kernway module: from idea to signed release

This guide is for anyone who wants to add a feature to kernway studio as a module: what to
build, how to check it, and how to sign it so people know it is yours. The module API itself
(hooks, the standard every module meets) is described in [MODULES.md](MODULES.md).

> **Where things stand.** Today modules are written in Rust against the module API and built
> into kernway (`src/modules/`). Loading your own modules at run time (Rust compiled to WASM),
> the developer sign-in and the module store are coming; this guide marks the steps that wait
> for them.

## 1. Build it

1. Read [MODULES.md](MODULES.md): the module standard, the hooks, and the examples (`markdown`,
   `http`, and the test module `Kit` in `tests/ui_acceptance.rs`, which uses every hook).
2. Create `src/modules/<id>.rs` (or a folder `src/modules/<id>/`) with a struct implementing
   `Module`. Start with `id`, `description`, `version` and the `<id>_state` MCP tool.
3. Add what it contributes: menus (kernway's or its own), toolbar buttons, status bar items,
   right-click items, tool windows on the left, bottom or right, editor decorations, events.
   Every command a person can click runs one of the module's MCP tools, so agents can do it too.
4. List it in `modules::builtin()`.

## 2. Check it

```sh
cargo test                                         # the module standard, your tests, kernway without your module
KERNWAY_TOUR=/tmp/tour cargo test --test ui_tour   # then look at the screenshots
```

`add_module` refuses a module that breaks the standard and says why: tool names, shortcut
clashes with kernway or other modules, a menu named like one of kernway's, a toolbar button with
no icon, missing modules it `requires`.

## 3. Make your signing key (once)

A signature says *you* made the module and that nobody changed it afterwards. Make a key with
the name and email people will see on your modules:

```sh
kernway module keygen --name "Your Name" --email you@example.com
```

- The secret key is saved in `<config>/kernway/keys/default.key`, readable only by you.
  On macOS `<config>` is `~/Library/Application Support`, on Windows `%APPDATA%`, on Linux
  `~/.config`. (Use `--key <name>` to keep several keys.)
- **Back it up** somewhere safe (a password manager, an offline drive). Never commit it, never
  send it to anyone. Lost: you make a new key, and your modules are signed with a new identity.
  Stolen: someone can sign as you; make a new key (revoking the old one comes with the store).
- Your name and email go into every signature you make, and are public with your module.
  Use the email you want people to see.

## 4. Sign it

Each time the module is ready to share (a new version), raise its `version` and sign it:

```sh
kernway module sign src/modules/<id> --id <id> --version 1.2.0 --out <id>.signature.json
```

The signature covers your name and email, the module id and version, and a SHA-256 digest of
every file of the module. Change any file afterwards and it shows as changed until you sign it
again.

kernway's own modules are signed the same way by kernway's author, into
`assets/module-signatures/` (`kernway module sign-builtin`, from the repository root); a release
build stops if one is not signed as built (`kernway module verify --strict`).

## 5. What people see

In kernway, **Main Menu ▸ Modules…** lists every module with its version and who signed it.
Agents see the same in the `modules` tool (`signature.trust`).

| Shown | Meaning |
|---|---|
| Signed by Name &lt;email&gt; (`verified`) | Signed by a publisher kernway trusts, unchanged since |
| Signed … with a key on this computer (`local`) | Signed with one of this computer's own keys: your module while you develop it |
| Signed as … by a key kernway does not know (`unknown-key`) | The signature is valid, but nothing proves the name on it |
| Changed since … signed it (`modified`) | A file or the version changed after signing |
| Its signature is not valid (`bad-signature`) | The signature does not match what it claims, e.g. the name was edited |
| Not signed (`unsigned`) | No signature |

Anyone can make a key with any name on it. So, until the store exists, a module of yours shows
as `local` on your computer and `unknown-key` on others'.

## 6. Publish it (coming with the store)

When the official kernway site and its module store open:

1. **Sign in** to your kernway account in kernway. Developing modules (the New Module wizard,
   loading your module in development, publishing) needs an account.
2. **Register your key** with your account: the store certifies that this key belongs to you, so
   your modules show as `verified` on everyone's kernway, under your name.
3. **Publish**: upload the signed module, free or paid. The store only takes modules signed by a
   key registered to the account publishing them. For paid modules, kernway keeps a small
   commission, and payments go through the store.

People installing your module from the store need no developer account, only the purchase for a
paid module.
