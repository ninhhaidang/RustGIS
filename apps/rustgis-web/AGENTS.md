# The browser app (`rustgis-web`)

These rules add to the root [AGENTS.md](../../AGENTS.md).

- Building for the browser needs clang.
- GeoLibre tools run asynchronously (`external_start` → `Services::geolibre_run` → `gp.finish`), never
  as a blocking call.
- Compiling isn't enough: `std::time` and blocking calls fail only when run. `smoke/run.mjs` runs the
  build in Chrome (steps in its header), as CI does when this folder changes; `smoke/ranges.mjs`
  checks the Fetch-body reader. After changing `smoke/chrome.mjs`, run `node --test smoke/chrome.test.mjs`.
