"""``rustgis.connect()``: the open app's MCP server from Python. The app itself needs a window, so
these run against the same server from the command line (``rustgis-cli mcp``), which speaks on
standard input and output, behind the app's HTTP."""

import base64
import http.server
import json
import os
import subprocess
import sys
import threading
import warnings

import pytest

import rustgis

TOKEN = "t" * 32


class Bridge:
    """The app's address, answering with ``answer(message)``: a reply, or ``(status, reply)``."""

    def __init__(self, answer):
        bridge = self
        self.requests = []

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_POST(self):
                body = self.rfile.read(int(self.headers["Content-Length"]))
                bridge.requests.append((dict(self.headers), json.loads(body)))
                if self.headers["Authorization"] != f"Bearer {TOKEN}":
                    status, reply = 401, {"error": "a valid bearer token is required"}
                else:
                    reply = answer(json.loads(body))
                    status, reply = reply if isinstance(reply, tuple) else (200, reply)
                data = json.dumps(reply).encode()
                self.send_response(status)
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

            def log_message(self, *args):
                pass

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.url = f"http://127.0.0.1:{self.server.server_port}/mcp"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def close(self):
        self.server.shutdown()
        self.server.server_close()


@pytest.fixture
def bridge():
    open_bridges = []

    def start(answer):
        open_bridges.append(Bridge(answer))
        return open_bridges[-1]

    yield start
    for b in open_bridges:
        b.close()


@pytest.fixture
def app(bridge):
    """The World Atlas, in a server of its own that asks nothing."""
    code = "import sys; from rustgis._cli import mcp; sys.argv[0] = 'rustgis-mcp'; mcp()"
    server = subprocess.Popen(
        [sys.executable, "-c", code, "--no-plugins", "--worldview", "default", "--sample", "--access", "full"],
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, encoding="utf-8",
    )
    one = threading.Lock()

    def answer(message):
        with one:
            server.stdin.write(json.dumps(message) + "\n")
            server.stdin.flush()
            return json.loads(server.stdout.readline())

    b = bridge(answer)
    yield rustgis.connect(b.url, TOKEN)
    server.stdin.close()
    server.wait(timeout=30)


def test_the_open_project_has_the_sessions_methods(app, tmp_path, monkeypatch):
    here = rustgis.Session(sample=True)
    assert app.layer_names() == here.layer_names()
    assert app["Cities"].count == here["Cities"].count
    assert app.version == rustgis.__version__
    # Past what a model is given of a reply.
    assert len(app.commands()) == len(here.commands())
    assert app.describe("buffer")["id"] == "buffer"

    cities = app["Cities"]
    assert cities.style("graduated", field="pop_max") is cities
    assert cities.info["renderer"] == here["Cities"].style("graduated", field="pop_max").info["renderer"]
    assert cities.select("pop_max > 10000000") == here["Cities"].select("pop_max > 10000000")
    buffers = app.run_tool("buffer", input=cities, distance=100)
    assert isinstance(buffers, rustgis.Layer) and buffers.session is app and buffers in app
    point = {"type": "Feature", "geometry": {"type": "Point", "coordinates": [1, 2]}, "properties": {"n": 1}}
    added = app.add_geojson({"type": "FeatureCollection", "features": [point]}, name="Mine")
    assert added.bounds == (1, 2, 1, 2)
    assert added.to_geojson()["features"][0]["geometry"]["coordinates"][:2] == [1, 2]
    added.remove()
    assert "Mine" not in app

    # Relative paths are this Python's.
    monkeypatch.chdir(tmp_path)
    (tmp_path / "sites.geojson").write_text(json.dumps({"type": "FeatureCollection", "features": [point]}))
    assert app.add_data("sites.geojson").count == 1
    app["sites"].to_file("out.geojson")
    assert (tmp_path / "out.geojson").exists()
    for address in ["https://example.com/a.tif", "s3://bucket/a.tif", "pmtiles:https://example.com/a.pmtiles", "/vsicurl/x"]:
        assert app._path(address) == address
    assert app._path("site:north.geojson") == str(tmp_path / "site:north.geojson")

    for asked, size in [({}, (1024, 640)), ({"width": 300, "height": 200}, (300, 200)), ({"width": 2400, "height": 100}, (2400, 100))]:
        png = app.to_png(tmp_path / "map.png", **asked)
        assert png[:4] == b"\x89PNG" and (tmp_path / "map.png").read_bytes() == png
        assert (int.from_bytes(png[16:20]), int.from_bytes(png[20:24])) == size, asked
    assert "Cities" in repr(app)


