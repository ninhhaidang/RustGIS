# The browser app (`rustgis-web`)

Read with the root [AGENTS.md](../../AGENTS.md); these rules add to it for the browser.

- Building for the browser needs clang: the Zstandard decoder in `rustgis-data` is C.
- GeoLibre tools run asynchronously in the browser (`external_start` → `Services::geolibre_run` →
  `gp.finish`), never as a blocking call.
- CI runs the build in Chrome (`smoke/run.mjs`, steps in its header) on pull requests that touch
  this folder, failing on any page error, console error or panic, such as `std::time` in the
  browser. `smoke/ranges.mjs` checks the production Fetch-body reader there; both share
  `smoke/chrome.mjs`, whose argument and shutdown handling `node --test smoke/chrome.test.mjs`
  checks.
