"""Tests for the rustgis Python package (run after `maturin develop`)."""

import itertools
import json
import shutil
import subprocess
import warnings

import pytest

import rustgis


POINTS = {"type": "FeatureCollection", "features": [
    {"type": "Feature", "geometry": {"type": "Point", "coordinates": [114.17, 22.3]}, "properties": {"name": "Hong Kong"}},
    {"type": "Feature", "geometry": {"type": "Point", "coordinates": [113.26, 23.13]}, "properties": {"name": "Guangzhou"}},
]}


@pytest.fixture
def sample():
    """A session with the World Atlas sample open."""
    return rustgis.Session(sample=True)


def test_startup_plugin_failures_are_reported(monkeypatch):
    monkeypatch.setattr(rustgis, "load_plugins", lambda: ["Survey: invalid cached blocklist"])
    with pytest.warns(RuntimeWarning, match="Survey: invalid cached blocklist"):
        session = rustgis.Session(plugins=True)
    assert session.info()["layers"] == []
    monkeypatch.setattr(rustgis, "load_plugins", lambda: [])
    with warnings.catch_warnings(record=True) as seen:
        warnings.simplefilter("always")
        rustgis.Session(plugins=True)
    assert not any(issubclass(warning.category, RuntimeWarning) for warning in seen)


def test_version_matches_the_engine():
    assert rustgis.__version__.count(".") >= 2


def test_use_saved_secrets_loads_the_desktop_connections(tmp_path, monkeypatch):
    monkeypatch.setenv("RUSTGIS_CONFIG_DIR", str(tmp_path))
    connections = json.dumps({"next": 2, "connections": [{
        "id": "c1", "kind": "postgres", "name": "Work",
        "address": "postgres:host=127.0.0.1 port=1 user=u dbname=gis",
        "remembered": True,
    }]})
    (tmp_path / "prefs.json").write_text(json.dumps({"connections": connections}))
    assert rustgis.Session(use_saved_secrets=True).run("connection.list")["connections"][0]["name"] == "Work"
    assert rustgis.Session().run("connection.list")["connections"] == []


def test_sample_layers(sample):
    names = [layer["name"] for layer in sample.layers()]
    assert {"Cities", "Countries"} <= set(names)
    assert sample.layer("Cities").info["features"] > 200


def test_commands_and_tools_are_listed(sample):
    ids = {c["id"] for c in sample.commands()}
    assert {"layer.addData", "gp.run", "project.saveAs"} <= ids
    assert "buffer" in json.dumps(sample.tools())


def test_run_takes_keywords_including_a_params_keyword(sample):
    result = sample.run("gp.run", tool="buffer", params={"input": "Cities", "distance": 100})
    assert "layer" in result
    assert any("Buffer" in text for text, _ in sample.notices())
    assert sample.notices() == []
    # A dict works too, and keywords win over it.
    sample.run("layer.transparency", {"layer": "Countries", "value": 10}, value=40)
    assert any(l["name"] == "Countries" for l in sample.layers())


def test_errors_raise_rustgis_error(sample):
    with pytest.raises(rustgis.RustGISError, match="unknown command"):
        sample.run("no.such.command")
    with pytest.raises(rustgis.RustGISError):
        sample.layer("No such layer").to_geojson()


def test_an_error_says_its_code_its_layer_and_what_it_left(sample):
    with pytest.raises(rustgis.RustGISError) as failed:
        sample.run("layer.rename", layer="No such layer", name="x")
    assert failed.value.code == "error.layer-not-found"
    assert failed.value.subject is None
    assert failed.value.outcome == "unchanged"

    cities = next(l["id"] for l in sample.layers() if l["name"] == "Cities")
    with pytest.raises(rustgis.RustGISError) as failed:
        sample.run("layer.rename", layer="Cities", name="")
    assert failed.value.code == "error.missing-parameter"
    assert failed.value.subject == {"kind": "layer", "id": cities}
    assert failed.value.outcome == "unchanged"

    # One raised without a command has the attributes too.
    plain = rustgis.RustGISError("x")
    assert (plain.code, plain.subject, plain.outcome) == (None, None, None)


def test_parameters_must_be_json(sample):
    with pytest.raises(ValueError, match="finite"):
        sample.run("map.setScale", scale=float("nan"))


def test_geojson_round_trip(sample):
    collection = sample.layer("Cities").to_geojson()
    assert collection["type"] == "FeatureCollection" and len(collection["features"]) > 200
    big = {"type": "FeatureCollection", "features": [f for f in collection["features"] if f["properties"]["pop_max"] > 10_000_000]}
    sample.add_geojson(big, name="Megacities")
    assert sample.layer("Megacities").info["features"] == len(big["features"])
    sample.undo()
    assert "Megacities" not in [l["name"] for l in sample.layers()]


