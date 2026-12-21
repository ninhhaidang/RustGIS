# Known Limitations

RustGIS tells you when a limit changes what you get: a file refused for its size, a view drawn
from a sample, a transformation that isn't the most accurate one. This page gathers those limits in
one place and links to the section that explains each. The sections it links to give the full
rules and the numbers for every case.

A limit that cuts data short is said as a notice, and most carry a
[loss code](loss-codes.md) that a script can match on. See
[`dropped.over-limit`](loss-codes.md#dropped.over-limit) for data left out because it is past a size
limit.

## Memory and size

On the desktop, RustGIS plans its limits from the computer's memory (a quarter of it for most),
and from what is free at the time, so the same job can pass now and be refused a minute later when
another program has taken memory. The web app and the phone apps have fixed, lower floors.

- A raster read is planned from 120 million samples (cells times bands) on a small computer, up to
  1 billion on a large desktop, and 32 million in the web app. A tool's output raster, a Kernel Density
  grid, Buffer's output, Undo history, the project file and a file read into memory whole each have a
  limit of their own. The table in [Analysis workflows](analysis.md#analysis-workflows) lists every
  limit with its floor and ceiling, and `gp.env` returns the ones in force on this computer.
- RustGIS keeps up to 200 Undo and Redo steps combined, within the `undoBytes` memory budget, dropping
  the oldest Undo steps first and then the farthest Redo steps (keeping the newest Undo step even if
  that step alone exceeds the budget). A message says so the first time each limit drops steps in a
  project. For edits whose memory RustGIS checks before copying (not in the web app, on systems that
  do not report memory, or in scripts, models, tasks and plugins; see
  [Analysis workflows](analysis.md#analysis-workflows) for the full list of exceptions), an edit that
  would not fit even with no Undo history is refused before anything changes.
- A phone plans from what its system allows, so a raster that opens whole on a computer can open at a
  lower resolution there. See [Field Work](field-work.md#memory).

## Feature counts and drawing samples

- A vector layer read from a local file a view at a time draws an evenly spread sample when the view
  holds more than 250,000 features (100,000 in the web app). Its tooltip in Layers says so; zoom in to
  see them all. See [Large files](data.md#large-files).
- A PostGIS table of more than 100,000 rows is read a view at a time, and a view that matches more
  rows than it draws is an evenly spread sample. A large MariaDB table is read the same way. See
  [PostgreSQL and PostGIS](data.md#postgresql-and-postgis).
- LiDAR (LAS, LAZ and COPC) keeps at most 2 million points on the desktop, or 500,000 in the browser, as a
  display sample. A LAZ file reads only its first 400 million points on the desktop, or 40 million in the
  browser. The layer keeps the file's original point count, and zooming does not bring back points the
  sample left out. See [Large files](data.md#large-files).
- A service read page by page stops at the `pagedFeatures` limit, from 100,000 features up to 1 million.

## What the web app and the browser refuse

- Web layers and Web Data panes work in the web app only when the server allows browser requests
  (CORS). Many network commands cannot fetch synchronously in the browser, so the panes fetch in the
  background instead. See [Web Data](web-data.md).
- In the web app, a gzip-compressed delimited file is read until 256 MiB of expanded text, and an
  ASCII-grid upload is limited to 256 MiB (a local one on the desktop can be up to 1 GiB). See
  [Formats](data.md#formats) and [Rasters](data.md#rasters).
- The web app runs on one thread. Where its floor is lower than the desktop's, a phone takes it too.
- Which formats open in the web app, and how, is listed in the
  [formats table](data.md#formats) and in [Data formats](data-formats.md).

## Coordinate systems and datum grids

- The most accurate transformation between two datums often needs a grid file (NTv2, NADCON or PROJ's
  GeoTIFF grids). RustGIS uses one when it is installed, and **Settings › Datum Grids** downloads the
  grids PROJ publishes (off by default). Without the grid it uses the next transformation PROJ lists and
  says so once as [`approximated.transformation`](loss-codes.md#approximated.transformation): for NAD27
  without its grid, positions can be off by up to about 10 m.
- A grid named in a file's own definition (a WKT `BOUNDCRS`, or GDAL's `PROJ4_GRIDS` or `+nadgrids`) isn't
  applied today. See [Datum grids](coordinates.md#datum-grids).

## Where the limits are listed

Limits that belong to one format or one tool are on the page of that format or tool, so look there for
the exact number. Every notice a limit raises is in [Data Loss Codes](loss-codes.md), and an error
that refuses a job is in [Error Codes](error-codes.md).
