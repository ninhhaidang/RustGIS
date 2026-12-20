# rustgis-mcp

[RustGIS](https://rustgis.app)'s [MCP](https://modelcontextprotocol.io) server, so an AI agent
such as Claude Code, Claude Desktop, Cursor, VS Code or Codex can open, analyze and map geospatial
data. With [uv](https://docs.astral.sh/uv/) installed, nothing else is needed:

```sh
claude mcp add rustgis -- uvx rustgis-mcp --sample
codex mcp add rustgis -- uvx rustgis-mcp --sample
```

`rustgis-mcp` is `rustgis-cli mcp` and takes its options (`--sample`, `--data`, `--project`,
`--access`, `--save`). It comes from the [`rustgis`](https://pypi.org/project/rustgis/) package of
the same version, which this one installs. See the [MCP guide](https://rustgis.app/mcp/).

<!-- mcp-name: io.github.opengeos/rustgis -->