def test_geojson_keeps_the_layers_field_order(tmp_path):
    source = {
        "type": "FeatureCollection",
        "features": [
            {"type": "Feature", "geometry": {"type": "Point", "coordinates": [-45, -20]}, "properties": {"b": 1, "C": "x", "a": 2}},
            {"type": "Feature", "geometry": {"type": "Point", "coordinates": [-44, -20]}, "properties": {"b": 3, "C": "y", "a": 4}},
        ],
    }
    path = tmp_path / "ordered.geojson"
    path.write_text(json.dumps(source), encoding="utf-8")
    session = rustgis.Session()
    layer = session.add_data(path)
    layer.select("a = 4")
    whole, selected = layer.to_geojson(), layer.to_geojson(selected=True)
    assert [len(c["features"]) for c in (whole, selected)] == [2, 1]
    for feature in whole["features"] + selected["features"]:
        assert list(feature["properties"]) == ["b", "C", "a"]
    assert whole["features"][1]["properties"] == selected["features"][0]["properties"] == source["features"][1]["properties"]


def test_png(sample, tmp_path):
    out = tmp_path / "map.png"
    png = sample.to_png(out, width=400, height=200)
    assert png[:4] == b"\x89PNG" and out.read_bytes() == png
    assert sample._repr_png_()[:4] == b"\x89PNG"


def test_projects_save_and_open(sample, tmp_path):
    path = tmp_path / "atlas.rgis"
    sample.run("gp.run", tool="buffer", params={"input": "Cities", "distance": 50})
    sample.save(path)
    reopened = rustgis.Session(path)
    assert [l["name"] for l in reopened.layers()] == [l["name"] for l in sample.layers()]


def test_data_files(tmp_path):
    path = tmp_path / "points.geojson"
    path.write_text(json.dumps({"type": "FeatureCollection", "features": [
        {"type": "Feature", "geometry": {"type": "Point", "coordinates": [114.17, 22.3]}, "properties": {"name": "Hong Kong"}},
        {"type": "Feature", "geometry": {"type": "Point", "coordinates": [113.26, 23.13]}, "properties": {"name": "Guangzhou"}},
    ]}))
    s = rustgis.Session(data=path)
    assert s.layers()[0]["features"] == 2


def _feed(hole):
    """A GeoRSS feed of one polygon with this hole."""
    return (
        '<?xml version="1.0"?><rss version="2.0" xmlns:georss="http://www.georss.org/georss" '
        'xmlns:gml="http://www.opengis.net/gml"><channel><title>t</title><item><title>i</title><georss:where>'
        "<gml:Polygon><gml:exterior><gml:LinearRing><gml:posList>0 0 0 4 4 4 0 0</gml:posList></gml:LinearRing>"
        f"</gml:exterior><gml:interior><gml:LinearRing><gml:posList>{hole}</gml:posList></gml:LinearRing>"
        "</gml:interior></gml:Polygon></georss:where></item></channel></rss>"
    )


def test_losses_are_warnings_with_their_code(tmp_path):
    lossy, clean = tmp_path / "lossy.rss", tmp_path / "clean.rss"
    lossy.write_text(_feed("1 x"))
    clean.write_text(_feed("1 1 1 2 2 2 1 1"))
    s = rustgis.Session()
    with pytest.warns(rustgis.DroppedWarning, match=r"\[dropped\.ring\]") as seen:
        s.add_data(lossy)
    [warning] = [w for w in seen if issubclass(w.category, rustgis.DataLossWarning)]
    assert (warning.message.code, warning.message.kind) == ("dropped.ring", "dropped")
    import pickle

    copy = pickle.loads(pickle.dumps(warning.message))
    assert (type(copy), str(copy), copy.code) == (rustgis.DroppedWarning, str(warning.message), "dropped.ring")
    assert warning.filename == __file__, "the warning points at the caller's line"
    text = str(warning.message).removesuffix(" [dropped.ring]")
    assert (text, False) in s.notices(), "the notice is kept too"
    # Python's filters decide: an error filter raises it, after the command ran.
    with warnings.catch_warnings():
        warnings.filterwarnings("error", category=rustgis.DataLossWarning)
        with pytest.raises(rustgis.DroppedWarning):
            s.add_data(lossy)
        assert len(s.layers()) == 2
        s.add_data(clean)
    # A command's loss: a fraction written to a whole-number field.
    s.run("layer.addDataText", fileName="records.csv", text="n\n1\n2\n")
    s.run("edit.enable", on=True)
    with pytest.warns(rustgis.ChangedWarning) as seen:
        s.run("edit.calculateField", table="records", field="n", expression="n + 1.5")
    assert [w.message.code for w in seen if issubclass(w.category, rustgis.DataLossWarning)] == ["changed.truncated"]
    [url] = [w.message.url for w in seen if issubclass(w.category, rustgis.DataLossWarning)]
    assert url == "https://rustgis.app/user-guide/loss-codes/#changed.truncated"
    s.notices()
    with warnings.catch_warnings(record=True) as seen:
        warnings.simplefilter("always")
        s.run("edit.calculateField", table="records", field="n", expression="n + 1")
    assert not [w for w in seen if issubclass(w.category, rustgis.DataLossWarning)]


def test_a_loss_is_raised_on_the_call_that_reported_it(tmp_path):
    import threading

    lossy = tmp_path / "lossy.rss"
    lossy.write_text(_feed("1 x"))
    s = rustgis.Session()
    s._engine.run("layer.addData", json.dumps({"path": str(lossy)}))
    # Another thread's call on the same session doesn't take this thread's loss.
    other = []
    thread = threading.Thread(target=lambda: other.extend(s._engine._take_losses()))
    thread.start()
    thread.join()
    assert other == []
    assert [code for _, code, _ in s._engine._take_losses()] == ["dropped.ring"]


