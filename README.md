# Fabric Yaml

Fabric Yaml reads YAML 1.2 into a tree of values, each with its line and column, with nothing but the standard library: block and flow collections, every scalar style (plain, quoted, literal `|` and folded `>`), anchors and aliases, tags of the core schema, comments, directives and several documents in one file. Aliases are copied in where they're used, so `Options::most_nodes` stops a file of aliases of aliases at a limit, and `Options::most_depth` stops collections nested without end. Errors name their line and column. Fabric Highlighter reads Sublime Text syntaxes with it, and Task Proxy reads OpenAPI files.

Fabric Yaml's docs live in [Task Proxy](https://www.taskproxy.com), as pages in this repository's `.taskproxy/` folder:
[Fabric Yaml](.taskproxy/pages/a04cd535-1d33-45ed-99e5-5c6f62930ae8.md) and
[Publish](.taskproxy/pages/e18ee936-5cc4-46bd-af70-2506f50dd60b.md) (it goes to crates.io; `PowerShell/Publish.ps1` runs before each commit).

Licensed under the MIT license or the Apache License 2.0, at your option.
