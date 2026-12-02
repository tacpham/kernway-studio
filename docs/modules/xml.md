# XML

## How to use

XML files are checked while you type and can be transformed with XSLT.

* Mistakes are marked on their line: tags that do not match, invalid characters; with an XSD (`xsi:schemaLocation` or chosen), the document is validated against it.
* **Transform with XSLT…** (right-click an `.xml` or `.xsl`, in the editor or the Project tree): choose the XML and the stylesheet, kernway writes the result and opens it.

<!-- GENERATED below by scripts/module-docs.py from the running kernway: do not edit by hand -->

## Where to find it

* Works by itself on the files it knows: open one in the editor.

## For agents (MCP)

Every action above is also a tool, so an agent connected to kernway can do it. State: `xml_state`. Read tools only look; Edit tools change files or settings; Run tools start something.

| Tool | Risk | What it does |
|---|---|---|
| `xml_state` | Read | The xml module: whether xmllint / xsltproc are here (checking needs them), transformations running, and whether the Transform with XSLT dialog is open (with its fields). |
| `xml_validate` | Read | Check an XML file with libxml2: well-formed, and valid against an XSD (`xsd`, or the one the file names with xsi:noNamespaceSchemaLocation / xsi:schemaLocation). Returns the problems with their lines (none = valid) and the schema used. |
| `xml_transform` | Edit | Transform an XML file with an XSLT 1.0 stylesheet (libxslt, EXSLT, no network) into `output` (default: next to the XML, named by the stylesheet's output method). `params`: xsl:param values (strings). Waits; returns the output path and the stylesheet's messages, or its errors with their lines. |
| `xml_transform_dialog` | Read | Open the Transform with XSLT dialog for a file (an XML file, or a stylesheet), as its right-click item does. Changes no file. |

_Module `xml` 1.0.0._