_WMS = (
    '<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms" xmlns:xlink="http://www.w3.org/1999/xlink">'
    "<Service><Title>Test WMS</Title></Service><Capability><Request><GetMap><Format>image/png</Format><DCPType><HTTP><Get>"
    '<OnlineResource xlink:href="https://maps.example.com/wms?"/></Get></HTTP></DCPType></GetMap></Request>'
    "<Layer><CRS>EPSG:3857</CRS><Layer><Name>roads</Name><Title>Roads</Title><Style><Name>default</Name><LegendURL>"
    '<Format>image/png</Format><OnlineResource xlink:href="https://maps.example.com/legends/' + "a" * 5000 + '.png"/>'
    "</LegendURL></Style></Layer></Layer></Capability></WMS_Capabilities>"
)


def test_a_failed_command_keeps_its_error_and_still_says_its_loss():
    # A legend left out is counted, so it is said even though the script failed after it.
    add = json.dumps({"url": "https://maps.example.com/wms", "layer": "roads", "text": _WMS})
    script = f"service.add {add}\nlayer.addDataText {json.dumps({'fileName': 'broken.geojson', 'text': '{'})}"
    s = rustgis.Session()
    with warnings.catch_warnings():
        warnings.filterwarnings("error", category=rustgis.DataLossWarning)
        with pytest.raises(rustgis.RustGISError) as failed:
            s.run("script.run", script=script)
    assert any("DroppedWarning" in note and "[dropped.legend]" in note for note in failed.value.__notes__)
    with pytest.warns(rustgis.DroppedWarning, match=r"\[dropped\.legend\]"):
        with pytest.raises(rustgis.RustGISError):
            s.run("script.run", script=script)


def test_every_loss_of_a_call_is_said_when_one_is_an_error(tmp_path):
    lossy = tmp_path / "lossy.rss"
    lossy.write_text(_feed("1 x"))
    add = json.dumps({"url": "https://maps.example.com/wms", "layer": "roads", "text": _WMS})
    script = f"layer.addData {json.dumps({'path': str(lossy)})}\nservice.add {add}"
    s = rustgis.Session()
    # The first promoted warning is raised once the others are said, each in a note.
    with warnings.catch_warnings():
        warnings.filterwarnings("error", category=rustgis.DataLossWarning)
        with pytest.raises(rustgis.DataLossWarning) as raised:
            s.run("script.run", script=script)
    codes = {raised.value.code} | {code for code in ("dropped.ring", "dropped.legend") if any(code in n for n in raised.value.__notes__)}
    assert codes == {"dropped.ring", "dropped.legend"}
    # A failed call keeps its own error, with each promoted warning as a note.
    failing = f"{script}\nlayer.addDataText {json.dumps({'fileName': 'broken.geojson', 'text': '{'})}"
    with warnings.catch_warnings():
        warnings.filterwarnings("error", category=rustgis.DataLossWarning)
        with pytest.raises(rustgis.RustGISError) as failed:
            s.run("script.run", script=failing)
    notes = " ".join(failed.value.__notes__)
    assert "[dropped.legend]" in notes


@pytest.mark.parametrize("as_text", [False, True])
def test_pmtiles_options_survive_a_project_round_trip(as_text):
    """The Python names reach the engine, including JSON-text styles and extensionless URLs."""
    style = [{"id": "water", "type": "fill", "source-layer": "water", "paint": {"fill-color": "#336699"}}]
    s = rustgis.Session()
    result = s.add_pmtiles(
        "http://127.0.0.1:9/archive", name="Water", source_layers=["water"],
        style=json.dumps(style) if as_text else style, opacity=0.5,
    )
    assert result == {"name": "Water", "kind": "pmtiles", "index": 0, "zoomed": False}
    other = rustgis.Session()
    other.run("project.openText", text=s.project_json())
    tile = json.loads(other.project_json())["maps"][0]["tiles"][0]
    assert tile["url"] == "http://127.0.0.1:9/archive"
    assert tile["layers"] == ["water"] and tile["opacity"] == 0.5
    assert json.loads(tile["styleLayers"]) == style


def test_pmtiles_local_path_defaults_and_undo(tmp_path):
    """A generated, tile-less archive works as a Path without a server or committed fixture."""
    import struct

    path = tmp_path / "Iceland.pmtiles"
    header = b"PMTiles\x03" + struct.pack("<11Q", 127, 1, 128, 0, 128, 0, 128, 0, 0, 0, 0)
    header += bytes([1, 1, 1, 1, 0, 6])
    header += struct.pack("<4i", -245000000, 633000000, -135000000, 666000000)
    path.write_bytes(header + bytes(10))
    s = rustgis.Session()
    assert s.add_pmtiles(path) == {"name": "Iceland", "kind": "pmtiles", "index": 0, "zoomed": True}
    tile = json.loads(s.project_json())["maps"][0]["tiles"][0]
    assert tile["url"] == str(path) and "layers" not in tile and "styleLayers" not in tile
    assert s.run("map.zoomToTiles", name="Iceland")["bounds"] == [-24.5, 63.3, -13.5, 66.6]
    s.undo()
    assert s.run("map.tiles") == []


