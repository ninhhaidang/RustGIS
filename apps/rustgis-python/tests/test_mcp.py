"""The ``rustgis-mcp`` command (the ``rustgis-mcp`` package, packaging/pypi/rustgis-mcp): the MCP
server ``rustgis-cli mcp`` runs, from this package."""

import json
import os
import shutil
import signal
import subprocess
import sys
import sysconfig

import pytest

import rustgis

INITIALIZE = {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
    "protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}}
INITIALIZED = {"jsonrpc": "2.0", "method": "notifications/initialized"}


def start(*args, cwd=None):
    """``rustgis-mcp`` as the ``rustgis-mcp`` package installs it, as an agent starts it."""
    command = shutil.which("rustgis-mcp", path=sysconfig.get_path("scripts")) or shutil.which("rustgis-mcp")
    assert command, "install packaging/pypi/rustgis-mcp, which provides the rustgis-mcp command"
    return subprocess.Popen(
        [command, "--no-plugins", "--worldview", "default", *args],
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, cwd=cwd,
    )


def send(server, *messages):
    """Writes the messages to the server, leaving its standard input open."""
    for message in messages:
        server.stdin.write(json.dumps(message) + "\n")
    server.stdin.flush()


def reply(server):
    return json.loads(server.stdout.readline())


def test_rustgis_mcp_serves_the_tools_on_standard_input_and_output():
    server = start("--sample")
    requests = [INITIALIZE, INITIALIZED, {"jsonrpc": "2.0", "id": 2, "method": "tools/list"}]
    # Closing standard input after the requests ends the server.
    out, err = server.communicate("".join(json.dumps(r) + "\n" for r in requests), timeout=60)
    assert server.returncode == 0, err
    # Standard output holds the two replies and nothing else.
    hello, tools = [json.loads(line) for line in out.splitlines()]
    assert hello["id"] == 1 and hello["result"]["serverInfo"]["name"] == "rustgis", hello
    assert tools["id"] == 2, tools
    assert "run_command" in [t["name"] for t in tools["result"]["tools"]], tools
    assert "MCP server ready (" in err and "access: ask" in err, err


def test_rustgis_mcp_takes_the_command_lines_checks():
    server = start("--yes", "--access", "full")
    _, err = server.communicate(timeout=60)
    assert server.returncode != 0
    assert "choose either --yes or --access" in err, err


@pytest.mark.skipif(sys.platform == "win32", reason="Unix accepts arbitrary non-UTF-8 bytes in argv")
def test_rustgis_mcp_refuses_non_utf8_argument():
    server = start("--data", b"caf\xe9.gpkg")
    out, err = server.communicate(timeout=60)
    assert server.returncode == 2, err
    assert out == ""
    assert "rustgis-cli:" in err and "isn't valid Unicode" in err, err
    assert "MCP server ready" not in err, err


def stopped(server):
    """Waits for the server to stop by itself, its standard input still open."""
    try:
        server.wait(timeout=60)
    except subprocess.TimeoutExpired:
        server.kill()
        server.communicate()
        raise
    return server.communicate()[1]


@pytest.mark.skipif(sys.platform == "win32", reason="Ctrl+C reaches a console, not a pipe; the Unix runners send SIGINT")
def test_rustgis_mcp_ends_on_ctrl_c_as_rustgis_cli_does():
    server = start("--sample")
    send(server, INITIALIZE)
    assert reply(server)["id"] == 1
    # Python's own Ctrl+C handler would leave the server running until its input closed.
    os.kill(server.pid, signal.SIGINT)
    stopped(server)
    assert server.returncode == -signal.SIGINT


@pytest.mark.skipif(sys.platform == "win32", reason="Ctrl+C reaches a console, not a pipe; the Unix runners send SIGINT")
def test_rustgis_mcp_saves_on_ctrl_c_with_save(tmp_path):
    (tmp_path / "records.geojson").write_text(json.dumps({"type": "FeatureCollection", "features": [
        {"type": "Feature", "properties": {}, "geometry": {"type": "Point", "coordinates": [0, 0]}}]}))
    server = start("--data", "records.geojson", "--save", "out.rgis", cwd=tmp_path)
    rename = {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "run_command", "arguments": {
        "command": "layer.rename", "params": {"layer": "records", "name": "Renamed records"}}}}
    send(server, INITIALIZE, INITIALIZED, rename)
    assert reply(server)["id"] == 1
    renamed = reply(server)
    assert renamed["id"] == 2 and not renamed["result"].get("isError"), renamed
    # Standard input stays open: the signal alone stops the server, which saves first.
    os.kill(server.pid, signal.SIGINT)
    err = stopped(server)
    assert server.returncode == 0, err
    assert "Saved out.rgis" in err, err
    assert [layer["name"] for layer in rustgis.Session(tmp_path / "out.rgis").layers()] == ["Renamed records"]
