# Generated polygon overlays

The fixed corpus in this directory checks known results. The generated overlay check also runs
Clip, Intersect, Union and Erase on seeded polygon pairs and layers with several features. It
varies concave outlines, holes, thin overlaps, shared edges, collinear overlaps, nearly touching
corners and multipart features.

The reference test sends the same Web Mercator input coordinates that RustGIS uses to Shapely's
GEOS. It compares each input ID's output (both IDs for Intersect and Union) by the area of the
symmetric difference. Ring order, orientation and redundant vertices do not affect that area.
Boundary-only GEOS results and empty polygons count as absent. The comparison checks output
validity and uses the fixed corpus's 0.1 ppm tolerance, scaled by the combined input area
because rounding depends on the inputs even when the answer is tiny or empty. It counts
polygon parts above that same area limit. If those counts differ, it also compares the interiors
after eroding each answer by one step of the overlay grid, bounded by the combined input extent.
Connections about two grid steps wide cannot determine the part count: each rounding moves a
side by up to half a step, and Union's uncovered rows round twice. Area and validity still use
the original, uneroded answers.

From the repository root, build the reference test and pass the executable printed by Cargo:

```sh
cargo test --locked -p rustgis-analysis --test reference --no-run
uv run crates/analysis/tests/reference/generate.py --overlay "target/debug/deps/reference-<hash>" --findings ./overlay-findings
```

CI runs six fixed seeds with 16 cases each. To replay a nightly run, set
`PROPERTY_SEED=<seed> PROPERTY_CASES=256` before the `uv run` command. To replay just a
minimized case, save the finding from the issue or run artifact as JSON and add
`--case path/to/finding.json`. Use a fresh `--findings` path each time.

The reducer keeps removing features, parts, holes and vertices until no single deletion
preserves the same kind of difference for the tool on valid inputs. The nightly run keeps these
findings as an artifact and uses the tool, difference kind and normalized reduced input to skip
issues it has already reported; it only trusts markers in issues the workflow opened itself. It
groups Clip splits that differ only by a gap a few overlay grid steps wide between masks, with each
reduced variant in the artifact. That group is reported again once its issue is closed. An
overlay run that fails without a finding opens its own issue, which closes when the check passes.

The default run also checks the inputs in `overlay-regressions/`. The Union fixture checks
that a polygon touching the zone boundary leaves the correct number of pieces. The Clip
fixture checks that individually rounded masks leave no gap where their edges meet.
The sub-grid neck fixture checks Erase and Union where projection leaves a connection narrower
than one overlay grid step, which rounding collapses to a point.

# Raster reference

The `raster/` directory holds seeded ASCII grids (`.asc` with `.prj` sidecars), GeoJSON zone
layers and expected answers for Zonal Statistics (`zonal_statistics` / `zonalStats`) and the
terrain functions (`slope`, `slope_percent`, `aspect` and `hillshade`), checked by
`crates/analysis/tests/raster_reference.rs`.

The generator (`raster.py`, called from `generate.py`) computes the expected answers
independently from published formulations with NumPy, Shapely and pyproj:

- **Slope and aspect**: Horn (1981), "Hill Shading and the Reflectance Map" (*Proc. IEEE*
  69(1), 14–47), 3×3 weighted finite-difference gradient; compass aspect in `[0, 360)` clockwise
  from north (`-1` for flat cells).
- **Hillshade**: Burrough & McDonnell (1998), *Principles of Geographical Information Systems*
  (Oxford University Press), Lambertian illumination scaled to `1..255` (halves away from zero;
  `0` reserved for NoData when derived to 8-bit).
- **Boundaries, NoData and CRS**: missing centre cells stay NoData; out-of-bounds neighbours
  clamp to the nearest edge cell; NoData neighbours substitute the centre elevation; projected
  rasters use their linear cell size directly (`EPSG:32633`) and geographic rasters (`EPSG:4326`)
  use RustGIS's documented centre-latitude scaling (`dx × 111,320 × cos(lat)`, `dy × 110,574`).
- **Zonal statistics**: cell-centre containment via Shapely (zones projected into the raster's
  CRS when needed), NoData excluded, population standard deviation (`ddof=0`), and count `0` with
  `null` stats for empty or outside zones.

Regenerate or check both the vector and raster corpora from this directory:

```sh
uv run generate.py
uv run generate.py --check
```