def test_static_render_applies_a_pending_archive_view(tmp_path):
    """Rendering applies ready metadata without needing an intervening engine command."""
    import sqlite3
    import subprocess
    import sys
    import time

    path = tmp_path / "pending.mbtiles"
    with sqlite3.connect(path) as database:
        database.executescript(
            "CREATE TABLE metadata (name TEXT, value TEXT);"
            "CREATE TABLE tiles (zoom_level INTEGER, tile_column INTEGER, tile_row INTEGER, tile_data BLOB);"
            "INSERT INTO metadata VALUES ('format','png'),('minzoom','0'),('maxzoom','0'),"
            "('bounds','-24.5,63.3,-13.5,66.6');"
        )
    # Hold the lock in another process: Python and the native extension use separate SQLite libraries.
    locker = subprocess.Popen(
        [sys.executable, "-c", "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); "
         "c.execute('BEGIN EXCLUSIVE'); print('locked', flush=True); sys.stdin.readline(); c.rollback()", str(path)],
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True,
    )
    try:
        assert locker.stdout.readline().strip() == "locked"
        s = rustgis.Session()
        assert s.add_tiles(str(path), kind="mbtiles")["zoomed"] is False
        before = json.loads(s.project_json())["maps"][0]["camera"]
    finally:
        locker.communicate("\n", timeout=5)
    assert locker.returncode == 0
    deadline = time.monotonic() + 5
    while True:
        assert s.to_png(width=64, height=64).startswith(b"\x89PNG")
        # project_json serializes state directly, without running a command that could frame it.
        after = json.loads(s.project_json())["maps"][0]["camera"]
        if after != before:
            break
        assert time.monotonic() < deadline, "static renders never applied the ready archive view"
        time.sleep(0.01)


@pytest.mark.parametrize("style", [{"not": "a style array"}, "not JSON"])
def test_pmtiles_keeps_the_engines_style_validation(style):
    """Bad styles raise the usual command error and leave the project unchanged."""
    s = rustgis.Session()
    with pytest.raises(rustgis.RustGISError, match="style"):
        s.add_pmtiles("http://127.0.0.1:9/archive", style=style)
    assert s.run("map.tiles") == []


def test_geopandas_round_trip(sample):
    gpd = pytest.importorskip("geopandas")
    gdf = sample.layer("Cities").to_geopandas()
    assert isinstance(gdf, gpd.GeoDataFrame) and gdf.crs.to_epsg() == 4326
    sample.add_geopandas(gdf.head(5), name="Five")
    assert sample.layer("Five").info["features"] == 5


def test_a_session_is_usable_from_another_thread():
    """Jupyter delivers widget messages on a thread of its own."""
    import threading

    s = rustgis.Session(sample=True)
    seen = []
    t = threading.Thread(target=lambda: seen.append(len(s.layers())))
    t.start()
    t.join()
    assert seen == [len(s.layers())]


def test_project_json_reopens_as_the_same_project():
    s = rustgis.Session(sample=True)
    other = rustgis.Session()
    other.run("project.openText", text=s.project_json())
    assert [layer["name"] for layer in other.layers()] == [layer["name"] for layer in s.layers()]


def test_layers_by_name_and_id(sample):
    cities = sample["Cities"]
    assert cities == sample.layer(cities.id) == sample["cities"]
    assert cities.type == "Point" and cities.count > 200 and "pop_max" in cities.fields
    west, south, east, north = cities.bounds
    assert west < east and south < north
    assert "Cities" in sample and cities in sample and "No such layer" not in sample
    assert [layer.name for layer in sample] == sample.layer_names()
    with pytest.raises(KeyError):
        sample["No such layer"]


def test_a_layer_is_the_same_after_a_rename(sample):
    cities = sample["Cities"]
    cities.rename("Towns")
    assert cities.name == "Towns" and "Cities" not in sample
    cities.visible = False
    assert not cities.visible and not sample["Towns"].info["visible"]
    cities.remove()
    assert "Towns" not in sample
    with pytest.raises(rustgis.RustGISError):
        cities.name
    assert "removed" in repr(cities)


def test_styling_filtering_and_selection(sample, tmp_path):
    countries = sample["Countries"].style("graduated", field="pop_est", classes=5)
    assert "Graduated" in countries.info["renderer"]
    cities = sample["Cities"]
    n = cities.select("pop_max > 10000000")
    assert n == cities.selected > 0
    selected = cities.to_geojson(selected=True)["features"]
    assert len(selected) == n and all(f["properties"]["pop_max"] > 10_000_000 for f in selected)
    out = tmp_path / "big.geojson"
    assert cities.to_file(out, selected_only=True)["features"] == n
    cities.clear_selection()
    assert cities.selected == 0 and cities.to_geojson(selected=True)["features"] == []
    with pytest.raises(rustgis.RustGISError, match="no features are selected"):
        cities.to_file(out, selected_only=True)
    cities.filter("pop_max > 10000000")
    assert cities.info["definitionQuery"]
    cities.filter(None)
    assert not cities.info["definitionQuery"]


