# Markdown

## How to use

Markdown files open with their text and a live preview side by side.

* **View ▸ Markdown: Editor Only / Editor and Preview / Preview Only** — the choice is kept per file.
* The preview renders headings, tables, task lists, code blocks with the editor's colours, links and images.

<!-- GENERATED below by scripts/module-docs.py from the running kernway: do not edit by hand -->

## Where to find it

* View ▸ **Markdown: Editor Only**
* View ▸ **Markdown: Editor and Preview**
* View ▸ **Markdown: Preview Only**

## For agents (MCP)

Every action above is also a tool, so an agent connected to kernway can do it. State: `markdown_state`. Read tools only look; Edit tools change files or settings; Run tools start something.

| Tool | Risk | What it does |
|---|---|---|
| `markdown_state` | Read | The Markdown editor: each .md file's view (Editor / Split = text and preview / Preview) and, for the active .md tab, its preview as text blocks (headings with #, lists as "- (n items)", code as ```lang). |
| `markdown_set_view` | Edit | Show a .md file as text only (Editor), text and preview side by side (Split) or the preview only (Preview). path: the file (default: the active tab). |

_Module `markdown` 1.0.0._
