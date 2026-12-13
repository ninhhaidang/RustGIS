"""Writes the raster reference grids, zone layers, and expected answers for Zonal Statistics and
the terrain functions (`slope`, `slope_percent`, `aspect`, `hillshade`).

Called by `generate.py` (both normal generation and `--check`). The Rust integration test
`crates/analysis/tests/raster_reference.rs` reads everything written under `raster/` and compares
RustGIS's `rustgis_analysis::rasterops` functions against these independently computed answers.

Published formulations implemented independently here:
- Slope and aspect: B. K. P. Horn (1981), "Hill Shading and the Reflectance Map",
  Proceedings of the IEEE, 69(1), 14-47 (3x3 weighted finite-difference gradient).
- Hillshade: P. A. Burrough and R. A. McDonnell (1998), Principles of Geographical Information
  Systems, Oxford University Press (Lambertian illumination from zenith, azimuth, slope, aspect).
- Zonal statistics: cell-centre membership via Shapely (`contains`), population standard deviation
  (ddof=0), NoData exclusion, and empty/outside zone nulls as documented in
  `docs/user-guide/analysis.md` and `crates/analysis/src/rasterops.rs`.
"""

import json
import math
from pathlib import Path

import numpy as np
import pyproj
import shapely
from shapely.geometry import MultiPolygon, Point, Polygon, box, mapping
from shapely.ops import transform

SEED = 4440
NODATA = -9999
SIG_DIGITS = 10

# RustGIS's documented geographic cell-size approximation at the raster centre latitude
# (docs/user-guide/analysis.md, Raster Functions; crates/data/src/raster/mod.rs, cell_size_m_on).
DEG_LON_M = 111_320.0
DEG_LAT_M = 110_574.0

# Default hillshade illumination used by RustGIS (crates/engine/src/cmd/workflows.rs).
DEFAULT_AZIMUTH = 315.0
DEFAULT_ALTITUDE = 45.0