def test_run_tool_returns_its_layer(sample):
    buffers = sample.run_tool("buffer", input=sample["Cities"], distance=100)
    assert isinstance(buffers, rustgis.Layer) and buffers.type == "Polygon"
    assert buffers.count == sample["Cities"].count
    assert sample.describe("buffer")["name"] == "Buffer"
    assert "params" in sample.describe("layer.symbology")
    with pytest.raises(KeyError):
        sample.describe("no.such.thing")


def test_adding_data_returns_the_layer(sample, tmp_path):
    sites = sample.add_geojson(POINTS, name="Sites")
    assert isinstance(sites, rustgis.Layer) and sites.name == "Sites" and sites.count == 2
    out = tmp_path / "sites.gpkg"
    sites.to_file(out)
    again = sample.add_data(out, name="Again")
    assert again.count == 2 and again.name == "Again"
    sample.remove_layer("Again")
    assert "Again" not in sample


def test_adding_a_file_of_several_layers_returns_them_all(sample, tmp_path):
    sites = sample.add_geojson(POINTS, name="Sites")
    more = sample.add_geojson({"type": "FeatureCollection", "features": POINTS["features"][:1]}, name="More")
    out = tmp_path / "two.gpkg"
    sites.to_file(out)
    more.to_file(out, mode="addTable", table_name="more_sites")
    added = sample.add_data(out)
    assert isinstance(added, list)
    assert len(added) == 2
    assert all(isinstance(layer, rustgis.Layer) for layer in added)
    assert len({layer.id for layer in added}) == 2
    assert sorted(layer.count for layer in added) == [1, 2]
    # One table of it is a single layer.
    one = sample.add_data(out, layer="more_sites")
    assert isinstance(one, rustgis.Layer)
    assert one.count == 1


def test_layers_added_with_tables_are_all_returned(sample):
    # Standalone tables read with the layers (or a count of tables left out) don't hide them.
    ids = [layer["id"] for layer in sample.layers()][:2]
    for tables in (["notes"], 40):
        added = sample._outputs({"layer": ids[0], "layers": ids, "tables": tables})
        assert [layer.id for layer in added] == ids
    one = sample._outputs({"layers": ids[:1], "tables": []})
    assert isinstance(one, rustgis.Layer)
    assert one.id == ids[0]
    assert sample._outputs({"tables": ["notes"]}) == {"tables": ["notes"]}
    # Entries that aren't layer ids are left out before counting.
    one = sample._outputs({"layers": [ids[0], "x", True, None]})
    assert isinstance(one, rustgis.Layer)
    assert one.id == ids[0]
    one = sample._outputs({"layer": ids[1], "layers": ["x", True]})
    assert isinstance(one, rustgis.Layer)
    assert one.id == ids[1]


def _gdal_reads(driver):
    """Whether the GDAL programs the engine runs are on the PATH and read ``driver``."""
    ogrinfo = shutil.which("ogrinfo")
    if ogrinfo is None or shutil.which("ogr2ogr") is None:
        return False
    try:
        formats = subprocess.run([ogrinfo, "--formats"], capture_output=True, text=True, timeout=60).stdout
    except (OSError, subprocess.SubprocessError):
        return False
    return any(line.strip().startswith(f"{driver} ") for line in formats.splitlines())


@pytest.mark.skipif(not _gdal_reads("GeoJSONSeq"), reason="needs GDAL with GeoJSONSeq")
def test_adding_a_gdal_file_of_several_layers_returns_them_all(sample, tmp_path):
    # GeoJSON Sequence is read through GDAL; points and a line in one file are two layers.
    line = {"type": "Feature", "geometry": {"type": "LineString", "coordinates": [[0, 0], [1, 1]]}, "properties": {}}
    path = tmp_path / "mixed.geojsonl"
    path.write_text("\n".join(json.dumps(f) for f in [*POINTS["features"], line]) + "\n")
    added = sample.add_data(path)
    assert isinstance(added, list)
    assert len({layer.id for layer in added}) == 2
    assert sorted(layer.count for layer in added) == [1, 2]


def test_the_view(sample):
    sample.zoom_to(sample["Cities"])
    # Two layers that each reach past the other (Countries reaches the poles, past Web Mercator).
    cities, rivers = sample["Cities"], sample["Rivers"]
    assert cities.bounds[1] < rivers.bounds[1] and rivers.bounds[3] > cities.bounds[3]
    sample.zoom_to([cities, rivers])
    west, south, east, north = sample.bounds
    for w, s, e, n in (cities.bounds, rivers.bounds):
        assert west <= w and south <= s and east >= e and north >= n
    with pytest.raises(TypeError):
        sample.zoom_to(True)
    with pytest.raises(TypeError):
        sample.zoom_to((0, 0))
    sample.zoom_to(v for v in (0, 0, 10, 10))
    with pytest.raises(TypeError):
        sample.zoom_to((0, 0, 10, "north"))
    sample.zoom_to((0, 0, 10, 10))
    west, south, east, north = sample.bounds
    assert west <= 0 and east >= 10 and south <= 0 and north >= 10
    sample.set_center(114.17, 22.3, scale=1_000_000)
    assert abs(sample.info()["center"]["lon"] - 114.17) < 0.01
    sample.set_basemap("paper")
    assert sample.info()["basemap"] == "paper"
    # The blank basemap's paper colour (#2532); with another basemap it is a warning.
    sample.set_basemap("blank", color="#F1EADF")
    assert sample.info()["basemap"] == "blank"
    assert "blank basemap only" in sample.set_basemap("paper", color="#F1EADF")["warning"]
    assert sample.info()["basemap"] == "paper"
    with pytest.raises(rustgis.RustGISError, match="RRGGBB"):
        sample.set_basemap("blank", color="cream")



