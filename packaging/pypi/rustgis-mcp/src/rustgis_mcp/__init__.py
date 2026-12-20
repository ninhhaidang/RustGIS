"""``rustgis-mcp``: RustGIS's MCP server, the one ``rustgis-cli mcp`` runs, from the ``rustgis``
package this one pins to its own version."""

from rustgis._cli import mcp as main

__all__ = ["main"]
