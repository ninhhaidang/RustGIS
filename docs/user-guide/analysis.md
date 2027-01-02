# Analysis

## Selection and queries

**Home › Select** picks features by clicking or dragging a box. Open **Select options** to choose
**Select by Polygon** (click vertices; click the first vertex or double-click to finish), **Select by
Lasso** (drag a freehand outline), or **Select by Radius**. For a radius, enter a distance (up to
5,000 km) and click its centre, or drag from the centre to an edge. A drag replaces the box's value; click another
centre to reuse that distance or edit the box to correct it. Bare numbers use metres or feet,
following the measurement setting; `m`, `km`, `ft` and `mi` suffixes select units explicitly.
Use a decimal point and no thousands separators. Shift adds to the selection; Ctrl/Cmd removes;
Esc cancels an unfinished outline. Area tools use even-odd fill, so a self-crossing outline
selects its alternating filled regions. Radius uses the Neighborhood Explorer's local Mercator
distance and retained geographic prefilter; its outline and readout are approximate and some
features near the outline may be excluded. The radius outline must stay between 85.05°S and
85.05°N; a radius crossing that limit is refused. A feature reaching beyond 85.05°, where Web
Mercator stops, is measured on the ground instead, so it may be selected outside the outline or
left out inside it. On the desktop, Select by Radius measures the features on a thread of its own,
with progress and **Cancel** in the status bar; Cancel leaves the selection as it was. A result is
dropped, with a notice, if the project, the map or a searched layer's rows, query or display filters
changed while it ran (zooming does not drop it, unless the zoom changes which layers or filters apply); Shift and Ctrl/Cmd apply to the selection as it is
when the result lands. The browser searches in one step. The main Select button remains
click/rectangle selection.
All selection tools take only features that are drawn, in selectable layers: a definition query or
a display filter hiding a feature keeps it out, and a click picks the feature drawn on top among the
selectable layers. **Select By Attributes** takes a SQL clause and checks it as you type and shows how many rows
match, saying "Counting matching rows…" until the desktop app has the number (buttons
add a field or an operator, and the **Functions** and **Variables** menus add the language's
functions and variables); layers that share a name are numbered under **Input Rows** from the
top of the drawing order, as in *Roads (1 of 2)*;
**Select By Location** picks features that touch another layer's features or lie
within a search distance of them (or, inverted, those that don't). Selected features draw in
cyan and are highlighted in the attribute table, and the selection is synced both ways. **All** and
**Switch** on the Data tab also leave out features hidden by a definition query, time window or
display filter, so **Delete** after them removes none of those (they still act on the active layer
when the layer itself is hidden or not selectable). Clear or zoom to the selection, or make a new
layer from it (**Make Layer From Selected
Features**, `select.layerFromSelection`).

**Standalone tables.** `select.byAttributes` and `layer.definitionQuery` also take a standalone
table (the output of Summary Statistics, say) by name or id: `{"table": "pts_Statistics", "where": "MEAN_v > 5"}`,
or the name as `"layer"` when no layer has it (a layer of that name takes precedence). Selection
takes the same clause and modes (`new`, `add`, `remove`, `subset`), honours the table's definition
query (rows hidden by the query aren't selected), and is undone and redone like a layer's.
Setting a definition query validates the clause against the table's fields, clears on an empty or
null `where`, is undone and redone with the project, and saves in the project file. Tools that read
the table by name or id (Summary Statistics, XY Table To Point, the join table of Join Field) use
only the rows its definition query keeps, intersected with its selection when one is present, and
refuse a table whose definition query hides every row the tool would read; without a query or
selection they read every row. `share.exportTable` also applies the table's definition query and
reports how many rows it leaves out. `select.clear` clears the selection. Deleting rows of the
table (`edit.delete`) moves the selection with the rows that stay. A table's selection is kept in
memory only, so a saved project opens with nothing selected; the attribute table view does not show
a table's selection or definition query yet.

### The attribute table

++ctrl+t++ (or **Home › Selection › Attributes**) docks the active layer's table under the map.
Click a column header to sort by it (a second click reverses the order, a third unsorts), click a row to select it (++ctrl++ or
++shift++ toggles it without clearing the other rows), and double-click a cell to change its value. **Selected only**
keeps to the selected rows and **Filter rows…** keeps rows where any value contains the text typed,
ignoring letter case and accents. While **Selected only** is on or **Filter rows…** has text, the toolbar says
how many rows are shown (**3 of 24 rows shown**); if none are left, **No rows to show** appears under
the column names. The toolbar opens Select By Attributes and zooms to, switches or clears the
selection, deletes the table's selected rows, adds or calculates a field, and calculates geometry
attributes. Its Delete, and the ++delete++ key while the table is in use, delete only this table's
rows: features selected in other layers are kept, no longer selected. **Delete** on the ribbon
deletes those too.
The first column, **Feature ID**, shows each feature's identifier, not its current row position
after sorting or filtering. It is not a dataset field: do not use it as a geoprocessing field name.

With the rows sorted by a column, **Shift-click** another column header to sort within the first:
rows with the same value in the first column are ordered by the next one, and a third column works
the same way. A column is added ascending, Shift-clicking it again reverses it, and a third
Shift-click takes it out of the sort. With several columns sorted, each arrow has its number in the
order (**↑1**, **↓2**), and a plain click on any field's header sorts by that column alone,
ascending.

The cell last clicked is the current cell, shown with an outline. After a click or a scroll in the
table, the **arrow keys** move it: up and down through the rows as the table sorts and filters them,
left and right through the columns shown, **Feature ID** first. It stops at the edges, the table
scrolls to keep it in view, and a held key keeps moving. With no current cell, or with its row or
column no longer shown, an arrow starts at the first row or column shown. Moving it doesn't change
the selection. **Enter** edits it, as a double-click does (Feature ID can't be edited). While the
table is in use the arrow keys don't pan, turn or tilt the map or nudge a layout element; click or
scroll the map or layout and they do again. While you type in a cell or in **Filter rows…**, the
keys are the text box's. A shortcut you give an arrow key or Enter still runs its command.

While you type in a cell, **Tab** keeps the value and opens the next cell to the right, and
**Shift+Tab** the next one to the left, with its value selected so that typing replaces it. They go
by the columns as shown, passing over **Feature ID**, pictures and a column whose name is also
another's. At the end of the row the editor closes and the outline stays on the cell. If the value
can't be saved (letters in a number column, say), it says why and the editor stays where it is until
you correct it or press Escape. A row the value moves in a sorted table is scrolled to; one the
filter now hides ends the editing. On the desktop, a standalone table's values are saved in the
background: one typed while the last is still being saved isn't written, it says so, and Tab leaves
the editor on its cell with it, to press Tab or Enter again once the save has finished. A value
refused only as it is saved (by a data rule, say) is said after the editor has moved on.

**Detach**, at the end of the table's toolbar, moves the table to a window of its own, for a
second monitor: a system window on the desktop, a window inside the app in the browser. There it
fills the window rather than a strip under the map, with the same layer or table, sorting, filter,
current cell and selected rows. It is the same table, not a copy: a row selected in it is selected
on the map at once, and the other way round. **Attach**, or closing the window, puts it back under
the map, and `ui.table.window` does either (`{"detached": true}` or `{"detached": false}`; the other
of the two without it; with no table open, it only puts the window back). Closing the table (**×**)
closes its window too, and the next table opened (++ctrl+t++) opens in a window again until it is
attached. In the desktop window the shortcuts with Ctrl (⌘) work as in the app, acting on the
table (++ctrl+a++ selects all the rows it shows), the arrow keys and Enter move and open the current cell,
and other keys stay in the window. A modal dialog, a question or the command search comes up in
the main window, which comes forward; the table waits,
greyed, and says why. Whether the table is in its window, and where the desktop window was and how
large, are kept in your settings (not the project, as the monitors belong to the computer) and come
back the next time the app starts; a window whose place is on a monitor no longer there opens over
the main window. The touch interface has no table window.

Right-click a row for **Zoom To**, **Remove from Selection**, **Copy** (the feature, as
**Copy** in the ribbon does), **Copy Value** (the text of the cell clicked; a number is copied in
full and a picture gives its stored data) and **Delete** (Undo brings the rows back; greyed while
editing is off and on a layer read in place from its file). A right-click on a row that isn't selected selects it alone first, as a click
on it does. One on a selected row keeps the selection, and Zoom To, Copy and Delete then act on the
layer's whole selection, as their labels count it and as the table's toolbar does (selected rows a
filter hides are among them); choosing one of them clears any selection in other layers.
**Remove from Selection** takes out only the row clicked. In a standalone table, Zoom To and Copy
are greyed (its rows have no shape and aren't features to paste); Remove from Selection, Copy
Value and Delete act on its own selection.

Right-click a column header for **Hide Column**, **Move Left**, **Move Right** and **Show All
Columns**. A hidden column is only left out of the table: export, selection, expressions and the
map are unchanged. The toolbar says how many columns are hidden, and clicking it shows them all.
Hiding a sorted column takes it out of the sort; the other sorted columns stay. The order, widths
and hidden columns, like the text in **Filter rows…** and **Selected only**, are kept per table until
another project is opened, and are not saved in the project.

**Rename Column…** in the same menu opens the column's name for typing: press Enter to show the
column by the new name, or click elsewhere (including Close Table) to keep it. Escape cancels the
rename. The new name is the field's alias, which appears in table headers and layout tables.
Expressions, symbology, labels and data exports use the field's own name, which the header's
tooltip gives. Clear the alias and press Enter to show the field's name again. A
renamed column is saved with the project and kept when Reload Data reads the layer again, and
Undo takes the rename back. Scripts and the Assistant rename a column with `edit.fieldAlias`.

<a id="time-zones"></a>

**Time Zone** in the menu of a date-time column says where its values without a zone were recorded,
such as `America/Chicago`. Layer Properties › Time has the same list with a search box, and a button
for this computer's time zone. The values stay as written, in the table, labels, sorting and
exports to files. The zone is read only where a date-time has to be one moment:

- comparing it with a date-time that has a zone, in a query, an expression or a join;
- on the time slider, so layers from different zones line up;
- in statistics, grouping and dissolving, when the field has values both with and without a zone;
- saving or exporting to a PostGIS `timestamptz` column. After saving, the layer shows the moment
  saved, in UTC, so another zone set later doesn't move it.

With none set, such values are taken as UTC. The zone is stored by name in the project, and its rules
come with RustGIS, so a project gives the same answer on every computer. Where the clocks change,
a time they skip is the later moment and a time they show twice the earlier one. In joins, grouping,
statistics and dissolving, a skipped time equals only the same skipped time, not that moment written
another way. A notice counts such times by field, when you set the zone and when you save to PostGIS.
Projects with a time zone set need a version of RustGIS that knows it. Undo takes it back. Scripts use `edit.fieldTimeZone`:

```json
{"layer":"Sightings","field":"seen","zone":"America/Chicago"}
```

A `zone` of `null` clears it.

**Delete Field** in the same menu removes the field and its values from the layer, with editing on
or off. A notice says when labels, symbology, a diagram or attribute rules lose it. It is refused
while the definition query, a display filter or the time slider uses the field. It is greyed on a
layer read in place from its file (**Load All Features** first) and on a column that shares its
name with an earlier one but for case. Undo brings it all back. The file or database table the
layer came from keeps the field.

**Statistics…** in the same menu shows the count, sum, mean, minimum, maximum and standard
deviation of a number column in a small window, without making a table. With **Selected only** on
it covers the selected rows, otherwise every row; the window says which. Rows the layer's
definition query hides are left out, of the selection too, as the tools read a layer; the window
and a notice say how many. A query that hides every row gives a count and sum of 0, with no
mean, minimum, maximum or standard deviation, rather than an error, and a query that no longer
reads isn't applied, with a notice. Empty values are counted apart, and numbers that aren't finite (NaN, infinity) are left out and counted in a notice. The
standard deviation is the population one (divided by n), as in Summary Statistics. A column of
whole numbers is added up exactly, so a sum, minimum or maximum past 2^53 keeps all its digits;
when a column mixes whole numbers past 2^53 with decimals, a notice says how many were rounded. A
sum or mean too large for a decimal number is left out, with a notice. A text or date column gives
its count, distinct values, and first and last values in order. Column Statistics keeps up to
100,000 distinct values and 8 MiB of distinct text. Reaching either limit still gives an exact
count. If another distinct value would exceed either limit, a notice reports the distinct count
as a lower bound.

For date-times, `distinct` counts the different ways the stored values are written. For example,
in a field set to `America/Chicago`, `2026-03-05T14:30:00` and `2026-03-05T20:30:00Z` count as
two distinct values. They represent the same moment, so Summary Statistics counts them once
with `UNIQUE`.

For `min` and `max`, Column Statistics compares clock times if none of the date-times counted
have a UTC offset. Otherwise it compares instants. When the rows mix values with and without
offsets, it reads those without an offset in the field's time zone, or in UTC if no zone is set.

The count runs in the background in the desktop app, with progress and Cancel. Scripts run `table.statistics` (`"layer"`, `"field"` or `"index"` (the field's zero-based position in dataset order, for columns of the same name; Move Left/Right does not change it), and `"selected"` for the selected rows only), which
answers the same numbers as JSON, with `"definitionQuery"` (whether a query was applied) and
`"hiddenByQuery"` (how many rows it left out). Headless scripts can call it synchronously. In a desktop
window, use the column menu or a direct attached-MCP command; synchronous script and embedded
assistant calls are refused rather than holding the window. It changes nothing in the project,
so there is nothing to undo. Selected-only results close when the selection changes, and any
result closes when the definition query changes.

A text column's menu also has **Convert to Date** and **Convert to Date and Time**
(`edit.convertField`, `"type"`: `date` or `datetime`). A dialog lists only presets that read
every non-empty value, with a few rows showing the result for each format. Choose a format and
click **Convert**: `03/05/2026` means March 5 with **MM/DD/YYYY**, May 3 with **DD/MM/YYYY**.
Formats that separate the year, month and day also read them without leading zeros, so
**MM/DD/YYYY** reads `6/3/2021` too; formats without separators, such as **YYYYMMDD**, need both digits.
No format is selected for you. Checking the column and converting run in the background on the
desktop, with progress and **Cancel**. Changing the column while its dialog is open closes the
dialog, so an old preview can't convert new text.

For commands, `format` is optional and defaults to `"iso"`: ISO 8601 (`2026-03-05`;
`2026-03-05T14:30:00+02:00`, or with a space for the `T`). An explicit numeric pattern uses
`%Y` (four-digit year), `%m` (month), `%d` (day), `%H` (24-hour clock), `%M` (minute),
`%S` (second), `%f` (fractional second digits), `%z` (`Z`, `+0200` or `+02:00`), and `%%` (a
literal percent). `%m`, `%d`, `%H`, `%M`, `%S` and `%y` take exactly two digits. Other characters
match literally; surrounding whitespace is ignored. For example:

```json
{"layer":"Permits","field":"issued","type":"datetime","format":"%m/%d/%Y %H:%M"}
```

For a month, day or 24-hour clock written with one or two digits, use `%-m`, `%-d` or `%-H`.
Each reads up to two digits; separate these fields with punctuation or spaces. The fixed-width
`%m`, `%d` and `%H` keep their meaning, including in compact patterns such as `%m%d%Y`.
`%I` reads a one- or two-digit 12-hour clock (1 to 12), paired with `%p` for case-insensitive
`AM` or `PM`: 12 AM is midnight and 12 PM is noon. Do not combine it with `%H` or `%-H`.
The dialog offers **M/D/YYYY h:MM:SS AM/PM** for text such as `6/23/2021 5:00:00 AM`:

```json
{"layer":"Permits","field":"issued","type":"datetime","format":"%-m/%-d/%Y %I:%M:%S %p"}
```

To run a conversion from **Analyze › Script**, paste a complete command line such as:

```text
edit.convertField {"layer":"Permits","field":"issued","type":"date","format":"%-m/%-d/%Y"}
```

Put `"table"` in place of `"layer"` for a standalone table. The pattern `%-m/%-d/%Y`
reads month first; use `%-d/%-m/%Y` for day first.

`%y` requires `pivotYear`, the first year of a 100-year window (1 to 9900). For example,
`"format":"%d/%m/%y","pivotYear":1926` maps `26` to 1926 and `25` to 2025. The dialog's
**Include two-digit years** reveals this window for its presets. Month names and other
language-dependent formats aren't supported.

Dates in Taiwan's ROC calendar, written as seven digits (YYYMMDD), use `"format":"roc"`, the
dialog's **YYYMMDD (ROC calendar)**. The year is the Gregorian year minus 1911, so `1091123` is
2020-11-23 and `0900611` is 2001-06-11. Only seven digits are read: `691125`, `109/11/23`, year
`000` and a day that doesn't exist, such as `1140229`, don't match. A column of whole numbers has
no Convert to Date: with editing on, add a text field, fill it in Calculate Field and convert that
field. Plain `to_string(d)` works only when every number already has seven digits; if years before
100 lost their leading zeros (such as `900611`), pad positive values below 1000000 with
`if(d > 0 AND d < 1000000, right('0000000' || to_string(d), 7), to_string(d))` so shorter ROC dates
are padded to seven digits without cutting longer numbers.

Spreadsheet day numbers use `"format":"excel1900"` or `"format":"excel1904"`. The 1900
system's day 1 is 1900-01-01; day 60 is invalid (1900-02-29 never existed); day 61 is
1900-03-01. The 1904 system's day 0 is 1904-01-01. Fractions are time of day, so use
`datetime` for non-midnight times. A `date` conversion refuses values with a time or zone
that it cannot keep.

Text that doesn't match becomes empty, and a notice counts those rows and shows the first
few; undo brings the text back. Digits past the microsecond are rounded to it, and a notice
counts those. A field with text and none of it a date is refused and stays text. A field with
a domain, subtypes, a subtype default, contingent values or a calculation rule, or one a
definition query or display filter would no longer read as dates (comparing it with a number),
is refused. Design names its field ignoring case, so with two fields named the same but for case
it belongs to the first of them.

#### Editing a standalone table

A standalone table opens from its right-click menu in Layers and is edited as a layer is:
double-click a cell to change it, and use the toolbar to add a row, add a field or calculate a
field over the selected rows, or every row when none is selected; a column's menu converts its
field or deletes it (**Delete Field**).
Cells, new rows and Calculate Field need editing on (**Edit › Edit**); adding, converting and
deleting fields don't, as for a layer. Each edit is one undo step. On the desktop, table writes
run in the background with progress or a busy indicator and **Cancel**. Queued edits run in
order, each using the preceding edit's result. If the table changes independently while an edit
runs, its result is refused; run the edit again to use the new values. A schema change clears
the view's sort when it lands, including a sort picked while an edit waits. Replacing a table
with a tool result discards its open cell draft and waiting writes. Field edits that change the
schema also discard open drafts; ordinary row edits keep them.

Desktop scripts also prepare table writes off the frame and keep the script as one undo step.
If an earlier line cannot be prepared safely (for example, opening a file or saving a project),
run that setup separately from the table-writing script. Models and batches before a table
write are checked for file-producing and plugin tools too; those steps must run separately.
Native restricted callers must prepare table writes in the background; synchronous table writes
are refused. Run those edits from the table view or an ordinary Script pane script instead.
A failed worker start refuses the edit instead of running it on the window thread. The command
line continues to run scripts synchronously. Native tasks and notebooks cannot write standalone
tables, including through script steps: run those edits directly or as a separate script so the
desktop can offer progress and Cancel.
Calculate Field lists only columns reachable by name; a later column whose name differs only
by case cannot be changed there.

The `edit.*` commands take the table as `"table"` (its name or id) instead of `"layer"`:
`edit.setValue`, `edit.addField`, `edit.deleteField`, `edit.convertField`, `edit.fieldTimeZone`, `edit.calculateField`,
`edit.addFeature` with `"attributes"` and no geometry, which adds a row, and `edit.delete` with
`"rows"`, which deletes them. `edit.calculateField` also accepts optional `"rows"` in that same
number-and-run form; omitted or null `"rows"` calculates every row. The attribute-table dialog
sends its view's selected rows explicitly, or omits `"rows"` when none are selected. As for a
layer, a notice says when a field can't hold a value whole
(a fraction in a whole-number field), and when an attribute names no field. A new row's
attributes match exact field names first, then a unique match ignoring case; an ambiguous name is
refused. When two keys reach the same field, a notice names the key left out.

A table's rows live in the project, as they were copied in when it was added: edits change the
project, not the CSV or other file the table came from. **Export Table** writes the edited table
to a file: right-click the table in the Layers pane, or search for it in Command Search (scripts
use `share.exportTable`).

Select a standalone table's rows as a layer's: click a row, Ctrl-click (⌘-click) to add or take
one away, or press Ctrl+A (⌘A) for all the rows shown; **Selected only** then shows just those. While
editing is on, **Delete selected rows** in the toolbar, **Delete** in a row's menu or the Delete
key deletes them, and Undo brings them back. A table's selection belongs to its view: it isn't
saved with the project, selecting isn't an Undo step, and it is forgotten whenever the table's
rows change (a row added or deleted, a value edited, an Undo, by the view, a script or the
command line), so it never points at another row. While the table is the pane in use (you last
clicked in it), the Delete key deletes its selected rows and never the features selected on the
map; click the map first to delete those. Ctrl+A selects the table's rows there even while a
layout is open. While an earlier edit of the table is still being made, its rows can't be
deleted, and a value typed in one of its cells isn't written, until that edit has finished: the
row numbers would name other records once it has. Scripts and the command line delete rows by
number with `edit.delete`, giving `"table"` and `"rows"`: row numbers from 0, and `[first, last]`
for a run of rows, both ends included (`[0, 3, [5, 9]]` deletes rows 0, 3 and 5 to 9). If the
selection contains too many separate ranges, delete it in smaller groups. As with
the other table writes above, the AI Assistant and MCP clients can't delete a table's rows on the
desktop.

```text
edit.setValue={"table":"sites","row":0,"field":"street","value":"Rue Cler"}
edit.addFeature={"table":"sites","attributes":{"id":3,"street":"Quai Branly"}}
edit.calculateField={"table":"sites","field":"visits","expression":"visits + 1"}
edit.delete={"table":"sites","rows":[0,[2,4]]}
```

<figure markdown="span">
  ![The attribute table docked under the map: the 14 African countries of more than 30 million people, selected by attributes, highlighted on the map and in the table](https://assets.rustgis.app/images/attribute-table.webp)
  <figcaption>The attribute table, with a selection highlighted on the map and in the table.</figcaption>
</figure>

Select By Attributes and definition queries use SQL `WHERE` clauses, written in the
[expression language](expressions.md):

```sql
pop_est > 100000000 AND continent = 'Asia'
name LIKE 'S%'
iso_a3 IN ('FRA', 'DEU', 'ITA')
gdp_md IS NULL
"OR" = 1          -- double quotes name a field, even a keyword
```

## Geoprocessing tools

<figure markdown="span">
  ![The Analyze tab's tool gallery and the Tools pane with Buffer open; 300 km dissolved buffers around African cities](https://assets.rustgis.app/images/buffer-history.webp)
  <figcaption>The Analyze tab's tool gallery and the Tools pane running Buffer.</figcaption>
</figure>

Open a tool from **Analyze › Portal › Feature Analysis** or **Raster Analysis**, **Analyze › Tools** (the Tools pane,
which searches every tool) or Command Search. Fill in its parameters and click **Run**: new
layers or tables are added to the project; selection tools select existing rows and Calculate
Geometry Attributes updates the input layer. Each run is listed under **Analyze › History**.

**Which coordinate system a tool works in.** Most tools work in longitude/latitude, with geodesic
distances and areas, whatever system their layers are in. Some work in their first input's own
coordinate system when it is a projected one, such as a UTM zone or a national grid: Summary
Statistics, Pivot Table, Join Field, Select Layer By Attribute, Export Features, Merge, Polygon To
Line, Split Line At Vertices, Feature Envelope To Polygon, Unsplit Line, Feature Vertices To
Points, Check Geometry, Repair Geometry and Compare Repairs; the overlays Clip, Erase, Intersect, Identity, Union,
Symmetrical Difference, Update, Split and Dissolve; Minimum Bounding Geometry (convex hull),
Feature To Point and Summarize Within; Select Layer By Location and Spatial Join; Buffer,
Simplify, Bend Lines, Points Along Lines and Near; Hot Spot Analysis (Getis-Ord Gi\*); and IDW Interpolation,
Kriging, Kernel Density, Zonal Statistics and Tabulate Area (the last five as said below). Their other vector inputs are converted
into that system for the run, and their new layers are kept in it, so the coordinates of what they
copy stay exactly as they were. An overlay there takes each edge as straight in that system, not in
Web Mercator as it does in longitude/latitude, so where an edge crosses another can differ from the
same tool's result in longitude/latitude, by up to about L² tan φ / 8R for an edge L long at
latitude φ: some 20 cm for a 3 km edge at 48°N, 2 m for a 10 km one, 220 m for a 100 km one. An
input in another system is converted vertex by vertex, as the map draws it in that system, and its
long edges can run much farther from where they run in longitude/latitude: a degree-wide box's
east-west edges, which follow their parallels there, are chords in UTM up to 120 m away. The tool
then says how many edges of which layer run more than a metre away, and how far the farthest does. A
world projection (World Mercator, Plate Carrée, Robinson, Equal Earth and the like), whose plane has
the antimeridian as a seam and the poles as lines, is worked on in longitude/latitude, as Web
Mercator is. If another input has a place that system can't hold, the tool works in
longitude/latitude instead, and its message says so. A layer in longitude/latitude, Web Mercator or
another geographic system is worked on in longitude/latitude, as before. There, a feature with a place
that can't be given in longitude/latitude (one far past where its layer's own system reaches) is read
without its geometry, and the tool's message says how many of each layer were; a tool that updates
its input in place, as Calculate Geometry Attributes does, leaves that feature's geometry as it was.
A layer read in place from its file (streamed) holds only the part the map shows: an update of it
worked in longitude/latitude that read such a feature without its geometry is refused until you
Load All Features, since that feature's stored geometry may not be in that part.
In a projected system a
tool works in, distances in metres (Buffer's, Simplify's tolerance, Points Along Lines' spacing,
Near's, and the search distances of Select Layer By Location and Spatial Join) are measured flat
there, in its unit, as distances in a projected system are: a kilometre is 1000 of its metres, or
3280.833 of its US survey feet. A flat metre is not quite a metre on the ground: in a UTM zone, from
1.0004 m on its central meridian to about 0.999 m at its edges on the equator (0.9998 m at 48.7°N),
so a buffer of 100 km around a point 2.5° east of the central meridian at 48.7°N reaches 100,017 m
on the ground on its west side and 99,972 m on its east side. Near's nearest point is that system's
x and y, and Points Along Lines' angle is from grid north. IDW Interpolation, Kriging and Kernel
Density make their surface in that system, from its points' own coordinates, unless another system
is given; Zonal Statistics and Tabulate Area place their zones on a raster in that system as they
are. A surface given another projected system, or a raster in one, gets the points or zones
converted straight into it, by the transformation between the two datums where they differ; a raster
in longitude/latitude or Web Mercator gets them through WGS 84. Their rasters aren't converted, and
they don't count bent edges. Area, length and perimeter fields stay on the ellipsoid. Calculate
Geometry Attributes gives a point's `point_x` and `point_y` in that system's x and y, in its unit,
as the layer holds them. Service Area and OD Cost Matrix still search the network on the ellipsoid,
and the service area's lines are held in the network's system.

In the desktop app a tool runs in the background, so the map and the rest of the window stay in
use. While it runs, the Tools pane shows its name, a **Cancel** button and, for the tools that
count their work (Viewshed, IDW Interpolation, Kriging, Kernel Density, Buffer, Select Layer By
Location and others), a progress bar. One tool runs at a time. A cancelled run adds nothing, and
for a tool that counts its work, its message says how far through its current step it got. Edits
made to its input layers while it runs are kept: a selection it makes selects the same features
where they now are (and says how many are gone), and a result that would replace an edited
layer, or one loaded whole meanwhile, is refused. Renaming the map while it runs is fine; after
switching to another map, a result that adds to or changes the map is refused (one made only of
tables or a file is still made). Opening another project drops the run. The Analysis pane's
**Zonal Statistics**, **Viewshed**, **Interpolate (IDW)**, **Suitability Modeler**, **Raster
Functions** and the **Function Editor**'s chains, **Change Detection**, **Classification Wizard**
(k-means), **Classification Tools** (from training polygons), **Indices**, **Process** (clip and resample), an ortho or
reality workspace's **Build** (its mosaic) and **Deep Learning** (training and classifying) run in
the background the same way, with their progress and **Cancel** under the pane's inputs, one at a
time; so does the map's right-click
**Viewshed … Here**, which opens the pane to show it. A model trained there is kept once its classes
are added: a cancelled run keeps none. Scripts, models, the AI
Assistant, the command line and the web app wait for each tool to finish.

**Viewshed**, **IDW Interpolation** and **Kriging** have no work limit when you run them from their
pane in the desktop app (the Tools or Analysis pane), nor does **Kernel Density** or **Deep
Learning**: a large run shows its progress, and **Cancel** stops it within a moment, however wide
its rows. Neither does `rustgis-cli run` typed at a terminal, which Ctrl-C stops. Where a run can't
be stopped while it goes (a script, a model, the AI Assistant, Python, the web app, and `rustgis-cli
run` called from another program, such as an agent or a CI job, which may wait with a timeout),
IDW Interpolation and Kriging refuse a run that would take more than a second or two of
work on one thread (a cell-point pair), Kernel Density one whose points' search windows
(the square around each point's radius) cover more than 50 million cells, and Deep Learning a model
too large for its raster; its training fits a share of the sampled pixels, or fewer epochs, instead,
and says how many of each it trained on (`"limited"` in `dl.train`'s and `dl.classify`'s answer). A task or model recorded from a pane run keeps these limits
when it runs again in the app, so a step the pane took on can be refused there, and a model trained
again can differ. On the desktop these limits grow with the threads the run takes (the cores, up to 16 unless
[`threads`](#analysis-workflows) says otherwise), as many
times more work as the threads it runs on. Threads share cores and memory, so a run at that limit
can take up to about twice as long as a one-thread run at its own (measured on one machine, a Xeon
Silver 4114; it can be longer on others); in the web app, on one thread, the limits stay as they
are. The error names the limit on this computer and the threads it counted. The limits on memory
(the cells a grid may have, and those on the following pages) hold everywhere. Default
(`bilinear`) Viewshed uses an O(R²) reference-plane sweep (visiting each cell within the radius
once, bounded by the raster's cells), so it has no ray-step work cap and does not refuse
whole-raster requests; on the desktop its four quadrants around the observer run on up to 4
threads (an edge observer uses 2 quadrants/threads and a corner observer uses 1). In `nearest`
mode, Viewshed traces each cell's own sightline and keeps a thread-scaled ray-step work limit for
runs that can't be stopped (refusing runs that exceed it, with a suggestion to use a smaller
radius or bilinear heights). A radius past the raster's diagonal covers the whole raster; only the
raster's memory limits and the observer height range (0 to 10,000 m) apply. On the desktop its
progress shows, and **Cancel** stops it.
A tool's own default cell size still follows the one-thread limit,
so it makes the same grid on any computer and from any caller; a finer cell size given is what a
larger limit, or none, lets through.

From the command line or a script (`gp.run`), a built-in tool's parameter with a list of choices, such as Buffer's
units, takes one of them in any letter case (`"meters"` for `Meters`); any other value is an error
that names the choices (Buffer's units no longer take the abbreviations `m`, `mi` or `metres`).
A parameter the tool doesn't have is said, not dropped without a word, since the tool then uses
its default: `"unit": "Miles"` for `units` gives *Buffer ignores 'unit' (it reads input, distance,
units, dissolve, output)*, and the buffers are in kilometers. `gp.run`, a model's steps and
`gp.batch` all say so, and `model.validate` lists it under `warnings`, which don't keep the model
from running. A run the AI Assistant or an MCP agent asks for is refused instead, with the tool's
parameters, so it changes nothing ([MCP](../mcp.md)).
Buffer and Select Layer By Location accept **Kilometers**, **Meters**, **Miles** and **Feet**. Feet are international feet
(exactly 0.3048 metres): a 500-foot notification radius is 152.4 metres on the ground.

The History pane lists each run with when it ran (in UTC). Its **⋯** menu, or a right-click on
the tool's name, copies a run as code, with the parameters it ran with: **Copy as Python** (a
call for the [`rustgis` package](../python.md), one parameter a line), **Copy as Command** (a
line for the Script pane) and **Copy as CLI Command** (`rustgis-cli run --project … --cmd …`,
quoted for a POSIX shell: macOS, Linux, WSL or Git Bash; on Windows' own shells, use the Python
or the Script line). **Open in Tool** opens the tool's form with those values, to change and run
again. **Save as Python Script…** writes the whole history as a script that opens the project
and runs each tool in order; a run that failed is there as a comment. The CLI command and the
script open the project's file: for a project not saved yet, they name the file it would be
saved as, so save it there first; and a project changed since it was saved needs saving again,
or the script opens it without those changes (a layer added since, say). What gives access is
taken out of the code: addresses lose their keys, tokens and passwords, a connection its
password, a pasted private key goes, and a parameter named as a password, key, secret or token
is left empty (`gp.historyCode` and `gp.historyScript` do the same from a script, and with a
`path` also write the code to a `.py`, `.sh` or `.txt` file, replacing one that is there). A secret
written some other way (a token typed into a SQL query, say) can still be there: read the code
before sharing it. A point buffered where the
map was clicked is copied as the command that buffered it, with the point.

**Near the poles.** The geometry tools and the topology checks work on Web Mercator's coordinates,
carried on beyond 85.05°, where Web Mercator stops, to the poles instead of clamped there, so polar
features keep their shape. An edge wholly beyond 85.05° is straight in longitude and latitude. One
that crosses 85.05° is straight in the tools, but the Web Mercator map clamps its far end onto
85.05° and draws it straight to there, so a cut along such an edge can fall well east or west of
where that map shows it: about 48 km at 84.5°N for an edge from (0°, 80°N) to (10°E, 89°N). A
pole is a line in these coordinates, not a point, so Minimum Bounding Geometry of points spread
around a pole spans their longitudes (a flat polygon with no area, for points on one parallel,
and the tool says how many hulls have no area), not the cap they
enclose on the ground. For the same reason a polygon whose ring goes around a pole without reaching
it (written all the way round a parallel, say, rather than cut at ±180° and closed along the pole)
would be another shape in these coordinates, a line along that parallel; the tools that read areas
in the plane (the overlays, joins, containment, zone, buffer and distance tools, Dissolve, Feature
To Point, Count Points and Tabulate Intersection) read it instead as the same polygon cut at ±180°
and closed along the pole, so they give what they give for that polygon. Its inside is the smaller
of its two sides, with its edges straight in longitude and latitude: a ring along 80° N, written
either way round, is the Arctic cap north of it. Calculate
Geometry, Summarize Within, `$area` and `$perimeter` measure such a ring of a layer in a projected
system with its edges straight in that system instead, except an edge that crosses from one side of
the map to the other, as in Web Mercator. Where the source says each polygon lies on the
left of its rings (a GeoParquet file whose `geo` metadata gives `"orientation": "counterclockwise"`,
or a SQL Server `geography` column, by its left-hand rule), the side on the ring's left is inside
(the side on a hole's right is cut out), so a ring running west along 80° N is everything south of
it; a project keeps that for such a layer, and needs this release or a later one to open. Only the
tools read it so: the layer keeps the ring as it was read, and an export writes it back unchanged.
No file RustGIS writes says the polygons lie on the left of their rings, so an export of such a
layer with a ring around a pole says that it reads back as its smaller side (`dropped.ring-side`),
as Merge does where only some of its inputs say so; Merge keeps it where all of them do.
A ring whose two sides are each within 1% of half the Earth (one along the equator, or within about
half a degree of it), or that winds around more than 16 times, could be either hemisphere, as a ring through both poles that winds beyond one
whole surface could be either side; it is left as it is, a line in these coordinates, and the tools
say how many such rings they read, and in which layers. The globe draws a long edge along the great circle between its ends, so near
a pole it shows a little poleward of where the tools take it: about 850 m at the middle of a 10°
edge along 88°N (as everywhere, the tools take an edge as straight on the map, not on the globe).
Beyond 85.05°, the dangle check measures line ends about their pole (on WGS 84's curvature there,
within 0.13% out to 85°), right up to the pole and across ±180°; an edge winding round a pole so
many times that it can't be measured closely is measured coarsely, and the check says it's
incomplete. Features that both reach a pole
(to within 1e-7°, about a centimeter) meet there, one place on the ground, in Select By Location
and Spatial Join (Intersects), whatever their longitudes; in Clip, the overlays, Erase, Split,
Summarize Within and Spatial Join ("Have their center in") a point at a pole falls in a polygon
reaching it (a line or polygon meeting another only at a pole has no part in it, as at a corner
anywhere); and a point at a pole is covered (Must Be Covered By) by polygons that together surround
the pole (elsewhere, a point on the boundary between two polygons is still reported, as before),
not by ones that only touch it at a corner or leave a gap reaching it (a hole no other polygon
fills included). The check looks at circles around the pole from 1.1 cm to 8.7 km from it on the
ground, out to the first the polygons don't reach at all: a gap more than 9e-6° of longitude wide
where it crosses one counts, and narrower ones are taken for the seams the overlays' rounding
leaves. It leans to reporting: such a gap counts even if it doesn't reach the pole, and so do
polygons reaching less far from the pole on one side than on another, within 8.7 km.
Spatial Join's Within, Contains and Largest overlap still see a pole as a line. Radius selections
and the Neighborhood Explorer measure a feature reaching beyond 85.05°, or any feature from a center
beyond it, on the ground, following each edge as the tools take it (straight on the map) to within
about 125 m out to 5,000 km (farther, more, but only ever nearer); the
Neighborhood Explorer also takes a center beyond 85.05°, while radius selections take centers within
±85.05°. A feature within ±85.05° searched from a center within it is still measured in local
Mercator, which doesn't go over the pole, so from a high latitude a feature just within 85.05° on
the far side of the pole can be left out while one just beyond it, nearer on the ground, is found.
A search measures at most 250,000 points and steps along edges in each layer, in steps of at most
half a degree; past them, or along an edge over 512° long (as only a hostile file has), a feature is
counted at the least distance it could be, so it may lie beyond the radius, and the tool warns how
many were, layer by layer. Shapes with a finite latitude past ±90° are left out of radius searches,
with a count; missing or infinite coordinates and their incident edges are omitted from the
measurement, also with a count. An incomplete polygon is measured along its remaining finite
edges, without assuming it contains the center. The overlay tools, Select By Location, Spatial Join, Summarize
Within and topology validation refuse latitudes past ±90° before doing their work.

### Batch geoprocessing (`gp.batch`)

Run one tool over many layers in the project or a folder of vector files:

```json
gp.batch={"tool":"buffer","inputs":["Cities","Rivers"],"outputPattern":"{input}_buf","params":{"distance":50,"units":"Kilometers"}}
```

- `"tool"`: the tool's id (such as `"buffer"`, `"simplify"` or `"convexHull"`).
- `"inputs"`: layer names or, on desktop and the command line, file paths; or `"*"` for every
  vector layer on the active map, hidden ones included (raster and graphics layers are left out,
  with a notice). In the browser, add a file as a layer first and use its layer name.
- `"folder"`: on desktop and the command line, a folder whose `.shp`, `.geojson`, `.json`,
  `.gpkg`, `.fgb`, `.parquet`, `.geoparquet`, `.kml`, `.kmz`, `.gpx` and `.csv` files are run over
  in file-name order (byte order, so ASCII capitals come before lowercase letters). Subfolders and symbolic links are skipped, with a count.
  A folder with more than 10,000 supported files is refused; split it into smaller folders.
- `"outputPattern"` (or `"output_pattern"`): the name of each output layer, `"{input}_{tool}"` by
  default, where `{input}` is the layer's name or the file's name without its extension and
  `{tool}` the tool's id. It must include `{input}`. A name already taken gets a number (`_2`).
  Tools that change a layer in place or select features keep their own names.
- `"params"`: the parameters every run shares. The batch input replaces a value given there for
  the input parameter, and for the other names the tool reads it under (such as Join Field's
  `target` beside `target_layer`), with a notice naming them.
- `"param"` (or `"batch_param"`): the parameter each input goes to; by default the tool's first
  layer parameter, else `"input"`.

A batch runs at most 10,000 inputs; more are refused, so split them into smaller batches.
One input failing doesn't stop the others. The result counts what `"succeeded"` and `"failed"`,
names the `"outputs"` (layers or tables) and lists each failure in `"errors"`, with one notice
for the failures. If every input fails, the batch is an error naming each input and why. What a
reader drops or assumes for a file input (Z values, a coordinate system) is one notice per kind,
naming the inputs, and is kept in the history and the result's `"warnings"`. Tools that write a
file are refused. A batch is yours to run: the AI Assistant asks each time, and plugins and
imported tasks can't run one.

On the desktop, a batch in the Script pane runs in the background, as the script's tools do: the
status bar shows **Run Script** and **Cancel**. Cancel stops the batch after the item under way,
before the next one starts, and the run adds nothing. A batch run under a run that can be
cancelled stops with it, and says how many items it ran (`"cancelled"` and `"attempted"` in its
result, and a notice such as `Batch 'buffer' cancelled after 2 of 10`). On the command line,
Ctrl-C stops a batch as it stops any command.

### Built-in tools

These are the built-in tools; GeoLibre and plugin tools join them when available.
Use these ids in `gp.run`'s `tool` parameter (`gp.tools` lists the available tools and their parameters):

| Tool | Id | Toolbox |
| --- | --- | --- |
| Buffer | `buffer` | Analysis › Proximity |
| Near | `near` | Analysis › Proximity |
| Service Area | `serviceArea` | Analysis › Network |
| Trace Network | `traceNetwork` | Analysis › Network |
| OD Cost Matrix | `odCostMatrix` | Analysis › Network |
| Streets From OpenStreetMap | `streetsFromOsm` | Analysis › Network |
| Transit Isochrones | `transitIsochrone` | Analysis › Network |
| Transit Travel Times | `transitTravelTimes` | Analysis › Network |
| Transit Access | `transitAccess` | Analysis › Network |
| Clip | `clip` | Analysis › Extract |
| Split | `split` | Analysis › Extract |
| Erase | `erase` | Analysis › Overlay |
| Intersect | `intersect` | Analysis › Overlay |
| Identity | `identity` | Analysis › Overlay |
| Union | `union` | Analysis › Overlay |
| Symmetrical Difference | `symmetricalDifference` | Analysis › Overlay |
| Update | `update` | Analysis › Overlay |
| Spatial Join | `spatialJoin` | Analysis › Overlay |
| Join Field | `joinField` | Data Management › Joins |
| Dissolve | `dissolve` | Data Management › Generalization |
| Minimum Bounding Geometry | `convexHull` | Data Management › Features |
| Feature To Point | `featureToPoint` | Data Management › Features |
| Merge | `merge` | Data Management › General |
| Set Values To Null | `setValuesToNull` | Data Management › General |
| Feature Vertices To Points | `featureVerticesToPoints` | Data Management › Features |
| Points Along Lines | `pointsAlongLines` | Data Management › Features |
| Polygon To Line | `polygonToLine` | Data Management › Features |
| Split Line At Vertices | `splitLineAtVertices` | Data Management › Features |
| Feature Envelope To Polygon | `featureEnvelopeToPolygon` | Data Management › Features |
| Unsplit Line | `unsplitLine` | Data Management › Features |
| Check Geometry | `checkGeometry` | Data Management › Features |
| Repair Geometry | `repairGeometry` | Data Management › Features |
| Compare Repairs | `compareRepairs` | Data Management › Features |
| XY Table To Point | `xyTableToPoint` | Data Management › Features |
| Calculate Geometry Attributes | `calculateGeometry` | Data Management › Features |
| Simplify | `simplify` | Cartography › Generalization |
| Bend Lines | `bendLines` | Cartography › Flow Maps |
| Tissot's Indicatrix | `tissot` | Cartography › Projections |
| Generate Tessellation | `a5Grid` | Analysis › DGGS |
| Aggregate Points to Grid | `a5Aggregate` | Analysis › DGGS |
| Select Layer By Location | `selectByLocation` | Data Management › Layers and Table Views |
| Select Layer By Attribute | `selectByAttributes` | Data Management › Layers and Table Views |
| Summarize Within | `countPoints` | Analysis › Summarize |
| Summary Statistics | `summaryStatistics` | Analysis › Statistics |
| Pivot Table | `pivotTable` | Analysis › Statistics |
| Tabulate Intersection | `tabulateIntersection` | Analysis › Statistics |
| Hot Spot Analysis (Getis-Ord Gi*) | `getisOrdGiStar` | Analysis › Statistics |
| Export Features | `exportFeatures` | Conversion |
| Vector to PMTiles | `vectorToPmtiles` | Analyze › Tools |
| Raster to PMTiles | `rasterToPmtiles` | Analyze › Tools |
| IDW Interpolation | `idwInterpolation` | Analysis › Interpolation |
| Ordinary Kriging | `kriging` | Analysis › Interpolation |
| Zonal Statistics | `zonalStats` | Analysis › Raster |
| Tabulate Area | `tabulateArea` | Analysis › Raster |
| Check DEM | `checkDem` | Analysis › Terrain |
| Flowpath Characteristics | `flowpathCharacteristics` | Analysis › Terrain |
| Texture Shading | `textureShading` | Analysis › Terrain |
| Contour | `contour` | Analysis › Terrain |
| Kernel Density | `kernelDensity` | Analysis › Density |

**Heights and measures.** What a tool does with the Z and M values of the features it reads
(`gp.tools` gives it as `heights`):

- *Keeps them*: Export Features, Set Values To Null, Join Field, Calculate Geometry Attributes,
  Near, Spatial Join (the target's), Summarize Within (the polygons'), Zonal Statistics, Hot Spot
  Analysis, Polygon To Line, Split Line At Vertices, Feature Vertices To Points, Simplify and
  Merge. Simplify keeps those of the vertices it keeps, and chooses them by x and y alone,
  so a rise or dip along a straight stretch can go. Merge keeps the values in each row.
- *Keeps the first row's values at shared vertices*: Minimum Bounding Geometry and Unsplit Line.
  A hull corner takes its source vertex's values. A joined line keeps the values along each part.
  The run counts conflicts where two input rows give different values at a shared vertex.
- Check Geometry keeps the values of features it can still write with their geometry. Repair
  Geometry restores values from the original vertices and edges of a repaired feature. The run
  reports values it could not keep, including those of features written without geometry.
- Bend Lines keeps values on copied parts, at the ends of bent lines and where a new arc
  vertex lies on its source line. Other arc vertices have no source values.
- Trace Network, Service Area's line output and Flowpath Characteristics keep the input line's
  vertex values and interpolate where an output ends between two vertices.
- *Keeps source values and interpolates along source edges*: Clip, Erase, Intersect, Identity,
  Union, Symmetrical Difference, Update and Split. Where both layers give a value the input
  feature's value takes precedence. A cut vertex can use the other layer's value when both layers
  record the same vertical system. A vertex without a source value is left empty. The run counts
  interpolated and missing values, and points that lose a second value at the same place in the
  source feature.
- Dissolve keeps and interpolates values along its members' edges, taking the first row's value
  where they disagree. Feature Envelope To Polygon and Feature To Point take values at source
  vertices or along source edges. A point off every source edge, such as a polygon's label point,
  has no value. These tools count a point once if it loses a value where the source feature
  passes through that point more than once.
- *Interpolates them along the edge*: Points Along Lines, with a notice. Between a vertex with a
  height and one without, a point has none.
- Buffer and Service Area polygons drop source heights and measures with a notice because their
  outlines follow no source point or edge.
- *Drops them*, with a notice: tools that write grid cells, such as A5 Grid and Aggregate Points
  to A5, and Vector to PMTiles, whose tiles hold only x and y.

No tool makes up a height, and one the data doesn't give is never written as 0. A result's heights
are recorded in the vertical system of the layer they came from. Heights are not converted: when
a tool such as Merge reads heights in different ones, the result's vertical system is unknown, with
a notice.

If a tool cannot fit the source lookup in its memory allowance, it writes the geometry and counts
the features whose heights or measures it could not keep. For Dissolve, use a grouping field or
run with fewer input features to keep the values.

**Raster to PMTiles** (`rasterToPmtiles`) writes Web Mercator tiles using the raster's current
bands, colors, mask and resampling. Choose **Tile Format**: PNG (the default) or lossless WebP
(`"format": "WebP"`). Both keep transparency. Set the minimum and maximum zoom from 0 to 16 and choose a
`.pmtiles` output; without one it uses the last component of the layer name. Layer and group
transparency are included. The raster must be georeferenced and fit
within one world. Turn off dynamic range adjustment and display rotation first. The in-memory
export is limited to 512 tiles and 64 MiB of compressed tile data; reduce the extent or zoom range
if it exceeds a limit. Areas beyond the Web Mercator latitude limit are clipped. A cloud-optimised
GeoTIFF read in place is exported from its full-resolution tiles: the desktop waits for them (two
minutes at most); the web app can't wait, so an export whose tiles aren't all in says so and asks
for the rest: export again once they are in (a large export may take a few tries). Without them
nothing is written.

**Vector to PMTiles** (`vectorToPmtiles`) writes a single-layer MVT archive in standard Web
Mercator. Tile geometry stores only x and y. A notice counts input features with heights or
measures. Choose `minZoom` and `maxZoom` from 0 to 16; `sourceLayer` defaults to the input
layer's name. The output file is saved atomically on desktop or downloaded in the browser.
Without `output`, CLI, script and task calls write `<layer>.pmtiles` in the process's working
directory, where `<layer>` is the layer's name without any folder part; an existing destination
is replaced atomically. The desktop tool pane instead asks for a destination with Save As.
Native exports refuse to replace the open/saved project file, the package this project was
opened from, or a file that a loaded layer, raster, standalone table or tile archive reads.
For directory-backed sources such as File Geodatabases, files inside the source directory are
protected as well.
This includes path aliases, ZIP archives holding loaded members, and Shapefile companion
files. Project/package paths stay anchored across changes to the working directory, and their
origins are restored when a project replacement is undone or redone. Browser downloads cannot
check the eventual save destination; choose a different file in the browser's save dialog to
avoid replacing an input.
An active selection is exported; otherwise the geoprocessing extent applies, and streamed
sources are read in full rather than limited to the visible map window. A layer's definition
query leaves out the features it hides in either case. It exports points,
lines and polygons, including multipart geometry, attributes and feature IDs—not the map's
style or labels. Antimeridian paths are unwrapped and clipped with an 8/4096-tile buffer;
latitudes beyond Web Mercator's limit are clamped and reported. Geometry parts collapsed by
integer quantization and features without geometry are reported. Null properties are omitted;
integer attributes outside ±2^53 are rejected to avoid precision loss.

This is an in-memory export, limited to 10,000 distinct output tiles and a conservative
256 MiB working-memory budget, including the input, clipping/encoding temporaries and final
archive. This budget is checked after streamed-source materialization, not during provider
loading: the whole-read limits ([Large files](data.md#large-files)) apply first, and loading may
use more than 256 MiB before export refuses the input. Reduce a large source before loading it
for export. Geometry allocation estimates are linear in the number of vertices and rings.
Each geometry component's buffered candidate rectangle is limited to 40,000 tiles per zoom,
including candidates where clipping produces no output. A separate **100,000,000-unit
geometry-work budget** accumulates across all exported features, components and zooms:
each candidate tile costs the component's vertex count, and each polygon validity check
(before clipping and after integer quantization) costs `(vertices + rings)²`. The extra
vertex per ring allows for implicit ring closure. The work-limit error is distinct from
the memory-limit error: simplify polygon rings, reduce the input extent, or narrow the zoom
range. These limits reject the whole export rather than sampling or truncating it.
Browser task, model and script runs can queue at most eight files or 256 MiB of archive bytes
before downloads are submitted; split larger batches into separate runs, and start each run only after the previous run's downloads are submitted. A file still waiting when
its script, model or task fails, or when another project replaces its own, is dropped with a
notice, and its run is left out of the geoprocessing history. Browser success
means the download was submitted, not confirmation that the browser saved it. Example:

```text
gp.run={"tool":"vectorToPmtiles","params":{"input":"Roads","minZoom":0,"maxZoom":12,"sourceLayer":"roads","output":"roads.pmtiles"}}
```

**Simplify** uses Douglas–Peucker with a tolerance in kilometres. Each polygon ring keeps at
least three different, non-collinear corners (plus the closing vertex), so a tolerance larger
than a polygon produces a small ring instead of restoring its original vertices. Holes and
multipart rings are retained. Without **Preserve Topology** (`preserveTopology`), this is not a
topology-preserving simplifier: check the result where holes or neighboring polygons must stay
aligned. With it, a polygon's vertex is put back where its simplified edge would cross another of
its rings or of a feature whose extent touches its own, or come to cover one of their vertices (the
vertex farthest from the edge, again until none does, as JTS's TopologyPreservingSimplifier does),
and a vertex at exactly the same place as one of another ring, as along a border two features
share, is kept; the run says how many vertices it kept. A shared border keeps its vertices rather
than being simplified once for both, and the vertices kept are the input's own (but for latitudes
past a pole, taken as the pole). Borders whose vertices are only near each other aren't shared:
they keep vertices where they would cross. Where parts or features already cross or overlap
before simplifying, the vertices around that are kept and they still cross. Each simplified edge is
checked against the kept vertices and edges near it, found through an index of each ring, so the
work grows most where long edges have many vertices near them, or a polygon has very many rings or
neighbours: in a script, the Assistant or the web app, a layer that needs more than those take is
refused, and the desktop app shows its progress and can cancel it. Lines
are simplified as without it. A polygon feature that was valid and is
invalid after simplifying (a part now covering another, say) is counted in the run's messages
under `changed.invalid-geometry`, with the kinds of problem as Check Geometry names them; Repair
Geometry can make it valid (its default Shells Minus Holes rule joins overlapping parts, while
Even-Odd excludes the overlap), or use a smaller tolerance. Features too complex to check fully
aren't counted. The default tolerance remains 25 km;
use a smaller value for local boundaries. The tolerance is taken at each vertex's latitude (or,
where the line runs nearer the equator, there), so a feature spanning many latitudes is never
simplified more than asked: no vertex moves farther on the ground (on the WGS 84 ellipsoid) than
the tolerance. Near a long stretch reaching toward the equator it can be simplified a little less
than asked. The scale stops at 85°'s, so beyond 85.05°, where the ground is far narrower, less is
simplified away than asked (a 3 km tolerance at 89.9°N takes out only what lies within about 60 m
east–west), and the tool says how many features reach that far. For a layer in a projected system
(see above), the tolerance is a length in that system, the same everywhere. A feature without
geometry is left out, and the tool says how many. A tolerance of 0 leaves every line and polygon as
it is. Otherwise a line or polygon with a coordinate missing, or a longitude too far out to place,
is left as it was; in longitude/latitude, a latitude past ±90° is taken as the pole; a line part of
fewer than 2 vertices beside a longer one is left out; and, in a run that can't be canceled, a
feature too intricate to simplify whole within the work allowed keeps more vertices than asked in
part of it (a run you can cancel takes no limit, looking at Cancel within each feature). The tool
says how many of each.

**Bend Lines** (`bendLines`) turns each line into an arc from its first vertex to its last, to the
left of the direction of travel, so a flow from A to B and one from B to A become two separate
arcs. `bulge` is the arc's height as a share of the straight distance between the ends (default
0.2, above 0 and at most 1), and `vertices` is how many each arc has, its ends among them (default
24, from 3 to 1000). The arc is real geometry, so it exports and takes labels like any line. It is
made in the layer's own system when that is a projected one the tool works in (see above), and
otherwise in the plane of Web Mercator. There, ends more than 180° of longitude apart are joined
the short way round, across the antimeridian, even where the input line is drawn the other way, and
the arc's longitudes continue past ±180°. A line with more than two vertices is bent between its
ends, and the tool says how many were (`dropped.bent-vertices`). Copied as they are, with a count,
are lines with no length between their ends (closed ones included), and lines with a missing or
infinite end or whose arc would pass a pole or be too large to compute. Each part of a multipart
line is bent on its own.

```text
gp.run={"tool":"bendLines","params":{"input":"flows","bulge":0.2}}
```

**Kernel Density** (`kernelDensity`) calculates a continuous magnitude-per-unit-area raster
surface from point features using a Quartic (biweight, default) or Gaussian kernel (truncated at 3σ and
renormalised to integrate to 1).
Points can optionally be weighted by a numeric population field (invalid or non-positive weights
are excluded and reported in the tool messages; for multipoint features, each constituent point part
receives the feature's weight, a part with a coordinate missing or infinite is left out and
counted, and a feature with no finite part is skipped). Calculations are performed in the linear units
of a projected coordinate system. By default this is the projected system the layer is held in,
or else was read in. If the layer has no coordinate system or is in degrees, it uses the project's
projected system and says so. When the project has none either, or to work in a specific system,
supply a projected system via `crs`, e.g. `EPSG:32618`. Geocentric systems such as `EPSG:4978` (X, Y and Z from the Earth's centre)
are refused, whether supplied via `crs` or inherited from the layer: their three axes do not
define the two-dimensional projected plane Kernel Density needs.
Because bandwidth and cell size are measured in coordinate-space linear units, global cylindrical
projections such as Web Mercator (EPSG:3857) introduce scale distortion that increases with latitude;
use a local projected coordinate system (such as UTM or State Plane) when accurate ground distances
are required. A point the system can't hold, such as one beyond 85.05° in Web Mercator, is left
out, and the tool says how many were. Leaving `radius` empty or setting it to `0` automatically estimates the bandwidth
using Silverman's rule of thumb based on the points' spatial distribution (falling back to extent span / 30,
or 1000 coordinate-space linear units for a single point or coincident points). When `pixelSize` is
omitted, an adaptive cell size is calculated to span approximately 250 cells along the longer side
of the extent; the default search radius is automatically adjusted if needed to be at least the pixel
size so points are not missed between cell centres.
The search radius must be at least the pixel size. The extent can optionally be overridden via `extent`
as `xmin,ymin,xmax,ymax` text or a four-number array. The output is written as a single-band Float32 GeoTIFF.

Most feature tools process only the selected rows when an input has a selection, and only the
features a layer's definition query keeps (with the selection cut to them): a Clip by a layer
filtered to one country uses that country, and a Buffer of a filtered layer buffers the features
the filter keeps. Tools go by the definition query alone: the time slider's window and display
filters, which follow the map's time and scale, don't change what a tool reads. A feature tool
refuses a layer whose definition query hides every feature it would read. Selection tools apply their matching drawn features to the input's selection, leaving out the ones its definition
query, time window or display filters hide and saying how many (none, if they hide every match).
**Select Layer By Location** (`selectByLocation`) honours the selecting layer's selection, takes a
`relationship` (**Intersects** by default, **Contains**, **Within**, **Have their center in**, or
**Within a distance**, using the same predicates and ground/projected distance as Spatial Join),
an optional `invert` (`"No"` or `"Yes"`), and a `mode` (**new** by default, **add**, **remove**,
or **subset**, as in `select.byAttributes`; the notice and `selected` count report the resulting
selection, which, as with `select.byAttributes`, keeps and counts a feature selected before the
layer's definition query hid it under add and remove, and drops it under subset). Summarize Within summarizes the
selected points, lines or polygons against **all** input polygons, and Calculate Geometry Attributes updates **all**
rows, including the ones a definition query hides: the run says how many. For tools that create a map layer, `output` is the layer name; `vectorToPmtiles`
uses it as a file destination.

**Buffer** distances, and the distance of **Select Layer By Location**, are measured on the Earth
(the WGS 84 ellipsoid, as PROJ and GeographicLib measure it), not in the map's display
projection, except for a layer in a projected system, which is buffered flat in it (see above); a
buffer of hundreds of kilometres there can reach past the area the system is made for, where the map
may not place it. Each feature is buffered in an azimuthal equidistant projection on the ellipsoid
centred on it, so distances from a point are true; long lines and large polygon outlines are
buffered in stretches of a few hundred kilometres to limit projection error. Up to 85° of
latitude, a buffer's sides are within 0.012 % of the distance (or 1 cm), and within 0.05 % along
a winding line or outline buffered in stretches. An outline's edges are split to keep to that,
by at most 16,000 points a ring; a ring of thousands of long edges can use them up and keep some
edges coarser, and the tool says how many features' buffers did. Its curves are drawn with
straight edges (128 to a point's circle, 64 to a semicircular line end). Between vertices, those
edges cut up
to 0.031 % of the distance inside the true curve in the projection plane, and up to 0.125 % at
polygon corners and line joins, in addition to the projection error. Negative Buffer
distances shrink polygons. Buffer and Select Layer By Location limit distances to 5,000 km.
Ordinary Buffer limits each feature to 2,000,000 outline vertices. Its retained output has a
separate memory budget: on the desktop a quarter of the computer's memory, from 512 MiB up to 8 GiB
(`bufferBytes` in `gp.env`), and 128 MiB in the browser, including geometry
allocations, copied attributes and spare row capacity. Features are processed in bounded
batches, in input order. Many small buffers can therefore exceed 2,000,000 vertices together.
Dissolve All retains the shared 2,000,000-vertex limit before union and checks the dissolved
result too. Multipoint discs count before their union even when they overlap; for Dissolve All
their charges also accumulate across features.
Distance-based Select Layer By Location (**Intersects** with a positive `distance`) uses the same per-selector complexity limit and
memory budget for retained selector geometries, row capacity and a conservative spatial-index
storage allowance. With more than 16 distance selectors, selection stops with an error after
50,000,000 actual candidate checks across all target features, on both the grid and fallback
paths. Early matches stop their scan, so large input counts alone do not refuse a request.
Smaller selector sets keep their bounded-width linear scan. Selection at zero distance, and
**Within a distance** (which measures nearest-point distance on the WGS 84 ellipsoid, or flat in a
projected system, as Spatial Join does), run without these buffer limits. An excessive request fails with an error, never partial output; select fewer features
or split complex features. These budgets cover retained results, not total process memory:
the input layers, temporary geometry on active workers and polygon-overlay scratch are additional.
**Calculate Geometry Attributes** measures polygon areas and perimeters, and line lengths,
on the WGS 84 ellipsoid, independently of the map's display projection. Holes are subtracted
regardless of ring winding, and multipart measurements are summed. Ring directions are
normalized in continuous longitude space, so non-polar regions larger than half the Earth
keep their full area and small antimeridian crossings stay small. A ring that loops around a pole
without being cut at ±180° encloses its smaller side, its edges straight in longitude and latitude,
as the tools that read areas take it (above), or the side on its left where the source says so;
reversing such a ring does not select its global complement, except where the source says its
polygons lie on the left of their rings, where reversing a ring takes its other side. Edges follow the shortest geodesics between vertices. The output fields remain
`area_km2`, `perimeter_km` and `length_km`; point coordinates are unchanged. A point layer gets
`point_x` and `point_y`: longitude and latitude, or x and y in the projected system the layer is
held in (see above). A feature with a place that can't be given in longitude/latitude, or lies
beyond the poles (a latitude past ±90°), isn't measured, and a notice counts them.
A feature with nothing to measure gets empty values too, not 0, which a mean or a minimum would
take for a measure, and the notice counts it (`dropped.calculation-result`): a feature with no
geometry or an empty one, a polygon with no outer ring (or with a hole on an empty outer ring),
and in a polygon or line layer a feature of another kind (a line in a polygon layer, say). In a
point layer a feature of another kind gets its label point, and one that has none is counted the
same way; a layer with no geometry type takes that branch, so every row of it is counted.
A ring through both poles can wind beyond one whole surface and bound no single
region, and a ring looping around a pole whose two sides are each within 1% of half the Earth, or
that winds around it more than 16 times, has no side to take. Calculate Geometry Attributes refuses such input, with the numbers of affected rings
and features, before changing any fields. The attribute table's Calculate Geometry does the
same for its chosen rows. Spatial Join's Largest overlap refuses affected selected target or
join features before writing output. Ordinary polar caps and whole-world rectangles remain
measurable. Measure Area explains the ambiguity and still shows the perimeter.
Spatial Join's **Largest overlap** ranks overlaps by their area or length on the same ellipsoid.
The same WGS 84 measure backs the attribute table's **Calculate Geometry** (`edit.calculateGeometry`,
unless it is given a projected `epsg`, where it is planar and differs: see [Editing](editing.md)), the
[expressions](expressions.md#values)' `$area`, `$perimeter` and `$length`, the map's
**Measure** tools on the Earth, and every network tool's edge and route lengths, so all of these
read the same number for the same geometry. A polygon ring with a full-turn
edge (-180° to 180° along a parallel that the ring reaches down one meridian and leaves back up
the other, with the ring's turns leaving it closed around the globe), such as a globe-wide band, is
measured along its parallels and meridians on the ellipsoid by all of them, its perimeter counting
each whole parallel; a 180° to -180° edge anywhere else is a seam along the antimeridian (a
polygon split there), measured as the meridian it runs along. A ring that loops around a pole
without being cut at ±180° is measured by all of them as its smaller side (a ring that goes all the
way round at 60° N gives the Arctic cap north of it, as one at 60° S gives the Antarctic), or the
side on its left where the source says each polygon lies there, and has no area where its two sides
are each within 1% of half the Earth. On the Moon or another body, the Measure tools measure on
that body's sphere. **Mensuration Tools** (`raster.measure`) measure distances, areas and perimeters
the same way, on the ellipsoid on the Earth and on the body's sphere elsewhere. A distance along the
surface spaces its height samples along the path on the sphere and takes each step's ground run
from the leg it lies on at that leg's length on the ellipsoid, so over level ground it equals the
distance. Where the line has no elevation, off the raster or on no-data, the ground is taken as
level, and a notice says at how many of its points; with no elevation at any of them there is no
distance along the surface. A volume leaves out cells with no data, and says how many; it doesn't
count the part of its polygon that lies off the raster. On the desktop, a volume, and the part of a
file a distance or a height reads, are worked out in the background, with Cancel. A volume still takes one cell size for the whole
raster, at its centre's latitude. The Radius tools still measure a local Mercator distance, so those can differ from the numbers above.

For an ambiguous area, the `raster.measure` command with `kind: "area"` returns an error without a measurement object. To request its finite closed-ring perimeter, use `kind: "distance"` and repeat the first point at the end. The on-map Measure overlay continues to show perimeter alongside the area refusal.

**Merge** (`merge`, Data Management › General) appends loaded vector layers of the same geometry
type (points, lines or polygons) into a new layer. It needs no GeoLibre runner. Choose **Input
Layers** and **Preserve Attributes** in the tool pane, or pass names separated by `;` or a JSON
array. Desktop runs can also name local vector files without adding them to the map first.
In the browser, load the files as layers first. Each layer contributes its selection, or all its
features when it has no selection (only the ones its definition query keeps); read-in-place
layers without a selection contribute their complete source.

```json
{"tool":"merge","params":{"inputs":["Survey A","Survey B"],"attributes":true,"output":"Combined survey"}}
```

Matching field names (case-insensitive) and types share a column. Other fields are added and
missing values are empty. Incompatible types remain separate columns with unique suffixes,
such as `count_2`, preserving their original values and types. Turn off **Preserve Attributes**
for geometry only. Multipart geometry and holes are kept unchanged, new feature ids are assigned,
and export defaults to the first input's coordinate system. The new layer is kept in the first
input's system when it is a projected one, the other inputs' features converted into it, and in
longitude/latitude otherwise. The inputs stay unchanged, and the new layer can be undone.

**Feature Vertices To Points** (`featureVerticesToPoints`) writes a point at each vertex of the
`input` layer's features (a point layer's points are their own vertices, and a multipoint's points
its parts), with its feature's attributes and four fields. `orig_fid` is the feature's OID, linking
each point to its feature as ArcGIS's tool of the same name does. Three say where the point lies,
named as in QGIS's Extract Vertices: `vertex_part` (the part of a multipart feature),
`vertex_part_ring` (the polygon ring: 0 for the outer ring, and for lines and points) and
`vertex_part_index` (the place along the part or ring, from 0). Unlike QGIS's tool, it doesn't
write a polygon ring's closing point, which repeats its first. A new field whose name the input
already has gets a suffix (`vertex_part_2`). The points keep the input's coordinate system. In the
web app, the tool stops with a message if the browser can't give it the points' memory: select
fewer features, or simplify ones with many vertices.

```text
gp.run={"tool":"featureVerticesToPoints","params":{"input":"Rivers","output":"river_vertices"}}
```

**Points Along Lines** (`pointsAlongLines`) writes points at a set `distance` along each part of
the `input` layer's lines, or each ring of its polygons (holes too), measured on the WGS 84
ellipsoid as Buffer's distances are (flat, for a layer in a projected system, see above), in `units`
(Kilometers by default): a point at `startOffset` (0 by default), then one every `distance`,
stopping `endOffset` before the part's end.
`includeEnd` adds a point where they stop when the distance doesn't land there (the first is
always at the start offset). Each part and ring is walked on its own from its first vertex, so the
gap between two parts never counts; a line's parts that cross the antimeridian, one ending on it
where the next begins on its other side, as a GeoJSON file splits a line that crosses it, are one
line. A ring ends where it starts, so a point there is made once, and a line that ends where it
starts (a contour) is walked as a ring too; a part shorter than its offsets gets none. A line that
passes through one place twice gets a point there each time the distance lands on it, except at a
closed line's shared start and end, which gets one point (a line through A, B and back to A gets
one at A). Each point
has its feature's attributes and three fields: `orig_fid`, the feature's OID, as Feature Vertices
To Points writes it, and, named as in QGIS's Points along geometry, `distance` (how far along its
part, in `units`, the start offset included) and `angle` (the line's direction there, in degrees
clockwise from north; on a vertex, halfway between the segments either side). A new field whose
name the input already has gets a suffix (`distance_2`). QGIS's tool works differently: it
measures `distance` along the whole feature (a polygon's rings as one, its end offset left out) in
the layer's units, and walks a closed line as an open one, which gets a point at its end, on its
start again, when the distance lands there. Here each part and ring starts again from 0, and the
distance is on the ground in any coordinate system. Missing geometry, point features, and line
or polygon features with no measurable segments (including empty geometries) are skipped with
separate counted notices. A valid part that produces no points because of the offsets is not
reported as unusable geometry.

Each edge is the shortest path between its vertices on the ellipsoid, as Calculate Geometry
Attributes measures it and the globe draws it. A flat map draws an edge straight in its own
projection instead (in Web Mercator, along a constant bearing), so a point on a long edge can sit
off the drawn line: on an east–west edge 100 km long, by about 200 m at 45° of latitude, 340 m at
60° and 1.1 km at 80° (on one 10 km long, a hundredth of that; on the equator or along a meridian,
not at all). Add vertices to long edges first if the points must follow the drawn line. An edge
spanning more than 180° of longitude is taken the short way round, and one from −180° to 180° at
one latitude has no length; a polygon cut at the antimeridian is walked as it is stored, so it gets
points along the cut too (a polar cap whose parallel is one edge from −180° to 180°, only along the
cut). An edge between opposite sides of the Earth has no single shortest path, and the tool takes
the one GeographicLib does (over a pole for two points on the equator).

The angle is the bearing from true north, which near a pole turns quickly along even a straight
line (by 33° in 30 m, 11 m from the North Pole); at a pole itself, where every direction is south,
it follows GeographicLib's convention, from the meridian of the longitude the vertex is written
with. On a map in another projection than Web Mercator, north isn't straight up everywhere, so
there the angle differs from the line's direction on the map. In Web Mercator it differs from a long
edge's drawn direction by about half the edge's span of longitude times the sine of the latitude:
at the ends of an east–west edge 100 km long, 0.45° at 45° and 2.5° at 80°; and, as Web Mercator
isn't conformal on the ellipsoid, from a diagonal edge's by up to about 0.19° at the equator (0.1°
at 45°, less toward the poles). A vertex less than a millimeter from the one before is passed over,
so a near-duplicate doesn't turn a point's angle; a vertex past a pole (bad data) is taken as the
pole, and the tool says how many it took so; and a vertex with a coordinate missing or infinite is passed over (its neighbors joined, or a
line's end trimmed back to the last vertex it has), and the tool says how many it passed over. The output keeps what the input lost on reading, if
anything (features, or Z and M values), as its layer's notes say. The points
keep the input's coordinate system, with longitudes between -180 and 180, so a point past the
antimeridian is on the far side of the map. The points are counted first and may take up to about
4 GiB (some 20 million points with a few fields): a distance that would make more, or more than
the browser can give in the web app, stops the tool with a message before anything is built. Use a
larger distance, simplify lines with very many vertices, or select fewer features.

```text
gp.run={"tool":"pointsAlongLines","params":{"input":"Rivers","distance":500,"units":"Meters","includeEnd":true}}
```

**IDW Interpolation** works like the QGIS tool of the same name: every point weighs on every
cell by 1/distanceᴾ, where P is the distance coefficient (2 by default). Lines and polygons
contribute their vertices. Leave the extent empty to use the input's, or give it as
`xmin,ymin,xmax,ymax`, or as the name of a vector or raster layer on the map to make the raster
over that layer's extent, as ArcGIS's Processing Extent does (Kriging too). The whole layer is
used, not its selection or definition query; a layer held in another system has its box followed
into the raster's, which can make it a little larger, and a layer read from its source as the map
needs it is refused, since only the rows read so far are held. `pixelSize` sets the cell size; when omitted it starts at 300 cells
across the extent and coarsens for large inputs. The result is a Float32 GeoTIFF layer. Features
with no geometry, or whose field isn't a finite number, and coordinates that aren't finite numbers,
are left out and said, once for each kind with its count (`dropped.feature`, `dropped.geometry`);
when fewer than two points are left, the error says how many were left out. The
**Geostatistical Wizard** is a separate IDW workflow, with its coordinate system from Environments
(below): it uses 12 nearest neighbours by default (`neighbors`), rather than every point. It uses a
layer's selected features, or all of them when none is selected, less those the definition query
hides. Of a streamed layer it reads only the features held for the current view.

**Ordinary Kriging** fits its variogram to the points when `nugget`, `sill` or `range` is left
empty (`fit`, on by default): it takes the empirical semivariogram over `lags` lags (12 by
default) of `lagSize` (by default the mean distance to the nearest point were the points spread
evenly over the extent, at most what has the lags reach half its diagonal), and fits the chosen
`model` to it by weighted least squares with Cressie's weights, holding any value given (a sill
given below the nugget given is refused). When finding the pairs would take more than 50 million
look-ups, it takes 1 point in n, and says so; it also says when the range fitted is the longest it
searches, which values with a trend give (not for a range given). With `fit: false`, or when too
few lags hold pairs, the values don't vary, or no model fits the values given, a value left empty
takes the fixed rule it always had: nugget 0, the sample variance for the sill (1 when the values
don't vary), a third of the extent's diagonal for the range. Every run says the model and its numbers, and how they were found.
`crossValidation: true` predicts each point from the others with the same model and neighbours,
adds the table `<output>_cv` (the point's number, its x and y in the raster's system, the measured
and predicted values, the error, the standard error and the standardized error), and says the
mean error, RMS, mean and RMS standardized error and average standard error. The points are the
ones kriging takes: points at one place are one, with their values averaged. It counts as
kriging's work, and a run too large for it is refused before the rasters are made.

A cell whose kriging equations can't be solved, as can happen without a nugget when points lie
almost at one place, or with the Gaussian model and a range much longer than the distance between
points, takes the inverse distance weighting of its nearest points instead, and the sill as its
variance, which there is not a measured uncertainty. So does a point of the cross-validation. One
notice counts the cells and the points, each on their own (`approximated.kriging-fallback`).

IDW Interpolation and Ordinary Kriging make their raster in the projected coordinate system given
as `crs` (such as `EPSG:32616` for UTM zone 16N, or a State Plane code), and then take the
extent, pixel size and Kriging's `range` in its units, usually metres or feet. Without `crs`
they use the projected system the layer is held in (or else was read in), as Kernel Density
does without a note, and say so, naming it; a layer read in longitude and latitude, or with no
system, gives a raster in the project's coordinate system when it has a projected one (said, as
the Geostatistical Wizard does when Environments sets none), else in degrees, with all three in
degrees.
`crs: "EPSG:4326"` makes it in degrees whatever the layer was read in, as these tools always did
before `crs` was there; so does a layer read in a system that can't hold a raster's cells (a
geocentric one) or that this version can't project to, with a notice saying which. A script
written when these tools worked in degrees is told: the notice names the extent, pixel size or range
it gave, now read in the layer's units, and says when a given extent holds none of the points. Another geographic `crs` is refused, and points the system can't
hold are left out and counted. A raster made in degrees refuses an extent that degrees can't
hold (a latitude past ±90, a longitude past ±360, or more than 360° across), such as one in
metres given without `crs`; the error says to set `crs` to the extent's projected system. The
environment's extent is in longitude and latitude (a layer's or the full extent is converted to
them) and is held to the same limits: Environments refuses four numbers past them; a view
showing the world repeated is taken as the whole world's longitudes when it is wider than a turn,
or cut at ±360 when it is panned past them (the tools compare longitudes without wrapping at
±180, so a view from 170 to 370 holds the features at 170 to 180, not those at -180 to -170); and the
Geostatistical Wizard refuses an extent past them however it was set (one saved in an older
project, for example), asking to set it again. A layer whose coordinates don't match its system,
such as metres read as degrees, can give one too, and its points land in the wrong place wherever
they are converted: fix its system with Define Projection, then set the environment's extent again.
In a raster made in degrees, IDW Interpolation, Ordinary Kriging and the Wizard also refuse points
past a latitude of ±90 or a longitude of ±360, whether an extent is given or the grid is to be made
around the points. The error counts them and names Define Projection, to give
the layer the system its coordinates are in; when only some points are wrong, fix those.

In degrees, no cell of the three is centred past a pole. The box around points at or near one is padded only up to it. A row that would be centred past a pole is left out, and a notice says where the grid starts or stops instead (`dropped.cells`): the last row, when the cell size doesn't divide the latitudes, or the first, when a raster named as the extent reaches half its cell past the north pole. Under a cell size too large for any row to be centred within the poles, as over points spanning less than a cell by the south pole, the grid is one row centred on the pole. A cell size of more than 360°, such as one given in metres, is refused. A grid made in Web Mercator over an extent reaching past 85.05°, a layer's or the environment's, stops there too, and a notice (`dropped.cells`) gives the latitudes asked for and those the grid covers; an extent wholly past that latitude is refused, naming a polar system that holds it.

**Ordinary Kriging** (`kriging`) estimates both a value and its uncertainty. Set `input` and a
numeric `field`, then choose a `model`: **Spherical** (default), **Exponential** or **Gaussian**.
`neighbours` defaults to 12 (minimum 2, capped at 32). Optional `nugget`, `sill` and `range`
override the defaults: zero nugget, the sample variance (1 for near-constant values), and a
third of the extent's diagonal. `range`, `extent` and `pixelSize` are in the units of `crs`, or
in degrees without it (see above); an `extent` naming a layer is taken into them, as for IDW. Points at the same location are averaged; multipoints
contribute their points, while lines and polygons contribute their bounding-box centres. At least
two distinct locations with numeric values are needed. Features with no geometry or no numeric
value, and coordinates that aren't finite numbers, are left out and said, as for IDW
Interpolation. It adds **two separate Float32 GeoTIFF layers**: the prediction, named by
`output`, and `<output>_variance`.

**Clip** (`clip`) keeps the parts of `input` inside the `clip` polygons. In the Tools pane,
choose the polygon layer in **Clip Features** before running. The input stays visible in the
map after the clip. Hide it in the Layers pane to inspect the result on its own.

Clip gives one notice with the count of output polygon features whose total area is less than
one millionth (`1e-6`) of their input feature's area, measured in the overlay plane. These may be slivers along the clip
boundary; they are kept unchanged. Check these features before using the result as a map series
index, where a tiny sliver can make an apparently empty page. A genuine small piece of a very
large input can also trigger this notice. Pieces at or above the ratio give no sliver notice,
and empty intersections are still left out.

Clip writes polygon features with their own vertices where it can, so that a border a clipped
feature shares with a neighbour the clip leaves whole is usually still the neighbour's, vertex for
vertex. A feature it keeps whole (wholly inside a mask and clear of its edges, valid, and of up to
10,000 vertices) is written as the layer has it, its rings only closed and wound as the overlay winds
them; one of several polygons, which are unioned first, gets its vertices back as below. A feature a clip edge crosses is cut by the boolean
overlay, which rounds coordinates to a fine grid (about a billionth of the size of the feature and
its masks together) and leaves out vertices in the middle of straight edges; Clip puts back each of
the feature's vertices the overlay moved by no more than half a step of that grid (a step, for a
feature of several polygons) and, next to those, the ones it left out along the edges it kept. A
vertex put back on a mask's edge can be up to that half step outside the mask, as far as the
overlay's own rounding moves one (a step, for a feature of several polygons). The new vertices, where a clip edge crosses the feature, are where
the overlay put them (unless one is within half a step of one of the feature's own), and a straight
stretch between two of them doesn't get back the vertices left out of it. Where the clip crosses
both neighbours, the vertex where it crosses their border is worked out for each one and can differ
between them by up to a step of the grid. An output feature that putting the vertices back would
leave with a vertex twice in a ring, a ring's area gone or turned over, or (for an output feature of
up to 10,000 vertices in all its parts) anything else Check Geometry would find, is written as the
overlay gave it, and Clip says how many output features were (`changed.overlay-grid`).

**Erase** (`erase`) removes from `input` features (points, lines or polygons) their parts inside
the `erase` polygons. An erase polygon's edge counts as inside it, as for Clip, so a point on the
edge or a stretch of line along it is erased; features left with nothing are left out, and one
no erase polygon overlaps is kept as it is.

**Intersect** (`intersect`) splits `input` features by the polygons of `overlay`: each part of an
input feature inside an overlay polygon becomes a feature with the attributes of both, the input's
first. A parcel crossed by two flood zones gives two features, one for each zone, and a point in two
overlapping polygons gives two. Input features outside every overlay polygon are left out. An
overlay polygon's edge counts as inside it, as for Clip: a point on the edge and a stretch of line
along it are kept, but polygons that only share an edge or a corner, and a line that only touches
one, give nothing. The input can be points, lines or polygons and keeps its geometry type; the
overlay must be polygons. An overlay field whose name the input already has gets a suffix (`id_2`).
Overlapping features within one layer are not split against each other. Like Clip and Erase, the
overlay works on the map's Web Mercator coordinates, so the parts' edges are straight on the map
within ±85.05° (beyond it, see **Near the poles** above).
Selections in both layers are honoured, and a row selected twice is used once, so its parts come out
once. To measure each part, run Calculate Geometry Attributes on the result:

```text
gp.run={"tool":"intersect","params":{"input":"parcels","overlay":"floodplain","output":"parcels_in_floodplain"}}
```

**Identity** (`identity`) takes the same parameters. Each input feature gives its Intersect
features, then its part outside every overlay polygon, with empty overlay attributes. Every parcel
is then in the result, in or out of the floodplain: one no overlay polygon meets, or without
geometry, as it is (Intersect leaves those out). **Union** (`union`) takes two polygon
layers and adds, after Identity's features, each overlay polygon's part outside every input polygon,
with empty input attributes: together the features cover everything either layer covers. Both
follow Intersect's rules for field names, touching parts and selections. Where overlay polygons
overlap each other, an input feature's part in both comes out once for each, and Union adds each
overlay polygon's own remainder, so the overlay's overlap outside the input comes out once for each
too.

**Symmetrical Difference** (`symmetricalDifference`) takes two polygon layers, as Union does, and
keeps only the pieces one layer covers: Union's features without Intersect's. Each input feature's
part outside every overlay polygon comes first, with empty overlay attributes, then each overlay
polygon's part outside every input polygon, with empty input attributes. As in Union, an input
feature without geometry is kept as it is, with empty overlay attributes, so no input row is lost.

**Update** (`update`) replaces part of a polygon layer with another: each `input` polygon's part
outside every `update` polygon keeps its attributes, and each update polygon is then added whole.
The output has the input's fields only. An update polygon's values go into the input's fields of the
same name (matched exactly, else ignoring case; converted to the field's type, so text that isn't a
number becomes empty in a numeric field); the input's other fields are left empty. An input field
that no update field matches exactly, but two match ignoring case, stops the tool rather than pick
one. An input polygon no update polygon overlaps, or one without geometry, is kept as it is. Update
polygons that overlap each other each come out whole, so their overlap comes out twice.

```text
gp.run={"tool":"update","params":{"input":"parcels","update":"resurveyed_parcels"}}
```

**Split** (`split`) clips `input` (points, lines or polygons) by each polygon of `split`, as Clip
does, and adds one layer for each. Give a `field` of the split layer to name the layers by its
values: polygons sharing a value make one layer together, and one without a value is named by its
id. Without a field, each polygon gives a layer named by its id. Names start with `output`, else
the input's name, and an underscore: `roads_North` (a name the map already has gets a number, as
for any new layer). A feature on the edge between two split
polygons goes into both layers. Layers that would be empty are left out. Split stops, before
clipping anything, when there are more than 1,000 split areas (split polygons, or values of the
field), empty ones included. Selections in both layers are honoured.

```text
gp.run={"tool":"split","params":{"input":"roads","split":"districts","field":"name"}}
```

Erase, Intersect, Identity, Union, Symmetrical Difference, Update and Split cut polygons with the
same boolean overlay as Clip, and put back a cut polygon's own vertices in the same way, within half
a step of the overlay's grid (a step, for a feature of several polygons): the border a cut polygon
shares with a neighbour the tool leaves whole is usually still the neighbour's, vertex for vertex.
Where a part borders a polygon the tool writes too, it gets that polygon's vertices back as well,
within a step: Update's input polygon those of the update polygons that cut it, Union's or
Symmetrical Difference's those of the overlay polygons that cut it, and their overlay polygon,
outside the input, those of the input polygons that overlap it; so an input polygon's parts and an
overlay polygon's meet where those vertices are. The borders can still differ in places: where a
mask's edge crosses the feature's, the crossing is as the overlay put it, on each part's own grid,
and a vertex near it can come back on one side and not the other; and where both layers have
vertices of their own along an edge between vertices they share, a part gets one layer's: Update's
rest of an input polygon the update polygon's, which it writes whole, and Union's and Symmetrical
Difference's parts their own. Where borders must match exactly, check them with a topology tool. A
part whose vertices can't be put back is written as the overlay gave it, and the tool says, in one
notice, of how many input (and overlay) features it wrote such a part (`changed.overlay-grid`).
Union and Symmetrical Difference write an overlay polygon of one part that no input polygon
overlaps as the layer has it, as Clip writes a feature it keeps whole.

Clip, Erase, Intersect, Identity and Split cut lines with the same overlay: every line a mask or
overlay polygon meets goes through it, even one wholly inside, and gets its own vertices back in the
same way, within half a step on each axis, so an end it shares with another line still meets it. A
vertex put back next to a polygon's edge can be up to that far on the other side of it: outside a
mask whose inside is kept, inside an erase or overlay polygon whose outside is kept. A line's part
in which putting its vertices back would leave a stretch with a single vertex is written as the
overlay gave it, all its stretches, and the tool says of how many line features it did that
(`changed.overlay-grid`).

Clip, Erase, Intersect, Identity, Union, Symmetrical Difference, Update and Split leave out a
feature of the clip, erase, overlay, update or split layer with no polygon, and say how many: one
without geometry, a point or line in the polygon layer (as Minimum Bounding Geometry's flat hulls
are), an empty polygon, or one with a coordinate that isn't a number. Clip also leaves out a mask
whose polygons, unioned, have no area, and the others a feature of several parts that, unioned, come
to nothing (Update writes it as it is), saying how many. Union, Symmetrical Difference and Update
can write rows of the overlay or update layer's own: Update writes every usable feature, and Union
and Symmetrical Difference write its part outside the input (Union also joins overlapping parts to
input rows). A feature left out there for having no polygon or no area therefore has attributes that
appear nowhere in the output, so the notice is `dropped.feature`. Clip, Erase, Split, Intersect and
Identity never write a row of the overlay or mask layer's own. Such a feature only cuts or adds
attributes where it overlaps the input, and one with no polygon or no area gives them nothing to cut
or join, so their output is the same and the notice is plain.
An input polygon with a coordinate that isn't a number is left out by Clip, Intersect and Split and
kept uncut by the others, and a line is broken at one; each is said, with how many. Clip also says
how many input features it leaves out for having no geometry, or an empty one. When none of the
features of that layer is left, Clip, Intersect and Split, whose result would be empty, stop with an
error. In all of them, a feature selected twice in that layer is used once.

**Near** (`near`) copies `input` and adds, for each feature, the nearest feature of `near`: its OID
as the attribute table shows it (`near_fid`), the distance to it (`near_dist`, in `units`,
Kilometers by default) and the point on it nearest the input feature (`near_x` and `near_y`, in
longitude from −180° up to 180° and latitude; for an input in a projected system, its x and y,
measured flat there, see above). Distances are measured as Spatial Join's **Closest** measures them:
on the ground (flat, for an input in a projected system), between the features' nearest points, and
zero for features that intersect, whose point is one they share. The point is found as the distance
is, in a plane centred between the features, so on a long edge it can sit off the geodesic by up to
about 0.01 % of the distance (5 m at 50 km). A `distance` limits how far it looks; features with
nothing that near, or without geometry, get empty values. Of equally near features, the first in the
near layer wins. With the same layer as both, each feature's nearest is another feature, not itself.
A field name the input already has gets a suffix (`near_dist_2`). Selections in both layers are
honoured:

```text
gp.run={"tool":"near","params":{"input":"addresses","near":"hydrants","units":"Feet"}}
```

**Spatial Join** (`spatialJoin`, also `gp.spatialJoin`) copies attributes from `join` features
to `target` features. Layers may have different source coordinate systems: their geometry is
converted for the join into the target's system when that is a projected one (see above), else
to longitude/latitude. `match` is one of:

- **Intersects** (default), **Contains** (target contains join) or **Within** (target lies within
  join).
- **Have their center in**: the join features holding the target's interior point, the point
  Feature To Point gives. A parcel a zone boundary crosses goes with the zone its point falls in.
- **Largest overlap**: the one join polygon covering most of the target, by ground area for a
  polygon target and ground length for a line. Polygons that only touch don't overlap. Equal
  overlaps keep the join layer's order.
- **Closest**: the one nearest join feature. A `distance` (in `units`, as for Buffer; Kilometers
  by default) limits how far it looks, leaving targets with nothing that near unmatched; without
  one, every target gets its nearest feature. Ties keep the join layer's order.
- **Within a distance**: every join feature within `distance` (required), nearest first.

Distances are on the ground (the WGS 84 ellipsoid, as for Buffer; flat, for a target layer in a
projected system, see above), between the features' nearest points (edges and vertices alike), and
are zero for features that intersect. `distanceField` names a field added for the distance to the
joined feature, in `units`; it applies to **Closest** and **Within a distance** only, as `distance`
does, and the Tools pane shows them only for those.

**Join one to one** (the default `operation`) copies the first matching feature's attributes;
**Join one to many** makes a row for each match. Both add `join_count`, the total matches for
that target (one at most for Largest overlap and Closest), and prefix joined fields with `join_`
(change `prefix` to override it). `keepAll` defaults to **Keep all**, leaving unmatched joined
values null; choose **Keep only matching** to drop those targets. Selections in both layers are
honoured.

`fields` lists the join fields to add, in the order given, such as `["name"]` or `"name"` for
one; left out or empty, every join field is added. When fields are listed, a field with a merge
rule must be one of them. With an empty `prefix`, a joined field named like a target field gets a
suffix (`scalerank_2`), so listing only the fields you need can also avoid those. In the Tools
pane, use **Add field** under **Fields to Add**.

In a one-to-one join, `merge` combines the values of all the matches instead of taking the
first: a list such as `[{"field": "units", "rule": "sum"}, {"field": "name", "rule": "join",
"delimiter": "; "}]` naming join fields. The rules are `first` (the default for fields without a
rule), `last`, `sum` and `mean` (numeric fields), `min` and `max` (numbers or text), `count` (the
matches with a value) and `join` (the values as text, separated by `delimiter`, `, ` by default).
Every rule but `first` and `last` skips empty values. A target without matches gets empty
values, except a `count` of 0. `mean` writes a decimal field, `count` a whole number and `join`
text. The `sum` of a whole-number field adds its whole numbers exactly, and is empty when too
large for a 64-bit integer; the tool says how many sums were left empty, and in which fields. A
decimal with a fraction, or a number past that range, isn't a whole number the field holds: the sum
leaves it out. The other numeric rules leave out a number too large for a decimal (text such as
`1e309`). The tool says how many matched numbers were left out, and in which fields. Whole numbers written as text count as the
numbers they are, however they are written (`12`, `12.0`, `1.2e1`). `min`
and `max` compare whole numbers exactly, past 2^53 (9,007,199,254,740,992) too, where their decimals
can be equal. The `mean` of whole numbers comes from their exact sum; a mean that is a whole number
past 2^53, which a decimal can't hold, is rounded, and the tool says how many were. For example, the
total units permitted in each district:

```text
gp.run={"tool":"spatialJoin","params":{"target":"districts","join":"permits","merge":[{"field":"units","rule":"sum"}]}}
```

In the Tools pane, use **Add rule** under **Merge Rules**, pick a field from Join Features
and its rule, and set **Delimiter** for `join`. Use **Move up**, **Move down** and **Remove** to
manage the list. Fields without a rule keep the first match.

**Join Field** (`joinField`) performs a one-off non-spatial attribute join,
copying fields from a source table or layer (`joinTable`, specified by name or numeric table ID)
into a `target` table or layer based on matching key values:

- **Key fields:** `targetField` (aliases: `target_field`, `key`) names the key field in the target.
  `joinField` (aliases: `join_field`) names the matching key in the source table; when omitted, empty,
  or whitespace-only, it defaults to `targetField`. Numeric keys match across integer and floating-point
  types when whole numbers (e.g. `10` matches `10.0`), while non-finite floats (`NaN`, infinity) and
  nulls never match. A text key matches an integer key when the text is the number written out in
  full (`"47157000100"` matches `47157000100`), so an all-digit ID typed as a number in one table and
  as text in the other (Census GEOIDs, FIPS codes, ZIP codes) joins when the codes match exactly as
  written. Leading zeros stay meaningful: a number that lost its zero (`1001` for `"01001"`) leaves its
  record unmatched, and a warning says how many records missed this way, with the first pair. A date
  key matches a text key holding its ISO 8601 text (`2026-03-05`), and a date-time key the text
  as RustGIS writes it (`2026-03-05T14:30:00`, or `2026-03-05T14:30:00+02:00` with its offset). Two
  date-time keys match by instant, so the same moment at different offsets matches. Other
  incompatible key data types (e.g. text vs floating point or boolean) are rejected, and the message
  suggests converting one key with Add Field and Calculate Field.
- **Transferred fields:** `fields` selects specific source fields to transfer (a comma-separated list
  or a JSON array of strings, e.g. `["tax_rate", "zone_code"]`; non-string and non-array types are rejected). Repeated
  field names are deduplicated in order. When omitted or passed as a blank string (`""`), every source field except
  the join key is transferred; passing an explicitly empty array (`[]`) or an array of blank strings transfers zero fields.
  Transferred fields preserve their original source display aliases (retained without technical prefixes) and field types.
- **Prefix and collision handling:** `prefix` prepends text to all transferred field names. When a
  transferred field name conflicts with an existing target field, an incremental suffix is added
  (`name_2`, `name_3`) to maintain schema uniqueness without overwriting existing data.
- **Duplicate keys:** `duplicates` (`duplicateStrategy`) determines what happens when multiple source
  rows share the same join key: **First** (default: uses the first matching source record), **Last**
  (uses the last matching source record), or **Error** (fails the operation and reports the duplicate key).
- **Selections and streamed inputs:** selections on the target layer or source table are honoured;
  when a target selection is active, the output contains the selected target rows, while unselected
  datasets are processed in full. Streamed layers that are only partially loaded in the view window are
  rejected with a clear message (`the target layer is streamed; load all features first`) so incomplete
  results are never committed as a whole layer. Rows with attribute counts exceeding the schema definition
  are rejected with a clear error rather than silently truncated. Unmatched target records receive null values.
- **Unmatched keys and near misses:** matching stays exact, and the notes say what did not match.
  One line names the target records with no match, and one the join-table rows that matched no
  target, each with its first 10 keys (an empty key shows as `(empty)`) and `… and N more`. A third
  line lists up to 10 pairs of unmatched text keys, one from each side, that would match if edge
  spaces, upper/lower case or Unicode composition were ignored (`'Delta ' ~ 'Delta' (trailing space)`),
  so a name that looks the same in both tables but does not join can be fixed.

```text
gp.run={"tool":"joinField","params":{"target":"parcels","targetField":"owner_id","joinTable":"owners","fields":["name","phone"],"duplicates":"First"}}
```

**Set Values To Null** (`setValuesToNull`) copies a layer or standalone table with the numbers that
stand for a missing value, such as -99997, made null, so means, sums and class breaks leave them
out. `values` gives them: a number, text with numbers separated by commas (`"-99997, -99995"`) or a
list, up to 100. A whole number past 2^53 (about 9 quadrillion) is matched exactly when given as
text or as a JSON integer, and a decimal field matches it only where it holds that very number. A
JSON number written with a point or an exponent, or one outside the 64-bit integer range, is rounded
to a double before the tool reads it, so it can match a neighbouring number. `fields` names the
numeric fields to change (a name or a list); without it, every numeric field changes. With a
selection, the output holds the selected features, and with a **Definition Query** those the query
keeps. The message says how many values became null, gives the count for each of the first five
fields changed and says how many more changed. The input stays as it was: a standalone table's
output can't take the table's own name. For one column of a layer you want to change in place, use
Calculate Field with `nullif(population, -99997)`.

```text
gp.run={"tool":"setValuesToNull","params":{"input":"areas","values":"-99997, -99995"}}
```

**Summary Statistics** (`summaryStatistics`) makes a standalone table of statistics: one row for
the whole table (none for an empty one), or one for each combination of values of the `case`
fields (one field, or several as a list such as `["county", "year"]`). Rows are sorted by those
values; records with no value form a group of their own, first. Statistics follow record order
(`FIRST`, `LAST`, `CONCATENATE`) and use only the selected records when the table has a
selection. Each row has the case fields, then `FREQUENCY` (the group's records), then a field
`<STAT>_<field>` for each statistic asked for. With case fields, no statistics and no
Statistics Field, each row holds only the case fields and `FREQUENCY`: a count of records by
group. Name the statistics in `statistics`, a list of up to 256 (field, statistic) pairs in the
order the fields should appear:

```text
gp.run={"tool":"summaryStatistics","params":{"input":"parcels","case":["county","year"],"statistics":[{"field":"income","statistic":"MEAN"},{"field":"income","statistic":"MEDIAN"},{"field":"zoning","statistic":"MODE"}]}}
```

In the Tools pane, use **Add statistic** to pick each field and statistic. The statistic picker
offers the operations supported by that field's type, including percentiles `P1` through `P99`
for numeric fields. Use **Add field** under **Case Fields** to group by several fields. Move
entries up or down to choose their output order, or remove them. Leaving Statistics empty keeps
the single **Statistics Field** shortcut. These lists are also available in Model Designer; for an
input produced by another tool, type its field names before running the model.

| Statistic | What it is |
| --- | --- |
| `COUNT` | Values that aren't empty |
| `SUM`, `MEAN`, `MIN`, `MAX` | The usual; `MIN` and `MAX` of text compare by character code, so ISO dates order as dates |
| `RANGE` | `MAX` − `MIN` |
| `STD`, `VARIANCE` | Population standard deviation and variance (divided by the count) |
| `MEDIAN` | The middle value; for an even count, the mean of the middle two |
| `P1` to `P99` | Percentiles, interpolated linearly between ranks (as a spreadsheet's `PERCENTILE.INC`), so `P50` is the median |
| `IQR` | `P75` − `P25` |
| `CV` | Coefficient of variation, `STD` / `MEAN`; empty when the mean is 0 |
| `MODE`, `MINORITY` | The most and least common value; on a tie, the lowest |
| `UNIQUE` | The number of distinct values |
| `FIRST`, `LAST` | The first and last value, in record order |
| `CONCATENATE` | The values in record order, joined by `separator` (`, ` by default; 256 bytes at most) |
| `NULLS` | Records with no value |

Every statistic but `NULLS` leaves out empty values. A text field takes `COUNT`, `MIN`, `MAX`,
`FIRST`, `LAST`, `UNIQUE`, `CONCATENATE`, `MODE`, `MINORITY` and `NULLS`; the rest need a numeric
field. A date or date-time field takes the same ones as text; its `MIN`, `MAX`, `FIRST`, `LAST`,
`MODE` and `MINORITY` are dates, with `MIN` and `MAX` by instant. A group with no values gets empty statistics, except a `COUNT` and `UNIQUE` of 0 (its
`NULLS` is its `FREQUENCY`). Two output fields can't share a name, so a case field can't be called
`FREQUENCY` or `<STAT>_<field>` for a statistic asked for. Counts are whole numbers, `CONCATENATE`
and the statistics of a text field are text, and the others are decimal. A decimal holds whole
numbers exactly only up to 2^53 (9,007,199,254,740,992): a statistic that should be a whole number
past it (a `SUM`, `RANGE` or evenly dividing `MEAN` of whole numbers, the `MIN`, `MAX`, `FIRST`,
`LAST`, `MODE` or `MINORITY` picked, or a whole `MEDIAN`, percentile or `IQR`) is rounded, and the
tool says how many results were rounded and in which fields. The whole numbers are an Integer
field's values and whole numbers written as text in a numeric field, which these checks and
`UNIQUE`, `MODE`, `MINORITY` and `CONCATENATE` take exactly up to the 64-bit integer range. A
longer one written in digits is read as a decimal, and its statistics aren't checked: the tool
says how many such values it read and in which fields, as statistics of them may be rounded. A
number written with a decimal point or an exponent (`6.02e23`) asks for a decimal and gets no
notice. A Double field's values are decimals already, rounded as decimal arithmetic rounds, and
get no notice. Without `statistics`, `field` gives that field's `COUNT`, `SUM`, `MEAN`, `MIN`,
`MAX` and `STD`, reading its values as numbers.

Numeric sentinels are real values to these statistics: for example, a FEMA vector field's
`STATIC_BFE = -9999` is included in `MEAN`, `MIN` and `COUNT`, not treated as empty. Check the
dataset's field definitions and exclude its sentinel first: set a **Definition Query** such as
`STATIC_BFE IS NOT NULL AND STATIC_BFE <> -9999` before running Summary Statistics. That leaves out
the whole row. To leave out only the value, clear that query (the tool reads only the rows a query
keeps), run **Set Values To Null** (`setValuesToNull`) with `"values": -9999` and
`"fields": "STATIC_BFE"`, and run the statistics on its output.

**Count records by month.** To count permits by issue month, start with `issue_date` as a Date/Date-time field or ISO text
(`YYYY-MM-DD`, optionally followed by a time). Convert other date spellings, such as
`6/23/2021 5:00:00 AM`, with **Convert Field** first ([date formats](#the-attribute-table)).

1. Clear any selection and definition query to include all records. Add a **Text** field named
   `issue_month`, turn editing on, and use **Calculate Field** with `substr(issue_date, 1, 7)`.
   A date such as `2026-03-05` becomes `2026-03`, keeping different years separate.
2. Run **Summary Statistics** on the permits, with **Case Fields** = `issue_month`, no
   statistics and **Statistics Field** left empty.
3. Read `FREQUENCY` as the number of permits per month. A null date and an empty-text date form
   separate groups with null and empty-text keys; if both forms occur, there are two groups. The
   output contains months present in the data; it does not fill in missing months with zero.

**Minimum Bounding Geometry** (`convexHull`) encloses each feature in its convex hull (Group
Option `None`), or all of them in one (`All`, with `count`, the features it enclosed). It passes
over a vertex with a coordinate missing or infinite, or so far out the hull can't take it (past
about 9 million degrees), and skips a feature without geometry or with no point left to enclose,
writing no hull for it; if every feature is skipped, it is an error. A latitude past a pole is
taken as that pole. A hull with no area is written as what it is: a point for points in one place,
or the line between the two farthest apart for points on one straight line on the map. The layer is
a point or line layer when every hull is one, and the tool says so; otherwise it's a polygon layer
holding any points and lines among its polygons. Dissolve leaves those out, saying how many; so
do Clip and the overlay tools when the layer is their mask or overlay; a Shapefile export leaves
them out, saying how many; and a GeoPackage export keeps them in a column that holds any kind of
geometry. The tool says how many hulls have no area.

**Feature To Point** (`featureToPoint`) creates a point for each feature of `input`, keeping its
attributes. When `input` is held in a projected system other than a world projection (see *Which
coordinate system a tool works in* above), the output stays in that system; otherwise the tool
works in longitude/latitude and the output is held in the project's coordinate system when one is
set (other than a geocentric one), falling back to longitude/latitude with a notice if it cannot be
held there. `location` chooses where each point goes:

- `inside` (default): a point guaranteed to lie inside each polygon (or a line or multipoint's label
  point).
- `centroid`: the area-weighted centroid of a polygon or multipolygon, the length-weighted centroid
  of a line or multiline, and the mean of a multipoint, computed in the layer's own coordinates
  when it is held in a projected system other than a world projection, and in the analysis plane
  (Web Mercator metres) otherwise. When a polygon's centroid falls outside it (for instance a
  crescent, U shape, or polygon with a central hole), the point is kept where it is and the run
  reports how many centroids fell outside their polygons.

A feature for which no finite point can be computed (for instance an empty geometry or non-finite
coordinates) is written without geometry and reported with a `dropped.geometry` notice.

```text
gp.run={"tool":"featureToPoint","params":{"input":"Parcels","location":"centroid","output":"parcel_centroids"}}
```

**Dissolve** (`dissolve`) merges polygons or lines sharing a value of `field` into one feature for
each value, or all of them into one without a field; point layers and tables are refused. Each
feature has the value and `count`, the features merged; records with no value form a feature of
their own. A feature with no polygon (in a polygon layer) or no line (in a line layer) — no
geometry, an empty shape, a non-finite coordinate, or another geometry type — is left out, with its
values, and the tool says how many; if none remains, it is an error.

Dissolve keeps the grouping field's name. Choose a field other than `count`, or `length_km` on
lines, ignoring ASCII case, so each output column has a distinct name.

For line layers, Dissolve also:

- **Counts repeated segments once:** exact copies, reversed copies, and collinear partial overlaps
  within a group are split where they overlap so each covered stretch is kept once, and the notice
  reports how much geodesic length was dropped as repeated.
- **Adds `length_km`:** the geodesic length of each dissolved feature on the WGS 84 ellipsoid,
  measured as Calculate Geometry does, placed after `count`.
- **Takes `unsplit`** (`false` by default, lines only): `false` keeps one multipart feature per
  group; `true` joins touching parts of each group at degree-two endpoints into longer lines,
  leaving branches separate. Passing `unsplit: true` on a polygon layer is ignored with a notice.

**Summarize Within**
(`countPoints`) summarizes points, lines or polygons (`points`) inside each polygon of `polygons`
(non-polygon zone layers are refused; a layer with no geometry at all is taken and meets nothing):

- **Points** add `point_count`, the points inside each polygon or on its edge; a point where
  polygons overlap counts in each of them.
- **Lines** add `line_count` and geodesic length inside each polygon in `length_<unit>` (`lengthUnit`:
  `m`, `km`, `ft` or `mi`; default `km`).
- **Polygons** add `polygon_count` and geodesic area inside each polygon in `area_<unit>` (`areaUnit`:
  `m2`, `km2`, `ha`, `ac`, `ft2` or `mi2`; default `km2`).

Lengths and areas are summed feature by feature: where two summary lines or polygons overlap inside
a zone, the overlap counts once for each of them, as each one's share of a `SUM` does, so `area_<unit>`
can be more than the zone's own area. To measure the area the summary polygons cover once, dissolve
them first. A line not split at the antimeridian has its share taken the long way round, as the map
draws it, and the tool says so ([`approximated.overlay-share`](loss-codes.md#approximated.overlay-share)).
A feature's share of a zone, which weights `SUM`, is measured as the overlay cuts it: a polygon's
by its area with edges straight on the map, as in Tabulate Intersection, and a line's by its length
on the ground along its segments as the map draws them, so the zones that divide a feature share
out its value once. `area_<unit>` and `length_<unit>` measure each part on the ground between its
vertices, as Calculate Geometry does, so for a feature with long east-west edges a zone's share
can differ from its part of the feature's ground area or length.

A feature in the summary layer with no geometry, coordinates that aren't finite (for points, none
that is), no length or area, or a geometry of another kind (read from a file of mixed geometries) is left out, with its values,
and the tool says how many. A zone with no geometry, or a point or line, holds no feature: with
`keepAll: true` (the default) it keeps a count of 0 and area/length of 0, and the tool says how
many such zones there are; `keepAll: false` drops zones that meet no summary feature. Give
`groupField` (a field or list of fields of the summary features) to also produce a standalone table
`<output>_Groups` with one row per `(zone_row, group value)` pair holding its count and, for lines
or polygons, its geodesic length or area. `zone_row` is the zone's row in the input polygon layer,
counted from 0, also with `keepAll: false`, which leaves rows out of the output layer.

Both tools take `statistics` to add summary fields: the list Summary Statistics takes, with the
same statistics, rules for text fields, empty values and output types (above), and `separator`
for `CONCATENATE`. Each pair adds a field `<STAT>_<field>` after the tool's own fields:

```text
gp.run={"tool":"dissolve","params":{"input":"parcels","field":"county","statistics":[{"field":"pop","statistic":"SUM"},{"field":"owner","statistic":"FIRST"}]}}
gp.run={"tool":"countPoints","params":{"polygons":"districts","points":"schools","statistics":[{"field":"pupils","statistic":"MEAN"}]}}
gp.run={"tool":"countPoints","params":{"polygons":"zones","points":"lakes","areaUnit":"km2","statistics":[{"field":"capacity","statistic":"SUM"}],"groupField":"kind"}}
```

The first adds `SUM_pop` and `FIRST_owner` after `county` and `count` (and `length_km` on line
layers); the second adds `MEAN_pupils` after the districts' fields and `point_count`; the third adds
`polygon_count`, `area_km2` and `SUM_capacity`, plus a `zones_Summarize_Groups` table grouped by
`kind`. Dissolve's statistics are of the input's fields, over exactly the records merged into each
feature: a record without a polygon or line is left out of them, as it is of `count`. On line layers,
statistics run over all merged records (so `SUM` of a length field still counts repeated segments — the notice says
so; use `length_km` for the dissolved length). Summarize Within's are of the summary
layer's fields, over the features counted in each zone; for line and polygon summary features,
`weighted` (default `true`) shares `SUM` by the fraction of each feature's length or area inside the
zone and weights `MEAN` by the length or area inside, while other statistics stay unweighted. Set
`weighted: false` to use each feature's whole value in every zone it meets (the tool emits a notice
saying so); for point input, `weighted: false` is ignored with a notice. A polygon with no features
(or no geometry) gets a `COUNT`, `UNIQUE` and `NULLS` of 0 and empty other statistics. Both use
only the selected records or summary features when there is a selection, taken in record order for
`FIRST`, `LAST` and `CONCATENATE`. A summary field can't share a name, in any case, with another
output field: Dissolve's dissolve field, `count`, `length_km` (on lines), a field of Summarize
Within's polygons (or its count and area/length fields), or another summary field. Summarize
Within's own count and area/length fields (`point_count`, `line_count`, `polygon_count`,
`length_<unit>`, `area_<unit>`) get a `_2`, `_3`, … suffix when `polygons` already has a field of
that name, keeping the existing field and noting the rename in the result. In the Tools pane, use
**Add statistic** as in Summary Statistics. Without `statistics`, neither tool adds summary fields.

**Pivot Table** (`pivotTable`) turns the values of one field into fields of their own. It makes a
standalone table with a row for each combination of values of the row `fields` (one field, or
several as a list); with no row fields there is one row for the whole table, or none for an empty
table. Then it adds a field for each value of the `pivot` field, sorted by value. Each cell holds
the `value` field's value for that row and pivot value, or is empty when no record has them. A
table with a record per county and year becomes one with a row per county and a field per year:

```text
gp.run={"tool":"pivotTable","params":{"input":"incomes","fields":"county","pivot":"year","value":"income"}}
```

| county | year2020 | year2021 | year2022 |
| --- | --- | --- | --- |
| A | 10 | 11 | |
| B | 20 | | 22 |

Use **Add field** under **Row Fields** in the Tools pane or Model Designer to choose several row
fields and order them with **Move up** and **Move down**.

Without `statistic`, each row and pivot value can have one record at most; the tool names the
first pair with more, and the cells keep the value field's type. Give a `statistic` to combine the
records instead, such as the mean income by county and year from a table of households. It
takes any statistic from Summary Statistics (above), with the same rules for text fields, empty
values, output types and whole numbers past 2^53: the tool says how many cells were rounded and in
which pivot fields. `separator` joins `CONCATENATE`'s values. A cell with no records is
empty even for `COUNT`, which tells it apart from records that have no value (a `COUNT` of 0):

```text
gp.run={"tool":"pivotTable","params":{"input":"households","fields":"county","pivot":"year","value":"income","statistic":"MEAN"}}
```

Field names come from the pivot values. A number, or true and false, follows the pivot field's name
(`year2020`, `rate2_5` for 2.5, `temp_3` for −3). Text keeps its letters, digits and underscores,
each run of other characters becoming one underscore (none right after an underscore) and
underscores at its ends dropped (`North east` and `North_-east` give `North_east`), and follows the
field's name when it would start with a digit or have nothing left. At most 64 characters of a
value are kept; a name already taken, ignoring case, gets `_2`, `_3` and so on in the order of the
pivot values. A record with no pivot value (or a number that isn't one, NaN) is an error: fill
those in, or select the other records. The pivot field can have at most 1,000 values, and the table
at most 10 million cells. Only selected records are used when the table has a selection, and the
output is named `<input>_Pivot` unless `output` names it.

The AI Assistant uses Pivot Table for questions such as "mean household income by county and year":
it runs the tool with `county` as the row field, `year` as the pivot field and `MEAN`, then reads
the table it names with `read_features`, a row per county.

**Tabulate Intersection** (`tabulateIntersection`) measures how much of each zone each class of
polygons covers, and shares the classes' totals out to the zones by area. Both layers are polygon
layers. Zone features sharing the values of the `zoneFields` (one field, or several as a list) make
one zone. Zone Fields is optional: when empty, each zone feature is a separate zone, with its
zero-based input row in an integer `zone_row` field. These zones stay in input row order; selecting
features keeps their original row numbers. Class features sharing the values of the `classFields`
make one class; with no class fields, all the class features are one class. The tool makes a
standalone table with a row for each zone and class that overlap (pairs that only touch get none), sorted by the zone fields' values,
then the class fields', with empty values first, as Summary Statistics sorts its rows:

| Field | Holds |
| --- | --- |
| The zone fields, or `zone_row` | The zone's values, or the zero-based input row when no zone fields are given |
| The class fields | The class's values |
| `area_<unit>` (`area_km2` by default) | The ground area of the class in the zone, in the chosen unit, where class features overlap each other counted once |
| `percentage` | The class's area in the zone as a percentage of the zone's area, both measured as the map draws them (below; empty for a zone with no area) |
| Each of `sumFields` | The sum, over the class's features, of the field's value times the part of the feature's area inside the zone |

A field name already used in the table, ignoring case, gets `_2` (`_3` and so on), as when a
class field and a zone field are both called `name`.

The sum fields share a total out by area, as for population counted by census block and wanted by
school district: a block half inside a district gives it half its population. They must be numeric,
and can't also be class fields. Zones that overlap each other each get their share, so a value can
be shared out more than once; the value of a feature's part outside every zone isn't shared out.

The optional `areaUnit` uses the same unit keys as Calculate Geometry and `area()`: `m2` (square
metres), `km2` (square kilometres, the default), `ha` (hectares), `ac` (acres), `ft2` (square feet)
and `mi2` (square miles). It changes the area values and field name, for example `area_ac` for
acres; percentages and sum shares stay the same. Existing calls keep `area_km2` and its values.

Turn on **Include Empty Zones** (`includeEmptyZones: true`) to keep one row for each polygon
zone with no class overlap, including when the class layer is empty. The class fields are blank,
and the area, percentage and sum fields are zero. Zones with overlaps keep their usual rows.
The option is off by default, so the tool omits zones with no overlap and reports how many it omitted.

The area is measured on the ellipsoid, as Calculate Geometry Attributes measures it. The
percentages and shares compare areas measured on a sphere with each edge as the map draws it (a
straight line on the map), the lines the tool cuts along, so the shares of a feature that zones
cover without overlapping each other add up to its whole value, up to the overlay's rounding of the
cut. The overlay rounds coordinates to a grid (the size of the zones near a feature over about a
billion), so a part that leaves nothing outside its zone wider than that grid is the whole feature,
and only parts outside every zone wider than the grid are reported. A feature so narrow next to its
zones that the rounding can move its area by more than 1% is measured only roughly, unless it lies
wholly inside a zone, and the tool says how many there are. The percentages of classes that overlap
each other can add up to more than 100. Like the other overlay tools, it works on the map's
coordinates carried on past 85.05° to the poles (see **Near the poles** above), so polygons there
keep their area. Near a pole an edge along a parallel runs far from the shortest way between its
ends, which `area_km2` follows, so the two measures can differ widely: for a quarter cap from 88°N
to the pole, written with one edge along 88°N, `area_km2` is about 64% of the area its
percentage is taken from. Add vertices along such edges to bring them together.

The tool says how many zone and class features have no polygon (no geometry, an empty one, a line or
point, or a ring collapsed to no area; they are left out), how many cross the antimeridian without
being split there (the map, and with it the percentages and shares, takes them the long way round,
while area_km2 takes their ground shape), how many have an edge beyond 85.05° running east or west
(their percentages and shares follow the analysis plane, which takes such an edge straight in
longitude and latitude, not clamped as the Web Mercator map draws it, so they and area_km2 can
differ widely, as above), how many class features have no value in a sum field (they add nothing
to its shares) and, with sum fields, how many class features lie partly or wholly outside the
zones. Only selected features are used when a layer has a selection. The table is named
`<zones>_Tabulate` unless `output` names it.

```text
gp.run={"tool":"tabulateIntersection","params":{"zones":"districts","zoneFields":"district","classes":"blocks","sumFields":["population"]}}
gp.run={"tool":"tabulateIntersection","params":{"zones":"counties","zoneFields":"county","classes":"landcover","classFields":"class","includeEmptyZones":true}}
gp.run={"tool":"tabulateIntersection","params":{"zones":"parcels","classes":"floodplain","areaUnit":"ac"}}
```

<figure markdown="span">
  ![Tissot's indicatrix on the Robinson projection: circles of 800 km every 30°, stretched and sheared toward the poles](https://assets.rustgis.app/images/tissot.webp)
  <figcaption>Tissot's indicatrix on Robinson: equal circles, stretched and sheared by the projection.</figcaption>
</figure>

**Tissot's Indicatrix** shows what the map's projection does to the Earth. It draws the same small circle repeated over a grid: by default circles of 500 km radius every 30° over the whole world. With **Area: Map Extent** it fills the view instead (the whole Earth on the globe), for a country or a state with a smaller spacing and radius.

- **The circles are geodesic,** in longitude/latitude. The map draws each one as the ellipse its projection makes of it, and redraws them when you change the projection: growing circles in Web Mercator, flattened ellipses of equal area in Mollweide.
- **On a flat map, each circle also records Tissot's parameters at its centre** for the projection the map had when the tool ran:
    - `h` and `k`: scale along the meridian and the parallel;
    - `a` and `b`: the ellipse's semi-axes;
    - `area_scale`: `a·b`, which is 1 on an equal-area projection;
    - `max_angle`: the largest angular distortion ω in degrees, 0 on a conformal projection.

    They are measured against the WGS 84 ellipsoid. For a world projection the map draws on a sphere (Mollweide, Robinson…), they can be off by a few tenths of a percent.
- **Making a distortion map:** color the circles by `area_scale` or `max_angle`.

**Generate Tessellation** and **Aggregate Points to Grid** build a discrete global grid, or count
points by its cells, in one of four grid systems chosen with **System**, so the same place can be
compared in several grids. System is **A5** unless another is chosen; the tools were A5 Grid and
Aggregate Points to A5 before they took a system, and keep their ids (`a5Grid`, `a5Aggregate`),
so a model or script saved before gets A5, as it did. A project, model or web tool that saves a
run in another system can't be opened in a release before this one, which would make A5 cells
instead.

| System | Cells | Resolutions | Id field |
|---|---|---|---|
| **A5** (Felix Palmer, [a5geo.org](https://a5geo.org)) | pentagons that all have the same area at a resolution, so a count per cell is already a density | 0–30, each step a quarter: 5 is about 33,000 km², 9 about 130 km², 12 about 2 km² | `a5`, the cell's 64-bit id in hex, as other A5 tools read it (DuckDB, PostgreSQL, Python's `pya5`, R) |
| **H3** (Uber) | hexagons (and twelve pentagons a resolution), whose areas vary by about two to one | 0–15, each about a seventh of the one before: 5 is about 250 km², 9 about 0.1 km² | `h3`, H3's own hex text (`8966…fff`), as DuckDB, PostgreSQL and Python's `h3` read it |
| **S2** (Google) | quadrilaterals from the faces of a cube | 0–30, each a quarter: 10 is about 80 km², 14 about 0.3 km² | `s2`, the cell's S2 token |
| **Hexagon** | flat hexagons on the map's projection | 0–24, each a quarter; a cell at a resolution has an A5 cell's area there on the map's plane | `hex`, its axial coordinates `q,r` |

- **Generate Tessellation** makes the cells at a resolution over the map's extent, an input
  layer's polygons (or the extent of its points and lines), or the whole world. **Cells:
  Overlapping** covers the area without gaps (H3, by its own rule, also keeps a cell that only
  touches the area's outline); **Center** keeps the cells whose centre is inside. A polygon part
  with no usable outline (fewer than three corners, for example, or a corner past a pole), a point
  or line whose vertices aren't numbers, are past a pole or are past ±180° longitude, and a cell
  that can't be drawn are left out, and counted in a notice (`dropped.geometry`). So is a line or
  multipoint with only some such vertices: the area is taken from its other vertices. A hole with
  no usable outline is left out, so the area inside it is covered too, and counted in another
  (`dropped.ring`). A feature with no geometry or an empty one has nothing to cover, and is counted
  in a plain notice.
- **Aggregate Points to Grid** counts a point layer's points (its selection, when there is one) by
  the cell holding them, and keeps only the cells that hold any. It adds `count` and
  `density_per_km2` (by that cell's area, since H3, S2 and hexagon cells differ in size), and a
  numeric field's `_sum` and `_mean`, where a feature's value counts once in each cell (a
  multipoint's, however many of its points fall there). Features with no point to count (no
  geometry, an empty one, or a line or polygon) are left out and counted in a notice
  (`dropped.feature`); points with no usable position, and the points of a cell that can't be
  drawn, are counted in another (`dropped.geometry`). In the same system and resolution the two
  tools give the same ids, so their layers join on the id field.
- **Every layer** writes the cell's id, `resolution` and `area_km2`, the cell's own area on the
  ground, measured on the authalic sphere (the one with the WGS 84 ellipsoid's total area), so it
  differs from the ellipsoid's by under 1%. A cell across the antimeridian, or round a pole, is split at ±180° into two parts of one
  polygon, each within −180° to 180°.
- **The hexagon grid** is laid on the active map's projection (Web Mercator when the map is a
  globe), anchored at that projection's origin rather than at a layer's corner, so a place falls in
  the same cell whatever layer or extent it's gridded with. Its ids only mean something in that
  projection, which the `plane` field names. In a projection local to the area (a national or UTM
  system), every cell has about the same area on the ground; in Web Mercator, cells shrink on the
  ground away from the equator, and stop at 85.05° north and south: Generate Tessellation cuts an
  area past it there and says so in a notice (`dropped.cells`), and Aggregate Points to Grid leaves
  a point past it out and counts it in its notice. A cell whose corners the
  projection can't take back to longitudes and latitudes is left out, and counted too.
- **Limits:** a run makes at most 200,000 cells, and one whose area would need far more is refused
  before it's covered, with the count in the message.

**Hot Spot Analysis (Getis-Ord Gi\*)** (`getisOrdGiStar`) finds where high or low values of a
numeric field cluster among the points of a point layer. For each point it adds up the point's
value and those of the points it is compared with, and compares that sum with the sum of that many
values drawn at random from the whole layer (Ord and Getis, 1995, with equal weights). With
**Neighborhood** set to *Nearest points* (the default) those are its nearest `neighbors` other
points (8 by default); with *Distance band*, every other point within **Distance**, in **Distance
Units** (kilometers by default), one exactly that far included. The output is a copy of the analyzed rows (all of them, or only the selected ones), in
the same order, with four new fields: `gi_z`, the z-score (positive where high values cluster); `gi_p`, its two-sided p-value;
`gi_bin`, from -3 (cold, 99% confidence) to 3 (hot, 99% confidence), 0 where nothing stands out;
and `gi_neighbors`, the number of other points compared. A bin is 3, 2 or 1 for a p-value up to
0.01, 0.05 or 0.10. With **Correct for Multiple Testing (FDR)** on (the default), the bins use
Benjamini-Hochberg-adjusted p-values over all the points analyzed; `gi_p` is always the unadjusted
one. A layer needs at least two more points than `neighbors` (three points for a distance band),
and a field that is the same for every point can't be analyzed. With a selection, only the selected points are analyzed, and the output holds just those.

With a distance band, `gi_neighbors` differs from point to point. A point with no other point in
its band has no one to be compared with, and a point with every point in its band has a statistic
that is 0/0: each is kept with empty `gi_z`, `gi_p` and `gi_bin` (its `gi_neighbors` says how many
were in its band) and counted in the notice below, and the multiple-testing adjustment covers only
the points that have a score. If no point has one, the run stops and says so: use a distance that
reaches some points but not all. In a script, on the command line or in the browser, a band so wide
that the lookups of all the points add up to more than the computer takes (each point reaching
about as many points as there are) is refused with that advice; the desktop app runs it from the
Tools pane with progress and Cancel instead. Either way, a distance near the spacing of the points
works better than one near the extent of the layer. Nothing is kept for each point's band, so a
wide band costs time, not memory.

Of equally distant neighbors the first in the layer is taken. On a longitude/latitude layer
neighbors are ranked by an approximate flat distance, with east-west differences scaled by the
cosine of each point's latitude, which the run's message says; the points of a layer in a local
projected system (a UTM zone, a national grid) are ranked in its own plane. A distance band is
measured the same way: flat in the layer's own unit in a projected system (feet are converted),
and on longitude/latitude from a degree of latitude of 111.195 km and the same cosine, so a point
near the edge of a band can fall on either side of it. Web Mercator and the
other world projections are worked on in longitude/latitude.

On a longitude/latitude layer, points spanning more than 180 degrees of longitude are refused:
select the points on one side of the antimeridian, or use a layer in a local projected system.
Points degrees can't hold (a latitude past 90, say), which are coordinates in metres or feet held
as degrees, are refused too, with a hint to give the layer the system they are in with Define
Projection; metres that happen to fall within what degrees hold can't be told from degrees. A
point with no value (or none that is a finite number), no geometry, a coordinate that isn't a
finite number, or an empty or multi-part geometry is kept with empty results, and counted in a
notice (`dropped.calculation-result`). Polygon layers aren't supported yet.

### Network tools

**Trace Network** (`traceNetwork` in **Run Tool**)
follows a line layer from a point layer. For example, to find where a spill can reach in 500 metres:

```text
gp.run={"tool":"traceNetwork","params":{"network":"streams","starts":"spill","direction":"downstream","limit":500}}
```

Lines join at shared vertices, unless **Connect At** or **Level Field** says otherwise (see
[below](#where-lines-join)). By default flow follows the vertices from first to last.
Use `upstream` to reverse the walk or `connected` to travel both ways regardless of flow.
Select features to restrict the inputs. Starts and optional `barriers`
snap to the nearest segment within `snapDistance` metres (default 1000). A barrier stops the walk
at the point itself. Set `includeBarriers` to false to omit the line the barrier snapped to from
the result. If that excludes every reached line, the tool reports the exclusion without
a loss. A barrier at a shared vertex stops all onward travel there.

Trace Network refuses to create a line with a longitude jump over 180° or clip a reach
to the edge of the network's coordinate system. Use `"result":"selection"` to identify
whole original lines by their geographic reach. Selection leaves the original drawing
unchanged, so a line across the antimeridian may still span the map. It creates no new
geometry to trace again.
If consecutive vertices describe the same place with different
longitudes (180° and −180° on the same latitude, or two longitudes at a pole), Trace Network
stops before producing a layer or changing the selection. Use one longitude for that vertex
across the network and remove duplicate points. Repeated identical vertices are skipped with
a geometry loss notice.

Leave `limit` empty to trace without a limit. Scripts can omit it or pass JSON null.
The text `"null"` is invalid. A positive distance clips reached segments, measured
on the WGS 84 ellipsoid in `units` (Meters by default, or Kilometers, Miles or Feet).


The default `features` result combines the reached pieces in a multipart line. Each start has its
own distance limit. Overlapping intervals count once and gaps stay open. The result records
`start_fid` (empty for several starts), `length` in the chosen
units and `line_count` for distinct input features. Set `perStart` to true to separate the traces.
An empty trace produces no feature. With `perStart`, one `dropped.feature` notice gives the
start layer, the number omitted and up to four feature IDs. A cycle notice counts back edges
in the reached graph.
Alternatively, `"result":"selection"` selects whole reached features on the network layer.

Trace Network, Service Area and OD Cost Matrix report `dropped.feature` for network features
without a line and for point features left out because they have no usable point, contain
several points or exceed the snap distance. A point omitted in two roles counts once
for that layer and reason, even when the selections overlap only in part.
The CLI stops after the command under `--strict` unless you allow that loss, for example with
`--allow dropped.feature`.


**Service Area** (`serviceArea`) and **OD Cost Matrix** (`odCostMatrix`) search a line layer as a
network, as the Network Analysis workflow's route does: lines join [where their vertices meet](#where-lines-join), each
line's length is measured on the WGS 84 ellipsoid, and a **Cost Field** multiplies it (a line with
no number there costs its length, and one costing 0 or less is closed; each is counted in a
notice). If multiplying by a positive cost overflows, the tool closes the line and reports
`dropped.feature`. Every line can be travelled both ways unless a [One-Way Field](#travel-times-and-one-way-lines) says otherwise. The network's selection is honoured, and the graph
is reused while the lines don't change, shared with routes: a network held in a projected system
is converted to longitude/latitude only to build it, not on every run.

Points are moved onto the nearest line, at most **Snap Distance** metres (1,000 by default). A
feature farther away, with no point, or with several (a multipoint) is left out and counted in a
notice. A point in the middle of a line is reached from there, both ways along it.

Service Area takes **Breaks**, costs in **Units** such as `1, 2, 5`, and makes the lines reachable
within the largest. Each line is cut where it passes a break and where another facility becomes
nearer, so each part keeps the line's attributes and adds `facility_fid` (the nearest facility),
`from_break` and `to_break`. With several facilities, each part belongs to the nearest one only.

With **Output** (`outputType`) set to `Polygons`, Service Area draws areas instead: one polygon for
each break, covering everything within **Trim Distance** metres (`trimDistance`, 100 by default) of a
line reached at that cost or less from any facility. The largest comes first, so the smaller ones draw
over it. The edges follow a grid whose spacing the message gives; if memory forces a coarser grid than
a quarter of Trim Distance, an `approximated.area-grid` notice reports the spacing used (and if even
the coarsened grid cannot resolve Trim Distance, the run returns an error). Reached segments that cross
the antimeridian or have no finite cost are left out of polygon output with a `dropped.geometry` notice.
**Point** (`point`), a longitude and latitude, measures from a place on the map instead of a facilities
layer.

OD Cost Matrix makes a table with a row for each origin and destination the network connects:
`origin_fid`, `destination_fid`, `rank` (1 for the cheapest from that origin), `cost` and
`length` in **Units** (they differ only with a cost field). **Cutoff** leaves out destinations
costing more, and **Destinations to Find** keeps only the cheapest few from each origin. Pairs the
network doesn't connect have no row, and a notice counts them. The origins are searched on several
threads on the desktop; a matrix may hold up to 10 million rows.

#### Travel times and one-way lines

Set **Units** to `Minutes` to count travel time. **Speed Field** (`speedField`) holds each line's speed
in km/h, and **Speed** (`speed`) is that of lines that give none: 5 km/h, a walk, unless you change it.
When **Speed Field** is empty, every line is travelled at that uniform **Speed** with no approximation
notice. When **Speed Field** is set, lines that lack a usable speed fall back to **Speed** and are
counted in an `approximated.travel-time` notice; a speed of 0 or less closes a line. A Cost Field
still multiplies the time. OD Cost Matrix then gives `cost` in minutes and `length` in kilometres.

**One-Way Field** (`onewayField`) says which way each line may be travelled: 1 or `yes` as it is drawn,
−1 against that, 0, `no` or empty both ways. The codes `FT`, `TF`, `B` and `N` (closed) are read too.
Another value leaves the line open both ways, with an `assumed.travel-direction` notice.

**Streets From OpenStreetMap** (`streetsFromOsm`) makes such a
layer from an `.osm.pbf` extract: the ways open to walking, cycling or driving, with `oneway` and
`speed_kmh` ready for the two fields. Private drives are left out, with a notice that counts them. **Area** reads only the ways that
enter a layer's extent.

```text
gp.run={"tool":"streetsFromOsm","params":{"streets":"tennessee.osm.pbf","mode":"Driving","output":"streets"}}
gp.run={"tool":"serviceArea","params":{"network":"streets","point":"-90.05, 35.14","breaks":"5, 10, 15","units":"Minutes","speedField":"speed_kmh","onewayField":"oneway","outputType":"Polygons"}}
```

#### Walking and transit

Three tools measure door-to-door travel by walking and transit, from an OpenStreetMap extract and a
GTFS timetable. In the browser, use **Browse** beside each file input to choose the `.osm.pbf`
extract, GTFS `.zip` and any optional LODES files. History keeps the names. Choose the files
again when reopening a run. On the desktop, command line and in Python you can supply file paths.

The browser runs these tools and **Streets From OpenStreetMap** in a background worker on
your device. **Cancel** stops the worker and releases the files and prepared network for that run.
Choose the files again to retry. Run the same tool
again with the same files, walking speed and transfer time to reuse the network while it fits
in the cache. The browser releases the worker after five idle minutes.

Street extracts selected through the browser file dialog are read in blocks and may exceed
64 MiB. An embedding page that supplies bytes through `rustgisHost.pick` is limited to 64 MiB
per tool file because the page copies the bytes. For larger files, the host can return `null`
to use the browser dialog. Desktop runs reread paths each time so replacing a file takes effect.
Memory still limits the network
that can be built. Use a local extract if the streets are too large. The browser accepts up to
256 MiB per timetable or LODES file and up to 6 million stop times. The vector layers sent to
the worker and the returned result each have a 128 MiB limit when encoded. Filter or clip
large layers before running the tool.

- **Transit Isochrones** (`transitIsochrone`) draws the areas reached from a point within given times.
- **Transit Travel Times** (`transitTravelTimes`) makes a table of minutes between origins and
  destinations.
- **Transit Access** (`transitAccess`) counts what each origin can reach within a time: the features of a
  layer, the sum of one of its fields, or jobs from the Census Bureau's LODES files.

A journey leaves at **Date** and **Leave At**, in the timetable's time zone, and waiting at the first stop
counts. The timetable's calendar and its exceptions decide which trips run, trips past midnight
included. **Departures Over** takes the median of leaving every minute for that long, which depends less
on just missing a bus. People walk along the streets at **Walking Speed**, wait 15 seconds at crossings
with signals, lose a little time at turns, and may start or end on a private drive but not cut through
one. They walk at most 45 minutes to or from a stop and 30 minutes between stops, and need **Time to
Change** in addition to the walk between vehicles. Squares are walked around, not across. Fares, and vehicles running late, are
not considered.

For door-to-door travel, place the endpoints at street entrances. Where GTFS supplies station
pathways, the tools follow their directions through entrances, gates, internal junctions and
boarding areas. Riders can change platforms without leaving the station. Published traversal
times take priority. Otherwise the tools estimate time from length, stair count or endpoint
coordinates. When only a stair count is available, each step takes an estimated 0.55 seconds up
or 0.45 seconds down at 1.33 m/s, scaled to **Walking Speed**. With no measurements, the estimate
uses 5 m (3 m for gates). These are walking times and do not indicate wheelchair accessibility.

At stations without pathways, the tools estimate straight-line walks to entrances within 500 m
and other platforms within 100 m under the same station when entrances are listed. Connections
to entrances require a walkable street within 40 m. Check the notices for estimated walks and
omitted links.

A pair without a route within the cutoff has no row in the travel-time table. Small disconnected groups of streets omitted when
building the walking network are counted in the notices.

```text
gp.run={"tool":"transitIsochrone","params":{"streets":"tennessee.osm.pbf","timetable":"mata.zip","point":"-90.05, 35.14","date":"2025-02-18","time":"08:00","minutes":"15, 30, 45"}}
```

#### Where lines join

By default two lines join at any vertex they share, to about a centimetre. That is right for streets
drawn through their junctions, but it also joins a bridge to the road beneath it when both have a
vertex at the same place. When lines pass through one vertex and none ends there, a notice counts the places.
Shortest routes (**Network Analysis**), Trace Network, Service Area and OD Cost Matrix take two
options to keep such lines apart, one or the other:

- **Connect At** (`connect`): `Line ends` joins lines only where both end. Use it when every line is
  split at each junction. A closed line, such as a roundabout, ends only where it starts.
- **Level Field** (`levelField`): a field with each line's level, such as OpenStreetMap's `layer`: 0 on
  the ground, 1 for a bridge, −1 for a tunnel. Lines join where both end, whatever their levels, so a bridge joins the
  road that carries on from it. At any other shared vertex they join only at the same level. So a
  ramp at the bridge's level that ends where a road on the ground ends joins the bridge to that road.
  A yes/no field, such as whether a line is a bridge, counts as 1 and 0. A line with no number there is
  at level 0, and a notice counts such lines.

```text
analysis.route={"layer":"streets","from":[4.99,52],"to":[5.01,52],"levelField":"layer"}
gp.run={"tool":"serviceArea","params":{"network":"streets","facilities":"fire_stations","breaks":"1, 2, 3","units":"Miles"}}
gp.run={"tool":"odCostMatrix","params":{"network":"streets","origins":"homes","destinations":"clinics","count":1}}
```

### Geometry conversions

These tools write new layers, honor selected features, and retain source fields, attributes and
CRS metadata. Coordinates are used directly, without projection or snapping.

- **Polygon To Line** (`polygonToLine`) makes one multipart line feature per polygon feature,
  including every outer and inner ring. Open rings are closed. Shared boundaries remain in both
  features; the tool does not build a shared-edge topology.
- **Split Line At Vertices** (`splitLineAtVertices`) writes one two-vertex feature for every
  consecutive pair in every line part, with the source attributes. Repeated vertices produce
  zero-length segments; parts are never connected across gaps. The browser checks the estimated
  output memory, including repeated text attributes, before building the segments; unavailable
  memory returns an error.
- **Feature Envelope To Polygon** (`featureEnvelopeToPolygon`) writes one axis-aligned rectangle
  around all coordinates of each feature, along the axes of the layer's own system when it is a
  projected one other than a world projection (see above), and of longitude/latitude otherwise.
  Point features and horizontal or vertical lines have zero-area envelopes and are skipped with a count. Longitude
  bounds are literal, including for features spanning the antimeridian.
- **Unsplit Line** (`unsplitLine`) joins line parts at exactly equal endpoints where precisely
  two part ends meet and all attribute values agree. Reversed parts and closed cycles are
  supported. Branches, attribute changes, and intersections away from endpoints stay separate.
  Every output chain retains its common attributes; no field values are discarded. Each chain of
  joined parts is its own output feature, so a multipart input can become several features.
  Joins are decided among the selected features only, when there is a selection: an unselected
  part meeting an endpoint neither joins it nor stops a join there. Two open parts with
  equal attributes that share both endpoints join into one closed line when no other considered
  part ends there; a part that is already closed has two ends at its endpoint, so it joins
  nothing there.

Missing geometries and empty or too-short parts are skipped with a count. If skipping leaves
no usable output, the tool returns an error. Non-finite coordinates and malformed rows with
more attribute values than schema fields are errors; missing attribute values become null.

```text
gp.run={"tool":"polygonToLine","params":{"input":"Regions","output":"Boundaries"}}
gp.run={"tool":"splitLineAtVertices","params":{"input":"Rivers"}}
gp.run={"tool":"featureEnvelopeToPolygon","params":{"input":"Regions"}}
gp.run={"tool":"unsplitLine","params":{"input":"Rivers"}}
```

### Checking geometry

**Check Geometry** (`checkGeometry`) finds the features whose geometry breaks the OGC Simple
Features rules and writes them to a new layer, `<input>_check` unless you name it. Only the
selected features are checked when some are selected, unless **Selected Features Only**
(`selectedOnly`) is off: then every feature the layer's definition query keeps is checked,
whatever is selected. Turning it off doesn't widen the check past the processing extent, when
one is set. Each output row is its input feature as
stored, with the same feature id, fields, attributes and CRS, plus two text fields: `problem`,
the codes of what is wrong separated by `, `, and `detail`, a short description of each problem
separated by `; ` that names the part and ring (counted from 1; ring 1 is the exterior ring),
such as `exterior ring of part 1 crosses itself; 3 repeated vertices in ring 2 of part 1`. A
feature with more than 20 problems lists the first 20 and counts the rest. If the input already
has a `problem` or `detail` field, the new one gets the next free name (`problem_2`) and the
tool says so. When nothing is wrong, the output layer is empty and the message says how many
features were checked. `repeated_vertex` is not one of the OGC rules, which allow a point
repeated in a row: it is a data-quality check reported beside them.

| Code | What is wrong |
| --- | --- |
| `null_geometry` | No geometry, or one without coordinates |
| `non_finite_coordinate` | A coordinate is not a number or infinite. The row is written without geometry, so it can't spoil the layer's extent. A ring with one is reported for those coordinates and left out of every other check: its points, its edges' crossings and its containment in other rings |
| `too_few_points` | A line part with fewer than 2 distinct points, a ring with fewer than 3, or a polygon part without rings |
| `ring_not_closed` | A ring's last point is not its first |
| `repeated_vertex` | The same vertex twice in a row (a closed ring's last point doesn't count) |
| `self_intersection` | A ring crosses itself, touches itself, or runs back over itself |
| `hole_outside_shell` | An interior ring (hole) is not inside its exterior ring |
| `rings_intersect` | Two rings of one polygon overlap or touch along a line |
| `disconnected_interior` | Rings of one polygon touch at points so that they cut its interior into pieces, such as a hole touching the exterior ring at two points, or three holes each touching the next |
| `parts_overlap` | Two polygons of one multipart feature overlap or touch along a line |
| `too_complex` | Some of the feature's checks were left out: it needs more work than the tool spends on one feature, there wasn't enough memory to check it, or the geo library's relate operation failed on some of its rings or parts (`detail` says which of the three, not which rings or parts). The checks of each ring's points still run. The tool says how many features each reason left out |

Codes are listed in this order, and are never translated. The checks work in stored
coordinates, without projection. Lines may cross themselves, so only polygon rings are checked
for self-intersection; points are checked for missing and non-finite coordinates only. Rings may
touch each other at single points, as long as the polygon's interior stays in one piece (checked
once its rings have no other problem with each other); any number of rings may meet at the same
point. An unclosed ring is reported, then checked as if it
were closed. Ring orientation is not checked, since GeoJSON and Shapefiles wind rings in
opposite directions. The rings of a polygon are only checked against each other when each of them is
usable (enough points, finite coordinates, and not crossing, touching or running back over
itself), and the parts of a feature only when each part's rings are usable and have no problem
with each other; the tool says how many features were not fully checked this way, because some
of their rings or parts already have problems of their own. Rings and parts that touch are compared with the
[geo](https://github.com/georust/geo) library's relate operation.

```text
gp.run={"tool":"checkGeometry","params":{"input":"Parcels"}}
```

### Repairing geometry

**Repair Geometry** (`repairGeometry`) writes every feature to a new layer, `<input>_repaired`
unless you name it, with its geometry made valid where it can be (see the table below) by the
rules Check Geometry checks. Only the selected features are processed when some are selected.
Each output row keeps its feature id,
fields, attributes and CRS, and adds a text field `repairs`: the codes of what was repaired,
separated by `, ` and in the order of the table above, or empty for a feature that needed
nothing. Features with nothing wrong are copied exactly as stored. If the input already has a
`repairs` field, the new one gets the next free name (`repairs_2`) and the tool says so.

How each problem is repaired:

- `ring_not_closed`: the ring is closed with its first point. `repeated_vertex`: the repeats are
  dropped. `too_few_points`: the ring or line part is dropped; an exterior ring takes its part's
  holes with it, and a polygon part without rings is dropped too. These fixes move no coordinate:
  a feature with only these problems keeps every other vertex exactly.
- `self_intersection`, `hole_outside_shell`, `rings_intersect`, `disconnected_interior` and
  `parts_overlap`: the polygon is rebuilt from its area, as the "structure" method of make-valid
  tools does. Each ring stands for the area it winds around, so a bowtie keeps both of its
  triangles and the direction rings are wound in doesn't matter: GeoJSON and Shapefiles, which
  wind them in opposite directions, give the same result. Each part is its exterior ring's area
  less the union of its holes' areas, and the feature is the union of its parts. So overlapping
  parts merge into one, overlapping holes merge, a hole outside its exterior ring disappears (what
  of a hole lies inside it stays a hole), and an interior cut into pieces by rings touching at
  points becomes one part per piece. A stretch of ring that runs back over itself, with no area,
  is left out. Rebuilt exterior rings wind counter-clockwise, holes clockwise.
- Lines may cross themselves, so only their repeated vertices and their parts with fewer than 2
  distinct points are repaired. Points have nothing to repair but non-finite coordinates.

**Rule** (`rule`) chooses what the rebuild takes to be inside, when rings cross, overlap or sit in
the wrong place. A valid polygon, or one fixed without moving a coordinate, comes out the same
either way.

- **Shells Minus Holes** (the default) is the rebuild above: rings keep the roles the data gives
  them.
- **Even-Odd** reads each ring's own area the same way, so a bowtie keeps both triangles and a ring
  traced twice counts once, then keeps what lies inside an odd number of rings, whatever their
  roles. This is close to the "linework" method of make-valid tools. Where two parts overlap is left
  out, a ring listed as a part inside another is a hole, and what of a hole lies outside its
  exterior ring is a part. It suits data whose ring roles may be wrong, such as a hole stored as a
  part of its own: Shells Minus Holes fills it, Even-Odd keeps it a hole. Each part is combined
  first, then the parts together, so a hole two parts both have stays out of both, and a part
  whose exterior ring has no area is dropped with its holes, as under Shells Minus Holes. Duplicates,
  a hole repeated in its own part or a part repeated whole (the same corners in the same order,
  from any vertex and either way round, a vertex in the middle of a straight edge aside), are left
  out first, since each pair would cancel out, and the tool says how many. Features rebuilt under Even-Odd have
  `even_odd` in `repairs` after the codes.

| Shape | Shells Minus Holes | Even-Odd |
| --- | --- | --- |
| Two overlapping squares | one merged polygon | two pieces, the overlap left out |
| A square with a ring listed as a part inside it | the square, filled | the square with a hole |
| A hole partly outside its square | the square with a notch | the square with a notch, and the part outside as its own piece |

When a ring of a part crosses itself, Check Geometry doesn't check that part against its other
rings or the other parts; Repair Geometry checks the feature again after the fixes that move no
coordinate, and adds `hole_outside_shell`, `rings_intersect` and `parts_overlap` when the rebuild
finds a hole outside, merges holes or merges parts.

The rebuild uses the [geo](https://github.com/georust/geo) library's boolean overlay, which works on
an integer grid: half the larger side of the feature's extent spans about 2<sup>29</sup> steps.
For a layer in longitude/latitude, a step is about 0.000 000 000 12° (0.013 mm) for a feature
10 km across, and about 0.000 000 24° (2.6 cm at the equator) for one spanning the world. For a
layer held in a projected system, the grid is laid over its own coordinates: a step is about
0.01 mm for a feature 10 km across. Rebuilt coordinates may move by up to five steps from the
input's rings; in the tests they moved at most two thirds of a step. The overlay also leaves out
vertices in the middle of straight edges. The tool says how many features were rebuilt and the
farthest their coordinates may have moved, in the layer's units (degrees for longitude/latitude).
Every rebuilt geometry is checked again and written only when it is valid.

A hole or part narrower than one step of that grid in any direction can be rounded onto a single
line of it and lose its area, depending on where it lies between the grid's lines. Rounding moves a
point by up to half a step on each axis, so across a diagonal a piece needs to be wider, up to √2
steps at 45°. The grid follows the extent of all the rings of a part, or of all the parts of a
feature, so this happens to a tiny or thin hole or part far from the others, such as a long sliver
at an angle. So before the overlay takes out a part's holes or merges the parts, a hole or part
that narrow in any direction is dropped: `no_area` is added after the other codes in `repairs`, and
the tool says how many holes and parts were dropped this way, from how many features.

A feature that can't be repaired stays in the output with its attributes, without its geometry
or with it unchanged as the table says, and `repairs` says why; none is dropped:

| Code | Written | Why |
| --- | --- | --- |
| `null_geometry` | without geometry | No geometry, or one without coordinates |
| `non_finite_coordinate` | without geometry | A coordinate is not a number or infinite |
| `too_few_points` | without geometry | Every part has too few distinct points |
| `no_area` | without geometry | Nothing with an area is left once repaired: a ring whose points all lie on one line, or holes covering their whole part |
| `too_complex` | unchanged | Checking or rebuilding it needs more work than the tool spends on one feature (for the rebuild, about 2 million vertices, counting those it adds where rings cross), or there wasn't enough memory for it |
| `repair_failed` | unchanged | The geo library failed on it: its relate operation while checking, the overlay, coordinates too large or too small for the overlay's grid, or a rebuilt geometry that isn't valid |

The messages say how many features were repaired, with each code; how many were written without
geometry and why; how many were left unchanged for each reason; how many rings or parts were
dropped, and how many holes or parts narrower than the overlay's grid; from how many features holes
were taken out; in how many parts were merged or pieces written as parts of their own; and how far
rebuilt coordinates may have moved. On the desktop and the command line a failure of the overlay is
caught and the feature written unchanged; in the browser it can't be caught, so the rebuild runs only on finite coordinates the grid can hold, with
its work bounded and its memory asked of the browser first, as in Clip and Dissolve.

```text
gp.run={"tool":"repairGeometry","params":{"input":"Parcels"}}
```

### Comparing the rules

**Compare Repairs** (`compareRepairs`) shows, before anything is repaired, which features the two
rules of Repair Geometry would repair differently, and by how much. It changes nothing: it writes a
table, `<input>_repairs_compared` unless you name it, with one row per invalid feature (only the
selected ones when some are selected) and no geometry. Valid features have no row. Fields starting
`smh_` are for Shells Minus Holes, those starting `eo_` for Even-Odd:

| Field | What it holds |
| --- | --- |
| `feature` | The input feature's id |
| `smh_repairs`, `eo_repairs` | What Repair Geometry would write in `repairs` under that rule |
| `smh_area_m2`, `eo_area_m2` | The repaired feature's area on the ground in square metres (0 when it would be written without geometry) |
| `smh_parts`, `eo_parts` | Its parts |
| `smh_holes`, `eo_holes` | Its holes |
| `eo_added_m2` | Area the Even-Odd result covers and the Shells Minus Holes result doesn't |
| `eo_removed_m2` | Area the Shells Minus Holes result covers and the Even-Odd result doesn't |
| `differ` | Whether the two results differ |

Areas are measured on the WGS 84 ellipsoid whatever system the layer is held in, and are empty for
lines and points, which both rules repair the same way. A feature that Repair Geometry would leave
unchanged under a rule (`too_complex` or `repair_failed`) has that rule's area, parts and holes
empty, and `differ` empty too; a layer whose places can't be given in longitude/latitude, such as a
local engineering drawing, has no areas. The messages say how many features are invalid and how
many the rules would repair differently, and count each kind of empty value. The AI Assistant can
read the table, suggest a rule for the layer and say what it will change before it runs Repair
Geometry.

```text
gp.run={"tool":"compareRepairs","params":{"input":"Parcels"}}
```

## GeoLibre tools

The desktop app and the command line can also run the
[GeoLibre](https://github.com/opengeos/geolibre-rust) tool suite: over 1,000 tools from
Whitebox and GeoLibre for terrain analysis (slope, aspect, hillshade, curvature), hydrology
(fill depressions, flow direction and accumulation, watersheds), image processing,
interpolation and vector work. They run on the map's layers and add their outputs as new
layers.

The suite is an optional download, so RustGIS itself stays small: the **GeoLibre runner**, a
single `geolibre` program (about 20 MB to download). In the Tools pane, click
**Install Whitebox and GeoLibre tools** under *Whitebox and GeoLibre tools*: RustGIS downloads the runner for your
platform from the geolibre-rust release it was built and tested with
([1.10.1](https://github.com/opengeos/geolibre-rust/releases/tag/v1.10.1), the same runner the browser
uses), checks it against its published SHA-256 checksum (which catches a corrupted download; the
release itself is trusted as when you download it by hand), checks that it starts and reports a
version RustGIS works with, and only then installs it in its data folder
(by default `~/.local/share/rustgis/geolibre` on Linux, `~/Library/Application Support/RustGIS/geolibre`
on macOS, `%LOCALAPPDATA%\RustGIS\geolibre` on Windows). `RUSTGIS_APP_DATA_DIR` overrides the
data folder; Linux also honours `XDG_DATA_HOME`. From the command line, `gp.installGeolibre`
installs the same runner synchronously. The desktop install card shows download progress and
**Cancel**, then **Cancelling…** while a cancelled read unwinds. Cancellation is checked
between network reads and before the runner replaces an installed copy; a blocked read must end
or time out first. A notice reports success with the tool count, or failure, even if the Tools
pane was closed while the installation ran.

To remove it, click **Uninstall** beside *GeoLibre* at the top of the Tools pane, then
**Confirm uninstall** (`gp.uninstallGeolibre` from the command line): RustGIS deletes the runner
it installed and removes the `geolibre` folder only if it is empty. Other files there, a runner
you located yourself, and one on your `PATH` are left alone; RustGIS looks for a runner again.
You can install the tools again at any time. In the browser,
**Remove** unloads the tools and stops loading them when RustGIS starts.

An existing desktop runner is kept when RustGIS updates. To update a runner installed by RustGIS
in place, run `gp.installGeolibre` from the command line in the updated RustGIS build, as the
same user as the desktop app and with the same `RUSTGIS_APP_DATA_DIR` (and on Linux
`XDG_DATA_HOME`), or none when the app uses the default folder; another folder installs a second
runner the app doesn't use. It downloads
and checks the replacement before changing the installed program, so a download or verification
failure leaves the installed runner in place. Restart the desktop app afterwards to reload its
tools. For a runner you located yourself, download the new release and use **Locate…**.

Runner 1.8.3 corrects the OSGB36 datum conversion that offset stream vectors from their raster.
Rerun **Raster Streams to Vector** to create a corrected layer, then remove the old offset layer
after checking the result. Save the project or export the corrected layer as needed.

**In your language.** The tools' names, descriptions, parameters and toolboxes come in English.
GeoLibre translates them into some twenty languages, in
[language packs](https://github.com/opengeos/geolibre-language-packs) of about 2 MB each that it
keeps out of its builds, and RustGIS reads the same packs. With the interface in a language GeoLibre
has a pack for, click **Translate tools** beside *GeoLibre* at the top of the Tools pane: RustGIS
downloads that language's pack from `languages.geolibre.app`, checks it as GeoLibre does (its format
and version, text only, 5 MB at most) and keeps it in a `geolibre-languages` folder in its data
folder, so it works offline from then on, and in later sessions, whenever the interface is in that
language. **Remove translations** deletes it. Find Tools then finds a tool by its translated name as
well as its English one, with or without accents (`curvas de nivel` finds *Curvas de nível a partir
de raster*). Only what the tools show is translated: scripts, the command line and the layers a
tool adds keep the English names. From the command line, `gp.installGeolibreLanguage`
(`{"locale": "pt"}`) downloads a pack, `gp.importGeolibreLanguage` (`{"path": …}`) reads one from a
file (one you made or edited, in the same format), `gp.uninstallGeolibreLanguage` deletes one, and
`gp.geolibre` lists them under `languages`. The browser shows the tools in English.

To install it yourself instead, download the archive for your platform
(`geolibre-<version>-<platform>.tar.gz`, or `.zip` on Windows), unpack it anywhere, and click
**Locate…** to pick the `geolibre` program; RustGIS remembers it.

RustGIS also finds the runner without asking when it is next to the RustGIS program (or in a
`geolibre` folder beside it), on your `PATH`, or named by the `RUSTGIS_GEOLIBRE` environment
variable (the command line uses these). The tools then appear under **GeoLibre** in the Tools
pane and the Browser's toolboxes, grouped by the category and subcategory the runner gives
each tool (Conversion, Hydrology, LiDAR, Projection, Raster, Remote Sensing, Terrain, Vector,
then e.g. **GeoLibre › Terrain › Derivatives**). A runner too old to list subcategories groups
them by category only. Find Tools searches them.

RustGIS works with GeoLibre runner 1.x (from 1.0.0, up to but not including 2.0.0). A runner
outside that range, found or located, is passed over, and the Tools pane says which one and how to
fix it (also when another runner is used instead; `gp.geolibre` gives it as `passedOver`): install
the tools, or locate a runner in that range. A download that fails or is refused
leaves an installed runner as it was.

A runner in that range but older than the release this RustGIS was built for (the one **Install**
fetches) is still used, but fixes made since it don't reach its tools. The Tools pane then says so
under **GeoLibre**, with an **Update** button that installs that release. It can't be pressed while
a tool, a model, a script or the Assistant runs, and while it installs, a GeoLibre tool's **Run** in
the Tools pane waits. `gp.geolibre` gives the note as `outdated`, and the first tool run of that
runner, finished or failed, normally says it too. The desktop remembers the runner Update, Install
or **Locate…** picks and uses it again at the next start, while it is still there, ahead of
`RUSTGIS_GEOLIBRE`. Where no runner is remembered (the command line, Python, MCP),
`RUSTGIS_GEOLIBRE` comes ahead of the installed runner, so when it names the older runner the note
says to point it at a newer runner or unset it.

Field-name parameters (`field`, `*_field`, `fields` and `*_fields`) have a **Fields** menu beside
the text box. Pick an input layer or table first, then choose one of its fields. For tools with
several inputs, the longest matching input-name prefix selects the source: for example,
`denominator_weight_field` uses `denominator`, not `input`. Without a matching prefix, suggestions
come from the first vector or table input. Weight and numeric field suggestions show numeric
columns; a value or class field can also use text columns.

The text box stays editable for new column names or fields not yet known before a model runs.
For plural field parameters, each choice appends a name, separated by a comma (or by `;` if the
text already uses that separator). From `gp.run` (scripts, the command line, Python or MCP),
plural field parameters also accept a JSON array of field names such as `["x1", "id"]`, which is
joined with commas. A text option that holds a matrix, such as `matrix` of Pairwise Comparison
Weights, takes its JSON array (`[[1, 3], [0.333, 1]]`). Follow the parameter's help if its runner
needs different list syntax, and check the tool's own help for what a weight field left blank means.

- **Principal Component Analysis** also adds its report as a table, named after the output with
  `report` (for example `PC report`): one row for each component, with its eigenvalue, the explained
  and cumulative variance in percent, its eigenvector and its factor loadings, a column for each
  band. Give **Inverse PCA** the table's name in `pca_report` (the report's JSON text works too).
- Raster inputs are passed as their own files; vector layers (or their selection) are written in
  the first raster input's coordinate system. With no raster input, layers that are all held in
  one projected system with an EPSG code (other than Web Mercator) whose datum has no shift from
  WGS 84 where the data are (NAD83 and ETRS89 systems, not ED50 or NAD27 ones), such as layers read
  from files in EPSG:5070 or made by **Reproject Vector**, are written in that system, as they are
  held. The run's messages name it, give its unit when it isn't the metre (a tool reads the
  distances it is given in that unit: a buffer of 100 in a system in US survey feet is 100 ft), and
  say how far its scale strays over the data when lengths measured on the plane would be more than
  0.5% off; such a run isn't refused. Other layers are written in the UTM zone around the data. The
  zone uses metres; data spanning more than 40° of longitude stays in degrees. Tools
  that read longitude/latitude (Calculate UTM Zone, Calculate Grid Convergence Angle, Geodetic
  Densify, and Add Geometry Attributes measuring geodesically) get the layers in WGS 84
  longitude/latitude instead, the system they read a file in, and the rest of this item doesn't
  apply to them. A file named by its path is passed as it is, not converted, so give them one in
  longitude/latitude. With
  no raster input, the run's messages name that system. A tool that measures on the plane
  measures in it, so a feature far from the zone's central meridian comes out too large. At 22°
  of latitude, lengths gain about 0.4% at 6° from the meridian, 1.9% at 12° and 5.4% at 20°, and
  areas 0.9%, 3.8% and 11%. Where the data reach far enough that lengths would gain more than
  0.5% (about 6° from the meridian at the equator, 6.4° at 22°), a run of any GeoLibre tool other
  than **Reproject Vector**, which converts rather than measures, is refused, saying how far they
  reach and by how much. RustGIS can't tell which tools measure, so tools that don't are refused
  too. The zone is chosen around whole layers, but how far they reach is measured over what is
  staged, so a selection near the zone's meridian runs. To run the tool on such data, make a
  layer of the part in one zone with **Make Layer From Selected Features**
  (`select.layerFromSelection`) and run it on that, one zone at a time (a selection alone is
  staged in its whole layer's zone). Or, on the desktop or command line, export the layers in one
  projected system that suits the whole area, such as an equal-area one for areas
  (`share.exportLayer` with a `crs`), and run the tool on the exported files by their paths: a
  file named by its path is passed as it is, in its own system.
- A vector output is a layer in WGS 84 longitude/latitude when the inputs went in longitude/latitude
  or in a WGS 84 UTM zone, as layers do with no raster input. With inputs in any other system (a
  raster in SAD69, ED50, SIRGAS 2000 or a national grid, or a file named by its path), it is in the
  system the tool worked in, usually the inputs' own, with its coordinates as the tool wrote them:
  for many older datums the runner writes its longitude/latitude without the datum shift, tens of
  metres away.
- **Reproject Vector**'s output is held in the system you asked for (its EPSG code, or an ESRI code
  EPSG lacks, as the coordinate system boxes read a number), so it exports in that system by
  default, with a `.prj` that says it. Where RustGIS doesn't know the code, or a place can't be
  held in it (Web Mercator past 85.05°), the layer stays in longitude/latitude, and a
  [`dropped.crs-name`](loss-codes.md#dropped.crs-name) notice says so; export it with a `crs` to
  write it in another system. Run it on a map layer rather than on a file's path when the file is on
  another datum than WGS 84: for many of them the runner leaves the datum shift out of a file it
  reads itself, and then an [`approximated.datum`](loss-codes.md#approximated.datum) notice says
  about how far off that is.
- **Assign Projection Vector** is refused on a map layer: the layer reaches it in the working
  system above, not in its own coordinates, so it would label the wrong numbers and move the
  layer. Use [Define Projection](data-formats.md#define-projection) (`layer.defineProjection`),
  which keeps the layer's own numbers and gives them the system. A raster layer given to it is
  refused as the wrong kind of input, naming Assign Projection Raster (Define Projection takes
  feature layers only). A file named by its path is passed as it is, and runs as before.
  **Assign Projection Raster** runs as usual: a raster is passed in its own system.
- Tools that take several layers (a composite's bands, a mosaic's tiles) list them in order:
  **Add** picks a layer, and ▲ ▼ change its place (the order of the bands, for a composite). From
  the command line, name them separated by `;`: `"inputs":"red;green;blue"`. In the desktop app
  a file not open as a layer can be added too: type its path below the list and press Enter.
- Raster outputs are kept inside the project, so they save and reopen with it. Table outputs
  become standalone tables; text reports appear in the tool's messages.
- A raster output of packed colour (one 32-bit band of alpha, blue, green and red bytes, as
  **Panchromatic Sharpening** writes by default) becomes a colour layer of red, green, blue and
  alpha byte bands, exactly, with alpha 0 see-through; the messages say so. A 32-bit band with a
  top byte other than 0 or 255, or none at 255 (IDs, counts), stays one band.
- LiDAR and other inputs RustGIS doesn't open as layers take a file path, read like Add Data
  reads one. Outputs are written to a fresh scratch folder and loaded from there.
- **Output Name** names the new layer, as on the built-in tools; left empty, the layer takes the
  tool's name (in English). A tool with several outputs adds each output's name to it
  (`Flow streams`, `Flow basins`). A name a layer or table already has gets a number
  (`Contours 2`), and a name you typed that gets one is said in the messages. From the command
  line it is the same `output` key: `"params":{"input":"dem","output":"Slope 30 m"}`.
- RustGIS refuses tools that write an output folder because it can't keep the files
  inside it. Run those tools directly in GeoLibre on your computer. Set `--output_dir`
  (`--output_directory` for LiDAR tools such as **Select Tiles By Polygon**) to the folder you want.
  For example, **Raster to XYZ Tiles** and **Split By Attributes** can run as
  `geolibre raster_to_tiles --input=dem.tif --output_dir=tiles --min_zoom=3 --max_zoom=4`
  and `geolibre split_by_attributes --input=features.geojson --fields=group --output_dir=groups`
  (where `group` is a field in the input). For a single tile archive, use RustGIS's built-in
  **Raster to PMTiles** (`rasterToPmtiles`).
- Each run is a separate `geolibre` process, so a tool that fails can't take RustGIS down.
- From the command line: `gp.run={"tool":"geolibre:slope","params":{"input":"dem"}}`;
  `gp.tools` lists every tool's parameters, `gp.geolibre` shows the runner in use and
  `gp.setGeolibre={"path":"…"}` picks one.

In the web app, click **Load Whitebox and GeoLibre tools** in the Tools pane instead. RustGIS
loads geolibre-rust's WebAssembly runner (the `geolibre-wasm` package, from jsDelivr, about
25 MB the first time, then from the browser's cache) and the tools run in the page, in an
in-memory folder: nothing is uploaded. The web app remembers this and loads them again on your
next visit. The runner's code comes from jsDelivr, pinned to one geolibre-wasm release, the
same trust as installing that package. Tools that read files by path (LiDAR files, for instance) need the desktop app,
since a web page has no file system.

In the desktop app the Tools pane runs a GeoLibre tool in the background like any other; its
**Cancel** stops the GeoLibre program at once, and nothing is added. On the
command line RustGIS waits while a tool runs. In the web app the run
is started in the background and the result is added when it ends, but the tool itself runs
in the page, so the page is busy while it computes.
Up to 8 runs may wait. A run whose copied inputs would go past 512 MB together with those of the
waiting runs is refused; a smaller input may fit. When they already hold 512 MB or more, wait for
them to finish.

In the web app the AI Assistant's `run_tool` (or `run_command` with `gp.run`) of a GeoLibre tool
runs the same way: its reply waits while the tool runs, the status bar naming the tool with a
**Cancel**, and the result is added with its own undo step before the Assistant goes on. A
cancelled run is the call's error. Until you have loaded the tools in the Tools pane, the call is
refused, saying to load them first. Scripts, and plugin commands the Assistant runs, don't wait for
a GeoLibre run yet: run those tools from the Tools pane.

## Analysis workflows

The Analyze tab's Workflows pane holds guided analyses. Where one needs points, it asks you to
click them on the map:

| Workflow | What it does |
| --- | --- |
| Raster Functions | Slope in degrees or percent, aspect, hillshade (8-bit shades from 1 to 255, with 0 for no data), NDVI, band math (functions, conditions and other raster layers, e.g. `con('dem' < 0, int(sqrt(9.80665 * -b1)), 0)`), remapping, thresholds, resampling |
| Function Editor | Chains raster functions in order on a raster, each step feeding the next; named outputs (`id`) and explicit inputs (`input`) require `raster.functionChain` command parameters |
| Process | Clips a raster to the view or to a polygon layer, or resamples it ([below](#zonal-statistics-and-polygon-clipping)) |
| Mosaic Rasters | Joins tiles of one grid into one raster, in the order listed or by the mean, least or greatest value where they overlap, and can write it to a GeoTIFF ([under Imagery](#imagery)) |
| Suitability Modeler | Scores rasters 1–10 and adds them with weights |
| Visibility Analysis | A viewshed from a point on an elevation raster, with the Earth's curvature and the refraction of visible light (1/7, as `gdal_viewshed`). The ground along each ray is read between the cells' centres by default (`heights: "bilinear"`, **Ground heights › Between cells (bilinear)** in the Workflows pane); `heights: "nearest"` (**Ground heights › Nearest cell**) reads the cell each point falls in instead. Both are estimates of the ground between cell centres; between cells is closer on ground that bulges (a hill seen from its top), where the nearest cell can hide cells just inside the horizon. With no radius, or one longer than the raster's diagonal, the viewshed covers the whole raster. The map's **Viewshed N km Here** reads the ground as the Workflows pane's **Ground heights** says. On a raster round the whole Earth the rays don't cross its east–west edge, which the analysis says when the radius reaches it and the way across is shorter: the ground just across the edge is left out, worked out the long way round where the radius reaches the far edge through the raster too (always with no radius), or partly both, near the observer's row and not farther from it. The observer's height must be from 0 to 10,000 m. Ground with no data hides nothing, and next to it bilinear heights take the nearest cell's height; the analysis says how many cells this touched, in a notice. The answer gives both counts (0 when there is nothing to say): `acrossNoData` counts the visible cells whose reference-plane predecessors crossed ground with no data (a hidden cell stays hidden whatever that ground is, so it isn't counted, and 0 doesn't mean no sightline crossed any); `readNearest` counts every cell, visible or hidden, whose reference-plane evaluation in bilinear mode depended on a nearest-predecessor fallback next to no data. Under `bilinear`, both counts propagate conservatively across both predecessors' dependency cone as upper bounds (the notice words them as upper bounds), and on the desktop Viewshed sweeps each non-empty quadrant around the observer on its own thread (up to 4 threads, or 1–2 for corner or edge observers). Under `nearest`, each cell walks its own sightline (with a thread-scaled ray-step work limit in non-stoppable runs), so `acrossNoData` counts only cells whose sightline crossed no data and `readNearest` is 0 |
| Exploratory 3D Analysis | A line of sight between two points, split into seen and hidden parts, with the same curvature and refraction. The ground is read between the cells' centres (bilinear) at 400 points along the line, or at one more point than the line is cells long when that is more (counted along its longer axis on the grid, as the viewshed's rays step), so that each cell along its longer axis is read, as a viewshed's ray reads it (a line clipping a cell's corner can still miss that cell). The points are spread evenly in longitude and latitude; on a projected grid, where that path can bend (a parallel near a pole is an arc on a polar grid), more are read until no two are more than a cell apart. That is at most 10,000 points: a line 10,000 cells long or more on the grid reads them farther apart than a cell, as does a shorter one on a grid whose scale changes a lot along it (Web Mercator toward a pole) where its cells are smallest, and a ridge between two of them can be missed, which a notice ([`approximated.sight-line`](loss-codes.md#approximated.sight-line)) says with the spacing. Points off the raster or on no-data count as hidden and hide nothing behind them, and a notice under the same code says how many. On a raster read in place from a file on this computer, the part of the file under the line is read, at full resolution when it fits what a run holds, in the app on a thread of its own before the line is drawn; read from a coarser level of the file, or from the overview the layer holds where the line crosses 180° or the edge of a raster round the world, or runs on from it, or where the app couldn't read it first (a desktop script's line, the Assistant, or an agent attached to the app), a notice ([`approximated.overview`](loss-codes.md#approximated.overview)) says which level, its size and the raster's |
| Geostatistical Wizard | An IDW surface from feature values, using 12 nearest neighbours by default |
| Network Analysis | The shortest (or cheapest, by a cost field) route over a line layer |
| Neighborhood Explorer | What lies within a distance of a point, with sums of numeric fields |
| Simulation | Random points in polygons (a fixed number, or from a field × rate), spread in the layer's own coordinates when it is held in a projected system, else in longitude/latitude (then held in the project's coordinate system when it has one, other than a geocentric one; a polygon with a place that can't be given in longitude/latitude gets no points, and a notice counts them). The same notice counts a feature that points are asked for in and that has no geometry, or is a point or line. A polygon gets at most 100,000 points, and at most 200 random tries for each point; with a fixed number, all the polygons also share 50 million tries, used in row order. So a polygon that fills little of its extent, such as a thin one or one whose parts lie far apart, can get fewer points than asked for (in the sample's Countries, Fiji, with parts on both sides of 180°, gets 46 of the default 100), and so can any polygon after the shared tries are used up. A notice counts these polygons, and those whose field asks for more than 100,000, as the loss [`dropped.over-limit`](loss-codes.md#dropped.over-limit). A fixed number above 100,000 is capped there, with a plain notice. On the desktop the points are made in the background with progress and **Cancel**; when another project or map is opened, or the project's coordinate system or the layer (its name, rows, fields, selection, definition query or coordinate system) changes meanwhile, none are added and the run says to ask again, as it does when a datum grid arrives between the conversion of the polygons to longitude/latitude and that of the points back |
| Data Engineering | Counts, nulls, distinct values, min, max and mean of every field |
| Exploratory Analysis | Histograms and correlations of numeric fields |
| Embeddings | The features most like the selected one, by their numeric attributes |
| Data Interop | KML, GPX, CSV with WKT (including heights and measures), GeoJSON or CSV |

Data Engineering uses every resident row, independently of the layer's selection and map filters.
Its min, max and mean of a numeric field leave out values that aren't finite numbers (NaN,
infinity or other text), counted in a notice ([`dropped.value`](loss-codes.md#dropped.value));
empty values are skipped.
Exploratory Analysis follows the layer's definition query (independently of selection), leaving
out hidden rows with a notice and reporting `rows`, `definitionQuery` and `hiddenByQuery`; an
unreadable definition query is ignored with a notice. Values that aren't finite numbers (NaN,
infinity or other text) are left out and counted in a notice
([`dropped.value`](loss-codes.md#dropped.value)); empty values are skipped. Embeddings also
compares and standardizes numeric values over every resident row; the selection supplies its
reference when `row` is omitted or null.
On the desktop, Data Engineering and Exploratory Analysis read the rows in the background with
progress and **Cancel**; when the layer changes meanwhile (its name, rows, fields or definition
query), nothing is shown and the run says to ask again.
An explicit `row` must be a zero-based whole number in the layer. `count` must be a whole number
from 1 to 1000; omitting it or passing null uses 10. Invalid values are refused without changing
selection.
Its returned matches can include hidden rows. With the default `select: true`, only matches
and the reference that pass the layer's definition query, time window and display filters
are selected; one notice counts those excluded. Unreadable definition queries or active
display filters are ignored for selection, with one notice giving the count and first parser
error. `select: false` leaves selection unchanged and does not apply these filters.
These workflows use the loaded resident dataset, without reloading a streamed layer's source.
On the desktop, Find Similar computes on the background read queue with progress and Cancel;
the completed ranking appears in the Workflows pane. A changed layer, reference or active filter
invalidates the result. Zooming without changing which display filters apply does not invalidate it.
If you change selection while an explicit-reference request runs, its ranking still returns but it
does not replace the newer selection.
An older result also preserves selection applied by a newer Similar request. Earlier completions
do not prevent later queued requests from selecting their own results.
Script/model ordering starts when the whole run is queued, so its later-computed steps do not
overtake a newer Find Similar request. Closing the Workflows pane keeps the current ranking
and any pending request for reopening the same section. Changing section or layer discards the
pane's ranking but does not cancel the command; its selection can still apply unless a newer
selection takes precedence. Use Cancel to stop the computation.
Desktop scripts prepare only a replayable prefix. Run file or network setup separately before
the analysis script: a Similar step after setup that cannot be prepared is refused rather than
run on the window thread. Command-line and Python scripts still run synchronously.
The reference must have a finite numeric value in every compared field; otherwise the command
refuses without changing selection. Other incomplete candidate rows are skipped with one count,
including when `select: false`. Standardization still uses each field's finite resident values.
If a field's mean or spread overflows the numeric range, the comparison is refused; rescale its
values before comparing.

Slope, in Raster Functions and the Function Editor, uses Horn's 3 × 3 gradient. Choose
**Slope units**: **Degrees (0–90)** (the default, from flat to vertical) or **Percent**.
For `raster.function`, set `"function": "slope", "units": "percent"`; in `raster.functionChain`,
set `"units": "percent"` on the slope step. Omitting `units`, or setting it to `"degrees"`,
keeps degree output. Percent slope is `100 × tan(slope × π / 180)` (the angle in radians, as
`tan` takes it), so 45° is 100%. Percent is computed per cell before any later step or
statistics; converting a mean angle would not give the mean percent. The result's band is
named **Slope (degrees)** or **Slope (percent)**, which `raster.info` shows and a saved project
or GeoTIFF export keeps; a later step in a chain names it again.

Slope, aspect and hillshade keep a missing centre cell as NoData. By default (`"computeEdges": true`),
at the raster boundary they use the nearest edge cell for a neighbour outside the grid, and replace
an invalid neighbour inside the grid with the centre cell's elevation. A notice names the function
and counts the valid output cells using each treatment; a cell can appear in both counts. The
Function Editor keeps this default edge treatment. Pass `"computeEdges": false` in
`raster.function` or a `raster.functionChain` step's command parameters to leave any cell whose
3 × 3 window leaves the grid or meets NoData without a value instead (matching `gdaldem`'s
default), with no boundary substitution notice; cells with a full valid 3 × 3 window give the same
result bit for bit. A function run in blocks counts only kept output cells. For an intermediate
terrain step in a tiled chain, the notice gives an upper bound that can include repeated margin
evaluations needed by later steps; it says when this applies.

Slope, aspect and hillshade need the cell size in the elevation's unit. On a projected DEM the
cell size is taken as it is, so elevations must be in the same unit as the coordinates (feet
aren't converted). On a geographic DEM the cell size is worked out in metres once for the whole
raster, at the latitude of its centre (longitude spacing × 111,320 × cos(latitude), latitude
spacing × 110,574), so elevations must be in metres. `zFactor` multiplies the elevations first:
`0.3048` turns feet into metres.

A DEM in a Mercator system (Web Mercator, EPSG:3857, World Mercator, EPSG:3395 or ESRI:54004, or
another projection of that method) has cells shorter on the ground than stored, by about the cosine
of the latitude, so slope and percent slope come out too low and hillshade is shaded from slopes
that are too flat (so its values are wrong, not always lower). A custom definition can turn this
round: with a `+lat_ts` farther from the equator than the DEM, or a `+k_0` below the cosine of the
DEM's latitude, the cells are longer instead and slopes come out too steep (a `+k_0` below 1 alone
doesn't do it: at 60° N, `+k_0=0.99` still leaves the cells shorter). By default (`"method": "planar"`,
**Method › Planar** in Raster Functions and the Function Editor), terrain functions use the stored
cell sizes and emit one notice
([`approximated.cell-scale`](loss-codes.md#approximated.cell-scale)) listing each raster and function
with the factor at the DEM's centre latitude, advising to project the DEM to a local system (a UTM
zone) first, or to set `zFactor` to its inverse, which is right only near that latitude (with a
`zFactor` already set, it says the factor in use may already make up for it, and only says to
project). Aspect isn't affected. A DEM gets no notice where the ground scale is within half a
percent of 1 (0.995 to 1.005): for a default-scale Mercator system that is within about 5.7° of the
equator, but a custom `+k_0` or `+lat_ts` moves that band (`+k_0=0.99` has a notice at the equator).

Pass `"method": "ground"` on `slope`, `aspect` or `hillshade` (`raster.function`,
`raster.functionChain`, or **Method › Ground** in Raster Functions and the Function Editor) to
scale each row's x and y cell sizes (or each column's, for north-first Mercator definitions such as
`+axis=neu`) by the Mercator ground scale at its centre latitude (`cos(latitude)` in Web Mercator,
or `cos(latitude)` over `cos(lat_ts)` or `k_0` in custom Mercator), so slopes and hillshades are
measured on the ground even across a wide latitude span. When switching an existing command to
`"method": "ground"`, remove any Mercator scale correction from `zFactor` while keeping elevation
unit conversions, or the scale correction is applied twice. On a Mercator DEM, `"method": "ground"`
replaces the `approximated.cell-scale` warning on slope and hillshade with a plain notice saying
cells were measured on the ground along the northing axis (aspect is unchanged and emits no
ground-scaling notice). On a DEM that isn't Mercator (a geographic DEM, which already converts at
its centre latitude, or a projected non-Mercator DEM such as UTM), `"method": "ground"` leaves the
output identical to `"planar"` and emits a plain notice saying `"ground"` only applies to Mercator
DEMs.

A remap range, in Raster Functions, the Function Editor and the Suitability Modeler, takes values
from its low end up to, but not including, its high end: `[21, 22, 1]` maps class 21 to 1, and
`[21, 21, 1]` matches nothing. The first range that matches a cell wins. One notice lists the
ranges that can match nothing, and another says when a remap, or a suitability whose criteria
score no cell in common, leaves no cells with values.

**Band Math** (`raster.function` with `"function": "bandMath"`) evaluates a cell-by-cell expression
on the primary raster (`layer`), whose grid sets the output grid:

- **Variables:** `b1`, `b2`, … for bands of `layer`, or a quoted raster layer name (`'cover'` for
  band 1, `'cover'.b2` for band 2; write `''` inside single quotes for a literal apostrophe).
  `nodata` is a NoData literal.
- **Arithmetic & power:** `+`, `-`, `*`, `/`, unary `-`/`+`, parentheses, and `^` (right-associative,
  binding tighter than unary minus on its left: `-2^2 = -4`, `2^3^2 = 512`, `2^-3 = 0.125`).
- **Functions** (case-insensitive): `sqrt(x)`, `pow(a, b)`, `abs(x)`, `exp(x)`, `ln(x)`, `log10(x)`,
  `round(x)` (half away from zero), `floor(x)`, `ceil(x)`, `int(x)` (truncate toward zero),
  `min(a, b, …)`, `max(a, b, …)`.
- **Comparisons & logic** (case-insensitive, returning `1` for true and `0` for false):
  `<`, `<=`, `>`, `>=`, `==`, `!=`, and `not`, `and`, `or`, with precedence
  arithmetic > comparison > `not` > `and` > `or`.
- **Conditions & NoData:** `con(cond, a, b)` (where `b` is optional and defaults to NoData when
  `cond` is false), `setnull(cond, a)` (NoData when `cond` is true, else `a`), and `isnull(x)` (`1`
  when `x` is NoData, else `0`). Any NoData operand makes the result NoData, except `isnull` (which
  tests for it) and `con`/`setnull` (which only evaluate the chosen branch; a NoData condition
  produces NoData). Non-finite results (division by zero, `sqrt` of a negative number, `ln` of zero)
  become NoData, and finite results past the 32-bit float range are stored as NoData with a notice.
  Unknown names are refused before running with the list of known functions and variables.
- **Other raster layers:** Another layer already on `layer`'s grid (same size, transform and
  coordinate system) is read directly with no notice. A layer on another grid or coordinate system
  is resampled onto `layer`'s grid using the same projection code as `raster.project` (`nearest` by
  default for integer rasters, `bilinear` otherwise, or an explicit `"resampling"` parameter:
  `nearest`, `bilinear`, `cubic`, `average`, or `mode`), with one
  [`approximated.resampled`](loss-codes.md#approximated.resampled) notice naming each resampled
  layer (for example, `"cover resampled onto dem's grid, nearest"`). Cells outside a resampled
  layer are NoData. When an input is a linked local tiled GeoTIFF held at an overview, Band Math
  reads blocks at full resolution and resamples the windows it needs. Small results stay in
  memory. Large results go to a linked tiled GeoTIFF with overviews in the project's results
  folder. If an input held at an overview is striped or remote, or the needed windows exceed
  the memory budget, clip the input to a smaller extent first.

**Function Chains** (`raster.functionChain`) run 1 to 20 raster function steps in order. By default,
step 1 reads `layer` and each later step reads the previous step's output. Each step also accepts
two optional fields:

- `"id"`: a non-empty, unique name for this step's output within the chain.
- `"input"`: an earlier step's `id`, or a raster layer's name or id in the map. Earlier step `id`s
  win over map layers of the same name. Forward or unknown references are refused. Reading a layer
  on another grid switches the current grid from that step on without resampling.

A `bandMath` step inside a chain resolves quoted names (`'name'`, `'name'.b2`) to earlier step
`id`s first, then to raster layers, using the same grid-matching, resampling (`resampling` override
and [`approximated.resampled`](loss-codes.md#approximated.resampled) notice) and memory rules as
standalone Band Math. In a chain that uses neither `id` nor `input`, quoting `layer` (or its
underlying raster name after a layer rename) in a later step refers to the previous step's output;
once any step sets `id` or `input`, quoting `layer` reads the original map layer instead (unless a
step declares that same `id`, since step `id`s take precedence over map layers of the same name). Step
outputs are dropped as soon as no later step references them. Whole-read chains that use `id`,
`input`, or `bandMath` references to other layers or earlier steps check peak memory across
whole-read layers, kept outputs, resampled bands and the current output against `rasterSamples`
before running; chains without those features keep per-step admission, and chains that read in
blocks stream and skip that aggregate check. Chains
with a step `input` other than the immediately preceding step's `id`, or a `bandMath` reference
beyond the step's current input (another raster layer, or an earlier step output other than the
immediately preceding step's `id`; quoting `layer` in a chain without `id` or `input` stays on the
current input), read whole rasters rather than streaming in blocks, refusing files or held overviews
too large to read whole with advice to clip first. For example, combining slope from `dem` with a
land-cover layer `cover` in one chain:

```json
{"layer":"dem","steps":[{"function":"slope","id":"s"},{"function":"bandMath","input":"dem","expression":"con('s' > 10 and 'cover' == 2, 1, 0)"}],"name":"steep_forest"}
```

Network routing solves each edge length on WGS 84 and reuses the most recent network graph
across repeated routes, including command, model and script loops. Editing the network, changing
its visible rows, or choosing a different cost field or way of joining lines, rebuilds the graph. Route ends and snap
distance are checked separately for each request. The cache holds at most one graph with up to
256 MiB of heap storage (including its row list); larger networks are rebuilt for each request.

Rasters these make are kept in the project. **Environments** (`gp.env`) set an extent from the map
view, full extent, a layer or a longitude/latitude box (or `null` to clear it). For tools that
honour it, this restricts an unselected main feature input (`target`, `input`, `polygons`, `zones`,
or every layer in Merge's `inputs`) by bounding-box intersection, not by clipping its geometry; an
existing selection takes precedence, except on Summarize Within's `polygons`, whose selection it
ignores, and overlay inputs stay whole. Tools that read a whole layer instead, such as the network
tools (a cut network would break routes), the Select tools and raster tools, say in the run that the
environment's extent wasn't used.
The environment can also set a projected coordinate system for the Geostatistical Wizard's rasters
(`gp.env={"crs": "EPSG:32616"}`, or **Set Coordinate System**; `null` clears it), and
`cellSize` is then in its units. That cell size is kept apart from the cell size in degrees, so an
older RustGIS opening the project keeps making rasters in degrees; `gp.env` returns the system and
its cell size as `projected` (`crs` there is the text to give it back), and `cellSize` stays the one
in degrees. The Geostatistical Wizard
uses the environment's extent, coordinate system and cell size; its own `crs` and `cellSize` win
over them (`EPSG:4326` asks for degrees, with the degree cell size), and without either system it
uses the layer's, as IDW Interpolation and Ordinary Kriging do. A cell size the environment holds in
another system's units (degrees, for a surface made in the layer's system) isn't used, and the
run says so. IDW Interpolation and Ordinary
Kriging instead use their own `extent`, `pixelSize` and `crs` parameters; the environment does not
set their output grids.

**Threads** (`gp.threads={"threads": 8}`) sets the most threads one piece of work uses, 1 to 1024
(`null`: the default, the computer's cores up to 16). It is never more than the cores, holds for
the whole process (every session in it), isn't saved with the project and leaves no undo step.
Tools, GeoTIFF reads, raster statistics, data-cube trends and the drawing of tiles take their
threads from it; drawing a raster on the map stays at 8 threads at most, and where each thread
needs working memory (a tool's, a cube cell's) no more start than `threadScratchBytes` holds
beyond the first thread's. A
GeoTIFF read keeps the default count whatever that budget, as before; only a higher setting is
bounded by it. **Settings › Performance › Threads** in the desktop app, the command
line's `--threads` and Python's `Session(threads=…)` set the same count. A lower setting also
lowers the work limits above that grow with the threads a run takes (Viewshed in nearest mode, IDW, Kriging and
Kernel Density): a run that passes on 16 threads can be refused on 4. Only you change it: the AI
Assistant asks first, and plugins, imported models and tasks, and MCP agents without full access
can't. `gp.threads`
returns the setting (`threads`), the threads it gives (`max`), the default's (`default`) and the
cores; `gp.env` returns the threads and cores as `limits.threads` and `limits.cores`. The web app
runs on one thread.

`gp.env` also returns the memory limits on this computer (`limits`). On the desktop they follow the
computer's memory, or on Linux the lowest memory limit of the control groups RustGIS runs in, its
own and those above it (set by a container runtime, or by systemd's `MemoryMax` for a service),
when it is lower: each plans for a quarter of it, never below the web app's fixed limits and never
above a ceiling. `limits.memorySource` says what they follow: `computer`, `container` (such a limit, lower than the computer's memory),
`phone`, `override` or `unknown`. For tests, or to reproduce a smaller computer, set the environment
variable `RUSTGIS_MEMORY_BYTES` to the memory in bytes (such as `8589934592` for 8 GiB) before
starting RustGIS: it replaces the memory read from the computer and any container limit, and the
command line says so on every run. It isn't a way to go faster: a value above the computer's
memory raises every limit past what it has, and a large job can then run out of memory.

On a phone the limits plan the same way from what its system allows: on Android, the memory the
device has, and no more than is free before Android starts ending processes; on iOS, what iOS says
the app may still use. Where the web app's floor is lower (`rasterSamples`, `bufferBytes`), a
phone takes it. There `undoBytes` plans for what is free too, once as RustGIS starts, and
`threadScratchBytes` is the web app's 256 MiB (see [Memory](field-work.md#memory)).

The limits below other than `threadScratchBytes`, `undoBytes` and `projectBytes` plan for less
when memory is short, never below their floors. They plan for the smallest of three figures:
- a quarter of the memory;
- what is left of three quarters of it after what RustGIS holds, which matters once it holds more
  than half: on a 16 GiB computer holding 10 GiB, 2 GiB instead of 4 GiB;
- what the computer has free now, less what is kept for drawing and the window (a twentieth of the
  memory, from 256 MiB up to 2 GiB), which matters when other programs use most of it.

What is held counts the open layers, tables and rasters, what only Undo and Redo keep and the
copies of edits running in the background, in every project open in the process, as of the last
command; `limits.heldBytes` gives it, and `limits.freeBytes` what is free. What is free is read each
time, so the same job can pass now and be refused a minute later when another program has taken
memory meanwhile. It isn't read when `RUSTGIS_MEMORY_BYTES` is set (`freeBytes` is then `null`), so
tests give the same limits whatever else runs, nor in a container whose memory limit RustGIS
follows (the container's own count includes file cache, so the limit bounds it instead). On macOS
the system counts memory other programs are using as available too, so this figure rarely lowers
anything there. A file refused for its size says what is held and
free, and the limit otherwise. Removing layers or tables you no longer need raises the limits once
Undo no longer keeps them: saving and reopening the project lets go of the Undo history. Reading a
file again, or opening another project while a large one is open, plans against the lowered limits
too, so a file that opened earlier in the session can be refused later.

| Limit | Floor (web app value in brackets) | Desktop: a quarter of memory at | Ceiling |
|---|---|---|---|
| `rasterSamples`: samples a raster read holds (cells times bands) | 120 million (32 million in the web app) | 8 bytes a sample | 1 billion |
| `outputPixels`: pixels of a raster a tool makes | 64 million | 16 bytes a pixel | 512 million |
| `pagedFeatures`: features read from a service page by page | 100,000 | 20 KB a feature (about 100,000 for every 8 GB) | 1 million |
| `densityCells`: cells of a Kernel Density raster | 16 million | 16 bytes a cell | 512 million |
| `bufferBytes`: memory for Buffer's output and Select Layer By Location's buffered selectors | 512 MiB (128 MiB in the web app) | the bytes themselves | 8 GiB |
| `threadScratchBytes`: working memory a tool's threads take together, beyond one thread's | 256 MiB | a sixteenth of memory, on top of the quarter | 4 GiB |
| `undoBytes`: estimated Undo and Redo step records, allocation keys, copied payloads such as embedded pictures, and the feature and raster data the steps alone retain | 256 MiB | the bytes themselves | 4 GiB |
| `projectBytes`: the largest project file saved or opened (see [Projects](workspace.md#projects)) | 512 MiB | 3 bytes for each byte of the file (about 1.3 GiB for every 16 GB) | 4 GiB |
| `fileBytes`: the largest file read into memory whole (CityGML, CityJSON, zips, DXF and the like; LandXML, RSS, Atom and GeoRSS stay at 256 MiB, as does every file on a phone; a GeoJSON FeatureCollection, KML, KMZ or Shapefile past it is read from its file within the whole-read budget instead; see [Data formats](data-formats.md)) | 256 MiB | 8 bytes for each byte of the file (about 512 MiB for every 16 GiB) | 4 GiB |

RustGIS keeps up to 200 Undo and Redo steps combined, within the `undoBytes` memory budget.
To stay within these limits, RustGIS drops the oldest Undo steps first, then the farthest Redo steps.
It keeps the newest Undo step even if that step alone exceeds the memory budget. A message appears the first
time each limit causes steps to be dropped in a project. Edits can still create a
temporary full copy of a layer.

A script or an agent can name a state to go back to: `project.checkpoint={"name": "before relief"}`
keeps the project as it is, in memory until it closes, `project.checkpoints` lists what is kept, and
`project.restore={"name": "before relief"}` brings it back as one Undo step, however many changes
came since. It keeps the project's file and doesn't save. Files written and edits saved to a
GeoPackage or PostGIS since then stay as they are, and an agent can't restore over changes you made.
Up to 10 checkpoints are kept, within a budget of their own the size of `undoBytes`; the oldest are
dropped, and a message names them. `project.deleteCheckpoint={"name": "before relief"}` deletes one
you no longer need and frees the memory only it holds. That can't be undone, and an agent can't
delete a checkpoint you took.

Before an edit of a layer's or table's features or fields, RustGIS checks that this copy fits
beside what it already holds: the open layers, tables and rasters, what only Undo and Redo keep,
and the copies of edits still running in the background, all within three quarters of the
computer's memory, and that the copy fits in what the computer has free now, less what is kept for
drawing (Undo steps set aside count as free for it, as the copy reuses their memory). When it doesn't fit, Redo steps are set aside first (the edit clears them
anyway), then the oldest Undo steps. They are freed only once the edit starts copying; an edit
that fails before that, or is cancelled before it starts copying, gives them back, unless the
project was changed while it ran in the background. One that fails after it started copying has
used them, as a finished edit would have. A message says when steps are freed to make room, the
first time in a project, and each time steps set aside for a background edit are freed because the
Undo history changed while it ran. Undo and Redo copy nothing and aren't checked. An edit that
wouldn't fit even with no Undo history is refused before anything changes, and the message gives
the size of the copy and what is held, or what is free when other programs use the memory. An edit the desktop runs in the background is checked when it starts; one that needs Undo
steps set aside while another such edit is still running is refused, to run again once that one
has finished. Edits made by a
script, model, task or plugin aren't checked, nor is Paste Special (it makes a layer of its own) or
reloading or repairing a layer's data. Nothing is checked where RustGIS can't read the computer's
memory: in the web app, and on a computer that doesn't report it. Sizes are estimated, counting
each text and part as the block of memory it takes, so they come out above the bytes themselves.

So a computer with 16 GB reads rasters of up to about 500 million samples. A run that passes on one
computer can be refused on a smaller one; the error names the limit there. Project Raster (`raster.project`) puts a raster
on a grid of any coordinate system, cell size and extent, and Polygons to Raster
(`raster.rasterize`) burns polygons onto the same grids; Raster Functions › Resample matches a
target raster's grid.

The **Script** pane runs commands from text, one per line (`id {json}`, or `id={json}` as on the command line); its box grows with the script down to the bottom of the pane,
short of the buttons, and then scrolls, so **Run** stays in view; Ctrl+Enter (⌘+Enter on macOS)
in the box runs the script too. Above a run's results, a line tells its number, how long it took
and when it started (`Run #2 (0.84 s)`, and `14:04 UTC` on the right), so a run made again by
mistake shows (Undo takes a whole run back). The results show each line's result cut to a line;
**Details…** on the run's line opens them whole in a window, as View Details in ArcGIS Pro's
Geoprocessing History: each line folded under its command, opening to its result laid out to
read, **Copy** for one and **Copy All** for the run, and why it stopped, if it did. **Clear**
empties the pane: the script, its results, the count (the next run is Run #1 again) and the
Details window. It asks nothing: the box keeps the focus, so Ctrl+Z (⌘+Z) brings the script back;
after a click elsewhere, Ctrl+Z undoes in the project instead, so click into the box first. It is
off with nothing to clear, and while a run is under way. **Load…**, off then too, reads a script
from a file (a `.txt` file in the browser; any file on the desktop and phone) in place of the pane's, emptying its
results as Clear does, and Ctrl+Z (⌘+Z) brings the old script back; in the browser it uses the
browser's file picker. A file that isn't UTF-8 text, or is over 1 MB, is refused with a notice
naming it, and the script stays. A paste into the box that would take the script over 1 MB is
refused too, with a notice: nothing is pasted, rather than part of it (a script already over 1 MB
takes a paste that doesn't make it larger). Opening a
project (New, Open, the sample, a template, or the same one again), from the app, a script, the
assistant or an agent, starts the pane blank: the script, its results, the count and the Details
window go with the old project, and the find bar closes, forgetting what was in it. A script that
opens a project itself stays, with its results, as the new project's Run #1. On the desktop, a
script's tools, models, batches, routes, simulations and STAC searches, with selections, layer
renames and definition queries, the environment, the projection and spectral zones between them, are
worked out in the background first, so the map and the rest of the window stay in use: the status bar
shows **Run Script** and **Cancel**, and the results say **Running…** until the run is added. From the
first line of any other kind (an edit, Add Data, a save, an export, a style or a zoom, a plugin
tool, a tool that writes a file, a STAC search that sends a saved login) the rest runs as a script
always has, holding the window until it finishes. A tool whose inputs change meanwhile runs again as the
results are added, as in a model's run. It colours the commands as you type, in both
themes: `#` comments in green italics, the command id, and the JSON's strings, numbers and
`true`/`false`/`null`; an id no command has, or one that can't run in a script (`ui.*`, `script.*`,
`notebook.run`), and parameters that aren't valid JSON are red and underlined. A script is read to
its 10,000th line; any further are dimmed, as Run doesn't read them. Typing a line's first word
opens a list of the commands it starts, under the cursor: ↑/↓ to move, Enter or Tab to accept,
Escape to close, or a click; Ctrl+Space opens it with nothing typed yet (on an empty line, every
command), or again after Escape closed it (on macOS, where Ctrl+Space may switch the input source,
type the first letter instead). Beside it, the highlighted command's help: its signature (keys with `?`
may be left out), its name, its parameters one per line, and where it sits in the interface. Page Up
and Page Down scroll a help longer than its box. With a screen reader, each entry the highlight
moves to is read with a short form of its help.
Accepting a command on a line of its own adds its braces: with its required keys ready for their
values, the cursor at the first (`map.goToXY {"lon": , "lat": }`), or empty with the cursor inside
when every key may be left out; a command with no parameters gets none, and a line that has
parameters keeps them. While you type a command's parameters (the cursor inside its `{…}`), the same
help shows beside the Script pane, level with the line, so the script stays in view. With no room on
either side it shows by the cursor, short: the signature, cut off past two lines, and the parameter
the cursor is in, with **More** for the whole help and **Less** to go back (Ctrl+Shift+Space does
either; on macOS too it is the Ctrl key); a command with no parameters keeps its whole help, with
no button. Escape closes it. If the help is in the way, drag the grip at its top to move it: it
shows there from then on, until you close the app, and a double-click on the grip puts it back
where it goes by itself. A quote that starts a key in a command's
braces opens the list of its keys not given yet, beside the highlighted key's description; accepting
one closes it with its colon
(`"size": `). The same goes in a key's own object, or in each object of its list, for the keys the
command's description gives it (`topology.rules {"add": {"rule": …}}`). In a `gp.run` line, a
quote after `"tool": ` opens the list of the tools, beside the highlighted tool's help; accepting
one closes it. In its `"params": {…}`, the keys offered are those of the tool its `"tool"` names
(by id or name, before or after `params`), beside the highlighted key's kind, name, default and
help; there the help by the cursor is the tool's. A `task.addStep` line works the same way: its
`"command": "` offers the commands, and its `"params"` that command's keys and help. For a
command that takes them, `"layer": "` offers the map's layers, top first, each with its kind's
icon and beside it what it holds; `"field": "` offers the fields of the layer the line names
(before or after it), or of the active layer when it names none, with each field's type beside it.
So do the other keys a command describes as taking a field or fields, also inside their arrays
(without the fields the array already lists):
`"fields": ["` in `data.explore` (only the numeric ones, as it says), `"sort": "` in `report.new`,
`"address": ["` in `layer.geocode` (the fields of its `"table"` when it names one).
`"map": "`, `"layout": "` and `"table": "` offer the project's maps, layouts and standalone tables,
with their layer counts, page sizes and row counts. `"class": "` offers the line's layer's label
classes (or the active layer's), with each class's SQL clause, or **All features**. Default is
included under its current name, except for commands that cannot remove or move it.
In a `gp.run` line's `"params"`, a value offers what the tool's parameter takes, as the tool's
form does: the layers of its kind (polygon, point, raster, vector; any layer, then the tables),
the fields of the tool's input that it takes (numeric, holding coordinates), or its choices
(`"units": "` offers `Kilometers`, `Meters`, …). Accepting one writes its name
as the line's JSON needs it (`"Big \"lakes\""`).
In a `task.addStep` line's `"params"`, a value offers what the step's command takes, as in a line
of that command: its layers, maps, layouts, tables, label classes and fields, over the layer or
table its `"params"` give (a `"layer"` outside them doesn't count), the active layer without one.
In the string of a key that takes an expression (its type is `sql` or `expression` in the
command's help: `"where"` in `select.byAttributes`, `"expression"` in `edit.calculateField`,
`labels.by`'s keys…; in a `gp.run` line, a tool's expression, such as `selectByAttributes`'s
`"where"`; in a `task.addStep` line's `"params"`, the step's command's), the list is the one
[Calculate Field](expressions.md#calculate-field) shows, anywhere in the string: the fields of
the line's layer or table, the active layer without one (in `gp.run`, of the tool's input,
before or after it; in `task.addStep`, of the layer or table its `"params"` give, the active
layer without one), the functions, the variables and the keywords that fit, with the same help
beside. Where the line names a layer it can't find, or a tool has no input, it offers the
language's words without fields. A
layer's name with escapes (`"Big \"lakes\""`) is read as the name it writes, for these lists and
the field lists alike.
Accepting one writes it as the string needs it, the rest of the string left as written: a field
begun with an escaped quote is closed with one (`"where": "\"Pop Est\""`), and a function comes
with its brackets, the cursor inside. A key inside another key's objects, such as a display
filter's `"where"`, offers nothing yet. There too Ctrl+Space opens the list with nothing typed
(`"where": "` lists all the fields, functions and variables). With the cursor in a function's
call, the help by it is the function's signature instead of the command's, the argument the cursor
is in marked (`round(x[, places])`), with what the function gives, as in Calculate Field; Escape
closes it until the cursor leaves the call, and out of it the command's help is back. A `{` or `[`
typed closes itself, the cursor inside, unless text follows it or it's in a string or a comment;
so does a `"` where a string can start (after a space, `{`, `[`, `,` or `:`). A `}` or `]` typed
before the same one steps over it, as does a `"` typed before the quote that ends its string, and
Backspace in an empty `{}`, `[]` or `""` deletes both. The lists open in a quote that closed
itself, and accepting keeps that quote. Pasting adds nothing.

The **Script** pane's **Detach** moves its editor to a window of its own, with the script's lines
numbered: a system window on the desktop, a window inside the app in the browser. The pane's Script
tab closes, and with no other tab the map takes its room. **Attach**, or closing the window, puts
the editor back in the pane with the same script and results, and `ui.script.window` does either
(`{"detached": true}` or `{"detached": false}`; the other of the two without it). While it is out,
opening the Script pane says where the editor is and brings its window forward. In the desktop
window the shortcuts with Ctrl (⌘) work as in the app, keys without it stay in the window,
**Details…** and the right-click menu open there, and a modal dialog, a question or the command
search comes up in the main window, which comes forward; the editor waits while one asks, and says
so. The system is asked to draw attention to that window too, which is all it can do on Wayland,
where a window can't raise itself. In the system window there is no room beside it, so the help of
a command's parameters shows by the cursor, short, with **More**. Whether the editor is in its
window, and where the desktop window was and how large, are kept in your settings, not the project,
for the next time the app starts, as for [the attribute table](#the-attribute-table).

**Collapse long lines**, beside Detach, shows each script line that doesn't fit one row, such as one
with pasted GeoJSON, as its beginning and `…`. The line with the cursor or the selection shows whole
while the box or its find bar has the focus, and so does the find bar's current match. Only the view
changes: the script runs and saves as written. It is off until checked, and isn't remembered the
next time the app starts.

Ctrl+F (⌘+F on macOS) in the Script box opens a find bar over the box's top right, as a code editor
does, with the selected text, if it is one line of up to 200 characters (the most each field takes:
a longer paste is cut, and the bar and Messages say how many characters were left out), in its
field. Every match is highlighted in the box, the current one stronger and outlined, and the bar
says which it is (`3 of 12`, or `No results`). Enter and Shift+Enter (or F3 and Shift+F3), or the up
and down arrows, go to the next and the previous match, round the ends, and scroll it into view. Two
toggles inside the field make capitals count (**Aa**) and match only whole words (**ab** under a
bracket: no letter, digit or `_` against the match); the search is plain text, without patterns. The
arrow at the bar's left (or Ctrl+H, ⌥⌘F on macOS) shows a second field, for what to replace with,
and two buttons: Replace changes the current match and Replace All every one, each as one step of
the box's Undo (Ctrl+Z); both are off while a run is under way, and Replace All is off too when
there are more matches than the bar keeps (10,000); one that would make the script larger than 1 MB
replaces nothing and says so in Messages. The bar's shortcuts work from its fields, its buttons and
the box. Escape in the bar, or the close button, closes it and leaves the current match selected in
the box. Escape in the box closes it too, once no list or help is open over the box, and the cursor
stays where it is.

<a id="modelbuilder"></a>

## Model Designer

<figure markdown="span">
  ![Model Designer after a run: Cities buffered by 300 km clip the Rivers into "Rivers near cities", and Countries are dissolved by continent; every node is ticked and the results are on the map](https://assets.rustgis.app/images/modelbuilder.webp)
  <figcaption>A model after its run: each node is ticked, and its outputs are layers on the map.</figcaption>
</figure>

**Analyze › Model Designer** opens a model in a view of its own, a tab beside the maps and
layouts. A model is a graph of three kinds of node: **inputs** (blue) name layers of the map,
**tools** (amber) are geoprocessing tools, and **outputs** (green) keep a result as a layer of
their name.

- Drag a tool from the palette on the left onto the canvas, or click it; **+ Input** and
  **+ Output** add the other nodes.
- Drag from a node's right port to another node's left port to connect them. A tool's left
  ports are its layer parameters; a parameter that isn't connected can name a layer of the map
  instead, in the settings on the right.
- When you rename a layer, a saved input node follows the new name if the layer is
  unambiguous. If only the capitalization changes, the input keeps its spelling
  and still finds the layer. If either name also identifies a standalone table,
  check the input before running the model. A layer can hide a table of the same
  name, and renaming it can make the input read the table instead.
  If several maps have the new name, the open Designer asks you to select
  the input layer again on the intended map before running. If a standalone
  table also has that name, give the layer a unique name and select it again.
  That selection applies only to that layer on that map. If another editor
  changes the saved inputs, the Designer refuses a conflicting save. Close
  and reopen the model to review the saved inputs.
  When running a saved model by name from Workflows or a command, check the
  active map first. The model reads its inputs by name on that map.
  A layer name entered directly in a tool parameter stays as written.
  Check any parameters that still use the old name before running the model again.
  If a tool is unavailable, RustGIS warns when a parameter matches the old name
  but cannot tell whether the tool uses it as a layer.
- Select a node to set its parameters there; **Keep this result** adds an output for it.
- Drag the background to pan, Ctrl+wheel (or pinch) to zoom; **Arrange** lays the nodes out
  along the flow and **Fit** shows the whole model. Delete removes the selected node or wire,
  Ctrl+D copies a node, Ctrl+Z and Ctrl+Y undo and redo.
- Problems are listed below the canvas as you build (an input without a layer, a required
  parameter left empty, a loop) and the nodes concerned are marked; **Run** waits until there
  are none. The tools then run in flow order, and each node shows how it fared. A result that
  only feeds other tools is removed once the model has run; the outputs, and tools at the end
  of the flow, stay on the map. A run that fails is undone as a whole.
- On the desktop, **Run** (here or in the Workflows pane's Models section) works out the tools
  in the background, so the map and the rest of the window stay in use: the status bar shows
  **Run Model**, how far its current tool has come, and **Cancel**, and the canvas says
  **Running…** until the results are added, as one step to undo. What a tool reads that changes
  meanwhile (an edit, a selection, a layer added or reordered, the environment, the projection)
  has that tool and those after it run again as the results are added, and so does a tool that
  writes a file or a plugin tool, with those after it. GeoLibre tools are worked out in the
  background like the built-in ones: their outputs go to a folder of their own until they are
  added. A GeoLibre option that names a file for the program to write isn't an output, so a
  tool given one writes it in the background, and again if the tool runs again. Those that run again run as a model always has, holding the
  window until they finish, with the work limits of a run that can't
  be cancelled. The tools worked out in the background take no work limit, as a run that can
  be stopped takes none. Tools that run holding the window or from the command line keep it, so
  the same model can finish in the background and stop at the limit there. A file a tool reads
  by its path isn't compared: one changed during the run gives the result from what was read. A model run from a script in the Script pane is worked
  out in the background with the script; one run from the command line or the assistant runs
  where the command runs.
- **Save** keeps the model in the project; **Export** writes it as a `*.model.json` file, which
  **Import** (or dropping the file on the window) opens again. A model from a file may not read or
  write files, use the network or run other software, including plugin and GeoLibre tools. **Copy
  Command** copies a `model.run` command that runs the model from the Script pane, the command line
  or Python. **Copy as Script** (or `model.script`) copies the model as script lines instead, one
  `gp.run` per tool in run order, to carry on from there. Every layer a line makes is named by the
  line, a name not yet on the map: an output node's, the tool's own output name, or the tool's. The
  layers and feature counts are those of a run; results without an output node may be named
  differently. An output keeps the name it asks for even where a run would number it, because a
  temporary result took that name by default. Intermediate layers are kept (their `layer.remove`
  lines are written commented out). Refused with a reason: a model from a file; a model saved as
  steps, asked for by name; a tool that writes a file; a tool whose result's name isn't known before
  it runs (Split, Kriging, Join Field, Flowpath Characteristics, GeoLibre and plugin tools); a tool
  that reads one that makes no new layer (a selection, a change in place, a table), or an output
  node after one; a layer typed into a tool that isn't on the map; and a result name over 200
  characters. Run the script on a map that doesn't yet have its layers: a taken name gets a number,
  and the next line would read the old layer.

Import checks declared model and web-tool versions before interpreting their contents. Unsupported
versions, unreadable nodes, connections or steps, and unknown file, graph, node, connection or step
fields are refused. A file containing both a graph and steps is refused rather than choosing one.
Connections using unknown ports or feeding multiple sources into a single-valued port are refused.
Connections from inputs with missing or blank layer names are also refused. For connections to tools,
layer names must have no surrounding whitespace and must not look like numeric step references
(`%1`). Before sharing a graph with a wired layer named `%1` as a web tool, rename the layer
and save the model. A semicolon within a wired name stays part of the name even in Merge.
Graphs that would lose nodes or connections during import are refused with a count and
advice to fix the file, leaving the current project unchanged. Supported files and legacy files
without a version marker continue to import, including repeated sources in multi-input tools such
as Merge. Graphs containing a loop are refused rather than becoming empty steps. IDs that need
trimming or exceed 100 characters, and positions outside the supported
canvas bounds, are refused before they can be changed. Repeated inputs stay intact when an imported
model is saved or renamed. If import must trim, shorten or replace a model name, or make it unique,
it reports the change with a notice.

Step files keep the existing 2,000-step limit. Converting steps to a Model Designer graph has a
1,000-step limit: opening, exporting or checking (`model.validate`) a larger model as a graph
gives an error and leaves the
original steps intact. References to a step that is not earlier in the model, or has no layer
output, also stop graph conversion before data can be dropped. Larger models can still run as
steps or be shared as a web tool.

Among the tools whose connections are ready, a graph runs the one furthest to the left first. Where
a step changes a layer already on the map (the Select tools, Trace Network's selection, Calculate
Geometry Attributes), the conversion and **Arrange** keep it in order with the other steps that read
that layer, so a tool placed after a selection still takes the selected features. Steps that share
no such layer may change places.

In a multi-layer step, use `["%1", "Countries"]` to combine the first output with Countries.
The text list `"%1;Countries"` names two layers literally. For tools that accept files on an
input port (such as Merge, in an array or a semicolon-separated text list, or a GeoLibre tool),
the Designer keeps the parameter on the tool when a name does not match a layer in the active map
and looks like a file path (contains a slash or backslash, or ends in a recognized data file
extension). Layers already on the active map stay wired even when named like files, as long as no
other input on the same port forces it to stay unwired. For Merge, standalone tables named like
files stay in the tool parameter too because Merge resolves file paths before tables at run time.
If an array mixes a step reference with an unwired file path or a padded literal such as `" %1 "`,
run it as steps. The Designer refuses that conversion because a single port cannot combine a
connection with a saved parameter.

The Workflows pane's Models section lists the project's models, and New Model From History turns
the geoprocessing you've run into one. Models made as steps (`model.new` with `steps`, where `%1`
stands for step 1's output) run as they always have until they are saved from Model Designer, which
shows them as a graph and saves them as one. The `model.*` commands build, check (`model.validate`),
save and run models without the canvas:

```json
{"graph": {"nodes": [
   {"id": "i1", "kind": "input", "layer": "Cities"},
   {"id": "t1", "kind": "tool", "tool": "buffer", "params": {"distance": 50}},
   {"id": "o1", "kind": "output", "name": "City zones"}],
 "edges": [
   {"from": "i1", "fromPort": "out", "to": "t1", "toPort": "input"},
   {"from": "t1", "fromPort": "out", "to": "o1", "toPort": "in"}]}}
```

## Imagery

The Imagery tab's groups open their tools in the Workflows pane. The tab belongs to the Imagery
[extension](index.md#extensions): turn it on in Plugins › Extensions to show the tab. Three
commands described here aren't on the tab or part of the extension, and run whether or not it is on:
**Mosaic Rasters**, **Project Raster** and **Polygons to Raster**. So does
[Process](#zonal-statistics-and-polygon-clipping), on the Analyze tab.

- **Ortho Mapping** and **Reality Mapping** workspaces mosaic georeferenced images into an
  orthomosaic, or elevation rasters into a surface model that exports as a 3D mesh (OBJ).
  A workspace's mosaic is made in the projected coordinate system all its images are in, on cells
  the size of the finest image's pixel, and the run says so. A see-through cell of an image with
  alpha counts as no data, so the images below show there. Set `crs` (`imagery.workspace`,
  `imagery.workspaceOptions`) to make it in another projected system, or `"EPSG:4326"` for
  degrees; its `cellSize` is then in that system's units. Without a `crs`, a workspace stays in
  degrees, saying why, when its images are in different coordinate systems or when it has a cell
  size in degrees (as older projects do). A mosaic in degrees is in WGS 84 (EPSG:4326): when its
  images are in another geographic system (NAD83, say), the run says so. A geographic `crs` other
  than EPSG:4326 is refused.
- **Georeference** places a raster from control points (column, row, longitude, latitude) or
  stretches it over the map view (**Fit To Map View**, `"extent": "view"`). Those only shift and
  scale a north-up grid, as RustGIS's geotransform has no rotation. **Pick on Map** adds a
  control point from two clicks, on the image and then where it belongs on the map (column and
  row are the pixels of the file, also for a raster shown reduced), and stays on
  for the next one; hide or fade the image if it covers the place. The table shows
  each point's residual in pixels once the pane has fitted the points (see below). Fitted to the view, the raster
  is placed in the map's own system on a flat map of the Earth (Web Mercator's EPSG:3857, the map's
  EPSG or ESRI code, or a preset's definition), so it fills the view as drawn; on the globe and
  another body's map, over the longitude and latitude box the view shows. A turned or tilted map
  is refused (Reset North first), as is a Web Mercator view wider than the world or across the
  antimeridian; a view of a world copy past it is fitted to the same place within ±180°. Control
  points without `transform` are longitude and latitude, and `pointsCrs` or `crs` with them is
  refused. An `extent` of four
  numbers is in degrees, or in `crs` when given (`{"extent": [2599000, 1199000, 2601000, 1201000],
  "crs": "EPSG:2056"}`), and the raster is placed in that system; an entry that isn't a number is
  refused, not passed over. An extent goes without control points, `transform` and `pointsCrs`:
  any of them beside it is refused, as none would be used. So are `name`, `path`, `cellSize` and
  `resampling` without `transform`, as only a warp makes a new raster; without one the layer itself
  is placed. The `extent` it answers is in longitude/latitude, whatever system the raster is
  placed in.
  With `transform` (`raster.georeference`) the points are fitted by any
  of the Control Point Fit transforms and the raster is warped onto a new north-up grid covering the
  warped image: `{"layer": "scan", "transform": "spline", "points": [[column, row, x, y], …],
  "pointsCrs": "EPSG:4326", "crs": 32613, "resampling": "bilinear", "cellSize": 5, "name": "warped",
  "path": "warped.tif"}`. `pointsCrs` is the coordinate system the points' x and y are in (default
  EPSG:4326) and `crs` the output's (default `pointsCrs`, so nothing is reprojected unless asked).
  Each output cell is taken back through the fit, after reprojection, to the image and sampled there
  with `nearest`, `bilinear` (the default) or `cubic`; cells that fall outside the image are no
  data, or see-through for a colour image, which gains an alpha band for it (a grey byte image
  becomes grey with alpha). The added band is opaque at the largest value of a whole-number pixel
  type, 255 for bytes, and at 1 in a floating-point one. An image warped into a geographic `crs`
  gets square cells in degrees, and one that would span more than 180° of longitude is refused:
  give a projected `crs`. The cell is about the source pixel's size on the ground unless
  `cellSize` (output units) says otherwise. Without `cellSize`, a warped picture past this computer's
  limit for one raster is made with wider cells, and says so (`approximated.warp-grid`); with one, it
  is refused. The limit follows the free memory, counting a warp still under way, so a second warp may
  come out coarser than it would alone, or be refused. The result replaces the layer's raster, or
  becomes a new layer with `name`; `path` also writes it as a cloud-optimised GeoTIFF, which then is the layer's
  file. If the cloud-optimised writer would leave out bands, the command stops before writing.
  Use `"cog": false` for a plain GeoTIFF with every band. A `UInt16` grey image with alpha is written
  as `Float32` in that file, with alpha divided by 65535 to preserve opacity. A byte image can
  need floats too, for example when a turn leaves empty corners with no no-data marker. The
  all-band writer reports that type change and [any change of alpha scale](loss-codes.md#changed.alpha-scale).
  On a fitted scan,
  `name` with `path` makes the layer from the scan's file and writes the result in one step,
  leaving the scan as it is. A `path` can't be the layer's own file, another layer's or table's
  source, or the open project.
  A raster opened from an overview is warped at that reduced resolution, and the result says
  so. Class names are kept with `nearest`; under `bilinear` or `cubic` they are removed with a
  notice naming the affected bands, because the values can be mixed. Palette images use `nearest`.
  In the Georeference section the control points are a table in the dock under the map once there is a point (an empty
  table takes no room from the map; **Hide Table** and **Show Table** put it away and bring it back), in a tab beside the
  attribute table (which stays open and comes back when the section is left; a table in its own window stays there):
  **Add Row** adds a row (its box switches the point in use or out, a point out is left out of every fit), and each row is the
  column and row in the raster's file and the longitude and latitude, in WGS 84 whatever the map uses, where it
  belongs. **Undo Points** and **Redo Points**, beside **Add Row**, take back and bring back the last change of the table, up
  to 50 steps each way (and up to 8 MB of what they hold: a note under the buttons says when older ones were let go): removing,
  adding or picking a row, a mark dragged, points loaded, Convert Points, and what was typed in a cell as one. They
  are the table's own, the project's Undo is not changed by them, and moving the points to another layer ends them. **Keep
  Numbers** ends them too (the earlier steps' numbers were read in the other system). A transformation chosen on its own is not
  undone with the rows; a load or Convert Points brings back the transformation and the system it changed, and Undo or Redo
  refuses to bring back points of a projected system under *Shift and scale only*, which takes degrees. A point
  is `[column, row, x, y]` or `[column, row, x, y, on]`, with `on` `true`, `false`, `1` or `0`
  (another value is refused), and more than 1000 points are refused, with or without `transform`. The
  **Transformation** list picks the fit (*Shift and scale only*, the default, places the layer itself;
  any other warps it). Applying on a scan laid over the view (a picture with no place of its own, from a
  file on this computer or held in the project) fits that layer itself (`keepSource`): the layer keeps its
  file and the fit, each Apply starts again from the file's own pixels, the project saves the file's
  reference and the points (not the warped pixels, which are made again on open), and Undo restores the
  unfitted scan. After an Apply the table shows each point's residual, the red lines join each map point to
  where the fit places its image point (drawn in orange), and **Generate Result** makes the definitive layer
  "<layer> georeferenced" from the scan's file with the points in the table, leaving the adjustable scan
  as it is (the command is `raster.georeference` with `name` on the fitted scan). Pressing it again adds
  another layer; the scan is never replaced.

  A scan laid over the view and not yet fitted can be put nearer its place by hand before any point: **Move Scan**, in
  the Georeference section, turns on a mode in which dragging the scan moves it and dragging one of its four corners
  scales it from the opposite corner, keeping its shape; a blue outline with a handle on each corner follows the
  pointer, and the scan is laid over the new box when the button comes up (the command is `raster.moveScan`,
  `{"layer": "scan", "extent": [west, south, east, north]}` in degrees, one Undo step; it refuses a box that is not
  four numbers with each west below its east and each south below its north, latitudes within ±90, longitudes within
  ±720, and a layer that is fitted or has coordinates of its own). Esc drops a drag under way; it is also the Explore
  tool's key, so it ends the mode. The scan stays a scan: it reopens where it was left and Apply still fits it from its
  file (`raster.georeference` with an `extent` makes a raster with coordinates of its own instead).
  The same mode turns the scan: a round handle on a stem stands above the outline's top edge, and dragging it turns the
  scan about the centre of its box, clockwise as seen on the map (Shift takes the angle to a multiple of 15°); the **Turn
  (°)** field beside the button shows the angle and takes another, applied with Enter (a comma is a decimal point). A
  turned scan is made again from its file each time, never from an earlier turn, so turning it by 30° and then by 0° leaves
  it as it was; moving or scaling a turned scan makes it again from the file too, so one whose file has gone can't be moved
  (put the file back, or Undo); the corners that the turn leaves empty are transparent. A large scan whose turned picture would pass the
  size limit is made at a coarser cell, and says so (`approximated.scan-turn`); one whose pixels can't be held with the
  memory free now (the file's, the scan's and the turned ones together) is refused, with a way out: close other layers or
  crop the file first. It is made on a thread of its own, on several threads for a large one, and Cancel stops it. A turn
  or a move asked while another is being made waits for it and goes on from what it leaves. The
  command is `raster.moveScan` with `"turn"`: degrees clockwise about the centre of the box, any number, kept from 0 up to
  360 (a move with no `turn` keeps the angle the scan has; `0`, or a whole number of turns, turns it back); the box in the project stays the unturned one, and the
  project saves the angle and makes the pixels again as it opens. It needs the scan's file, on this computer or held in
  the project, and refuses a scan read reduced in size, with a way out (crop the file first). Apply still fits the scan
  from its file, which ends its turn.
  Move Scan needs the Web Mercator map facing north and looking straight down (it is off on the globe, in another
  projection, on a turned map and on a tilted one, where a box on the screen is not a box in degrees) and chooses the
  Explore tool: a drag off the scan is a box with Select, and with Measure or another tool it is that tool's own.
  The mode ends when its button is pressed again, a tool is chosen, another layer is chosen in the section or another
  section is opened, or **Pick on Map** or a row's pencil button is pressed (selecting a layer in Contents does not change the
  section's layer); a drag outside the scan pans the map as always. The phone interface doesn't show the
  pane.

  For layers that are not scans, Apply makes a new layer "<layer> georeferenced", as before. A fitted scan is picked
  with the mouse all the same: its pixels are the warp's, so the click is taken back through the fit the
  layer keeps to the pixel of the file under it (`raster.georefPixel`, with `lon` and `lat`); a click
  outside the image is refused, and so is a spline of more than 250 points (use another transformation).
  An image mark of a fitted scan is drawn where the fit puts its pixel, which differs from where the warped
  image shows it by about the fit's residual when the points don't lie on the transformation. The orange image
  mark of a row can be dragged (Esc drops the drag) to move that point: letting go writes the column and row of
  the file's pixel under it, and Apply fits again. The blue square, the row's place on the map, is dragged the same
  way and writes its x and y. A row's pencil button takes its two points again with two clicks on the map (the
  image point, then the map point) without adding a row; Esc, another tool or the button again ends it. Hovering a
  row of the table rings its two marks and thickens its residual line, and hovering a mark highlights its row; a
  click on a mark selects its row, which stays emphasised until another mark is clicked, Esc is pressed (not
  inside a table cell, where it is the cell's) or another tool is chosen, the selected row is removed (removing
  an earlier row moves the selection up with its row), or the table is emptied, replaced or changes layer or
  project (a click on the empty map keeps it). A click on a mark selects its row and does nothing else there,
  so a feature under the mark is not selected by that click. While a pick or a row's Edit waits for its clicks,
  a click places the point and selects nothing. A fit saved before RustGIS kept the file's own size can be
  picked and drawn only on a square scan; the pane says why
  when it draws no image points, and **Load Fit's Points** (shown while nothing is typed in the table) puts the
  points it was fitted with back in it, with their system and transformation, so Apply makes the fit anew. Apply
  sends no output system, cell size or resampling, so a transformation that warps puts the output in the points'
  system, with an automatic cell size and bilinear resampling (nearest for a palette image): a fit made with other
  output options loses them. If its file is missing on open the layer opens with a notice and no pixels; Repair
  Data Source relinks it, keeping the fit.
  The pane fits the points by itself with the chosen transformation, once they, the transformation, the points' system and the scan have
  stayed as they are for a moment (so typing a cell makes one fit), and shows the RMSE and each point's residual and
  leave-one-out error (the browser leaves the leave-one-out error to **Compare All**); in the table each point of the fit has its offset
  in the file's pixels along the columns and rows (*dX*, *dY*), the length of it (*Residual*, with a bar as long as the
  furthest point's) and the error of the fit made without it (*Without*); the furthest point is in the warning colour,
  and a dash is a point the fit can't place (or whose error without it isn't known). As the dock narrows *Without* goes first,
  then *dX* and *dY*, then the bar. A click on a row selects its row, as a click on its mark does, and a click on a mark
  brings its row into view in the table. The pane asks for no fit while fewer points are switched on than the transformation needs, a cell isn't a number yet or
  there are more than 1000 points, and says why. A spline of more than 250 points isn't fitted by
  itself: use **Compare All** or Apply. A fit stopped with Cancel waits for a point, the layer or the points' system to change
  (not for another transformation) and says so. **Compare All** shows the RMSE and leave-one-out
  error of every transformation, the recommended one starred, with why one can't be fitted under the
  table. A warp, the pane's fit and Compare All run on a thread of their own with progress and Cancel, and so does
  a shift and scale; a warp with `path` writes its file beside the place it is for and puts it there as the layer
  lands, so a Cancel leaves what was there. The browser, the Assistant, MCP, scripts and tasks run them where the
  command runs.
- **Control Point Fit** (`raster.gcpFit`) fits a similarity, affine, projective, second- or
  third-order polynomial, or thin plate spline transform to control points and reports how well
  it holds: each point's residual in pixels and map units, the RMSE, and each point's error when
  it is left out of the fit. With `compare` it fits them all and recommends the simplest whose
  leave-one-out error is close to the best.
- **Load Points…** and **Save Points…** in the Georeference section read and write the control points
  table as a QGIS `.points` file, an IIIF Georeference Annotation (`.json`) or a CSV/TXT file, in
  the desktop app, the browser and on a phone (see Control point files in [Rasters](data-formats.md#rasters)).
  A table with typed points asks first: **Replace**, **Add** (the file's points are brought to the
  table's system) or **Cancel**. Numbers in a CSV/TXT file take a decimal point; a file with decimal
  commas is refused. **Read Control Points** (`raster.gcpRead`, the file's text in, the
  points out) and **Write Control Points** (`raster.gcpWrite`, the points in, the text out) are the
  commands behind them, for the command line, Python and MCP.
- **Spectral Analysis** (`raster.spectral`) charts a multiband raster's spectral profile: every
  band's value at points on the map, to compare the signatures of water, vegetation, soil or roofs
  before drawing training samples for a classification. Pick the raster, turn on **Pick Points** and
  click: each click adds a point until you turn it off. Identify's pop-up on a pixel of two bands or
  more has a **Spectral Profile** button that adds that pixel. Up to six points are compared, a line
  each, in the colour of a numbered marker on the map. The x axis is the bands' wavelengths in
  nanometres when the file gives one for every band (see [Rasters](data.md#rasters)), drawn in
  wavelength order, and their numbers otherwise. Hovering the chart shows a band's name, wavelength
  and each point's value; **×** takes a point off, **Clear** all of them, and **Export CSV…**
  (desktop) writes a row per band (its number, name and wavelength) and a column per point. From
  scripts, `{"layer": "scene", "points": [[-43.95, -19.92], [-43.96, -19.93]]}` gives one profile
  per point (up to 1,000; a point off the raster keeps its place with null values, and is said),
  `{"lon", "lat"}` one pixel and `{"zone": "polygons"}` (polygon layer name or id) the mean
  in its selected or first polygon
  (on the desktop, a script's zone is worked out in the background with the script, up to the
  first line that stops it, as said under **Script**; one after it holds the window);
  every answer has the band names and, when the file gives any, `"wavelengths"` in nanometres.
  On a raster read in place, point profiles read every band at full resolution from the source.
  The pane shows **Reading full-resolution spectral point…** and **Cancel** until the answer
  arrives; a failed read adds no sample. Up to six point reads wait in pick order. A source
  change discards an outstanding answer. In-place spectral zones also read full-resolution
  pixels, one bounded tile at a time, with progress and Cancel on desktop and asynchronous reads
  in the browser. The pane shows the pixel count and each band's mean. A pixel counts only when
  every band has a finite, valid value; holes are excluded and overlapping polygon parts count
  each pixel once. Separated parts leave the intervening tiles unread unless conservative projection bounds
  require a larger window, including a whole-raster fallback when a part bounds a pole. Browser planning and
  reduction yield so Cancel remains available. A changed raster or polygon discards the
  outstanding answer. A tile too large
  for the memory budget is refused: clip the source or use a file with smaller tiles. A zone
  polygon too large to snapshot is also refused; this snapshot limit applies to held-raster
  queries too. Source-window planning has a separate memory cap for multipart polygons.
  Simplify or split that polygon first.
  Synchronous browser scripts, and desktop script lines beyond the prepared prefix, cannot await
  source pixels: their point and zone reads use the held overview
  and report `approximated.overview` (so strict mode refuses the loss). Run the command directly
  in the app, or through the Assistant or MCP, for an asynchronous full-resolution answer.
  After GeoLibre's spectral profile.
- **Change Detection** (difference, ratio, percent), **Indices** (NDVI, NDWI, SAVI, NBR, NDBI,
  EVI, CIgreen and GEMI) and the **Pixel Editor** (set the pixels inside a polygon). `raster.index`
  takes `"index"`: `"ndvi"`, `"ndwi"`, `"savi"`, `"nbr"`, `"ndbi"`, `"evi"`, `"ci"` or `"gemi"`.
  The Indices box takes the band numbers in the order blue, green, red, NIR, SWIR (up to five): each
  goes to its own place as typed and a band left out is the command's own (1 to 5). A word that
  isn't a band number is refused when the index reads that band, and is left aside with a notice
  when it doesn't; it never moves the bands after it.
  CIgreen (`"ci"`, Gitelson et al.) is near infrared over green, less one: it isn't bounded to
  -1…1, and a cell where green is 0 or below has no value. GEMI (`"gemi"`, Pinty and Verstraete
  1992) reads near infrared and red as **reflectance from 0 to 1**, so apply the scale and offset
  first (`stac.addIndex` does); a cell where red is 1 or above, or where near infrared plus red
  is -0.5, has no value. Each of these says how
  many cells it left without a value. Change Detection also says a second raster on another grid
  resampled onto the first's (nearest), counts the cells where `ratio` or `percent` has no answer
  (the first is 0) and the cells of the first outside the second, and is refused when it would
  leave no cell with a value.
- **Mosaic Rasters** (`raster.mosaic`) merges tiles of one grid, such as the 1 km tiles of a state
  elevation model, into one raster in their own coordinate system and cell size, optionally
  written to a GeoTIFF: `{"inputs": ["dgm_1.tif", "dgm_2.tif", …], "path": "dem.tif"}`. Inputs
  are layers or file paths; where they overlap, the first one with data wins, or what `"operator"`
  says of the inputs with data in that cell, band by band: `"last"` (the last one wins), `"mean"`,
  `"min"` or `"max"`. The mosaic keeps the first input's data type, no-data value and band names
  whatever the operator. A mean is refused when an input has a colour table or class names. An
  operator other than `"first"` takes inputs of one pixel type (or all floating-point): make
  unlike ones Float32 with Band Math (the expression `b1`) first. In an integer type its values are rounded,
  halves away from zero, and said with a count; a raster resampled in RustGIS may hold decimals
  under such a type, so make it Float32 too to keep them. A see-through cell of an image with
  alpha counts as no data, and a value that comes out equal to the no-data value is said with a
  count. When the first input is 8-bit with no no-data value, and every cell is a whole number from 0
  to 255, the mosaic stays 8-bit: it has no no-data value without gaps, and marks them see-through
  in a colour image (one without alpha gains it; joined again with three-band
  images of its type, those count as opaque), or else with a number no cell holds. When none is
  left it takes -3.4e38, as other types do, and says that its GeoTIFF is Float32. Its colour table is the first
  input's with the colours of the values only later inputs hold; a value that two inputs hold in
  different colours keeps the earlier one's, and that is said. Its section in the
  Workflows pane (Analyze › Workflows, or Command Search) lists them in that order: **Add** puts a
  raster layer at the end, **Add File…** a file read as the mosaic runs and not added to the map,
  and ↑ and ↓ move one. **Overlap** is the operator. **Name** is the new layer's (by default the first input's, with
  `_mosaic`), and **GeoTIFF › Choose…** writes the file too (none by default). In the desktop app
  it runs on a thread of its own, its progress and Cancel in the pane, and a GeoTIFF it writes
  replaces the file only once it is done (Cancel leaves the file as it was). The web app's section
  joins layers only. From the Script pane, the AI Assistant, the command line or Python it runs in
  place. Tiles in different
  coordinate systems or cell sizes, or opened from an overview, are refused rather than quietly
  resampled, as are tiles whose cells don't line up; the mosaic has to fit in memory (120 million
  values, cells times bands, or more on a computer with more memory: see Environments).
- **Project Raster** (`raster.project`) puts a raster on a grid of your choosing, so rasters from
  different sources line up cell for cell (for map algebra, the Suitability Modeler, a series for
  Trend Analysis, or the inputs of a model): `{"layer": "ndvi", "crs": 31983, "cellSize": 100,
  "extent": "Study area", "resampling": "average", "path": "ndvi_100m.tif"}`. It has no pane yet:
  run it from the Script pane, the AI Assistant, the command line or Python. The result is a new
  layer (`name`, by default the layer's name with "projected"). With `path` it also writes a
  GeoTIFF, using the cloud-optimised layout when the result is made in memory.
  - **Exactness:** `nearest`, `bilinear` and `cubic` transform some cells of each row exactly and
    interpolate the others, checking along the way that the two agree to about 0.0005 of a pixel of
    the raster (gdalwarp allows 0.125 by default). A cell whose centre lies that near the edge of a
    pixel can take the pixel beside it.
  - **The grid:** `crs` (by default the layer's), `cellSize` in its units (one number, or
    `[x, y]`; by default about the layer's pixel there), `origin`, a point a cell corner falls on
    (`[0, 0]` by default, so cell corners are whole multiples of the cell size and any two rasters
    projected with the same `crs` and `cellSize` line up), and `extent`: a polygon layer (its
    selected features' bounds, or all of them), `[west, south, east, north]` in degrees or
    `"view"`, by default the layer's footprint. The extent is widened to whole cells.
  - **Another raster's grid:** `"grid": "dem_100m"` takes its coordinate system, cells and extent
    exactly, instead of `crs`, `cellSize`, `origin` and `extent`.
  - **Resampling:** `nearest` (the default: it never invents a value, which is right for classes),
    `bilinear` or `cubic` sample each cell at its centre. A cell whose centre falls on a no-data
    pixel (or on NaN, with or without a no-data value; in a colour image, no-data in every
    colour channel, alpha aside) is no-data; otherwise they interpolate from the pixels around it that have a value,
    as gdalwarp does. Going coarser, they skip the detail between cell centres and can give a jagged
    result, where gdalwarp widens its kernel to smooth it. `average` and `mode`
    take every pixel whose centre falls in the cell (no-data skipped), its mean or its most frequent
    value (of those tied, the one that reaches the top count first, the pixels taken row by row, as
    in GDAL), which is what a coarser grid of elevation or land-cover classes should hold. A
    cell no pixel centre falls in, on a grid finer than the raster, takes the pixel under its
    centre. A cell across the antimeridian of a source that spans -180° to 180° takes the pixels on
    both sides of it (in an output whose x grows eastward; a cell over half the globe wide in one
    that runs east to west can't be told from one across it). A source that runs from 0° to 360°
    is not wrapped, and `bilinear` and `cubic` still clamp at the seam instead of reading across
    it. Classes take `nearest` or `mode`, continuous values `bilinear` or `cubic`, or `average`
    going coarser. A whole-number pixel type keeps its type, so its mean is rounded. On a colour
    image the colours count as much as their pixels are opaque, and `mode` is taken band by band
    (each channel's most frequent value among the pixels that show). Class names are kept with
    `nearest` and `mode`; other methods remove them with a notice naming the affected bands.
    Palette images use `nearest` for sampling and `mode` for aggregation, keeping their classes.
  - Cells off the raster use 0 in every band when the image has alpha or gains it, so they are
    see-through. Otherwise an explicit no-data value takes precedence. Without either, every
    band uses NaN when any band has class names, the type is floating-point, or RGB data has
    more than three bands (for example RGBI, whose fourth band is data). Other unlabelled
    whole-number data uses 0. A three-band RGB image without alpha or no-data gains an alpha
    band for its outside cells.
  - Datums are shifted through each system's transformation to WGS 84 (a Helmert step for SAD69
    or Córrego Alegre, a few metres from the IBGE's grid shifts), not the transformation for the
    pair that drawing and tools in a projected system use ([Coordinate Systems and
    Accuracy](coordinates.md#transformations-between-systems)).
  - A local tiled GeoTIFF read in place is projected from its full-resolution pixels in blocks.
    The result is a tiled GeoTIFF with overviews, at `path` if supplied or in the project's results
    folder. In the desktop app, run Project Raster as a standalone command outside a script or
    model so you can see its progress and cancel it. If the output's tile rows exceed the memory
    budget, choose a coarser cell size or a smaller extent. If a source window exceeds the budget,
    choose a finer cell size or clip the source first. Other inputs still require the result to
    fit in memory. If one is projected from an overview, the result says which resolution it used.
- **Polygons to Raster** (`raster.rasterize`) burns a polygon layer onto a grid, so soil,
  geology or land-use units line up cell for cell with rasters put on that grid by Project Raster:
  `{"layer": "Soils", "field": "unit", "grid": "ndvi_100m", "path": "soils_100m.tif"}`. It has no
  pane yet: run it from the Script pane, the AI Assistant, the command line or Python. The result
  is a new layer (`name`, by default the layer's name with "raster"), and with `path` a
  cloud-optimised GeoTIFF too.
  - **The grid** is given as for Project Raster: `"grid"`, another raster's grid taken exactly, or
    `crs` (by default the projected system the layer holds its coordinates in, else the one it was
    read in), `cellSize` (required), `origin` (`[0, 0]` by default, so the result lines up with any
    raster projected with the same `crs` and `cellSize`) and `extent` (by default the polygons'
    bounds). The polygons are burned from their own coordinates: as they are on a grid in their
    layer's system, else converted straight into the grid's, by the transformation between the
    two datums where they differ. Raster clip and a spectral zone take a polygon the same way.
  - **What a cell takes:** a cell takes a polygon's value when its centre falls inside it, holes
    cut out. A numeric `field` gives its values; a text `field` gives codes 1 to n, in sorted order
    of its values. A table named after the result with "classes" (`code`, `value`), numbered if
    the project has a table of that name, holds every code; the result's `classTable` names it,
    its `classes` lists the first 256, and `classCount` gives the total. With no field, every
    polygon gives `value` (1 by default), a mask.
  - Where polygons overlap, the later feature wins, as GDAL burns. With a selection, only the
    selected features are burned. Features the layer's definition query hides are never burned, and
    don't size the default extent. Features with no value in the field, with no valid polygon, or
    holding no cell centre are skipped, and the result and a notice count them.
  - Cells under no polygon take `nodata` (0 by default). A polygon whose value is the no-data
    value is refused, so give another `nodata`, such as 255, when 0 is a class.
  - **Pixel type:** bytes when every value and the no-data value are whole numbers from 0 to 255,
    16-bit when they are up to 65,535, and 32-bit floating point otherwise. Past 16,777,216, 32 bits
    no longer hold every whole number, so a whole number past it is refused, from an Integer field,
    a text field's codes or `value`; for an Integer field, a text field gives codes instead. Any
    other value that 32 bits can't hold exactly, a Double field's included, is rounded, and a notice
    counts them. Up to 256 whole-number values are drawn with unique values.
  - **Limits:** a polygon narrower than a cell can hold no cell centre and be missed; there is no
    "all touched" rule, and lines and points aren't burned. The grid has to fit in memory (120
    million cells, or more on a computer with more memory; 32 million in the web app): a grid past
    that is refused before anything is burned. A layer read in place (only the part in view loaded)
    is refused until all its features are loaded. Taken from a raster read from its overview, the
    grid is the overview's, and a notice says so. Run from Command Search in the desktop app, it
    runs on a thread of its own, its progress and Cancel in the Workflows pane, as the Analysis
    workflows that make a raster do, and a GeoTIFF it writes replaces the file only once it is done
    (Cancel leaves the file as it was). There is no cap on its work: each polygon fills the cells
    it covers, so many large polygons on a fine grid take time in proportion.
- **Classification Wizard** (unsupervised k-means) and **Classification Tools** (minimum distance
  from training polygons). Training polygons held in a coordinate system of their own are read as
  they are: a pixel's centre is converted into their system to be tested, straight by the
  transformation between the two datums where they differ, as for Deep Learning Tools.
- **Mensuration**: distances along the surface, heights between two points, areas, and volumes
  above or below a base height, with a list of results.

### Trend analysis

**Trend Analysis** (`cube.trend`, in the Workflows pane after Change Detection) asks of a series of
rasters whether each cell is changing, how fast, and how surely: an NDVI series greening or
browning, a temperature series warming. Each cell gets **Sen's slope**, the median of the slopes
between every two dates, which holds up against outliers such as a cloud left in an NDVI scene,
and a **Mann–Kendall** test of whether the trend is significant.

- **The series** (a data cube) is any of:
  - raster layers, a date each, dated by their names or their files' (`ndvi_2024-06-01`, MODIS's
    `A2024153`, `2024-06`, a year) or by the `dates` given: `{"layers": ["ndvi_2015", "ndvi_2016",
    …]}`. A layer on another grid than the first one listed is resampled onto it (nearest
    neighbour, as Raster Functions › Resample does) as it is read, so a scene with another cell size
    or coordinate system takes part. The first layer sets the cell size: a finer layer gives one of
    its pixels to each cell, not their mean. Cells a layer doesn't cover are empty that date. The
    Workflows pane's Dates field takes the dates separated by commas;
  - a Zarr variable along its time dimension, by its layer or its store, as for Summarise over time
    (see [Data](data.md)): `{"path": "air.zarr", "variable": "t2m"}`;
  - a raster of several bands, a date each, as Earth Engine and openEO export, dated by the bands'
    names (the descriptions GDAL writes in the file, or in an `.aux.xml` next to it: `NDVI
    2024-06-01`) or `dates`: `{"layer": "ndvi_2015_2024", "dates": ["2015", "2016", …]}`;
  - a STAC collection's band, read in place from its cloud-optimised GeoTIFFs over an
    area, as Add as Time Series finds them (see [Web data](web-data.md)): `{"url":
    "https://data.inpe.br/bdc/stac/v1", "collection": "mod13q1-6.1", "asset": "NDVI", "bbox": [-46,
    -10.95, -40.35, -2.7], "start": "2001", "end": "2025"}`. Each date's files (a grid tile each,
    MODIS's h13v09 and h13v10 for Piauí) are put together on one grid, each scaled as its own
    metadata says (NDVI's 0.0001). `"cellSize"` reads the level of the files' overviews nearest
    it (`1000` reads MODIS's 926 m one), which reads far fewer bytes; by default the full images.
    An overview is often one pixel taken from each block (the Brazil Data Cube's are), so a cell is
    then one 250 m pixel, which can differ much from the place's mean; `"resampling": "average"`
    makes each cell the mean of the full images' pixels in it, reading those (16 times the bytes
    at 1 km from 250 m). It needs every file's corner on a cell's corner, as MODIS's tiles are; a
    file on a grid shifted by part of a cell is refused: set `"resampling": "nearest"` and run it
    again. A file's no-data value is skipped, from its header or from its asset's metadata
    (`raster:bands` `nodata`). Where two tiles' files overlap on a date (items without a tile
    name are told apart by footprint), a cell is the mean of their values, while the data cube on
    the map shows one of them. This source is given as parameters (Command Search, a script, the
    assistant, the command line). In the desktop app, one run from Command Search searches and
    reads on a thread of its own, with progress and **Cancel**, as for a Zarr store's address; from
    a script or the assistant the app waits for it with no Cancel, so keep the area and period
    small there, or run a large one from the command line (see **Long runs** below). The web app reads it too
    (see **In the web app** below).
  - an entry of the catalog of data cubes (see [Web data](web-data.md)), by its id: `{"cube":
    "bdc-mod13q1-ndvi", "bbox": [-46, -10.95, -40.35, -2.7], "start": "2001", "end": "2025"}`
    fills in the collection's API, band, cell size and cloud cap, or a Zarr entry's store and
    variable. In the app, **Trend Analysis…** on a cube of Home › Add › Web Data › Data Cubes opens
    this section on it: a STAC cube is read where the map is, a Zarr cube whole.

  For the mean of a finer layer's pixels in each cell, or for a grid of your own, put the rasters
  on one grid first with Project Raster (`"grid"`, the first one's, and `"resampling":
  "average"`).
- **The test:** NDVI and temperature series are autocorrelated, which makes the plain test report
  too many significant cells, so the default is the **modified Mann–Kendall** test of **Hamed &
  Rao (1998)**: the variance of S is corrected by the autocorrelation of the detrended series'
  ranks, at the lags significant at the test's level. The others:
  - **Yue & Wang (2004)**, from the lag-1 autocorrelation of the detrended series;
  - **Seasonal** (Hirsch et al. 1982), for a series with a yearly cycle: the test is made within
    each season (`"seasons": 12` for months, 23 for 16-day composites) and summed, and Sen's slope
    comes from pairs within a season;
  - **Mann–Kendall** for independent values.

  The definitions follow `pymannkendall`'s, ties included.
- **Options:** the significance level (`"alpha"`, 0.05), the slope per year or per decade (from the
  real dates, so uneven spacing is handled), a period (`start`, `end`; a whole number from 1000 to
  9999 is a year, and an end given as a year or a month takes all of it), a season across years
  (`"months": [12, 1, 2]`), and the dates a cell needs (`"minValid"`, by default half of them, at
  least 4). Missing values and no-data are skipped cell by cell.
- **Outputs:** four 32-bit layers, kept in the project as GeoTIFFs: Sen's slope, the test's Z, the
  p-value, and the slope where p < alpha (no-data elsewhere), the one a map usually shows on a
  diverging ramp centred on 0.
- **Size:** the cube is read into memory a slice at a time, up to 64 million values (cells times
  dates; 16 million in the web app) and 2,000 dates. A STAC collection's area is read in **pieces**
  instead, bands of rows each within that block (a whole number of the files' tile rows where they fit),
  eight dates at a time, and the outputs are put together: Piauí at about 1 km over 25 years of
  16-day composites (645 × 984 cells × 576 dates) is six pieces. Its area is up to 25 million
  cells. The seasonal test compares only pairs within a season, so its time limit counts those.
  It runs in the background with progress and Cancel.
- **In the web app:** a STAC collection's trend or summary (`cube.trend`, `cube.reduce`) runs in
  the browser too, from Trend Analysis, Command Search, a script or the assistant. The call
  answers `{"pending": true, "summary": n}` at once, the dates are read one after another while
  the status bar shows the progress and Cancel, and the layers are added once read, as one step of
  Undo (a script's later lines run before they are added; a failure or a Cancel is said). They are
  added to the map they were asked for on: with another map shown when they land, nothing is
  added and that is said, and so is a caller (the assistant, a plugin) stopped since. Items
  whose files are reached through signed addresses (the Planetary Computer's) are refused, as on
  the desktop. A public bucket's region isn't probed there: an `s3://` file is read at the region
  its address names, else at AWS's global endpoint, and a bucket that endpoint doesn't reach
  (Digital Earth Africa's) fails when its file is read, naming it. The browser's limits apply (16
  million values a piece, 50 million pairs of dates for a trend), the summaries waiting to be
  added hold at most 512 MB together, and the files' servers have to allow the browser's requests
  (CORS). A layer, a raster's bands or a Zarr variable is worked out in the call, as before.
- **Long runs:** in the desktop app, a trend run from Command Search takes the panes' limit on
  pairs compared (20 billion). One run from the Script pane or the assistant waits with no Cancel,
  so it takes a tenth of that (2 billion), as Python does.
  `rustgis-cli run`, where nothing but a shell waits on it, takes the panes' limit (20 billion):
  Piauí's 576 composites at about 1 km with the seasonal test (about 4.4 billion pairs)
  run in one call there, and `rustgis-cli run` prints its progress (`cube.trend: 42%`). There, a
  STAC collection's search also takes up to 10,000 items for a trend or a summary (a state's four
  MODIS tiles over 25 years are 2,304). In the app, whose Script pane and assistant wait for the
  search with no Cancel, and in Python, it takes 2,000, as a data cube on the time slider does.

```sh
rustgis-cli run --cmd 'cube.trend={"layers":["ndvi_2015","ndvi_2016","ndvi_2017","ndvi_2018"],"per":"decade"}'
rustgis-cli run --cmd 'cube.trend={"url":"https://data.inpe.br/bdc/stac/v1","collection":"mod13q1-6.1","asset":"NDVI","bbox":[-46,-10.95,-40.35,-2.7],"start":"2001","end":"2025","cellSize":1000,"test":"seasonal","seasons":23,"per":"decade"}' --save piaui.rgis
```

### Summarising a data cube over time

**Summarise a Data Cube over Time** (`cube.reduce`) makes rasters of one statistic of each cell
over the dates of any of the series Trend Analysis takes (layers, a raster's bands, a Zarr
variable, a STAC collection's band): **mean**, **median** (the mean of the two middle values for
an even count), **min**, **max**, **sum**, **std** (the population standard deviation), **count**
of values, or **countAbove** a threshold (`"above"`), as Summarise over time does for a Zarr
variable (see [Data](data.md)); or **first**, each cell's value at its first date with one, in the
order `"order"` gives: `"date"` (the earliest first, the default without a mask), `"-date"` (the
latest first) or `"clear"` (below); or **firstDate**, the date of the value first takes in each
cell, as the number of days since 1970-01-01 (empty where no date has a value), its legend naming
each date held, a colour each (past 256 dates, the default stretch, the dates still named in the
band; a day before 1970 is labelled by its number). A band's names are indexed by day, so a run's
layers hold 2 million of them in all, about a hundred layers of today's dates: the layers past
that keep their days unnamed, drawn as a stretch, and that is said. First and firstDate read the dates in that order and leave out what can't change a cell: a
date whose cells all hold a better date's value is not read, nor a STAC item whose mask lets
through only such cells (an item whose mask file doesn't cover all of its part of the area is
read, so the pixels outside it are counted and said; and nothing is left out when `"minValid"`
asks a cell for more than one date), so a dry season's composite reads little past its clearest
dates. The median holds every date's value of
the cells being read, within the run's 64 million values on the desktop and 16 million in the web app (cells × dates,
4 bytes each: up to 256 MB; a STAC collection is read in pieces that keep to it), and like first
and firstDate is the data cube summary's only.

- **Cloud-free composites:** a STAC collection's dates can be masked by each item's own quality band
  with `"mask"`: `{"asset": "SCL", "keep": [4, 5, 6]}` takes a cell at a date only where the same
  item's SCL has one of those classes, `"drop": [0, 1, 3, 8, 9, 10]` every class but those, and
  `"bits": {"set": [6], "unset": [1, 3, 4]}` the cells of a bit mask (Landsat's `qa_pixel`) with
  every bit of `set` on and every bit of `unset` off. Classes are whole numbers. A cell with no-data
  in the mask (its header's, or the value its STAC metadata names) is never taken, nor one outside
  the mask's file (said, with how many). The mask is read onto the band's grid by nearest neighbour
  (SCL at 20 m under a 10 m band), at its overview nearest the band's cells, and an item without the
  mask's asset is left out and said. With a mask, **first** takes the dates by their clear share of
  the area by default (`"order": "clear"`): each date's masks are read over the area first,
  overlapping tiles counted once (at an overview of about a million pixels for a large area), and
  the clearest date gives each cell its value, the next clearest the cells still empty, and so on
  (the best pixel). A tile's `eo:cloud_cover` says little about a small area, so it isn't used.
  **median** of the masked dates gives a smoother composite, with no seams between dates, where
  several dates are clear. Any statistic takes a mask, and so does a trend (`cube.trend`). With
  first and median, a cell no date has clear is left empty; the counts give 0 there (see Missing
  values below). The example below keeps SCL's dark areas (2) and unclassified pixels (7), which a
  hilly area needs (they can hold shadows or low cloud): drop them for a stricter mask.

- **Several bands:** `"assets": ["B04", "B03", "B02"]` (instead of `"asset"`) reads 2 to 16 of a
  collection's bands from the same items and makes one layer of a band for each, drawn as RGB when
  there are three. It takes **mean**, **median**, **first** and **firstDate** (one band: the date
  all of them were taken at), which keep each cell's bands
  together: a pixel goes in at a date only with a value in every band (one with a value in only
  some is left out at that date, and said with how many), so an averaged cell's bands are the mean
  of the same pixels, first takes all its bands from the
  same date, and median takes them from one date too, the one whose bands' sum is the middle (the
  lower of the two middle ones for an even count), not each band's own middle, which can mix dates
  into a colour no date had. The bands have to be on one grid of pixels (one cell size); a
  band on another is refused, and an item without all of them is left out and said.

- **Classes:** a series of categorical rasters, such as yearly land-cover maps (MapBiomas, ESA
  WorldCover), is summarised as classes with eight more statistics:
  - **mode**, each cell's most frequent class, the least of those tied (`"majority"` too);
  - **modeCount**, at how many dates it had that class;
  - **variety**, how many classes it had;
  - **changes**, how many times its class changed from one date with a class to the next, in date
    order. A date with no data is skipped, so A, no data, B is one change. Within each group, so by
    year a change is one within the year;
  - **longestRun**, the class it kept for the most dates in a row, in date order, the least of those
    tied. A date with no data neither breaks a run nor adds to it, so A, no data, A is a run of two;
  - **longestRunLength**, how many dates that run lasted;
  - **frequency**, a layer for each class met (`… frequency 1985–2023 class 3`), each cell's count
    of dates in that class. By year or month, a layer for each class of each group;
  - **countIn**, at how many dates it was one of the classes given (`"classes": [3, 4, 5]`, whole
    numbers from 0 to 255), such as the years a cell was forest.

  They take the values as classes: a value that isn't a whole number (an NDVI) is refused with the
  value, as is a run with more than 1,000 classes, or more than 64 million cells × classes in the
  groups being read at once (16 million in the web app; for frequency, whose classes are each a
  layer, the outputs' 32 million values). These are the data cube summary's only: Summarise over time for a
  Zarr variable refuses them and points here. Mode, modeCount, variety and frequency keep a count
  of each class in each cell while they read, 2 bytes a class, for each group being read: by
  month, every month's at once, so a large area by month may need a smaller area or a group by
  year. **changes**,
  **longestRun** and **longestRunLength** read a STAC collection one date at a time, in order, so
  they are slower there than the other statistics, which read several dates at once.

- **Groups:** `"by": "all"` (the default) makes one layer of the whole period, `"year"` one for
  each calendar year (an annual mean NDVI from 16-day composites), `"month"` one for each month of
  the year across the years (a climatology). `"start"`, `"end"` and `"months"` pick the dates as for
  a trend.
- **Missing values:** no-data and missing values are skipped cell by cell. A cell keeps no value
  where it had fewer values than `"minValid"` (a share of its group's dates, 0 by default: 0.5
  wants half of a year's composites); with the default, **count**, **countAbove**, **countIn**,
  **modeCount**, **variety**, **changes**, **longestRunLength** and **frequency** give 0 where a cell
  never had a value, and **mode** and **longestRun** give none.
- **Size:** the slices are folded into running totals as they are read, so a long period takes no
  more memory than a short one; a STAC collection's area is read in pieces, as for a trend (the
  web app reads it as it reads a trend's: see **In the web app** under Trend analysis). The
  outputs hold up to 32 million values (cells times groups; 8 million in the web app). A summary by
  month keeps every month's totals while it reads, up to five times the outputs' memory for
  **std** (three for mean, min, max, sum and countAbove), so a large area by month may need a
  coarser cell size or a smaller area. First and firstDate read one group after another, so they
  hold the totals of the groups of the dates being read, one at a time read in turn (16 bytes a
  cell, and 4 more for the best date's rank).
  `rustgis-cli run` takes a STAC collection's search up to
  10,000 items, as for a trend (the app and Python 2,000), and prints a summary's progress
  (`cube.reduce: 42%`). In the desktop app, one run from Command Search reads on a thread of its
  own, with progress and **Cancel**. The layers
  are named after what they hold (`NDVI mean 2001`, `NDVI mean 2001–2025 month 03`, or the
  `"name"` given and the group) and kept in the project as GeoTIFFs.

```sh
rustgis-cli run --cmd 'cube.reduce={"layers":["ndvi_2015","ndvi_2016","ndvi_2017","ndvi_2018"],"stat":"max"}'
rustgis-cli run --data cobertura_1985.tif --data cobertura_1986.tif --data cobertura_1987.tif --cmd 'cube.reduce={"layers":["cobertura_1985","cobertura_1986","cobertura_1987"],"stat":"changes"}'
rustgis-cli run --cmd 'cube.reduce={"url":"https://data.inpe.br/bdc/stac/v1","collection":"mod13q1-6.1","asset":"NDVI","bbox":[-44.8,-7.5,-44.3,-7.0],"start":"2001","end":"2025","cellSize":1000,"stat":"mean","by":"year","minValid":0.5,"name":"NDVI"}' --save urucui.rgis
rustgis-cli run --cmd 'cube.reduce={"url":"https://data.inpe.br/bdc/stac/v1","collection":"S2-16D-2","asset":"B04","mask":{"asset":"SCL","keep":[2,4,5,6,7]},"bbox":[-43.003,-20.838,-42.754,-20.655],"start":"2025-06-01","end":"2025-08-31","stat":"first","name":"B04 cloud-free"}' --save vicosa.rgis
rustgis-cli run --cmd 'cube.reduce={"url":"https://data.inpe.br/bdc/stac/v1","collection":"S2-16D-2","assets":["B04","B03","B02"],"mask":{"asset":"SCL","keep":[2,4,5,6,7]},"bbox":[-43.003,-20.838,-42.754,-20.655],"start":"2025-06-01","end":"2025-08-31","stat":"median","name":"RGB cloud-free"}' --save vicosa_rgb.rgis
```

## Categorical raster area by zone

**Tabulate Area** (`tabulateArea`) makes a standalone table with one row per polygon zone
and one column per raster class: for example, acres of each land-cover class in each census
tract. Open it in the Tools pane. Choose `raster`, `zones`, and a 1-based `band` (default 1).
Only selected zone features are used when the layer has a selection. With no `zoneField`, each
feature gets a row identified by its `zone_id` (the feature ID, as text). With one field,
equal values form one zone, sorted by value; null values form their own zone. Overlapping parts
or features of the same zone count a cell once. Different overlapping zones each count it.

The output has a `class_<value>` column for every distinct valid value in the chosen band,
sorted numerically, including classes absent from the zones. A name colliding with the zone
field gets a numeric suffix. Classes absent from a zone have zero values. Zones outside the
raster, or containing no valid cells, still have rows of zeros and are counted in a notice.
NoData and non-finite cells are excluded and their count **inside zones** is reported, once per
zone; overlapping zones can therefore report the same missing cell more than once.

`measure: "Area"` is the default. `unit` uses the same conversions as Calculate Geometry:
`km2` (default, as in Tabulate Intersection), `m2`, `ha`, `ac`, `ft2` or `mi2`.
`measure: "Count"` instead puts integer cell counts in the class columns.

Cells are counted by **centre**, as in Zonal Statistics: a cell whose centre is inside a zone
contributes its whole area; there is no partial-cell weighting. Zones held in a projected
system are placed on the raster's grid from their own coordinates (converted straight into the
raster's system when it is another); other zones are placed from longitude/latitude. Invalid
features and parts that cannot be placed on the raster are
counted in notices, with valid features and grid-projected parts retained.

For geographic and **Web Mercator** rasters, cell corners are transformed to WGS 84 and
measured on the ellipsoid using geodesic edges. This gives ground area instead of Web
Mercator's inflated map area. WGS 84 longitude/latitude and Web Mercator grids share a cache
of cell areas by raster row; every worker uses the same first-column representative, keeping
results identical across thread counts. Other geographic datums and axis orders retain
per-cell measurement because their transformed cell areas can also vary across a row.
A cell whose area cannot be measured causes an error.

Other projected rasters use the absolute pixel width times pixel height, converted from the
CRS's linear units to square metres. The tool reports this **area in the raster's projection**
in a notice. RustGIS does not currently classify equal-area projections, so all projected
rasters except Web Mercator receive that notice for Area measurements. Use an equal-area
raster for ground-area summaries: a 30 m equal-area raster contributes 900 m²
(900 / 4046.8564224 acres) per cell. Count measurements need no area conversion or notice.

```json
{"tool":"tabulateArea","params":{"raster":"LandCover","zones":"Tracts","zoneField":"GEOID","unit":"ac","output":"CoverAcres"}}
```

Use this with `gp.run`, then export the resulting table as CSV. Like Pivot Table, the tool
refuses more than 1,000 class columns or 10 million output values. On the desktop it runs in
the background with progress and Cancel; independent zones use several threads within the
mask memory budget. Each zone's mask is filled as one step before its cells are scanned, so
Cancel can wait for that mask fill to finish.

## LiDAR terrain and surface

In **Analyze › Geoprocessing**, choose **LiDAR Terrain and Surface**. Use a complete
point layer in a local projected coordinate system with numeric `z` and
`classification` fields. A selection on a fully loaded layer limits the input.
Clear selections on streamed layers first. Display samples cannot stand in for whole clouds.

Choose a north-up reference raster in the same CRS or set a cell size in horizontal
map units. With a cell size, the first centre is at the minimum x and maximum y of
the input before filtering. With a reference, missing values in band 1 mask the
outputs. Ground points outside the mask can still contribute within the search radius.
If the reference opens at reduced resolution, load a smaller crop at full resolution
so the output retains the original cell size.

The surface (DSM) records the highest valid elevation in each cell, excluding
noise classes 7 and 18. The tool reports how many points the DSM skipped,
counting noise first, then points outside the grid and points on NoData.
Missing or invalid elevations are reported separately. Terrain (DTM) uses
class 2 points within the radius of each centre, weighted by inverse squared distance.
Exact matches take precedence and ties are averaged. Both outputs preserve the
source elevation units. Empty cells remain NoData in the respective model.

For each ground point, the tool checks a rectangular search window clipped to
the grid. If these windows total more than 400 million candidate cell-point
pairs, reduce the search radius, choose a coarser grid or clip the input.

For example, run `lidar.grid` with
`{"input":"points","cellSize":1,"radius":1.5}`.

## Checking an elevation model

**Check DEM** (`checkDem`) finds what a relief shading shows glaring and a stretched grey raster
hides: seams between tiles, voids filled at another level, cliffs at a reservoir's edge in a
surface model, spikes, pits, and no-data the file doesn't declare. It writes a point per finding,
with `kind` (`step`, `spike`, `pit`, `out of range` or `flat run`), `size` and the `elevation`
there, and a summary of the counts and the share of the cells with a value affected, each cell
once. It reports and changes nothing.

A **step** is a drop to a neighbour of more than `stepHeight` (default 20) and more than
`stepRatio` (default 5) times the larger of the drops just before and after it on the same line. A
cliff whose face goes on dropping, cell after cell, is not one; a face one cell high between
flatter ground is. Its `size` is the drop. A **spike** or a **pit** is a cell more than
`spikeHeight` (default 30) above or below the median of its eight neighbours; its `size` is how
far. A run of **out of range** values along a row lies below `lowest` (default −500) or above
`highest` (default 9,000), such as −32768 or −9999 written for no-data; those values are left out
of the rules above, so a hole of them isn't also a ring of pits. A **flat run** is a run of at
least `runLength` (default 100) cells along a row at the band's lowest or highest value in range: a
no-data of 0, or the sea held at 0, which the summary names so that you look before masking it. A
lake held level at any other value is not one. A run is placed on its middle cell; its `size` is
its length in cells, and its `elevation` the run's first value. Heights are in the model's
elevation unit. Cells at the edge, or next to no-data or a value out of range, can't follow every
line, and the summary says how many; the spike and pit rule skips a cell missing one of its eight
neighbours. The layer holds the first 100,000 findings, from the top row down; the rest are
counted. On a 1-second SRTM tile of the Quadrilátero Ferrífero, 82% of the steps lie within a cell
of where SRTM and the Copernicus 30 m model differ by more than 10 m, and 88% of the spikes and
pits; the clean ANADEM terrain model of the Serra do Brigadeiro has 16 steps per million cells, and
no spikes or pits. On the desktop it runs in the background with progress and Cancel.

## Flowpath characteristics

**Flowpath Characteristics** (`flowpathCharacteristics`) measures the 10-85 and centroidal flowpaths of
a layer of longest flowpaths, as HEC-HMS's Basin Characteristics defines them, from an elevation
model. In the GeoLibre suite, fill the model's depressions (Fill Depressions), then run Longest
Flowpath to make the lines. Give this tool that line layer (`flowpath`), the filled model (`input`,
and its `band`) and, for the centroidal flowpath, the basins as polygons (`basins`).

It writes a line layer with up to three rows for each flowpath, with `source` (the flowpath's row,
from 1), `kind`, `LENGTH` in metres, `UP_ELEV` and `DN_ELEV` (the heights at the upstream and
downstream ends of the row) and `AVG_SLOPE`, the fall over the length in percent. The rows are
`longest` (the whole flowpath), `10-85` (from 10% to 85% of its length, measured from the outlet)
and, with `basins`, `centroidal` (from the outlet to the point on the flowpath nearest the centroid
of the basin that holds the flowpath's midpoint). The names and units follow the Python in
[#3084](https://github.com/opengeos/RustGIS/issues/3084).

Each flowpath is turned to run from its outlet, its end with the lower height, and measured along
the line on the WGS 84 ellipsoid, so a length in metres doesn't depend on the line's or the model's
coordinate system (a length measured in a projected plane differs by the projection's scale).
Heights are those of the cell under each vertex, read as metres and interpolated along the line
between vertices; the model is not resampled. The basin's centroid is taken in longitude and
latitude, which is close for a basin well under a few degrees wide, and the nearest point on the
flowpath is found on the ellipsoid, along each segment's geodesic.

What can't be measured is left out and counted: a feature that isn't one line of two or more
points, one wider than 180° of longitude, with no length, with fewer than two points on the model,
or as high at both ends; a segment whose height is off the model or no-data; a flowpath in no
basin, in a basin wider than 180° of longitude, or whose nearest point to the centroid is the outlet. A basin with no geometry, or with a coordinate that isn't a number, is left out and counted; heights read from an overview of the model, or interpolated at a row's end across no-data cells, are said as approximations. The tool says when a segment doesn't
fall toward its outlet (a model whose depressions aren't filled), and refuses when nothing could be
measured. Only the selected features are measured when some are selected. On the desktop it runs in
the background with progress and Cancel.

## Texture shading

**Texture Shading** (`textureShading`) draws the drainage network and the ridges between the
valleys at every scale at once, with no light direction: Leland Brown's texture shading, the
fractional Laplacian of the elevation model. In frequency it multiplies the elevations by `|k|^α`,
with `alpha` (default 0.5) more than 0 and at most 1: 0.8 sharpens the small valleys, lower values
keep more of the large ones. Ridges come out light and valleys dark. The result is stretched to 0–1
between the `lowPercent` and `highPercent` percentiles of its cells (defaults 0.5 and 99.5), and
written as a 32-bit raster on the model's grid, to draw in grey, multiply with a hillshade or
classify. The model's mean is removed and its edges are mirrored 64 cells out before the filter,
so one edge doesn't bleed onto the other. Cells are measured in metres, a geographic model at its
middle's latitude, as the hillshade does, and the tool says so. A cell with no value stays without
one; the texture around it takes it as level ground at the model's mean, and the tool says how many
there are. A no-data value near Float32's limit that the model doesn't declare overflows the
texture and is refused: set it as the file's no-data value first. Percentiles that both fall on
one value of a texture that isn't flat are refused too: widen them. At its peak it holds two
working grids of 16 bytes for each cell of the model and its margins, about 8 times a Float32 model
and more by its margins; the stretch after them holds 8 bytes a cell. On the desktop it runs in the
background with progress and Cancel.

A Shaded Relief layer can draw the same texture as one more light, with no raster written: see
**Texture** under [Rasters](data.md#rasters).

## Contour lines and polygons

**Contour** (`contour`) draws the contour lines of a raster band, the **contour polygons** (the
areas between two levels, each with its lower and upper value), or the **contour shells**
(everything at or above each level up to the highest value). Lines, bands and shells come from one
marching squares on the cell centres, so the edges of a band or shell are the contour lines, vertex
for vertex.

- `input` is the raster and `band` (default 1) the band. The levels are `interval` (more than 0)
  counted from `base` (default 0), so an interval of 10 and a base of 5 give 5, 15, 25…, or `levels`,
  a list such as `[100, 250, 500]` or text such as `"100, 250, 500"` (sorted, repeats dropped); give
  one of the two (a `base` other than 0 goes with an interval only, and is refused with a list).
  `zFactor` (default 1) multiplies the values first, to change their unit: levels,
  `ELEV`, `ELEV_MIN` and `ELEV_MAX` are in the values times it. At most 10,000 levels are made: an
  interval that would make more is refused, saying how many.
- `outputType` is `Lines` (default), `Polygons`, or `Shells`. Lines are one feature per line, with
  the level in `ELEV` (a Double); a closed line ends where it starts. Polygons are one multipolygon
  per band, with `ELEV_MIN` and `ELEV_MAX` (Doubles, the names GDAL uses): a band holds what is at
  or above `ELEV_MIN` and below `ELEV_MAX`, except the last band, which also holds its `ELEV_MAX`,
  the highest value. The first band starts at the lowest value, and the last ends at the highest,
  which the message says only when those bands are written. Shells are one multipolygon per level in
  range with everything at or above `ELEV_MIN` up to `ELEV_MAX` (the highest value in the band,
  after `zFactor`); each shell's area equals the sum of the bands from its level up. Bands and
  shells with no area are not written. The bands that are written add up to the area covered, with no overlap, and have holes
  where a higher band lies inside and where cells have no value (shells have holes only around lower
  pits/craters and cells with no value); a ring left out (one with no area, or too little to tell
  from rounding, or one that could not be closed) is reported as a loss, so a band or shell may have
  a gap there.
- `mask` is an optional polygon layer (selected features are used when it has a selection). When
  given, the mask is reprojected to the raster's coordinate system and the contour lines, bands or
  shells are clipped to it, so bands and shells crossing the study area's edge are closed along the
  mask's boundary. A mask that is not polygons, or that misses the raster's valued area entirely, is
  refused. Where the mask reaches past the squares of four valid cell centres (outside the raster's
  edge or on no-data), the contours stop short of the mask's boundary there and a
  [`dropped.mask-coverage`](loss-codes.md#dropped.mask-coverage) loss reports how much of the mask's
  area has no contour coverage; a mask fully inside the valued area emits no loss.
- A cell exactly at a level is above it, so on a model of whole metres a level at a whole number
  usually runs through the cells at that value: a ridge one cell wide is one line. A single cell
  alone at a level has no line around it (the line collapses to a point): it is reported as left
  out, and if no line is left at all the tool says so. Where four values around a saddle are
  alternately above and below a level, the average of the four says which pair is joined, the same
  for lines, bands and shells.
- A square of four neighbouring cell centres with a cell with no value takes no part: nothing is
  drawn through it, and the tool says how many squares there are. Without a mask, the polygons and
  shells cover the squares of four values, the area from the first cell centre to the last, half a
  cell inside the raster's edge, and not the holes of no-data; the lines stop there too.
- The result is in the raster's own coordinate system, with the raster's coordinates, not converted
  to longitude and latitude. A raster read as an overview of its file is contoured as it is held, and
  the tool says so as an approximation. On the desktop it runs in the background with progress and
  Cancel. It keeps the lines' segments in memory, with the index that joins them into lines and, for
  polygons and shells, the pieces of the boundaries and written output: past a limit that the
  machine's memory sets (tens of millions of segments) it is refused, with the way out of a larger
  interval or a clipped raster.

```json
{"tool":"contour","params":{"input":"dem","interval":50,"output":"Contours 50 m"}}
{"tool":"contour","params":{"input":"dem","interval":50,"outputType":"Polygons","output":"Bands 50 m"}}
{"tool":"contour","params":{"input":"dem","interval":50,"outputType":"Shells","mask":"Study Area","output":"Shells 50 m"}}
```

Style the bands or shells with Unique Values or Graduated on `ELEV_MIN`, and label the lines with
`ELEV`. Smoothing the lines is not part of this tool yet.

## Zonal statistics and polygon clipping

Open **Zonal Statistics** through Command Search, or choose it in the Workflows pane.

Zonal Statistics uses the selected polygon features when the layer has a selection. It keeps
original geometries and fields, and reports features with missing or rejected polygon parts.
If any polygon part fails validation, the feature receives count 0 and null
statistics. If a part subsequently fails projection onto the raster grid, it is omitted and reported;
statistics cover the remaining valid parts. On the desktop, Zonal Statistics reads a local tiled
GeoTIFF held at an overview in bounded blocks at full resolution. Each zone reads its own raster
window, so overlapping zones may read the same pixels. A striped TIFF uses the held overview and
the result reports its resolution.

**Process** (`raster.process`, Analyze › Raster) clips a raster to the view, to a box, or to a
polygon layer's selected or all polygons, with the cells outside them no-data, or resamples it.
As in [Project Raster](#imagery), the cells outside the polygons are see-through instead (0, with
alpha 0) in an image with an alpha band, and a three-band colour image with neither alpha nor
no-data gains one for them, so an 8-bit image stays 8-bit when it is exported. A colour image
with a fourth band of data and no alpha (RGB and near-infrared) gets no-data there as before
(−3.4e38 when it has none). Project Raster doesn't give it an alpha band either: a colour image's
alpha is read from its fourth band, which holds its data. A clip that gained an alpha band has
four bands, so Mosaic Rasters refuses it beside three-band tiles, saying how many bands each
has: clip the others the same way, or mosaic first and clip the result.

For `raster.process` polygon clipping, `selectedOnly: true` requires a selection,
`selectedOnly: false` uses every polygon, and omitting it uses the selection when present. A
polygon the layer's definition query hides is left out; a query that can't be read isn't applied,
and a notice says so.
The Process section of the Workflows pane (Analyze › Raster › Process) initially checks Selected
only when the chosen layer has a selection, and sends the choice explicitly. Clipping and Zonal
Statistics share polygon transformation rules so a failed hole cannot silently enlarge the sampled
area. A malformed ring or a failed projection rejects its complete polygon part in all raster masking
operations. Clipping skips invalid features and reports their count in the command result;
its output bounds cover the valid polygons only. A clip of a local tiled GeoTIFF held at an
overview reads the clipped window at full resolution. If it exceeds the memory budget for a
single read, the clip streams to a tiled GeoTIFF in the project's results folder. A striped TIFF
uses the held overview and the result reports its resolution. If a desktop script reaches
these full-resolution reads on the window thread, run the clip or statistics on its own so it
can run in the background.

An empty band field or `bands: ""` selects band 1. The pane disables calculation when raster
data is unavailable, shows the available band range for invalid band input, and indicates when
only selected polygons will appear in the output. Both tools report parts omitted during raster-grid
projection while retaining the valid parts.

Field parameters in Dissolve, Summarize Within, XY Table to Point, IDW, Kriging, Summary
Statistics and Pivot Table accept case-insensitive names. An exact spelling takes precedence;
otherwise a name matching several fields is rejected as ambiguous. This prevents silently using
the wrong field.

## Deep learning and hosted imagery

**Imagery › Deep Learning Tools** trains a neural network (a multilayer perceptron) on the pixels
under training polygons (tested in the system their layer holds them in, as for Classification
Tools) and classifies every pixel, adding a class raster with a confidence band and reporting the
accuracy on held-back pixels. Run from its pane in the desktop app, it trains
on every sampled pixel for all the epochs asked, however long that takes, and can be cancelled;
elsewhere it keeps to a few seconds of work (see the limits above). Trained models stay in the project; **Publish ›
Share As › Deep Learning** saves one as a package to apply in other projects. **Imagery › Create
Hosted Imagery** cuts a raster into XYZ web map tiles (PNG, transparent outside the raster) with
a TileJSON file and a viewer page.