def test_a_layer_named_like_another_layers_id_reads_its_own_features(sample):
    cities = sample["Cities"]
    decoy = sample.add_geojson(POINTS, name=str(cities.id))
    assert len(cities.to_geojson()["features"]) == cities.count != decoy.count
    assert decoy.to_geojson()["features"][0]["properties"]["name"] == "Hong Kong"
    assert True not in sample


def test_a_layer_read_in_place_exports_its_whole_source(tmp_path):
    session = rustgis.Session()
    far = {"type": "Feature", "geometry": {"type": "Point", "coordinates": [-70.0, -30.0]}, "properties": {"name": "Far"}}
    path = tmp_path / "streamed.geojson"
    path.write_text(json.dumps({"type": "FeatureCollection", "features": POINTS["features"] + [far]}))
    layer = session.add_data(path, stream=True)
    # The view holds Hong Kong and Guangzhou, not Far.
    session.zoom_to((113, 22, 115, 24))
    session.to_png(width=64, height=64)
    assert {f["properties"]["name"] for f in layer.to_geojson()["features"]} == {"Hong Kong", "Guangzhou", "Far"}
    try:
        import geopandas  # noqa: F401
    except ImportError:
        pass
    else:
        assert len(layer.to_geopandas()) == 3
    assert not any("couldn't be read" in text for text, _ in session.notices())
    # A row that can't be read is left out and said.
    bad = {"type": "Feature", "geometry": {"type": "Point", "coordinates": "x"}, "properties": {"name": "Bad"}}
    path = tmp_path / "bad.geojson"
    path.write_text(json.dumps({"type": "FeatureCollection", "features": POINTS["features"] + [bad]}))
    layer = session.add_data(path, stream=True)
    session.notices()
    assert len(layer.to_geojson()["features"]) == 2
    assert [text for text, _ in session.notices() if "1 row couldn't be read and was left out" in text]


@pytest.mark.parametrize("state", ["missing", "changed"])
def test_streamed_export_keeps_typed_reread_code(tmp_path, state):
    session = rustgis.Session()
    path = tmp_path / "[error.permission-denied] waiting for the file's bytes-backing.geojson"
    path.write_text(json.dumps(POINTS))
    layer = session.add_data(path, stream=True, name="Parcels")
    assert len(layer.to_geojson()["features"]) == 2
    if state == "missing":
        path.unlink()
    else:
        path.write_text("{}")
    with pytest.raises(rustgis.RustGISError) as failed:
        layer.to_geojson()
    message = str(failed.value)
    if state == "missing":
        assert message.startswith("[error.file-not-found] "), message
    else:
        assert not message.startswith("[error."), message
        assert "changed on disk" in message
    assert "Parcels" in message


def test_geojson_export_keeps_duplicate_columns_and_warns_once(tmp_path):
    session = rustgis.Session()
    csv = tmp_path / "points.csv"
    csv.write_text("longitude,latitude,v, v\n1,2,3,4\n")
    whole = session.add_data(csv)
    fgb = tmp_path / "stream.fgb"
    session.run("share.exportLayer", layer=whole.id, path=str(fgb))
    streamed = session.add_data(fgb, stream=True)
    for layer in (whole, streamed):
        with pytest.warns(rustgis.ChangedWarning, match=r"\[changed\.field-name\]") as seen:
            props = layer.to_geojson()["features"][0]["properties"]
        assert len(seen) == 1
        assert (props["v"], props["v_1"]) == (3, 4)
    assert whole.to_geojson(selected=True)["features"] == []
    session.run("select.rows", layer=whole.id, rows=[0])
    with pytest.warns(rustgis.ChangedWarning, match=r"\[changed\.field-name\]"):
        props = whole.to_geojson(selected=True)["features"][0]["properties"]
    assert (props["v"], props["v_1"]) == (3, 4)


def test_geojson_export_keeps_heights_or_reports_them_without_repeating_opening_notes(tmp_path):
    # A height is kept, read whole or in place; a number past it is dropped, and said.
    for stream, position in itertools.product((False, True), ([1, 2, 3], [1, 2, 3, 4])):
        session = rustgis.Session()
        path = tmp_path / "heights.geojson"
        path.write_text(json.dumps({"type": "FeatureCollection", "features": [{
            "type": "Feature", "geometry": {"type": "Point", "coordinates": position}, "properties": {}
        }]}))
        layer = session.add_data(path, stream=stream)
        opening = [text for text, _ in session.notices()]
        exported = layer.to_geojson()
        assert exported["features"][0]["geometry"]["coordinates"] == [1, 2, 3]
        notes = [text for text, _ in session.notices()]
        lost = [text for text in notes if "lacks the Z or M" in text or "more numbers than x, y and a height" in text]
        assert len(lost) == (len(position) - 3), (stream, position, notes)
        assert not set(opening).intersection(notes), "opening reader notes must not be replayed"
        clean = session.add_geojson(POINTS, name="clean")
        session.notices()
        clean.to_geojson()
        assert session.notices() == []


