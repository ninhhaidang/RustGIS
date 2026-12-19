#!/usr/bin/env bash
# Installs the MCP Registry's publisher (mcp-publisher) for mcp-registry.yml and puts it on the
# PATH of the job's later steps. Pinned by version and checksum, like the other programs CI
# downloads; to update it, take the new release's linux_amd64 line from its checksums file.
set -euo pipefail

MCP_PUBLISHER_VERSION=v1.8.41
MCP_PUBLISHER_SHA256=19c312e8ca959461cdcd66dd64439a0cbfba0ba0ad546faf9ab2b69d66955821

curl -fsSL --retry 5 --retry-all-errors -o "$RUNNER_TEMP/mcp-publisher.tar.gz" \
  "https://github.com/modelcontextprotocol/registry/releases/download/$MCP_PUBLISHER_VERSION/mcp-publisher_linux_amd64.tar.gz"
echo "$MCP_PUBLISHER_SHA256  $RUNNER_TEMP/mcp-publisher.tar.gz" | sha256sum -c -
mkdir -p "$RUNNER_TEMP/mcp-publisher"
tar -xzf "$RUNNER_TEMP/mcp-publisher.tar.gz" -C "$RUNNER_TEMP/mcp-publisher" mcp-publisher
echo "$RUNNER_TEMP/mcp-publisher" >> "$GITHUB_PATH"