def test_failures_and_losses_are_the_commands_own(app):
    with pytest.raises(rustgis.RustGISError, match="no-such") as error:
        app.run("layer.zoomTo", layer="no-such")
    assert error.value.code == "error.layer-not-found"
    assert not isinstance(error.value, rustgis.NotConnectedError)
    assert any(is_error for _, is_error in app.notices())
    assert app.notices() == []
    with pytest.raises(KeyError):
        app["no-such"]
    with pytest.raises(rustgis.RustGISError, match="selected"):
        app["Cities"].to_geojson(selected=True)
    with pytest.raises(ValueError, match="finite"):
        app.run("map.goToXY", lon=float("nan"), lat=0)
    # A legend picture's address too long to keep is left out, with its code.
    capabilities = """<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms" xmlns:xlink="http://www.w3.org/1999/xlink">
<Service><Title>Test WMS</Title></Service><Capability><Request><GetMap><Format>image/png</Format><DCPType><HTTP><Get>
<OnlineResource xlink:href="https://maps.example.com/wms?"/></Get></HTTP></DCPType></GetMap></Request><Layer><CRS>EPSG:3857</CRS>
<Layer><Name>roads</Name><Title>Roads</Title><Style><Name>default</Name><LegendURL><Format>image/png</Format>
<OnlineResource xlink:href="LEGEND"/></LegendURL></Style></Layer></Layer></Capability></WMS_Capabilities>"""
    long = f"https://maps.example.com/{'a' * 5000}.png"
    with pytest.warns(rustgis.DroppedWarning) as said:
        app.run("service.add", url="https://maps.example.com/wms", layer="roads", text=capabilities.replace("LEGEND", long))
    assert [w.message.code for w in said] == ["dropped.legend"]
    with warnings.catch_warnings():
        warnings.simplefilter("error")
        app.zoom_to("Cities")


