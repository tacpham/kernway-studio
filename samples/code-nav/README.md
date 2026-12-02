# Code navigation samples

The same small shop in ten languages, for trying out the language-server features. Open any file and try:

| Action | macOS | Windows / Linux |
|---|---|---|
| Go to Declaration | ⌘B or ⌘+click | Ctrl+B or Ctrl+click |
| Find Usages | ⌥F7 | Alt+F7 |
| Call Hierarchy | ⌃⌥H | Ctrl+Alt+H |
| Go to Implementation | ⌥⌘B | Ctrl+Alt+B |

Every sample has the same shape: `price_of` is called by `line_total`, and `line_total` is called by `order_total`. Put the caret on `price_of` and open its Call Hierarchy to see both levels.

The first time you use one of these actions in a language, kernway offers to install that language's server (rust-analyzer, pyright, typescript-language-server, jdtls, kotlin-lsp, groovy-language-server, csharp-ls, gopls, asm-lsp) into its own tools folder. Swift uses sourcekit-lsp, which comes with Xcode or the Command Line Tools.

## Kotlin

- **Project:** `kotlin/` is a Maven project (`mvn compile`); kotlin-lsp imports Maven and Gradle projects.
- **Code navigation:** JetBrains' kotlin-lsp: Go to Declaration, Find Usages and Call Hierarchy, like Java. It is a large download (about 360 MB) because it carries its own Java runtime.

## Groovy / Gradle

- **Project:** `groovy/` is a Gradle project (`build.gradle`, `settings.gradle`). `.groovy` and `.gradle` files use groovy-language-server; `build.gradle.kts` uses kotlin-lsp.
- **Install:** the server publishes no builds, so kernway downloads the source of a pinned commit and builds it with Gradle. This needs a JDK (17 or newer).
- **Limits of the server:** Go to Declaration works on qualified calls (`Pricing.priceOf(...)`) but not on a call without its class inside the same class; Find Usages finds every usage when started from a call, but only the declaration when started from the declaration; there is no Call Hierarchy.

## Assembly

Two versions of the shop, each built with `make`:

| Folder | Assembler | Runs on |
|---|---|---|
| `asm` | GNU as / Clang (`.s`), ARM64 | macOS on Apple silicon |
| `asm-x86` | NASM (`.asm`), x86-64 | Linux (`nasm` and `cc` needed) |

Both print `order total: 1100 cents`.

- **Code navigation:** asm-lsp. Go to Declaration of a label (`bl _price_of`, `call price_of`), and the instruction reference on hover.
- **Debugging:** open the folder and kernway creates a `shop` configuration that runs `make shop` first. You can put breakpoints on instructions. When paused, the Variables panel lists the general-purpose registers.
- **Why the `.o` files are kept:** each `.s` file is assembled to its own `.o` with `-g`, and lldb reads the line tables from those `.o` files. On macOS, assembling and linking in one step makes `dsymutil` drop the line tables of assembly files, and breakpoints are then never hit.