def test_selected_rows_say_the_measures_of_one_that_loses_its_geometry():
    s = rustgis.Session()
    s.add_geojson(POINTS, name="gauges")
    project = json.loads(s.project_json())
    project["requires"] = ["feature-heights", "native-coordinates"]
    dataset = project["maps"][0]["layers"][0]["dataset"]
    dataset["held_in"] = dataset["crs"] = {"Epsg": 32631}
    # Neither place is one in longitude and latitude that can be given.
    for row in dataset["features"]:
        row["geometry"] = {"Point": {"x": 1e9, "y": 5_411_500.0}}
    dataset["features"][0]["m"] = [7.5]
    other = rustgis.Session()
    other.run("project.openText", text=json.dumps(project))
    layer = other["gauges"]
    layer.select("name = 'Hong Kong'")
    other.notices()
    assert [f["geometry"] for f in layer.to_geojson(selected=True)["features"]] == [None]
    said = [text for text, _ in other.notices()]
    assert [text for text in said if "1 feature(s) of gauges have M values" in text], said
    layer.select("name <> 'Hong Kong'")
    other.notices()
    layer.to_geojson(selected=True)
    assert not [text for text, _ in other.notices() if "M values" in text]


def test_selected_rows_say_the_vertical_system_geojson_leaves_out():
    s = rustgis.Session()
    s.add_geojson(POINTS, name="gauges")
    project = json.loads(s.project_json())
    project["requires"] = ["feature-heights", "crs-block"]
    dataset = project["maps"][0]["layers"][0]["dataset"]
    dataset["features"][0]["z"] = [7.5]
    dataset["crs_block"] = {"vertical": {
        "type": "VerticalCRS",
        "name": "NAP height",
        "datum": {"type": "VerticalReferenceFrame", "name": "Normaal Amsterdams Peil"},
        "coordinate_system": {"subtype": "vertical", "axis": [
            {"name": "Gravity-related height", "abbreviation": "H", "direction": "up", "unit": "metre"}
        ]},
        "id": {"authority": "EPSG", "code": 5709},
    }}
    other = rustgis.Session()
    other.run("project.openText", text=json.dumps(project))
    layer = other["gauges"]
    # Of the rows selected: one with a height, then those without.
    for where, count in (("name = 'Hong Kong'", 1), ("name <> 'Hong Kong'", 0)):
        layer.select(where)
        other.notices()
        layer.to_geojson(selected=True)
        said = [text for text, _ in other.notices()]
        assert len([text for text in said if "NAP height" in text]) == count, (where, said)


def test_a_layer_of_another_session_is_refused(sample):
    other = rustgis.Session(sample=True)
    stranger = other["Cities"]
    assert stranger not in sample
    with pytest.raises(rustgis.RustGISError, match="another session"):
        sample.remove_layer(stranger)
    assert "Cities" in sample


def test_threads_set_the_count_for_the_process():
    try:
        s = rustgis.Session(threads=2)
        t = s.run("gp.threads")
        assert t["threads"] == 2
        assert t["max"] == min(2, t["cores"])
        # Every session of the process shares it.
        assert rustgis.Session().run("gp.threads")["threads"] == 2
        with pytest.raises(rustgis.RustGISError, match="1 to 1024"):
            rustgis.Session(threads=0)
        # A session that fails to start leaves the setting as it was.
        with pytest.raises(rustgis.RustGISError):
            rustgis.Session("/nonexistent/project.rgis", threads=3)
        assert rustgis.Session().run("gp.threads")["threads"] == 2
    finally:
        rustgis.Session().run("gp.threads", threads=None)
    assert rustgis.Session().run("gp.threads")["threads"] is None


def test_read_budget_applies_to_the_process_and_restores_after_failed_start(tmp_path):
    try:
        s = rustgis.Session(read_budget_mib=1)
        assert s.run("gp.readBudget") == {"mib": 1, "bytes": 1 << 20}
        assert rustgis.Session().run("gp.readBudget")["mib"] == 1
        with pytest.raises(rustgis.RustGISError, match="expected a whole number"):
            rustgis.Session(read_budget_mib=0)
        with pytest.raises(rustgis.RustGISError):
            rustgis.Session(tmp_path / "missing.rgis", read_budget_mib=2)
        assert s.run("gp.readBudget")["mib"] == 1
    finally:
        rustgis.Session().run("gp.readBudget", mib=None)
    assert rustgis.Session().run("gp.readBudget")["mib"] is None


def test_a_read_budget_the_memory_cannot_give_is_said():
    lowered = "more than this computer can give now"
    try:
        s = rustgis.Session(read_budget_mib=1)
        assert not any(lowered in text for text, _ in s.notices())
        # Two pebibytes: more than any computer's memory.
        s = rustgis.Session(read_budget_mib=1 << 31)
        assert any(lowered in text for text, _ in s.notices())
        assert s.run("gp.readBudget")["bytes"] < (1 << 31) << 20
    finally:
        rustgis.Session().run("gp.readBudget", mib=None)