def test_an_app_that_cant_be_reached_says_what_to_do(bridge, tmp_path, monkeypatch):
    with pytest.raises(ValueError, match="only on this computer"):
        rustgis.connect("http://example.com:8768/mcp", TOKEN)
    for url in ["https://127.0.0.1:8768/mcp", "http://user@127.0.0.1:8768/mcp", "http://127.0.0.1.example.com/mcp"]:
        with pytest.raises(ValueError):
            rustgis.connect(url, TOKEN)
    with pytest.raises(ValueError, match="5 to 600"):
        rustgis.connect("http://127.0.0.1:8768/mcp", TOKEN, timeout=1)

    hello = {"serverInfo": {"name": "rustgis", "version": "0.1.0"}, "capabilities": {"experimental": {"rustgis/program": {}}}}
    answers = {"initialize": hello}

    def answer(message):
        reply = answers[message["method"]]
        return reply if isinstance(reply, tuple) else {"jsonrpc": "2.0", "id": message["id"], "result": reply}

    b = bridge(answer)
    with pytest.raises(rustgis.NotConnectedError, match="refused the token"):
        rustgis.connect(b.url, "wrong")
    # The address and the token from the environment, as Open in JupyterLab gives them.
    monkeypatch.setenv("RUSTGIS_MCP_URL", b.url)
    monkeypatch.setenv("RUSTGIS_MCP_TOKEN", TOKEN)
    app = rustgis.connect(timeout=90)
    assert app.url == b.url and b.requests[-1][0]["RustGIS-Timeout"] == "90"

    for status, why in [(503, "the app did not run the request in time; it was cancelled"), (504, "its outcome is unknown")]:
        answers["tools/call"] = (status, {"error": why})
        with pytest.raises(rustgis.RustGISError, match=why):
            app.run("info.project")
    # A command that failed after losing something it couldn't take back says both, however short
    # the app had to make the list.
    for listed in [[{"code": "dropped.legend", "kind": "dropped", "count": 1, "action": "Use another."}], ["dropped.legend"]]:
        failed = {"content": [{"type": "text", "text": f"no such file\nlosses: {json.dumps(listed)}"}], "isError": True}
        answers["tools/call"] = {**failed, "structuredContent": {"code": "error.file-not-found"}}
        with pytest.warns(rustgis.DroppedWarning) as said, pytest.raises(rustgis.RustGISError) as error:
            app.open("a.rgis")
        assert [w.message.code for w in said] == ["dropped.legend"]
        assert (str(error.value), error.value.code) == ("no such file", "error.file-not-found")
        with warnings.catch_warnings():
            warnings.simplefilter("error", rustgis.DataLossWarning)
            with pytest.raises(rustgis.RustGISError) as error:
                app.open("a.rgis")
        assert any("dropped.legend" in note for note in error.value.__notes__)
    sent = b.requests[-1][1]["params"]["arguments"]
    assert sent == {"command": "project.open", "params": {"path": os.path.abspath("a.rgis")}}
    for add in (app.add_tiles, app.add_pmtiles):
        with pytest.warns(rustgis.DroppedWarning), pytest.raises(rustgis.RustGISError):
            add("a.pmtiles")
        assert b.requests[-1][1]["params"]["arguments"]["params"]["url"] == os.path.abspath("a.pmtiles")
    # What drawing the map lost comes with its code.
    png = b"\x89PNG\r\n\x1a\n" + bytes(8) + (64).to_bytes(4) + (80).to_bytes(4)
    loss = {"code": "approximated.raster-turn", "kind": "approximated", "text": "not turned", "action": ""}
    answers["tools/call"] = {
        "content": [{"type": "image", "data": base64.b64encode(png).decode()}, {"type": "text", "text": "The map."}],
        "structuredContent": {"notices": ["not turned"], "losses": [loss]},
        "isError": False,
    }
    app.notices()
    with pytest.warns(rustgis.ApproximatedWarning, match="not turned") as said:
        assert app.to_png(width=64, height=80) == png
    assert [w.message.code for w in said] == ["approximated.raster-turn"] and app.notices() == [("not turned", False)]
    text = json.dumps({"result": None, "notices": [], "losses": [], "tooLarge": 64 << 20})
    answers["tools/call"] = {"content": [{"type": "text", "text": text}], "isError": False}
    with pytest.raises(rustgis.RustGISError, match="ran, but its result is more than the 64 MB"):
        app.run("info.project")
    with pytest.raises(rustgis.RustGISError, match="add the file"):
        app.add_geojson('{"type": "FeatureCollection", "features": [], "x": "' + "x" * (17 << 20) + '"}')

    # An app from before whole results.
    answers["initialize"] = {**hello, "capabilities": {}}
    with pytest.raises(rustgis.NotConnectedError, match="too old"):
        rustgis.connect()
    b.close()
    with pytest.raises(rustgis.NotConnectedError, match="Let your Agents Control RustGIS"):
        app.run("info.project")

    from rustgis import _connect

    with pytest.raises(rustgis.NotConnectedError, match="hasn't let agents in"):
        _connect._read_token(str(tmp_path / "mcp-http.token"))
    (tmp_path / "mcp-http.token").write_text(TOKEN + "\n")
    assert _connect._read_token(str(tmp_path / "mcp-http.token")) == TOKEN