def write_text_lf(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", encoding="utf-8", newline="\n") as fh:
        fh.write(text)


def sig(value: float | None, digits: int = SIG_DIGITS) -> float | None:
    """Round a finite float to `digits` significant digits and normalize -0.0 to 0.0 so platform
    libm noise in the last bits cannot change committed reference files."""
    if value is None:
        return None
    if value == 0.0:
        return 0.0
    rounded = float(f"{value:.{digits}g}")
    return 0.0 if rounded == 0.0 else rounded


def write_ascii_grid(
    root: Path,
    name: str,
    values: np.ndarray,
    xllcorner: float,
    yllcorner: float,
    cellsize: float,
    epsg: int,
    nodata: int | None = NODATA,
) -> dict:
    """Write an ESRI ASCII grid (`.asc`) and its OGC WKT1 `.prj` sidecar."""
    nrows, ncols = values.shape
    lines = [
        f"ncols {ncols}",
        f"nrows {nrows}",
        f"xllcorner {xllcorner}",
        f"yllcorner {yllcorner}",
        f"cellsize {cellsize}",
    ]
    if nodata is not None:
        lines.append(f"NODATA_value {nodata}")

    def fmt(v: float) -> str:
        if math.isnan(v):
            assert nodata is not None, "NaN in grid without NODATA_value"
            return str(nodata)
        if v == int(v):
            return str(int(v))
        return f"{v:.2f}".rstrip("0").rstrip(".")

    for row in range(nrows):
        lines.append(" ".join(fmt(float(values[row, col])) for col in range(ncols)))

    asc_rel = f"grids/{name}.asc"
    prj_rel = f"grids/{name}.prj"
    write_text_lf(root / asc_rel, "\n".join(lines) + "\n")
    wkt = pyproj.CRS.from_epsg(epsg).to_wkt("WKT1_GDAL")
    write_text_lf(root / prj_rel, wkt + "\n")

    return {
        "name": name,
        "path": asc_rel,
        "ncols": ncols,
        "nrows": nrows,
        "xllcorner": xllcorner,
        "yllcorner": yllcorner,
        "cellsize": cellsize,
        "epsg": epsg,
        "nodata": nodata,
        "values": values,
    }


def write_zones(root: Path, name: str, features: list[tuple[str, Polygon | MultiPolygon]]) -> str:
    """Write a GeoJSON FeatureCollection of named zone polygons."""
    feats = [
        {
            "geometry": mapping(geom),
            "properties": {"id": zone_id},
            "type": "Feature",
        }
        for zone_id, geom in features
    ]
    rel = f"zones/{name}.geojson"
    text = json.dumps({"features": feats, "type": "FeatureCollection"}, indent=1, sort_keys=True)
    write_text_lf(root / rel, text + "\n")
    return rel


def write_expected_grid(root: Path, name: str, grid: list[list[float | int | None]]) -> str:
    """Write a 2D expected grid compactly, one row per line."""
    rel = f"expected/{name}.json"
    rows = [json.dumps(row, separators=(",", ":")) for row in grid]
    text = "[\n" + ",\n".join(rows) + "\n]\n"
    write_text_lf(root / rel, text)
    return rel


# --- Reference formulas -----------------------------------------------------------------------


def cell_size_m(grid: dict) -> tuple[float, float]:
    """Ground cell spacing (cx, cy) in metres following RustGIS's documented rule:
    - projected CRS (EPSG:32633): cellsize directly in the CRS's linear unit (metres);
    - geographic CRS (EPSG:4326): (dx * 111_320 * cos(center_lat), dy * 110_574), with cos clamped
      to >= 0.01 (docs/user-guide/analysis.md; crates/data/src/raster/mod.rs::cell_size_m_on).
    """
    cs = float(grid["cellsize"])
    if grid["epsg"] == 4326:
        center_lat = grid["yllcorner"] + grid["nrows"] * cs / 2.0
        cos_lat = max(abs(math.cos(math.radians(center_lat))), 0.01)
        return cs * DEG_LON_M * cos_lat, cs * DEG_LAT_M
    return cs, cs


def horn_gradient(values: np.ndarray, cx: float, cy: float, z_factor: float = 1.0) -> tuple[np.ndarray, np.ndarray]:
    """Horn (1981) 3x3 weighted finite-difference gradient (dz/dx east, dz/dy north).

    Boundary and NoData rules (docs/user-guide/analysis.md; crates/analysis/src/rasterops.rs):
    - Missing (NaN) centre cell produces NaN.
    - Outside-grid neighbours clamp to the nearest edge cell.
    - An invalid (NaN) neighbour after clamping is replaced by the centre cell's elevation.
    """
    nrows, ncols = values.shape
    dzdx = np.full((nrows, ncols), np.nan, dtype=np.float64)
    dzdy = np.full((nrows, ncols), np.nan, dtype=np.float64)

    for r in range(nrows):
        for c in range(ncols):
            center = values[r, c]
            if math.isnan(center):
                continue

            def sample(dr: int, dc: int) -> float:
                rr = min(max(r + dr, 0), nrows - 1)
                cc = min(max(c + dc, 0), ncols - 1)
                v = values[rr, cc]
                return (center if math.isnan(v) else v) * z_factor

            a, b, c_ = sample(-1, -1), sample(-1, 0), sample(-1, 1)
            d, f = sample(0, -1), sample(0, 1)
            g, h, i = sample(1, -1), sample(1, 0), sample(1, 1)

            # Horn (1981), eq. (18): 3x3 Sobel-like weighted gradient on a north-up grid.
            dzdx[r, c] = ((c_ + 2.0 * f + i) - (a + 2.0 * d + g)) / (8.0 * cx)
            dzdy[r, c] = ((a + 2.0 * b + c_) - (g + 2.0 * h + i)) / (8.0 * cy)

    return dzdx, dzdy


def ref_slope(grid: dict, z_factor: float = 1.0) -> list[list[float | None]]:
    """Slope in degrees [0, 90] from Horn's gradient: atan(sqrt(gx^2 + gy^2)) * 180 / pi."""
    cx, cy = cell_size_m(grid)
    gx, gy = horn_gradient(grid["values"], cx, cy, z_factor)
    nrows, ncols = gx.shape
    out: list[list[float | None]] = []
    for r in range(nrows):
        row: list[float | None] = []
        for c in range(ncols):
            if math.isnan(gx[r, c]):
                row.append(None)
            else:
                deg = math.degrees(math.atan(math.hypot(gx[r, c], gy[r, c])))
                row.append(sig(deg))
        out.append(row)
    return out


def ref_slope_percent(grid: dict, z_factor: float = 1.0) -> list[list[float | None]]:
    """Slope as percent rise: 100 * sqrt(gx^2 + gy^2) = 100 * tan(slope_rad)."""
    cx, cy = cell_size_m(grid)
    gx, gy = horn_gradient(grid["values"], cx, cy, z_factor)
    nrows, ncols = gx.shape
    out: list[list[float | None]] = []
    for r in range(nrows):
        row: list[float | None] = []
        for c in range(ncols):
            if math.isnan(gx[r, c]):
                row.append(None)
            else:
                pct = 100.0 * math.hypot(gx[r, c], gy[r, c])
                row.append(sig(pct))
        out.append(row)
    return out


def ref_aspect(grid: dict) -> list[list[float | None]]:
    """Compass aspect in degrees [0, 360), clockwise from north; -1 for flat cells
    (|gx| < 1e-12 and |gy| < 1e-12)."""
    cx, cy = cell_size_m(grid)
    gx, gy = horn_gradient(grid["values"], cx, cy, z_factor=1.0)
    nrows, ncols = gx.shape
    out: list[list[float | None]] = []
    for r in range(nrows):
        row: list[float | None] = []
        for c in range(ncols):
            if math.isnan(gx[r, c]):
                row.append(None)
            elif abs(gx[r, c]) < 1e-12 and abs(gy[r, c]) < 1e-12:
                row.append(-1.0)
            else:
                deg = math.degrees(math.atan2(-gx[r, c], -gy[r, c])) % 360.0
                row.append(sig(deg))
        out.append(row)
    return out


def round_half_away_from_zero(x: float) -> int:
    """Matches RustGIS's `round_positive` (halves away from zero for non-negative x)."""
    whole = math.floor(x)
    return whole + 1 if (x - whole) >= 0.5 else whole


def ref_hillshade(
    grid: dict,
    azimuth: float = DEFAULT_AZIMUTH,
    altitude: float = DEFAULT_ALTITUDE,
    z_factor: float = 1.0,
) -> list[list[int | None]]:
    """Lambertian hillshade in 1..255 (Burrough & McDonnell 1998).

    cos(i) = cos(zenith) * cos(slope) + sin(zenith) * sin(slope) * cos(azimuth - aspect)
    with zenith = 90 - altitude, shaded value = max(1, round(max(0, cos(i)) * 255)).
    NoData centre cells stay None (RustGIS's `rasterops::hillshade` writes NODATA).
    """
    cx, cy = cell_size_m(grid)
    gx, gy = horn_gradient(grid["values"], cx, cy, z_factor)
    zen = math.radians(90.0 - altitude)
    az = math.radians(azimuth)
    cos_zen, sin_zen = math.cos(zen), math.sin(zen)
    nrows, ncols = gx.shape
    out: list[list[int | None]] = []
    for r in range(nrows):
        row: list[int | None] = []
        for c in range(ncols):
            if math.isnan(gx[r, c]):
                row.append(None)
            else:
                slope_rad = math.atan(math.hypot(gx[r, c], gy[r, c]))
                aspect_rad = math.atan2(-gx[r, c], -gy[r, c])
                cos_i = cos_zen * math.cos(slope_rad) + sin_zen * math.sin(slope_rad) * math.cos(az - aspect_rad)
                shade = max(1, round_half_away_from_zero(max(0.0, cos_i) * 255.0))
                row.append(int(shade))
        out.append(row)
    return out


def ref_zonal_statistics(grid: dict, zones: list[tuple[str, Polygon | MultiPolygon]]) -> dict[str, dict]:
    """Independent zonal statistics using Shapely cell-centre containment and NumPy (population SD).

    GeoJSON zones are in EPSG:4326. For a projected raster, polygon vertices are transformed into
    the raster's CRS first, matching how RustGIS places polygon rings onto the raster grid.
    """
    values = grid["values"]
    nrows, ncols = values.shape
    cs = float(grid["cellsize"])
    x0 = float(grid["xllcorner"])
    y_top = float(grid["yllcorner"]) + nrows * cs

    to_raster = None
    if grid["epsg"] != 4326:
        transformer = pyproj.Transformer.from_crs("EPSG:4326", f"EPSG:{grid['epsg']}", always_xy=True)
        to_raster = transformer.transform

    centres = [
        [Point(x0 + (c + 0.5) * cs, y_top - (r + 0.5) * cs) for c in range(ncols)]
        for r in range(nrows)
    ]

    results: dict[str, dict] = {}
    # Minimum clearance between any cell centre and a zone boundary so sub-ULP edge ties never
    # depend on tie-breaking convention.
    min_clearance = cs * 1e-3

    for zone_id, geom in zones:
        poly = transform(to_raster, geom) if to_raster is not None else geom
        shapely.prepare(poly)
        boundary = poly.boundary

        picked: list[float] = []
        for r in range(nrows):
            for c in range(ncols):
                pt = centres[r][c]
                assert boundary.distance(pt) > min_clearance, (
                    f"cell ({c}, {r}) centre too close to boundary of zone '{zone_id}': "
                    f"dist={boundary.distance(pt)}"
                )
                if poly.contains(pt):
                    v = float(values[r, c])
                    if not math.isnan(v):
                        picked.append(v)

        if not picked:
            results[zone_id] = {
                "count": 0,
                "max": None,
                "mean": None,
                "min": None,
                "stddev": None,
                "sum": None,
            }
        else:
            arr = np.array(picked, dtype=np.float64)
            results[zone_id] = {
                "count": int(arr.size),
                "max": sig(float(np.max(arr))),
                "mean": sig(float(np.mean(arr))),
                "min": sig(float(np.min(arr))),
                "stddev": sig(float(np.std(arr, ddof=0))),
                "sum": sig(float(np.sum(arr))),
            }

    return results


# --- Seeded synthetic surfaces & zones --------------------------------------------------------


def make_smooth_surface(rng: np.random.Generator, nrows: int = 32, ncols: int = 32) -> np.ndarray:
    """Seeded smooth terrain surface from harmonic waves and Gaussian hills (2 decimal places)."""
    y, x = np.mgrid[0:nrows, 0:ncols].astype(np.float64)
    xn = x / (ncols - 1)
    yn = y / (nrows - 1)
    z = np.full((nrows, ncols), 500.0, dtype=np.float64)
    # Seeded smooth waves
    for _ in range(4):
        amp = rng.uniform(35.0, 90.0)
        fx = rng.uniform(0.6, 2.2)
        fy = rng.uniform(0.6, 2.2)
        px = rng.uniform(0.0, 2.0 * math.pi)
        py = rng.uniform(0.0, 2.0 * math.pi)
        z += amp * np.sin(2.0 * math.pi * (fx * xn + fy * yn) + px) * np.cos(math.pi * fy * yn + py)
    # Seeded Gaussian hills / basins
    for _ in range(5):
        amp = rng.uniform(-120.0, 180.0)
        cx = rng.uniform(0.15, 0.85)
        cy = rng.uniform(0.15, 0.85)
        sigma = rng.uniform(0.12, 0.25)
        z += amp * np.exp(-((xn - cx) ** 2 + (yn - cy) ** 2) / (2.0 * sigma * sigma))
    return np.round(z, 2)


def make_plane_surface(nrows: int = 16, ncols: int = 16) -> np.ndarray:
    """Exact analytic tilted plane: with cellsize = 10 m, dz/dx = +0.3, dz/dy = -0.4,
    |grad| = 0.5 (slope = atan(0.5) = 26.56505118 deg, slope_percent = 50%, aspect = 323.13010235 deg)."""
    y, x = np.mgrid[0:nrows, 0:ncols].astype(np.float64)
    return 100.0 + 3.0 * x + 4.0 * y


def make_flat_nodata_surface(rng: np.random.Generator, nrows: int = 16, ncols: int = 16) -> np.ndarray:
    """Left half flat plateau (elevation 250), right half sloped hill, with interior, 2x2, flat,
    edge and corner NoData holes."""
    y, x = np.mgrid[0:nrows, 0:ncols].astype(np.float64)
    z = np.full((nrows, ncols), 250.0, dtype=np.float64)
    for r in range(nrows):
        for c in range(8, ncols):
            t = (c - 7) / (ncols - 8)
            z[r, c] = 250.0 + 140.0 * t + 45.0 * math.sin(r * 0.45) + rng.uniform(-3.0, 3.0)
    z = np.round(z, 2)
    # NoData holes: flat plateau, isolated sloped interior, 2x2 block, top edge, bottom-right corner
    z[5, 3] = np.nan
    z[6, 11] = np.nan
    z[10:12, 10:12] = np.nan
    z[0, 12] = np.nan
    z[15, 15] = np.nan
    return z


def make_zonal_geo_grid(rng: np.random.Generator) -> np.ndarray:
    """24x20 geographic value grid with scattered NoData cells and a 3x3 all-NoData block."""
    vals = np.round(rng.uniform(10.0, 500.0, size=(20, 24)), 2)
    vals[12:15, 16:19] = np.nan
    for r, c in [(2, 10), (3, 12), (5, 11)]:
        vals[r, c] = np.nan
    return vals


def make_zonal_geo_zones() -> list[tuple[str, Polygon | MultiPolygon]]:
    """Geographic zones (EPSG:4326) covering all zonal statistics edge cases on `zonal_geo`
    (x in [10.00, 10.24], y in [46.00, 46.20], cellsize = 0.01)."""
    return [
        # Clean rectangle over valid interior cells (cols 1..6, rows 1..6).
        ("full_clean", box(10.01, 46.14, 10.06, 46.19)),
        # Mix of valid cells and 3 scattered NoData cells (cols 9..14, rows 1..6).
        ("with_nodata", box(10.09, 46.14, 10.14, 46.19)),
        # Covers only the 3x3 all-NoData block -> count 0, null stats.
        ("all_nodata", box(10.16, 46.05, 10.19, 46.08)),
        # Boundaries cut through cells (0.25 / 0.75 cell offsets + diagonal southern edge):
        # cells 75% covered (centre inside) count; cells 25% covered (centre outside) do not.
        (
            "partial_cells",
            Polygon(
                [
                    (10.0125, 46.0775),
                    (10.0625, 46.0925),
                    (10.0625, 46.1225),
                    (10.0125, 46.1225),
                    (10.0125, 46.0775),
                ]
            ),
        ),
        # Completely outside raster extent -> count 0, null stats.
        ("outside", box(11.0, 47.0, 11.1, 47.1)),
        # Half inside the eastern edge of the raster, half outside.
        ("partial_outside", box(10.21, 46.15, 10.28, 46.19)),
        # Polygon with an interior hole ring.
        (
            "with_hole",
            Polygon(
                box(10.08, 46.02, 10.15, 46.09).exterior.coords,
                [box(10.10, 46.04, 10.13, 46.07).exterior.coords],
            ),
        ),
        # MultiPolygon with two disjoint parts.
        (
            "multipolygon",
            MultiPolygon([box(10.17, 46.15, 10.20, 46.18), box(10.20, 46.02, 10.23, 46.05)]),
        ),
        # Two overlapping zones: each summarizes all cell centres inside itself independently.
        ("overlap_a", box(10.02, 46.01, 10.06, 46.05)),
        ("overlap_b", box(10.04, 46.03, 10.08, 46.07)),
        # Small box enclosing exactly one cell centre (col 15, row 9 at 10.155, 46.105):
        # population stddev must be 0.0.
        ("single_cell", box(10.152, 46.102, 10.158, 46.108)),
    ]


def make_zonal_utm_grid(rng: np.random.Generator) -> np.ndarray:
    """20x20 UTM 33N value grid (includes negative values and NoData)."""
    vals = np.round(rng.uniform(-50.0, 350.0, size=(20, 20)), 2)
    for r, c in [(2, 2), (2, 3), (5, 10), (14, 14)]:
        vals[r, c] = np.nan
    return vals


def make_zonal_utm_zones() -> list[tuple[str, Polygon | MultiPolygon]]:
    """WGS 84 lon/lat GeoJSON zones constructed over `zonal_utm`
    (EPSG:32633, x in [500000, 502000], y in [5094000, 5096000], cellsize = 100 m)."""
    to_ll = pyproj.Transformer.from_crs("EPSG:32633", "EPSG:4326", always_xy=True).transform
    x0, y0 = 500_000.0, 5_094_000.0

    def utm_box(c0: float, r_south: float, c1: float, r_north: float) -> Polygon:
        return box(x0 + c0 * 100.0, y0 + r_south * 100.0, x0 + c1 * 100.0, y0 + r_north * 100.0)

    def ll(g: Polygon | MultiPolygon) -> Polygon | MultiPolygon:
        # Round lon/lat coordinates to 8 decimals (~1 mm) for clean deterministic GeoJSON.
        return transform(lambda x, y, z=None: (round(x, 8), round(y, 8)), transform(to_ll, g))

    return [
        ("utm_clean", ll(utm_box(1, 1, 6, 6))),
        ("utm_nodata", ll(utm_box(1, 14, 6, 19))),
        (
            "utm_hole",
            ll(Polygon(utm_box(8, 2, 16, 10).exterior.coords, [utm_box(10, 4, 14, 8).exterior.coords])),
        ),
        ("utm_multi", ll(MultiPolygon([utm_box(12, 12, 16, 16), utm_box(16, 16, 19, 19)]))),
        ("utm_outside", ll(utm_box(25, 25, 30, 30))),
    ]


# --- Entry point ------------------------------------------------------------------------------


def generate(out_root: Path) -> int:
    """Write all raster reference inputs and expected outputs under `out_root / "raster"`.
    Returns the number of cases written."""
    root = out_root / "raster"
    rng = np.random.default_rng(SEED)

    # 1. Input grids
    smooth_vals = make_smooth_surface(rng, 32, 32)
    plane_vals = make_plane_surface(16, 16)
    flat_nd_vals = make_flat_nodata_surface(rng, 16, 16)
    zonal_geo_vals = make_zonal_geo_grid(rng)
    zonal_utm_vals = make_zonal_utm_grid(rng)

    grids = {
        "zonal_geo": write_ascii_grid(root, "zonal_geo", zonal_geo_vals, 10.0, 46.0, 0.01, 4326),
        "zonal_utm": write_ascii_grid(root, "zonal_utm", zonal_utm_vals, 500_000.0, 5_094_000.0, 100.0, 32633),
        "terrain_plane_utm": write_ascii_grid(root, "terrain_plane_utm", plane_vals, 500_000.0, 5_094_000.0, 10.0, 32633),
        "terrain_smooth_utm": write_ascii_grid(root, "terrain_smooth_utm", smooth_vals, 500_000.0, 5_094_000.0, 30.0, 32633),
        "terrain_flat_nodata_utm": write_ascii_grid(root, "terrain_flat_nodata_utm", flat_nd_vals, 500_000.0, 5_094_000.0, 20.0, 32633),
        # Same elevation surface as `terrain_smooth_utm`, placed in geographic degrees at ~46°N.
        "terrain_smooth_geo": write_ascii_grid(root, "terrain_smooth_geo", smooth_vals, 15.0, 46.0, 0.0003, 4326),
    }

    # 2. Zone polygon layers
    zones_geo = make_zonal_geo_zones()
    zones_utm = make_zonal_utm_zones()
    zones_geo_path = write_zones(root, "zones_geo", zones_geo)
    zones_utm_path = write_zones(root, "zones_utm_lonlat", zones_utm)

    # 3. Cases
    cases: list[dict] = []

    def add_case(name: str, tool: str, grid_name: str, params: dict, expect: dict, known: dict | None = None) -> None:
        entry = {
            "expect": expect,
            "grid": grids[grid_name]["path"],
            "name": name,
            "params": params,
            "tool": tool,
        }
        if known is not None:
            entry["known"] = known
        cases.append(entry)

    # Zonal statistics (geographic + projected rasters)
    add_case(
        "zonal statistics geographic",
        "zonal_statistics",
        "zonal_geo",
        {"zones": zones_geo_path},
        {"stats": ref_zonal_statistics(grids["zonal_geo"], zones_geo), "tolerance": 1e-4},
    )
    add_case(
        "zonal statistics projected",
        "zonal_statistics",
        "zonal_utm",
        {"zones": zones_utm_path},
        {"stats": ref_zonal_statistics(grids["zonal_utm"], zones_utm), "tolerance": 1e-4},
    )

    # Analytic plane (projected UTM 33N)
    add_case(
        "slope plane utm",
        "slope",
        "terrain_plane_utm",
        {"z_factor": 1.0},
        {"grid": write_expected_grid(root, "slope_plane_utm", ref_slope(grids["terrain_plane_utm"], 1.0)), "tolerance": 1e-4},
    )
    add_case(
        "slope percent plane utm",
        "slope_percent",
        "terrain_plane_utm",
        {"z_factor": 1.0},
        {"grid": write_expected_grid(root, "slope_percent_plane_utm", ref_slope_percent(grids["terrain_plane_utm"], 1.0)), "tolerance": 1e-4},
    )
    add_case(
        "aspect plane utm",
        "aspect",
        "terrain_plane_utm",
        {},
        {"grid": write_expected_grid(root, "aspect_plane_utm", ref_aspect(grids["terrain_plane_utm"])), "tolerance": 1e-4},
    )
    add_case(
        "hillshade plane utm",
        "hillshade",
        "terrain_plane_utm",
        {"altitude": DEFAULT_ALTITUDE, "azimuth": DEFAULT_AZIMUTH, "z_factor": 1.0},
        {
            "grid": write_expected_grid(
                root,
                "hillshade_plane_utm",
                ref_hillshade(grids["terrain_plane_utm"], DEFAULT_AZIMUTH, DEFAULT_ALTITUDE, 1.0),
            ),
            "tolerance": 0.0,
        },
    )

    # Smooth seeded random surface (projected UTM 33N), including z-factor and alternate sun angles
    add_case(
        "slope smooth utm",
        "slope",
        "terrain_smooth_utm",
        {"z_factor": 1.0},
        {"grid": write_expected_grid(root, "slope_smooth_utm", ref_slope(grids["terrain_smooth_utm"], 1.0)), "tolerance": 1e-4},
    )
    add_case(
        "slope smooth utm z_factor",
        "slope",
        "terrain_smooth_utm",
        {"z_factor": 2.5},
        {"grid": write_expected_grid(root, "slope_smooth_utm_zf", ref_slope(grids["terrain_smooth_utm"], 2.5)), "tolerance": 1e-4},
    )
    add_case(
        "slope percent smooth utm",
        "slope_percent",
        "terrain_smooth_utm",
        {"z_factor": 1.0},
        {"grid": write_expected_grid(root, "slope_percent_smooth_utm", ref_slope_percent(grids["terrain_smooth_utm"], 1.0)), "tolerance": 1e-3},
    )
    add_case(
        "slope percent smooth utm z_factor",
        "slope_percent",
        "terrain_smooth_utm",
        {"z_factor": 0.3048},
        {"grid": write_expected_grid(root, "slope_percent_smooth_utm_zf", ref_slope_percent(grids["terrain_smooth_utm"], 0.3048)), "tolerance": 1e-3},
    )
    # Aspect on a smooth surface with decimal elevations read into f32 can shift by ~0.005 deg at
    # gentle ridge/saddle cells where the Horn gradient magnitude is small (~0.006).
    add_case(
        "aspect smooth utm",
        "aspect",
        "terrain_smooth_utm",
        {},
        {"grid": write_expected_grid(root, "aspect_smooth_utm", ref_aspect(grids["terrain_smooth_utm"])), "tolerance": 1e-2},
    )
    add_case(
        "hillshade smooth utm default",
        "hillshade",
        "terrain_smooth_utm",
        {"altitude": DEFAULT_ALTITUDE, "azimuth": DEFAULT_AZIMUTH, "z_factor": 1.0},
        {
            "grid": write_expected_grid(
                root,
                "hillshade_smooth_utm_default",
                ref_hillshade(grids["terrain_smooth_utm"], DEFAULT_AZIMUTH, DEFAULT_ALTITUDE, 1.0),
            ),
            "tolerance": 1.0,
        },
    )
    add_case(
        "hillshade smooth utm alt sun",
        "hillshade",
        "terrain_smooth_utm",
        {"altitude": 30.0, "azimuth": 135.0, "z_factor": 2.0},
        {
            "grid": write_expected_grid(
                root,
                "hillshade_smooth_utm_alt",
                ref_hillshade(grids["terrain_smooth_utm"], 135.0, 30.0, 2.0),
            ),
            "tolerance": 1.0,
        },
    )

    # Flat plateau + NoData holes + raster edges (projected UTM 33N)
    add_case(
        "slope flat and nodata utm",
        "slope",
        "terrain_flat_nodata_utm",
        {"z_factor": 1.0},
        {"grid": write_expected_grid(root, "slope_flat_nodata_utm", ref_slope(grids["terrain_flat_nodata_utm"], 1.0)), "tolerance": 1e-4},
    )
    add_case(
        "slope percent flat and nodata utm",
        "slope_percent",
        "terrain_flat_nodata_utm",
        {"z_factor": 1.0},
        {
            "grid": write_expected_grid(
                root, "slope_percent_flat_nodata_utm", ref_slope_percent(grids["terrain_flat_nodata_utm"], 1.0)
            ),
            "tolerance": 1e-3,
        },
    )
    add_case(
        "aspect flat and nodata utm",
        "aspect",
        "terrain_flat_nodata_utm",
        {},
        {"grid": write_expected_grid(root, "aspect_flat_nodata_utm", ref_aspect(grids["terrain_flat_nodata_utm"])), "tolerance": 1e-3},
    )
    add_case(
        "hillshade flat and nodata utm",
        "hillshade",
        "terrain_flat_nodata_utm",
        {"altitude": DEFAULT_ALTITUDE, "azimuth": DEFAULT_AZIMUTH, "z_factor": 1.0},
        {
            "grid": write_expected_grid(
                root,
                "hillshade_flat_nodata_utm",
                ref_hillshade(grids["terrain_flat_nodata_utm"], DEFAULT_AZIMUTH, DEFAULT_ALTITUDE, 1.0),
            ),
            "tolerance": 1.0,
        },
    )

    # Geographic CRS (EPSG:4326 at ~46°N) on the same smooth surface
    add_case(
        "slope smooth geographic",
        "slope",
        "terrain_smooth_geo",
        {"z_factor": 1.0},
        {"grid": write_expected_grid(root, "slope_smooth_geo", ref_slope(grids["terrain_smooth_geo"], 1.0)), "tolerance": 1e-4},
    )
    add_case(
        "slope percent smooth geographic",
        "slope_percent",
        "terrain_smooth_geo",
        {"z_factor": 1.0},
        {"grid": write_expected_grid(root, "slope_percent_smooth_geo", ref_slope_percent(grids["terrain_smooth_geo"], 1.0)), "tolerance": 1e-3},
    )
    add_case(
        "aspect smooth geographic",
        "aspect",
        "terrain_smooth_geo",
        {},
        {"grid": write_expected_grid(root, "aspect_smooth_geo", ref_aspect(grids["terrain_smooth_geo"])), "tolerance": 1e-2},
    )
    add_case(
        "hillshade smooth geographic",
        "hillshade",
        "terrain_smooth_geo",
        {"altitude": DEFAULT_ALTITUDE, "azimuth": DEFAULT_AZIMUTH, "z_factor": 1.0},
        {
            "grid": write_expected_grid(
                root,
                "hillshade_smooth_geo",
                ref_hillshade(grids["terrain_smooth_geo"], DEFAULT_AZIMUTH, DEFAULT_ALTITUDE, 1.0),
            ),
            "tolerance": 1.0,
        },
    )

    meta = {
        "about": (
            "Independent raster reference answers (Horn 1981 slope/aspect, Burrough & McDonnell 1998 "
            "hillshade, Shapely/NumPy zonal statistics); regenerate with `uv run generate.py`."
        ),
        "cases": cases,
        "numpy": np.__version__,
        "pyproj": pyproj.__version__,
        "seed": SEED,
        "shapely": shapely.__version__,
    }
    write_text_lf(root / "cases.json", json.dumps(meta, indent=1, sort_keys=True) + "\n")
    return len(cases)