@pytest.mark.parametrize("inner_succeeds", [True, False])
def test_failed_start_does_not_undo_another_starts_settings(inner_succeeds):
    s = rustgis.Session(threads=2, read_budget_mib=64)

    def inner_data():
        raise RuntimeError("inner start failed")
        yield

    def outer_data():
        if inner_succeeds:
            # Rewriting the same values is still a new successful setting of both.
            rustgis.Session(threads=3, read_budget_mib=128)
        else:
            with pytest.raises(RuntimeError, match="inner start failed"):
                rustgis.Session(data=inner_data(), threads=4, read_budget_mib=256)
        raise RuntimeError("outer start failed")
        yield

    try:
        with pytest.raises(RuntimeError, match="outer start failed"):
            rustgis.Session(data=outer_data(), threads=3, read_budget_mib=128)
        assert (s.run("gp.threads")["threads"], s.run("gp.readBudget")["mib"]) == (
            (3, 128) if inner_succeeds else (2, 64)
        )
    finally:
        s.run("gp.threads", threads=None)
        s.run("gp.readBudget", mib=None)


def test_start_error_survives_failed_settings_restore(monkeypatch):
    s = rustgis.Session(threads=2, read_budget_mib=64)
    write_setting = rustgis.Session._write_setting

    def fail_thread_restore(self, key, encoded, expected=None):
        if key == "threads" and expected is not None:
            raise rustgis.RustGISError("restore failed")
        return write_setting(self, key, encoded, expected)

    def data():
        raise RuntimeError("startup failed")
        yield

    try:
        monkeypatch.setattr(rustgis.Session, "_write_setting", fail_thread_restore)
        with pytest.raises(RuntimeError, match="startup failed") as error:
            rustgis.Session(data=data(), threads=3, read_budget_mib=128)
        assert error.value.__notes__ == ["Could not restore gp.threads: restore failed"]
        assert s.run("gp.readBudget")["mib"] == 64
    finally:
        s.run("gp.threads", threads=None)
        s.run("gp.readBudget", mib=None)


def test_failed_nested_start_restores_normalized_setting():
    class Scalar:
        value = 3

        def item(self):
            return self.value

    s = rustgis.Session(threads=2)
    threads = Scalar()

    def inner_data():
        raise RuntimeError("inner start failed")
        yield

    def outer_data():
        threads.value = 5
        with pytest.raises(RuntimeError, match="inner start failed"):
            rustgis.Session(data=inner_data(), threads=4)
        assert s.run("gp.threads")["threads"] == 3
        raise RuntimeError("outer start failed")
        yield

    try:
        with pytest.raises(RuntimeError, match="outer start failed"):
            rustgis.Session(data=outer_data(), threads=threads)
        assert s.run("gp.threads")["threads"] == 2
    finally:
        s.run("gp.threads", threads=None)


def test_failed_start_preserves_settings_written_by_a_script():
    s = rustgis.Session(threads=2, read_budget_mib=64)

    def data():
        s.run("script.run", script='gp.threads {"threads":4}\ngp.readBudget {"mib":256}')
        raise RuntimeError("startup failed")
        yield

    try:
        with pytest.raises(RuntimeError, match="startup failed"):
            rustgis.Session(data=data(), threads=3, read_budget_mib=128)
        assert s.run("gp.threads")["threads"] == 4
        assert s.run("gp.readBudget")["mib"] == 256
    finally:
        s.run("gp.threads", threads=None)
        s.run("gp.readBudget", mib=None)


def test_failed_start_preserves_same_value_setting_written_by_script():
    s = rustgis.Session(threads=2)
    try:
        def data():
            s.run("script.run", script='gp.threads {"threads":3}')
            raise RuntimeError("startup failed")
            yield

        with pytest.raises(RuntimeError, match="startup failed"):
            rustgis.Session(data=data(), threads=3)
        assert s.run("gp.threads")["threads"] == 3
    finally:
        s.run("gp.threads", threads=None)


@pytest.mark.parametrize("layer, detail", [(4294967295, "with id 4294967295"), ("Missing parcels", "named 'Missing parcels'")])
def test_layer_resolvers_report_missing_layer_code(sample, layer, detail):
    with pytest.raises(rustgis.RustGISError) as failed:
        sample.layer(layer)
    assert str(failed.value) == f"[error.layer-not-found] no layer {detail}"
    # The native GeoJSON adapter also accepts names, independently of Layer's summary lookup.
    with pytest.raises(rustgis.RustGISError) as failed:
        sample._engine.layer_geojson(layer, False)
    assert str(failed.value) == f"[error.layer-not-found] no layer {detail}"


def test_removed_layer_geojson_and_command_context_keep_leading_code(sample):
    layer = sample.layer("Cities")
    sample.remove_layer(layer)
    with pytest.raises(rustgis.RustGISError) as failed:
        layer.to_geojson()
    assert str(failed.value) == f"[error.layer-not-found] no layer with id {layer.id}"
    with pytest.raises(rustgis.RustGISError) as failed:
        sample.run("layer.remove", layer="Missing parcels")
    assert str(failed.value) == "[error.layer-not-found] layer.remove: no layer named 'Missing parcels'"
