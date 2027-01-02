# Cartography

## Symbology

<figure markdown="span">
  ![The Style tab and the Symbology pane with graduated colours; the larger African countries are selected on the map and in the attribute table](https://assets.rustgis.app/images/symbology-table.webp)
  <figcaption>Graduated colours in the Symbology pane, with a selection synced between map and table.</figcaption>
</figure>

Select a layer in Layers and open **Style › Symbology** (or the Symbology pane):

- **Single Symbol**: one fill, outline and marker for every feature.
- **Unique Values**: one colour per distinct value of a field. If no field is chosen, the current
  renderer's field is kept when available; otherwise the first available field is used, including
  text fields. There are up to 64 classes by default: the first values in numeric order when every value is
  a number (9, 10, 100, as on a numeric field or a text field of codes), otherwise in text order
  (by character, so `B` before `a`). Features with a value past them draw as
  `<all other values>`, and a notice says how many and in which order the classes were taken.
  **Classes**, under the Expression box, keeps more: 64, 128, 256, 512 or 1,000, and a new field or
  expression keeps the number chosen. By command, `maxClasses` takes any number up to 1,000
  (`layer.symbology={"type": "unique", "field": "UnidMapFin", "maxClasses": 1000}`); other
  symbologies refuse it. The Symbology pane lists up to 1,000 classes, and says how many more an
  imported style has. With more than 200 classes, only the rows in view are built, so Tab moves
  through those and then on past the list: scroll to reach a class below them. Past the colour
  scheme's own colours (Harbour has ten), a qualitative
  scheme gives the next classes its colours again, lighter or darker (by 12 % and then 24 % in
  OKLab lightness) and then with the hue turned, so a class and the one a round of colours later
  never share a colour. A grey stop, which a hue turn leaves grey, gives fifteen colours before one
  comes back, so past fifteen rounds of the scheme two of its classes can share a colour. A field with hundreds of values, such as a soil map's units, often reads
  better grouped by an expression, such as the unit code with every digit removed (`PVAe38` and `PVAe1`
  both give `PVAe`: `replace(replace(UnidMapFin, '1', ''), '2', '')` and so on for each digit),
  with each group named with `layer.classStyle={"value": "…", "label": "…"}`. The
  legend lists the classes by number when every class is a number, a class renamed by hand in its
  value's place, and otherwise by label without regard to case. Classes that share their label,
  symbol, stacked strokes and stacked fills are one legend entry, in the place of the first of them
  listed, with the features of all of them counted. The Layers pane and layout
  legends list only the classes that drawn features use (after the definition query and display filters);
  `<all other values>` appears only when a drawn feature falls outside the classes and its symbol
  is not fully transparent. A layout legend can leave it out with **Hide other values** (see
  [Layouts](layouts.md)). Instead of a field, Unique Values can class by an
  [expression](expressions.md) typed in the **Expression** box under the field: one colour per
  distinct value it gives (`CASE WHEN pop_max > 1e7 THEN 'large' ELSE 'small' END`, `upper(kind)`),
  a feature where it gives null in `<all other values>`. The classes are the values it gives
  without a map; it can read `@map_scale`, so a feature can move between those classes as the map
  zooms (a value it gives only at some scales draws as `<all other values>`), and the Layers pane
  and layout legends list the classes drawn at the map's scale (on a layer too large to class
  every feature for a legend, past 2,000,000 features × classes, all its classes). Clearing the
  box goes back to a field. A layer classed by expression is drawn on the CPU, and a web style
  shared from it draws every feature with one symbol, which a notice says
  (`layer.symbology={"type": "unique", "expression": "…"}`). The Layers pane heads the classes with
  the field's name, or with the first 60 characters of the expression. The **Heading** box under
  Expression puts a text of your own there, up to 200 characters, and clearing it brings the field
  or expression back; layout legends don't show it. Applying the symbology again on the same field
  or expression keeps it, and it is saved with the project and its styles; a project or style file
  with one requires `unique-heading`, which an older RustGIS refuses. Exporting a QGIS style leaves
  it out and says so. By command, `"heading"` given alone leaves the classes as they are, and `null`
  removes it (`layer.symbology={"type": "unique", "heading": "Localities"}`).
- **Graduated Colors**: 1 to 12 classes of a numeric field by natural breaks (Jenks), equal
  interval, quantile, geometric interval, standard deviation, arithmetic progression or head/tail
  breaks (the Method list is in alphabetical order). A new field keeps the method and the number of
  classes, except after Manual, whose bounds belong to the old field. For those methods, and for Manual with no
  bounds to keep, a class count that isn't a whole number from 1 to 12 is refused. Quantile sorts
  the values and places each
  class's upper bound at an **observed value**, without interpolation between values. It aims for
  similar record counts per class; ties can give unequal counts or fewer distinct classes.
  Geometric interval makes class
  widths grow by one ratio, for values piled up at the low end; for a field that reaches zero or
  below, the minimum is taken as if it sat at a hundredth of the range, so the widths grow by
  101^(1/classes). Standard deviation makes classes one deviation wide about the mean, and leaves
  out a class no value falls in, so a skewed field can get fewer classes than asked. Arithmetic
  progression makes class widths grow by one step (1, 2, 3… units), for more detail among the low
  values. Head/tail breaks splits at the mean, then at the mean of the values above it, and so on
  while those stay under 40% of the values they were taken from: for a few very large values among
  many small ones (city sizes, incomes). It sets its own number of classes, at most the number
  asked. Manual keeps the bounds you type: each class's upper bound is a number to edit or take out, **Split the widest
  class** adds one, and the field's largest value closes the last class. A first bound below the field's
  smallest value leaves the first class empty, and its legend row reads "up to" that bound. On a layer read in
  place, whose values aren't all at hand, a GeoParquet file's column statistics give the field's
  smallest and largest values, which close the classes (the whole file's, even when a definition
  query keeps fewer rows); without them the range is unknown: the
  first class takes every value up to its bound, and one more class takes every value past the
  last bound, shown as "up to 4" and "more than 25" in the legend. The other methods and Unique
  Values on a layer read in place class the features of the view read so far, and the status bar
  says so. If no field is
  chosen, the current renderer's field is kept when it is numeric; otherwise the first numeric
  field is used. If the layer has no numeric field, or the
  switch fails for another reason, the pane shows why and keeps the current renderer. When numeric
  fields exist, a field picker lets you try another one; the error stays visible if a retry fails.
  A problem no field can fix, such as a definition query that keeps no features, needs fixing
  first. Closing the pane or selecting another layer drops the retry.
- **Proportional Symbols**: point size grows with a numeric field, chosen as for Graduated Colors.
  On a point layer with **Marks**, each feature's marks scale with its size, as under a **Size**
  expression, and the legend's size rows draw them at each size. **Values** sets the values drawn
  smallest and largest (at first the field's range; give two maps the same ones to share a scale),
  and **Sizes** the marker sizes they take, in points (at first 4 to 28). A marker's area grows
  with its value, and values past either end take that end's size. Applying Proportional Symbols
  again on the same field keeps the values and sizes. The legend draws the smallest, middle and
  largest value; **Legend values** chooses up to six others, such as round ones, each drawn at the
  size the map gives it. One outside **Values** is kept and drawn at the nearest end's size, and a
  notice says so; blank goes back to the three. By command:
  `layer.symbology {"type": "proportional", "field": "pop_max", "minSize": 2, "maxSize": 40, "legendValues": [1000000, 5000000, 20000000]}`, or
  later `layer.sizeBy {"maxSize": 30}`, which also takes `min`, `max` and `legendValues` (`null`
  for the three). A project that chooses them requires the `size-legend-values` capability.

A point layer of Unique Values or Graduated Colors can also be sized by a number field, its classes
keeping their colours: **Size by**, under **Rotation**, picks the field. Choose **Use field range**
to apply its detected bounds, or enter the **Values** drawn smallest and largest and click
**Apply**. Explicit bounds work even when the field is constant or has no values yet. Set the
**Sizes** they take (points), and the
**Scaling**: **By area**, as Proportional Symbols grow, or **By radius**, the size in a straight
line with the value, as GeoLibre and MapLibre size circles. Values past either end take that end's
size; a feature whose value is empty or not a number keeps its class's size. A final size of zero
draws no marker. A web style or web layer shared from it draws the classes' sizes, and says so;
while its points are aggregated into bins or drawn as a heat map, those are drawn instead, and that
is said too.
The legend lists the
classes, then the smallest, middle and largest size, or the **Legend values** chosen as for
Proportional Symbols. Switching to another renderer keeps the
setting unused, for when you switch back; a **Size** by expression, if set, wins over it. By
command:

```text
layer.sizeBy={"layer":"Earthquakes","field":"mag","min":2.5,"max":7.5,"minSize":4,"maxSize":36,"scaling":"radius"}
layer.sizeBy={"layer":"Earthquakes","field":null}
```

A project, map or layer file containing this setting declares format 2 and the
`classified-point-size` capability. Readers that cannot keep it refuse the file. Files without
the setting don't list it; removing the last mapping removes the requirement.

### Line width by a field

A line layer's widths can grow with a number field, as a stream network is drawn wider with its
Strahler order or a road layer with its traffic: **Width by**, in the Symbology pane under a
**Single Symbol**, **Unique Values** or **Graduated Colors** line layer, picks the field. As for
**Size by**, **Use field range** takes the field's smallest and largest values, or type the
**Values** drawn narrowest and widest and click **Apply**; then set the **Widths** they take
(points, 0.5 to 6 by default, at most 400). **Scaling** is **In a straight line** by default (a
value halfway along the range draws a line halfway between the two widths) or **By area**. Values
past either end take that end's width; a line whose value is empty or not a number keeps its
symbol's width, and a width of 0 draws nothing. Each line keeps its colour: the single symbol's,
or its class's, so **Graduated Colors** on the same field gives both colour and width. Stacked
**Strokes** whose width is **From symbol** follow it; a stroke with a width of its own keeps it,
unless the line is drawn 0 wide by its field, when none of its strokes draw.

The legend shows the smallest, middle and largest value at their widths: in place of a single
symbol's row, in its colour, or after the classes, in grey. A **Width** by expression, if set,
wins over it. A layer's MapLibre style (a web layer's, or one exported alone) draws the widths in a
straight line between the two values, and says so when the map grows them by area. By command:

```text
layer.sizeBy={"layer":"Drainage","field":"strahler"}
layer.sizeBy={"layer":"Drainage","field":"strahler","min":1,"max":7,"minSize":0.5,"maxSize":5}
layer.sizeBy={"layer":"Drainage","field":null}
```

A project, map or layer file with line widths by a field also lists the `line-width-by-field`
capability, so a RustGIS from before it refuses the file instead of drawing every line at one
width.

A point's **Shape** is a circle, square, triangle, diamond or star, or a **Character**: any
character of an installed font, picked under **Font**, as map signs often are (a symbol font's
church, tree or mine). Its **Size** is the font's size, and the character sits as QGIS draws a
font marker: centred across the point, its baseline half the font's ascent below it. A font the
machine lacks draws the character in the label font, and a character no font here has
draws a circle, so the point still shows. By command:

```text
layer.marker={"layer":"Peaks","char":"▲","font":"DejaVu Sans","size":12}
```

By command, a marker symbol's `size` is 1 to 80 points; a size outside that is set to the nearer
end, and a notice says so. A layer sized by a field or an expression (Size by) still draws each
point at the size those give (the expression's over the field's), and a point that neither gives
a number is drawn at the symbol's size.

A marker can also be an **image**: a PNG, JPEG or SVG file picked with **Image…** at the end of
**Shape** (choose it again for another image), or given by command as base64 (at most
2 MiB of base64 text, an image of about 1.5 MiB). A PNG or JPEG may have at most 2048 × 2048
pixels (by area: a 4096 × 1024 strip is taken). A JPEG is drawn upright, as its EXIF orientation
says. Other formats, such as GIF, aren't taken: a file
in another format, one too large, or one that doesn't decode is said in a notice, with why, and
leaves the marker as it was. An SVG is drawn once into an image of its proportions, 256 pixels on
its longer side, or as many as it says up to 700, and kept as a PNG is. Its shapes, gradients,
patterns, clip paths and masks are drawn. One with filters (a blur, a shadow), text, images or
links to other files (a `<use>`, a paint or a style sheet from elsewhere) isn't taken, as they
aren't drawn; nor is a file read. What an SVG costs to draw is what it paints, not its size: a few
kilobytes of dashes finer than a pixel, or of see-through shapes piled up, can take minutes. So an
SVG with more to draw than a 2048 × 2048 image isn't taken either, nor one past 10,000 elements or
200,000 points of its shapes once each `<use>` is counted where it repeats, nor one with a marker on
a shape inside another marker (drawn on each of its vertices wherever it is), nor one whose style
sheets and `style` attributes, or whose elements' attributes, take more than some twenty
milliseconds to read (a sheet of some 900 short rules, or 4,000 attributes on one element; a `style`
a `<use>` repeats counts each time) or that declares an entity holding a tag. An arc is counted as
the curves it is drawn with, more the larger its radius: one of more than 200 curves isn't taken,
nor is a circle, an ellipse or a rounded corner whose radius is in em or ex, which may come to any
size. A radius in % is counted as that share of the largest size the SVG gives itself; such a radius
isn't taken either when the SVG's own width or height is in em or ex and it has no `viewBox`, or
when the width or height of a `<symbol>` or `<use>` inside it, or of an `<svg>` inside it with no
`viewBox`, is in em or ex or past 100%. An `<svg>` with a `viewBox` takes the % from it whatever its
own size. Each image is decoded once until RustGIS restarts, and kept decoded, at most 700 pixels a
side: in all at most 256 megapixels of different marker images and 128 MiB once decoded (as many
images as it keeps, at 177 × 177 each), so that a crafted file can't hold it for minutes; past it a
new image is refused, or drawn as a circle, with a notice saying so, until RustGIS is restarted. A
vector export keeps a compressed copy of each image it draws, at most about as much again (some 256
MiB in all), which counts too and leaves less for new images.

An image marker's size is its width, and it is as tall as its proportions make it, as QGIS draws a
raster image or SVG marker; the symbol's fill and outline don't show. It turns with **Rotation**, is ringed
when selected, and is kept in the project file. A project that has one opens only in a RustGIS that
draws them. An image that doesn't decode draws a circle, so the point still shows; opening a
project, map file or layer file, or adding styles, says which layers and styles have such an image,
or one too large to keep. A PDF or SVG export keeps the image once, however many points and lines
draw it (in an SVG each place is a `<use>` of it, a clone in a vector editor), and a PDF of several
pages keeps it once for all of them. The **Layers** pane, its legend and the editors' previews (the
symbol's, the strokes' and the fills') show the image too, whole within their patch and not turned.
By command:

```text
layer.marker={"layer":"Schools","image":"iVBORw0KGgo…","size":16}
```

**Rotation** turns each point's marker by the angle in a number field, in degrees clockwise
(**Counterclockwise** for angles as mathematics counts them), as wind arrows or the signs of a
topographic map turn. **Marks** stack several markers at a point, bottom first, in place of the
symbol's: a white disc under a sign, say, so it reads on any background. Each mark has its own
colour, outline, shape, size and angle, and is shifted right (**Offset right**) and down
(**Offset down**); its offset turns with its angle, as QGIS turns it. **With the field** turns a
mark by the rotation field too, or keeps it still. A layer with classes can have marks for one
class of its own, as line strokes can. A mark can be an image too, with **Image…** under its
**Shape** or by command, as along a line (below). By command, `layer.markerRotation` and the
point layer's strokes of markers:

```text
layer.markerRotation={"layer":"Signs","field":"angle","counterclockwise":true}
layer.lineStrokes={"layer":"Signs","strokes":[{"color":"#FFFFFF","markers":{"mark":"circle","size":14}},{"color":"#000000","markers":{"mark":"character","char":"▲","size":10,"offsetAlong":0}}]}
```

### Symbols by expression

**By Expression**, under the symbol in the Symbology pane, sets parts of the symbol per feature
from an [expression](expressions.md): a point's **Size** (points), the **Fill** and **Outline**
colours (a line's **Color**), the **Outline width** (a line's **Width**, in points) and a point's
**Angle** (degrees clockwise, in place of the **Rotation** field; where it gives null, the field's),
and the two colours of a line's gradient, **Gradient start** and **Gradient end**. A colour is text: `'#d7301f'`,
a CSS colour name such as `'navy'`, or `'r,g,b[,a]'` as `color_rgb()` and `color_rgba()` give it.
A point with **Marks** scales them all with its **Size**, their sizes and offsets in proportion to
the symbol's own size (each mark keeps its colours); a size of 0 or less draws nothing. Where an
expression gives null (or, for a colour, text that isn't one), the feature takes the symbol's own, so a `CASE` without `ELSE` changes only the features it names. `@map_scale` is the
scale the map is drawn at, so a width can change with the zoom (in a shared web map, whose
reader zooms freely, it is null). They apply on top of the
renderer: a Unique Values class's colour, then the expression's. An expression applies when its
box loses focus; one that doesn't read shows why and isn't applied. A layer styled by expression
is drawn on the CPU; points drawn as counted bins (aggregation) keep the bins' own symbol, and
a line's stacked strokes keep the colour and width each sets, but for the ends of a gradient. A shared web map draws each
feature's colours, outline width and size as styled (points as circles, without their angle or
marks); a layer's MapLibre style (a web layer's, or one exported alone) carries the renderer's
symbol, without the expressions. By command:

```text
layer.symbolBy={"layer":"Cities","size":"scale_linear(pop_max, 0, 2e7, 4, 24)","fill":"CASE WHEN pop_max > 1e7 THEN '#d7301f' END"}
layer.symbolBy={"layer":"Rivers","strokeWidth":"if(@map_scale < 5e6, 2, 0.5)"}
layer.symbolBy={"layer":"Cities","fill":null}
```

Pick a colour scheme from the pane's swatches, listed in groups: **Perceptually Uniform** (Viridis,
Plasma, Inferno, Magma, Cividis, Batlow and Aurora: even steps in lightness, so they read in
greyscale and for colour-blind viewers), **Sequential**, **Diverging** (Red–Blue, Vik, Roma,
Balance), **Topographic and Bathymetric** (Terrain, Oleron, Topo and Deep; Oleron and Topo change
colour sharply at the middle of the range, sea level for data centred on 0), **Qualitative**,
**Matplotlib** (the whole matplotlib colour map library as GeoLibre lists it, cmocean's maps
included, by name from Accent to YlOrRd) and the project's own **Custom** ramps. Commands take a
scheme by name; matplotlib's names are case-sensitive where they meet ours (`terrain` is
matplotlib's, `Terrain` ours). A project's own ramp named like a built-in one (an older
project's `jet`, say) is renamed with ` (custom)` when the project opens; layers drawn with it
keep their colours, as each holds its own copy. Click a group's name to show or hide it. The Style tab sets the fill **Color**, the
**Outline** width, **Transparency** and a **Visibility Range** (the scales between which the layer
draws; a large file read in place is not read at all outside them); points can be circles, squares,
triangles, diamonds or stars. **Data › Definition Query** (the Query tab of the
[Layer Properties pane](#layer-properties)) draws only the features matching a SQL
clause; Unique Values, Graduated Colors and Proportional Symbols take their values, classes and
sizes from those features when you apply them (apply the symbology again after changing the query;
Proportional Symbols applied again on the same field keep their **Values**, so set those to the new
range), and **Full Extent** zooms to them. A layer with [subtypes](editing.md#data-design) can be symbolized
by them. **Style › Styles** saves symbology as styles to reuse on other layers and in other
projects.

**Visibility ranges of many layers** are set in one table: **Style › Visibility Range › Visibility
Ranges…** lists every layer of the map with its **Out Beyond** and **In Beyond** scales. Type a scale
as `1:50,000`, `50000` or `50k`; an empty box is no limit. **Suggest** works out from the features of
each layer the scale it can be read from, puts it in **Out Beyond** and says why beside it. A layer
that has a range keeps it unless **Also for layers that have a range** is ticked, and a box you typed
in stays as it is. Nothing changes on the map until **Apply**, which sets the ticked rows in one Undo
step; untick a row to leave its layer alone. Closing the window, or going to another map, drops what
wasn't applied. Scripts and agents have the same two steps as commands:

- `map.suggestScaleRanges` says from which scale each layer (`layers`: one or a list; none for all
  of them) can be read, and why, without changing the project. It measures the features: how far
  across a typical polygon is, and how many features, or how much line, share a screen where the
  layer is densest. A layer's name and symbols play no part. Polygons should be at least 2 pixels
  across, lines cover at most 20% of the screen and points at most 25%; the scale suggested is the
  nearest one below that of 1, 2.5 and 5 times a power of ten, from 1:1,000 to 1:100,000,000. Each
  row has a `status`: `suggested`; `kept`, for a layer that has a range (`replace`: true suggests
  one for it too); `always`, for one that can be read with the whole map in the window, one drawn
  at 300 places or fewer (too few to crowd the window, whatever their size; each point of a
  multipoint and each part of a line is a place), an image, or points drawn as a heat map, bins or
  clusters; or `unknown`, for an empty layer, a table, one without coordinates on the globe, one
  whose features mostly lie at one place or have no length or size, and one too dense even for
  1:1,000. Of a layer with more than 200,000 features every second (or third, and so on) is
  measured, and so are the points of features with more than 2,000,000 of them in all. A layer read
  in place is measured from the features read for the view. The crowding is counted in at most
  1,000,000 cells, and a very long straight line in 1,000 pieces. The row's `reason` says so in each
  case, with how many places, how much line or how many line segments it is about, of all of them or
  of the sampled ones. It also counts what has no place on the globe, and says when a layer that is
  `always` has a range it doesn't need, which `map.setScaleRanges` takes off. In the desktop app the
  work is on a thread of its own, with progress and **Cancel**; in the browser the page waits for it.
- `map.setScaleRanges` sets the ranges of many layers in one Undo step: `min` is **Out Beyond**,
  `max` is **In Beyond**, `null` takes a limit off, and one left out stays as it is (`layer.scaleRange`
  clears it). When one of them can't be set, none is.

Example: `map.suggestScaleRanges={}` answers, say, `{"layers": [{"layer": "Buildings", "layerId": 7,
"min": null, "max": null, "status": "suggested", "suggested": 10000.0, "reason": "past 1:23,200 a
typical one is 13 m across, which is under 2 pixels", "features": 20000, "measured": 20000}]}`, and
`map.setScaleRanges={"ranges": [{"layer": "Buildings", "min": 10000}]}` applies it.

For polygons, **No Fill** in the Symbology pane or **Style › Drawing** draws only the outlines.
It keeps each symbol's outline colour and width, including in Unique Values and Graduated Colors,
without changing the classes. Change the outline with **Outline color** and **Outline width** in
the Single Symbol editor, or `layer.outline` for all classes. Undo restores the previous fills;
the button also changes to **Restore Fill**, which puts the fills back as they were: their
colours and opacities, the layer's own fill layers and each class's. A fill that was transparent
before No Fill stays transparent, and a class colour, outline or label changed while No Fill is on
is kept. Fills shown while No Fill is on (a class's fill layers, or a class colour with an
opacity) show until No Fill is chosen again, which hides them too and keeps them for Restore Fill
in place of what it kept for those classes. A new symbology, colour scheme or fill colour (`layer.symbology`, `layer.ramp`,
`layer.color`), a saved style applied (`style.apply`), a QGIS style with symbols (`style.importQgis`), subtypes that symbolize the layer
(`data.subtypes`), or fill layers in the symbol's colour for the whole layer (`layer.fillLayers`),
turn No Fill off and draw the fills themselves, so Restore Fill is then no longer offered, and a
notice counts the hidden fills that were dropped. On a mixed or streamed layer, where No Fill lays
a transparent fill over the symbols, fill layers for the whole layer of any colour turn it off
too, as they replace that fill. A project saved with No Fill on by an earlier RustGIS doesn't record the fills, so Restore Fill says what it couldn't put back.
On a polygon layer the symbols' fills show at the default opacity; on a mixed or streamed layer the symbols keep their own opacity, and fill layers the layer or its classes had don't come back. By command:

```text
layer.noFill={"layer":"Countries"}
layer.restoreFill={"layer":"Countries"}
```

A GeoJSON with mixed geometry keeps its points, lines and polygons in one layer, classified by its
most common geometry family. **No Fill** and the **Fills** editor are also available when that
layer contains polygons. No Fill leaves point and line symbols unchanged; use the Fills editor
to change the polygon fill's colour or remove its transparent fill to restore the symbol's fill.
For layers read in place, these controls recognise polygon features in the currently loaded view
as well as the layer's declared geometry family.

The ribbon's **Color** control changes Unique Values or Graduated Colors back to Single Symbol.
To keep the classification, edit a class's colour in the Symbology pane instead. A polygon's
fill and outline are independent: changing its fill leaves its outline intact.
For raster renderers and band stretches, see [Rasters](data.md#rasters).

### Merge features

**Merge features** in the Symbology pane draws a polygon or line layer's features of each class as
one: neighbouring polygons as one shape, without the outlines between them, and lines joined end to
end where exactly two of them meet, so a dash pattern or markers run on along the joined line (where
three or more lines meet, they stay apart). Under Single Symbol the whole layer is one class; under
Unique Values or Graduated Colors each class merges on its own, so the outline between two classes
stays. Selection, identify, labels and editing keep the features themselves; the merge only changes
what is drawn, on the map and in exports and print layouts. A merge is made once for the features
shown and kept while they, the map and the symbology stay the same, so panning doesn't make it
again, nor does changing a class's colour or width (with View Clipping set, the features drawn
change as the view moves, so it is made again). Zooming far enough to change the detail drawn thins
the merge kept rather than making it again. It is made on the drawing's own pass, at full detail,
classes side by side on as many threads as RustGIS's thread setting allows: a class of some 76,000
buildings takes about half a second, so the map stops for that moment. A layer with more vertices
than memory allows merging draws its features apart; filter or clip it to fewer features to merge
them.

Features styled one by one don't merge: while symbols by expression, sizes by a field or
Proportional Symbols apply, or the layer is extruded, the setting is kept but the features are drawn
apart, and the pane says so. A layer read in place from its file draws its features apart, as it
reads them a batch and a view at a time, and so does the globe; the pane says those too. In each of
these cases a notice says so
([`approximated.merged-features`](loss-codes.md#approximated.merged-features)), and **Load All
Features** loads a layer read in place so it merges. Labels keep clear of each feature as they do
with the setting off, not of the merged shape. A class's points, in a layer that holds more than one
kind of geometry, draw as they are; its polygons and its lines merge apart. A project with a merged
layer records it (`features-merged`), so a RustGIS release that can't draw it refuses the project
rather than drawing every outline. By command:

```text
layer.mergeFeatures={"layer":"Parcels","on":true}
```

### Fill outside

**Fill outside** in the Symbology pane fills a polygon layer's map outside its polygons rather than
the polygons themselves, for a mask around a study area: each class's polygons are cut out of the
view, and the rest of it is filled with the class's symbol, its fill, patterns and effects. The
fill reaches the edges of the view, of an export and of a print layout's map, turned or not. Each
feature keeps its outline; with **Merge features** on as well, the polygons of a class are merged
first and only the merged edges are outlined. As QGIS draws it, a hole in a polygon is outside it
and filled, and so is where two polygons of a class overlap, unless the layer merges them. Under
Single Symbol the layer is filled even with none of its polygons in view; under Unique Values or
Graduated Colors a class is filled while one of its polygons is in view, each class over the one
before it in the class list, so a class shows only inside the polygons of the classes after it.
Selection, identify, labels and editing keep the polygons themselves.

As with merging, a layer styled feature by feature (symbols by expression, sizes by a field,
Proportional Symbols) or extruded draws its polygons filled, the setting kept, and so do a layer
read in place from its file and the globe; the pane says so, and a notice
([`approximated.polygons-inverted`](loss-codes.md#approximated.polygons-inverted)). The rings cut
out of the view are copied for each drawing: a layer whose rings in view have more vertices than
memory allows copying draws its polygons filled too; zoom in, or filter or clip it. A project with
such a layer records it (`polygons-inverted`), so a RustGIS release that can't draw it refuses the
project rather than filling the study area itself. By command:

```text
layer.invertPolygons={"layer":"Study area","on":true}
```

### Edit a class

With Unique Values or Graduated Colors — and on rasters drawn with Unique Values, Colormap or
Classify — each class in the Symbology pane's list has a colour button and a legend label. Pick a
colour and opacity to give that class its own. Type a label to show in the Layers pane and in
layout legends instead of the value or range (for example `High income` for
`1. High income: OECD`, or `Low` for raster value `2`); clear it to show the value again. On
vector layers `<all other values>` can be edited the same way. The list shows up to 1,000 classes
(256 on rasters). A style imported with more says below the list how many it leaves out: the list's
limit doesn't change how they're drawn, and `layer.classStyle` edits them, a Unique Values or
raster Colormap class by its `value` (exact pixel value or palette index; a vector value listed
twice is drawn, and edited, as its first class) and a Graduated Colors or raster Classify class by
its `index`. Applying the symbology again on the same field or band keeps the colours, outlines and
labels you set by hand on the classes that are still there (the others take the scheme's colours
again); picking another colour scheme recolours every class but keeps the labels. A Graduated
Colors or raster Classify class keeps its label while its breaks stay the same, and keeps its colour
while its breaks and colour scheme stay the same. By command:

```text
layer.classStyle={"layer":"Countries","value":"1. High income: OECD","color":"#2E6B4F","label":"High income"}
layer.classStyle={"layer":"Countries","index":0,"label":"Under 1 million"}
layer.classStyle={"layer":"Countries","index":0,"color":"#2E6B4FFF"}
layer.classStyle={"layer":"Countries","other":true,"label":"No data"}
layer.classStyle={"layer":"Countries","field":"income_grp","value":"New category","create":true}
layer.classStyle={"layer":"Hazard","value":"2","color":"#FFAA00","label":"Low"}
layer.classStyle={"layer":"Elevation","index":0,"color":"#2B83BA","label":"Lowland"}
edit.setValue={"layer":"Annotations","row":0,"field":"class","value":"truck","classStyle":true}
```

To list several Unique Values classes as one legend entry, tick two or more of them in the list,
type the entry's label (their values joined, to start with) and press **Group**. They take the
symbol (colour, outline, size and marker), strokes and fills of the first of the ticked classes in
the list's order, and the group's label in place of their own. Notices say how many had another
symbol, a legend label, or strokes or fills of their own that were replaced, and how much of a
label longer than 200 characters was cut. Each value stays
its own class, so changing one's colour or label afterwards lists it apart again; to rename a
group, tick its classes and group them with the new label. By command:

```text
layer.groupClasses={"layer":"Countries","values":["1. High income: OECD","2. High income: nonOECD"],"label":"High income"}
```

Unique Values classes are listed by value when the values are numbers, otherwise by name. Classes
that are ordinal words (High, Medium, Low) can keep the order you give them instead. In the class
list, **Order** switches between **By name** and **As listed**; as listed, ▲ and ▼ move a class one
place, each move one undo step. By command, the values named come first, in that order, and the
other classes follow. Values with no class are named in a notice and skipped; when none of them is a
class, nothing changes. Classifying the same field again keeps the classes that remain in their
places and adds the new values at the end; classifying another field sorts the classes by name or
number again, as does **By name** (`"by": "name"`). A new colour scheme colours the classes by their
place by value, as classifying does. A style sets the same order with `"keep_order": true` next to
its `classes`. By command:

```text
layer.orderClasses={"layer":"Hazard","values":["High","Medium","Low"]}
layer.orderClasses={"layer":"Hazard","by":"name"}
```

**Roads by Type** draws a line layer of roads as a road map. The Symbology pane has the button when
the layer has road types in a field `highway` (OpenStreetMap), `class` (Overture Maps) or `fclass`
(Geofabrik); in a large layer it can take a moment to appear, as the features are looked at in the
background. Reading the types shows its progress and can be cancelled. Each type gets its width and colour, the larger roads a casing, cycleways,
paths and tracks dashes, and the more important road is drawn on top where two cross. `motorway_link`
and the other links go with their road, as one legend entry. The palettes are **Classic**, **Quiet
Greys** for roads that are only context, and **Night** for a dark basemap. Types it doesn't know are
drawn as `<all other values>`, and a notice names them (of a layer read in place, those in the view).
A width by field and expressions for the stroke's colour or width would draw over the classes, so they
are removed, and a notice says so; Undo brings them back. The result is ordinary Unique Values: change
a class's colour or width there, and its casing with **Strokes for**. It classes the types in the
layer now; of a layer read in place, all types it knows. By command, `field` names another field with
OpenStreetMap's values:

```text
layer.styleRoads={"layer":"Roads","palette":"quiet"}
layer.styleRoads={"layer":"Streets","field":"road_type"}
```

`value` names a Unique Values class, `index` a Graduated Colors class (0 is the lowest) and
`other` the `<all other values>` class; `outline` sets a class's outline colour.
`#RRGGBBAA` sets the fill opacity exactly for every geometry type: `FF` is fully opaque for
print choropleths, `00` fully transparent, and intermediate values partly transparent. The class
colour picker includes opacity and sends all eight digits, including `FF`. Changing opacity
keeps the class's RGB colour, even when making a fully transparent class visible again.
For fully transparent fills, the numeric controls temporarily use linear 0–1 values so you can
edit the hidden RGB colour without losing it. Other colour pickers keep their numeric settings.

For polygons, six-digit `#RRGGBB` retains the existing translucency, with the legacy minimum
alpha of 150; new polygon layers still default to 170. Colour schemes preserve a polygon's
fill opacity when classes are first created or recoloured with `layer.ramp`. Reapplying the
same field, ranges and scheme also preserves opacity, including edits that change only alpha.
As with other class colour edits, changing the field or graduated ranges starts fresh; choosing
a different scheme through `layer.symbology` resets polygon opacity to its default.
Layer/group transparency still applies on top of the symbol's opacity in maps and exports.

**Invert Color Ramp** (Symbology pane, or `layer.invertRamp`) reverses the colours of a Graduated
Colors or Unique Values layer's classes along the legend's order, so the highest class takes the
lowest class's colour. Colours edited by hand travel with the reversal, but a polygon fill's
opacity stays with its position in the legend, as it does when a colour scheme is applied: a
semi-transparent fill picked for the first class is still the first class's opacity afterwards.
Applying it twice gives the original back. The `<all other values>` swatch is no colour of the
scheme and stays as it is. With fewer than two classes showing the scheme there is nothing to
reverse, and the command says so instead of succeeding.

A class whose own stack hides its symbol keeps it, and the others reverse among themselves; a
notice says how many classes with a stack of their own were left as they are. A stack hides the
symbol when it is drawn (stacked fills on a polygon layer, stacked strokes on a line or point
layer; a polygon's stacked strokes and a line's stacked fills are not drawn) and every layer of it
sets a colour of its own. A layer of a stack left on "follow the class" shows the class's colour,
so that class reverses with the rest: a road's black casing over a core that follows the class.
When the layer's own stack (the one classes without a stack of their own are drawn from) sets a
colour in every layer, the classes show those colours and little of the colour scheme: the colours
are reversed all the same, and a notice says so. On a layer that holds several kinds of geometry,
the reversal treats every class as the layer's main kind, as choosing a colour scheme does.
A fill or stroke colour from **Symbol by Expression** is drawn over the classes' colours wherever
the expression gives one, so the reversal shows only where it gives none, and a notice says so.

Choosing a colour scheme again starts from the scheme's own order, but classing the layer again
on the same field, ranges and scheme keeps the reversed colours, as it keeps other colours edited
by hand. On a Stretch raster the command switches the existing "Invert color scheme" option. A
graphics layer draws each feature in its own style, so it has no colour scheme to invert and the
command says so.

### Line strokes

A line layer draws one stroke by default. The **Strokes** section of the Symbology pane stacks
up to 16 in one symbol, for road casings, parallel lines and offsets: **Add Stroke** puts one on
top, and each stroke has its own **Color**, **Width**, **Offset**, **Cap** (round, flat or square)
and **Join** (round, miter or bevel), with buttons to move it up or down or remove it. The list
shows the top stroke first, and the preview above it shows the symbol along a line drawn left to
right. A colour or width set to **From symbol** follows the renderer, so the strokes take each
Unique Values or Graduated Colors class's colour. **Use a Single Stroke** goes back to one.

Widths and offsets are in points: they keep their size on screen at every scale, and the features
keep their coordinates. A positive offset shifts the stroke to the right of the line's direction
(the order of its vertices) and a negative one to the left, so two copies of an edge drawn in
opposite directions land on opposite sides of it. Strokes are saved with the project and drawn in
exports, in a layout legend's swatch, and in the patches of the Layers and Symbology panes (along
a straight line). By command, bottom stroke first (`[]` goes back to the single stroke):

```text
layer.lineStrokes={"layer":"Rivers","strokes":[{"color":"#000000","width":11.5,"offset":8.5},{"color":"#FF8C00","width":7,"offset":8.5,"cap":"round","join":"round"}]}
```

A stroke without `color` or `width` takes the renderer's.

A Unique Values or Graduated Colors class can stack strokes of its own, so a motorway gets a
casing and a centre line while a path stays a single thin line on the same layer. Pick the class
under **Strokes for** at the top of the Strokes section (**All classes** edits the layer's
strokes); a class with strokes of its own is marked with •. A class without its own is drawn with
the layer's strokes, and changing them while it is picked gives it its own copy. **Use the
Layer's Strokes** gives the class back to the layer's. A class keeps its strokes when the same
symbology is applied again on the same field (a Graduated Colors class, while its range stays the
same). By command, name the class as `layer.classStyle` does, with `value`, `index` or
`"other": true`:

```text
layer.lineStrokes={"layer":"Roads","value":"Motorway","strokes":[{"color":"#5A3A1E","width":7},{"color":"#F28C28","width":5},{"color":"#FFFFFF","width":0.6}]}
```

A stroke can be dashed: **Dash** takes the lengths in points, dash and gap in turn (`4 2`, or
`4 2 1 2` for dash-dot; an odd list is repeated, as in SVG), and its menu offers dashed,
dotted, dash-dot and long-dash patterns sized to the stroke's width. Empty is a solid line. With
flat caps the dashes are as long as given; round and square caps add half the width at each end.
Where one round of the pattern is shorter than a pixel, or a line would be cut into more than
100,000 dashes, the line is drawn solid in the map and in PNG and PDF exports, and a notice
names the layer and how many lines. By command, `"dash"` on a stroke (`null` for solid):

```text
layer.lineStrokes={"layer":"Paths","strokes":[{"color":"#000000","width":1.2,"cap":"flat","dash":[6,3]}]}
```

By default, each feature draws its whole stack in turn, so where two roads meet, the second one's
casing cuts across the first one's core. **Draw strokes in levels** (symbol levels) draws all
stacked strokes at a lower level before those at a higher one, so the casings join underneath
and the cores run through. A stroke's level is its place in the stack (the bottom one 0) unless
it is given one: a **Level** row shows on each stroke while levels are on; turn off **Auto** to
set it from 0 to 255. Strokes of different classes that share a level go down together, such as
the casings of all road classes before any core. A layer read in place from its file draws
its levels a batch of features at a time. By command (`"level"` on a stroke, `null` for its
place in the stack):

```text
layer.lineStrokes={"layer":"Roads","value":"Motorway","strokes":[{"color":"#5A3A1E","width":7,"level":0},{"color":"#F28C28","width":5,"level":1}]}
layer.strokeLevels={"layer":"Roads","on":true}
```

A point layer with marks draws them in levels too: **Draw marks in levels** draws every point's
marks of one level before any of the next, so a halo at level 0 stays under every point's core
where points overlap, as QGIS's symbol levels draw them. A point with no marks of its own draws
its marker at level 0. As for lines, a layer read in place from its file draws its levels a batch
of features at a time, and points drawn apart by **Displacement** draw their marks a point at a
time (both noted, as `approximated.levels`). A frame holds as many features waiting for their
levels as the memory left allows; past that, the rest draw a feature at a time, noted the same.

A stroke can draw markers or hash marks along the line instead of a line, as railways, boundaries
and directions of flow are drawn: its **Draw** menu picks **Line**, **Markers** or **Hash marks**.
Markers take a **Shape** (a character of a font too, as for points) and a **Size**; hash marks a
**Length**, crossing the line square at an **Angle** of 0°. **Place** puts them at intervals along
the line (**Interval** apart, counted from its start), at its vertices or its inner ones, at either
end or both, or in its middle. **With the line** turns each mark with the line's direction; the
**Angle** turns it further, clockwise. Marks take the stroke's colour, its width as a hash mark's
line (or a marker's outline, by command), and its offset to either side. Stack them with line
strokes: a casing, a core and ticks across it. A marker can also be an image, with **Image…** under
**Shape** or by command (`"image"`, a PNG, JPEG or SVG as base64 of at most 2 MiB; a PNG or JPEG of
at most 2048 × 2048 pixels, an SVG with no more to draw than such an image): as wide as its **Size**
and as tall as its proportions make it, turned with the line, the stroke's colour and outline left
out; selected, each is framed. An image a file gave that can't be drawn (too large to keep, one that
doesn't decode, that has too many pixels or that is an SVG RustGIS can't draw) shows as a circle;
changing the strokes in the pane makes it the circle, and says so. One past what RustGIS decodes
until it restarts shows as a circle and is kept as it is. By command, `"markers"` on a stroke:

```text
layer.lineStrokes={"layer":"Railways","strokes":[{"color":"#333333","width":1.5},{"color":"#333333","width":1,"markers":{"mark":"hash","size":6,"interval":10}}]}
layer.lineStrokes={"layer":"Rivers","strokes":[{"width":1},{"markers":{"mark":"triangle","size":7,"at":"middle"}}]}
layer.lineStrokes={"layer":"Trails","strokes":[{"markers":{"mark":"character","char":"»","font":"DejaVu Sans","size":8,"interval":16}}]}
layer.lineStrokes={"layer":"Pipelines","strokes":[{"width":1},{"markers":{"image":"iVBORw0KGgo…","size":12,"at":"middle"}}]}
```

`"at"` takes `"interval"`, `"vertices"`, `"innerVertices"`, `"first"`, `"last"`, `"middle"` and
`"segmentMiddles"`, or a list of them; `"offsetAlong"` moves the marks along the line (from its
start, back from its end, on from its middle), `"averageAngle"` turns a mark at an interval with
the line over that stretch of it (smoother on a line of many short bends), `"rotate": false`
keeps marks upright, and `"outline"` gives markers an outline as wide as the stroke.

Line stroke widths, offsets, saved dash patterns and marker settings outside their supported ranges are brought
into range with a `changed.repaired` loss notice. Reading a project, map, layer/group or style file
also reports excess strokes under `dropped.over-limit`; each stack keeps its first 16.
Finite marker angles wrap to the equivalent turn without a loss notice.

A stroke can change colour along the line, to show the direction of a flow, a route or a river:
**Gradient** › **Along the line** gives it two colours, where the line starts and where it ends. It
starts with a tint of the stroke's own **Color**, which is kept, greyed out, until the gradient is
turned off. Every class drawn with the stroke fades in the same two colours, also where its
**Color** is **From symbol**: pick a class in **Strokes for** to give it a gradient of its own.
The colour follows the distance along the line, not its vertices, and stays where it is
as the map zooms and pans. The patches of the Layers and Symbology panes and a layout's legend fade
too. A line of several parts fades once, through its parts in turn; lines merged with **Merge
features** each fade on their own, and so does each piece of one that the edge of a world map cuts.
In a PDF or an SVG such a stroke is a picture, not a vector, and a notice says so. A shared web
style, web layer, web map or web scene leaves out every stacked stroke, this one too, which a notice
also says. Markers and arrows don't take a gradient, so a stroke drawn as them has no such row, and
keeps the gradient it had. QGIS's interpolated line is read as such a stroke, and written from one.
By command, `"gradient"` on a stroke:

```text
layer.lineStrokes={"layer":"Rivers","strokes":[{"width":3,"gradient":{"from":"#B3E5FC","to":"#01579B"}}]}
```

A project with a gradient requires the `line-gradients` capability: an older RustGIS refuses to
open it rather than draw one colour and save it without the gradient.

The two colours can come from expressions, so that each line fades in its own: **By Expression** has
**Gradient start** and **Gradient end** on a line layer with a gradient. They change every stroke of
the layer that has a gradient, a class's own too, and no other. An end without an expression, and one
whose expression gives a feature no colour, keeps the gradient's own colour. The patches of the panes
and of a legend show those two own colours, as a sample. Export QGIS Style writes them too, and says
that the expressions aren't in it. By command:

```text
layer.symbolBy={"layer":"Rivers","gradientTo":"if(scalerank < 3, '#01579B', '#4FC3F7')"}
```

A project with one requires the `line-gradient-expressions` capability as well.

A stroke can also draw an arrow along the line, as flows, routes and annotations are drawn, as
QGIS's arrow line draws it: **Draw** › **Arrow**. Its body runs from a **Start width** at its tail
to an **End width** where it meets the head (with heads at both ends, its end width throughout).
The head is **Head length** long and reaches **Head thickness** from the line on each side;
**Heads** puts it at the line's end, its start or both, and **Drawn** draws the whole arrow or
only its half left or right of the line's direction. With **Curved** off, an arrow runs straight
from a part's first vertex to its last, leaving out the bends between; **Per segment** draws one
along each segment instead, following the line.
**Curved**, it bends along the circle through the part's first, middle and last vertex, or, per
segment, through each two segments in turn (a last segment left alone is straight). One arrow
per part of a closed line (its first vertex its last) isn't drawn, straight or curved, as in
QGIS; per segment, it is. A line shorter than its heads is lengthened to hold them. The arrow
is filled in the stroke's colour, shifted by its offset (a curved one away from its circle's
centre, or towards it when negative), and **Outline** draws its outline as wide as the stroke.
Lengths are in points, each from 0 to 100. By command, `"arrow"` on a stroke; what it leaves
out takes a new QGIS arrow's (1 mm wide, a 1.5 mm head at its end, curved, per segment), and a
key it doesn't read is said:

```text
layer.lineStrokes={"layer":"Flows","strokes":[{"color":"#1565C0","arrow":{"startWidth":2,"endWidth":6,"headLength":10,"headThickness":8,"curved":false,"perSegment":false}}]}
layer.lineStrokes={"layer":"Ferries","strokes":[{"color":"#FFFFFF","width":0.8,"arrow":{"heads":"both","half":"left","outline":"#333333"}}]}
```

A stroke given markers and an arrow by command draws both, the arrow under the markers; on a
point layer, which draws marks only, an arrow is kept but not drawn, and the command says so. A
project with an arrow requires the `line-arrows` capability: an older RustGIS refuses to open it
rather than drawing a plain line and saving it without the arrow.

### Fills

A polygon layer fills with one colour by default. The **Fills** section of the Symbology pane
stacks fills inside the outline, as a wetland gets a pale green under blue hatch lines: **Add
Fill** puts one on top (the first is the symbol's colour, the next hatch lines over it), the
arrows move one up or down and the cross removes it; the top fill is listed first. **Draw** picks
**Solid**, **Hatch lines** (parallel lines at an **Angle**, anticlockwise from east, **Spacing**
apart, of a **Line width**, shifted across by an **Offset**), **Markers** (a **Marker** shape
of a **Size** on a grid **Spacing across** and **Spacing down** apart, **Rows shifted** to
stagger them; the marker can be an image, with **Image…** under **Marker** or by command,
`"image"`, as along a line), **Gradient** or **Shapeburst**. A gradient shades each feature from
its colour to a **Second color**: by default top to bottom, of a **Type** that runs **Linear**
(straight across), **Radial** (in rings from its first point) or **Conical** (round its first point),
turned by an **Angle** (anticlockwise), and past its points a **Spread** of **Pad** (its end
colours), **Reflect** or **Repeat**. A shapeburst shades from its colour at the polygon's edge to
the second colour inside, a **Distance** in, or over the **Whole shape** to the point deepest
inside; **Blur** softens it and **Ignore holes** shades from the outer edge alone. Each part of a multi-part
feature is shaded on its own, in its own box (an island its own gradient). Zoomed far into a
polygon shaded over the whole shape, its deepest point is found on a coarser picture of it. A colour set to **From symbol** follows the renderer, so the fills take each
class's colour. The polygon's outline is drawn over the fills. Patterns are fixed to the map, so
neighbouring polygons' hatch lines meet, and keep their size in points as the map zooms. A Unique
Values or Graduated Colors class can stack fills of its own, picked under **Fills for** as for
strokes. By command, `layer.fillLayers`:

```text
layer.fillLayers={"layer":"Wetlands","fills":[{"color":"#DDEEDD"},{"color":"#3366CC","pattern":"hatch","angle":0,"spacing":6,"width":0.8}]}
layer.fillLayers={"layer":"Orchards","fills":[{"color":"#F2F5E6"},{"color":"#4E7A2E","pattern":"dots","marker":"circle","size":3,"spacing":[8,8],"displacement":[4,0]}]}
layer.fillLayers={"layer":"Land use","value":"Forest","fills":[{"color":null},{"color":"#2D5A27","pattern":"hatch","angle":45}]}
layer.fillLayers={"layer":"Lakes","fills":[{"color":"#1F5FA8","pattern":"shapeburst","color2":"#CFE3F7","distance":12,"blur":4}]}
layer.fillLayers={"layer":"Countries","fills":[{"color":"#FFFFFF","pattern":"gradient","shape":"radial","from":"centroid","to":[1,0.5],"color2":"#88AA66"}]}
```

A gradient's `from` and `to` are places in the feature's box (`[across, down]`, 0 to 1) or
`"centroid"`, or in the map view's box with `"inView": true`; `stops` adds colours between the two
(`[[0.5, "#RRGGBB"], …]`), held rather than blended with `"discrete": true`.

`[]` goes back to the single fill (for a class, to the layer's fills). Fills draw on the CPU (on the
globe, patterns keep to the screen rather than the map as it turns). A layout legend draws
them in the polygon's swatch, and the Layers and Symbology panes in its patch.

Polygons draw in levels too: **Draw fills in levels** draws every feature's fills of one level
before any of the next, so a fill at a higher level lies over every neighbour's lower ones, as
QGIS's symbol levels draw them. A fill's level is its place in the stack (the bottom one 0) unless
it is given one in its **Level** row. The outline is drawn with each feature's top fill, over it,
unless **Outline level** gives it a level of its own: at level 1 over fills at 0, every polygon's
outline lies over every neighbour's fill, so shared edges and overlapping polygons keep their
outlines whole. A polygon with no stacked fills draws its fill at level 0. As for lines and
points, a frame holds as many features waiting for their levels as the memory left allows. By
command (`"level"` on a fill; `"outlineLevel"`, `null` for with the fills):

```text
layer.fillLayers={"layer":"Parcels","fills":[{"color":"#F2EBD9","level":0},{"color":"#8A6E4B","pattern":"hatch","angle":45,"level":2}]}
layer.strokeLevels={"layer":"Parcels","on":true,"outlineLevel":1}
```

**Hatch only flagged polygons.** Use an overlay to hatch unreliable estimates while keeping
the choropleth's colours visible.

1. On the choropleth layer, use **Select By Attributes** with `FLAG = 1`, then **Data ›
   Selection › Make Layer From Selected Features**. Clear the selection on the original layer.
2. Keep the new layer above the choropleth and rename it **Unreliable estimates (hatched)**.
   In its **Symbology › Fills**, add one fill and set **Draw** to **Hatch lines**. Set the line
   colour and spacing so the choropleth shows through. Set **Outline width** to 0 if the
   choropleth already draws the boundaries.
3. Include both layers in the [layout legend](layouts.md#layouts). The overlay's swatch
   shows its hatch lines, as does its patch in the Layers pane.

The new layer contains a copy of the selected features. Recreate it if the flag values change.

### Sizes and units

RustGIS measures sizes in two kinds of point, and both are shown as "pt":

- **Symbol sizes and line widths** are in points of 1/96 inch, a screen pixel at 100 %. These
  include marker sizes, Proportional Symbols' smallest and largest sizes, outline, line and
  stroke widths and offsets, dash lengths, line marks, fill patterns, diagrams, drop shadows and
  glows, clusters, heat maps and point displacement, graphics, and the widths of layout lines,
  rectangles, ellipses, grids, frame borders and backgrounds. Three label lengths are measured
  this way too: a class's clearance, the distance within which duplicates are left out, and a
  callout's longest line. Such a size is drawn so:
  a 72 pt circle marker is 72 pixels across in a map exported at 96 dpi, which is 0.75 inch, and
  1 pt is 0.75 of a typographic point. Other shapes differ from the circle: a square is 0.9 of
  its size across, a diamond 0.9 wide and 1.15 tall, a triangle as wide and 0.93 tall, and a star
  about 1.14 wide and 1.09 tall.
- **Text sizes** (labels, layout text, legend and chart text) are typographic points, 1/72 inch,
  as in other programs: a 72 pt label's em is one inch. So are the lengths drawn with the text:
  a label's offset, halo, letter spacing, repeat, distance from its line and background, and a
  layout text's outline and halo.

So a size from ArcGIS Pro, QGIS or a style guide, where every point is 1/72 inch, is typed as is
for text and multiplied by 4/3 for a symbol or a line: a 3 pt marker is 4 here, a 0.75 pt line
is 1. Styles imported from QGIS, and the symbols of an ArcGIS map or feature service layer, are
converted when they come in: a service's 9 pt marker is 12 here, as large as ArcGIS draws it.
In the panes, both read "pt", and a size in points of 1/96 inch says so when the pointer rests
on it. The command help names these sizes as points of 1/96 inch; a length it gives in points
with no more is a text's.

### Reference scale

Symbol and label sizes are set in points, and normally keep that size on screen at every scale.
A layer with a **Reference scale** (Symbology pane, under **Layer**) has its sizes set for that scale
instead, as on a printed map: zoomed in to half of it, its lines, markers and labels are drawn
twice as large; zoomed out to twice it, half as large (within 1/100 and 32 times). Pick a scale,
**Current scale** to keep the sizes as they are now, or **None**. A topographic map designed for
1:25,000 then keeps its proportions as you zoom. By command (a scale, `"current"` or `null`):

```text
layer.referenceScale={"layer":"Roads","scale":25000}
```

Scales in RustGIS take a screen pixel to be 0.28 mm (the OGC standard pixel). Programs that take
96 pixels to the inch (0.2646 mm) call the same view a larger scale; to match their sizes,
multiply their reference scale by 0.2646 / 0.28 (about 0.945).

### Custom color ramps

Besides the built-in color schemes, a project can hold your own color ramps: an organization's
palette, a published scheme such as a ColorBrewer or cmocean ramp not built in, or one designed in a
tool like [Phosphor](https://www.joshuastevens.net/phosphor/). Add them from a color ramp file
with **Style › Styles › Add Color Ramp File** (or **Add Color Ramp File** under the swatches in
the Symbology pane). They appear under **Custom** in the Symbology pane, for feature layers and
rasters (Stretch, Classify, Unique Values and Shaded Relief) alike, and under **Color Ramps** in
the Browser, where right-click deletes one. **Publish › Save As › Color Ramps** saves the
project's custom ramps to a file.

A color ramp file (`.rgisramp`) is JSON: a list of ramps (or one ramp on its own), each with a
`name`, a `kind` (`sequential`, the default, `diverging` or `qualitative`) and its `stops`:

```json
[{
  "name": "Phosphor Frostfire",
  "kind": "diverging",
  "stops": ["#eff6ff", "#abc5e8", "#87a0d7", "#7b5ca6", "#ca7482", "#f5b88e", "#fff5da"]
}]
```

Stops are `#RRGGBB` or `#RRGGBBAA` colors, evenly spaced from the first to the last. For uneven
spacing, give a stop as `{"pos": 0.25, "color": "#87a0d7"}`, with `pos` from 0 to 1; plain
stops between two positioned ones are spaced evenly between them. A ramp has 2 to 256 stops (a
qualitative one can have 1), and can't take the name of a built-in scheme; adding a ramp with
the name of one already in the project replaces it. Scripts, the CLI and the AI Assistant add
ramps with the `ramp.add` command (`{"path": "ramps.rgisramp"}`, or the JSON itself as
`{"text": …}`), and then name them like built-in schemes, for example
`layer.ramp={"ramp":"Phosphor Frostfire"}`.

### Color ramps from other tools

**Add Color Ramp File** also reads the color ramp files other tools write, so a palette from
QGIS, GDAL, GMT or a tool like Phosphor can be added without converting it first:

| Format | Extension | What RustGIS reads |
| --- | --- | --- |
| QGIS style | `.xml` | Every gradient ramp (discrete ones as steps) and preset ramp (as a qualitative ramp) in a Style Manager export, with its name. ColorBrewer, cpt-city and random ramps hold no colors and are skipped. |
| QGIS layer style | `.qml` | The layer's color ramp, or a raster's color map. |
| GDAL color-relief text | `.txt` | `value R G B [A]` lines (as `gdaldem color-relief` takes them), separated by spaces, tabs, commas or colons; values may be percentages and colors may be names; `nv` lines are skipped. A QGIS color map export reads the same way. |
| GMT palette | `.cpt` | `z0 color0 z1 color1` lines, with colors as `r/g/b`, `r g b`, `#RRGGBB`, grey levels, names or HSV; `B`, `F` and `N` lines are skipped. |

These formats tie colors to data values; the ramp keeps their spacing, from the lowest value
to the highest, and a sharp change between two colors stays sharp. A ramp from a GDAL or GMT
file is named after the file and is sequential; the `ramp.add` command takes a `name` and a
`kind` to change that (`{"path": "relief.cpt", "kind": "diverging"}`), and a `format`
(`rgisramp`, `qgis`, `gdal` or `cpt`) for text without a file name. A file with more than 256
colors is resampled to 256 evenly spaced stops.

Sequential and diverging ramps blend between their stops; when there are as many classes as
stops, each class takes a stop's color exactly, so a stepped palette keeps its colors. A
qualitative ramp gives each class the next stop, starting again after the last. A layer keeps
its own copy of the ramp it uses, so layer files, map files and packages keep their colors in
projects that don't have the ramp, and deleting a ramp from the project leaves layers that use
it unchanged.

## Diagrams

A diagram draws a small chart on each feature from **several numeric fields**, over the renderer's
own symbol, as ArcGIS Pro's Chart symbology and QGIS's Diagrams draw: a polygon layer of
administrative units can keep a Graduated Colors fill underneath while a pie on each feature shows
its split of, say, male and female population. The categories take colours in turn from the palette
new layers take; a feature where every category is null or zero draws nothing. A pie's slice
angles are each category's share of the total; a bar chart's bars rise from a baseline, one per
category. The size is a fixed radius or height in points, the same for every feature, or one grown
with the categories' sum: from the smallest size to the largest, by the square root of the total's
share of the range, as Proportional Symbols grow. By command:

```text
layer.diagram={"layer":"Regions","kind":"pie","fields":["pop_male","pop_female"]}
layer.diagram={"kind":"bar","fields":[{"field":"under18","color":"#4A90D9"},{"field":"over65","color":"#E07B39"}],"size":{"from":6,"to":40},"labels":"both","background":"#FFFFFFCC","outline":{"color":"#4D4D4D","width":0.75}}
layer.diagramInfo={"layer":"Regions"}
layer.clearDiagram={"layer":"Regions"}
```

Each slice or bar can say something beside it (`"labels"`): `"none"` (the default), `"value"` (the
feature's number, in the legend's number format — 52K, 1.2M), `"percent"` (its share of the
feature's total, a whole percent or one decimal below ten), or `"both"` (`52K (52%)`). The label
draws just past a pie's crust on the slice's mid-angle, or above a bar's top, in a small haloed
dark text; culling makes room for it, so labelled charts stay visible to their last letter.

The categories list under the layer's classes in layout legends — the printed map's legend lists
them the same way. Clearing the diagram leaves the renderer as it is.

Charts lie flat on the map. On extruded polygons they draw over the extrusion while a flat map is
untilted, but not while it is tilted; the globe draws extruded polygons flat, charts and all. On a
point layer in a tilted view the markers stay on the ground under their charts rather than standing
up, and aggregated points draw their bins, not the charts. Setting a diagram, aggregation or
extrusion that can hide the charts says so.

## Labeling

The **Labeling pane** brings together the label classes and the chosen class's field, SQL
clause, text symbol, placement and visibility limits. Under its header (the layer, labels on or
off, and the class chosen), a tab per topic shows one part at a time: **Content** (the label field,
with a search in its list, the class's expressions under **By Expression**, and the SQL query), **Symbol**, **Position** and
**Range**. Open it for a feature layer with Layers › right-click › **Labeling Properties…**,
**View › Windows › Labeling**, or **Labeling › Labels › Properties**. It runs the same commands as
the ribbon, so each setting change undoes on its own (a dragged size or a colour pick is one step).
Label classes are described below.

Turn labels on per layer (Labeling › Labels › **Label**), then:

- **Label field and text**: the field the labels show
  (`labels.field={"layer": "Cities", "field": "name"}`), and the text symbol's size (4–72 points),
  colour, halo, bold and italic (`labels.style={"layer": "Cities", "size": 12, "color": "#5A1E0A", "halo": true}`).
- **By expression**: a class's **Text**, **Size**, **Color** and **Angle** per feature from an
  [expression](expressions.md) (Labeling pane › Content › **By Expression**). The text replaces
  the field's, as in `"name" || ' (' || round(pop_max / 1e6, 1) || ' M)'`, so a class with a
  text expression needs no field; a feature whose text is null or blank isn't labelled (in the
  example, one with no name). The size is in points (kept within 4–72), the colour is text as
  for [symbols](#symbols-by-expression) (`'#d7301f'`, `'navy'`, `'r,g,b[,a]'`), and the angle
  turns a point's or polygon's label about its centre, in degrees clockwise, kept upright (one
  past 90° reads from its other end, as labels along lines do; those keep the line's angle). Where an expression gives null, or text that isn't a colour,
  the class's own setting is used; `@map_scale` is the scale the map is drawn at. An expression
  applies when its box loses focus; one that doesn't read shows why and isn't applied, and one
  that stops reading (a field removed) is drawn as if it weren't set. **Convert** keeps each
  label's text, and its size, colour and angle by expression (at the map's scale) in `SIZE`,
  `COLOR` and `ANGLE` fields the annotation's classes draw by. A Web Style or Web Layer export labels with the
  field, size and colour of the Default class, without its expressions (and says so). By command
  (a key left out keeps its expression, `null` or `""` removes it; `class` as for the other label
  commands):

  ```text
  labels.by={"layer":"Cities","text":"upper(name)","size":"scale_linear(pop_max, 0, 2e7, 8, 20)"}
  labels.by={"layer":"Cities","color":"CASE WHEN pop_max > 1e7 THEN '#d7301f' END","angle":"15"}
  labels.by={"layer":"Cities","text":null}
  ```

- **Halo and letter spacing**: a halo is white behind dark text and dark behind light, and thin,
  unless it is given a colour and a width of its own (Labeling pane › Symbol › **Halo color**,
  **Halo width**: how far it reaches beyond the letters, 0–10 points). The letters can be set
  apart, or closer with a negative spacing (**Letter spacing**, −5 to 50 points), along lines
  too. The width and the spacing grow with the labels at a reference scale
  (`labels.style={"layer": "Rivers", "haloColor": "#FFFFFF", "haloWidth": 1.4, "spacing": 0.5}`;
  `"haloColor": ""` and `"haloWidth": null` go back to the automatic colour and the thin halo).
- **Background**: a rectangle behind the text (Labeling pane › Symbol › **Background**), white
  with a thin dark outline when turned on: its **Fill** and **Outline** (each can be none), the
  outline's width, its padding across and up and down (how far it reaches past the text, 0–50
  points) and its **Corner radius**. Other labels keep off it as they keep off a halo, and it
  turns with a label along a line; a label curved along a line, character by character, has
  none. Its sizes grow with the labels at a reference scale
  (`labels.style={"layer": "Roads", "background": {"fill": "#FFFFFF", "stroke": "#262626", "strokeWidth": 0.3, "padding": [1.2, 0.3], "radius": 0.7}}`;
  `"background": true` turns on the default one, `false` takes it away, and what an object leaves
  out is kept).
- **Offset**: a label moved from where its position puts it, right and down in points
  (Labeling pane › Position › **Offset right**, **Offset down**, −200 to 200; negative moves it
  left or up), growing with the labels at a reference scale. Position and offset are the screen's
  on a turned or tilted map too; a label square to a line takes its offset along and across that
  direction instead. A label along a line isn't moved
  (`labels.placement={"layer": "Cities", "position": "aboveRight", "offset": [5.7, -2.8]}`;
  an offset can be given without a position).
- **Wrapping**: a label's text broken into lines (Labeling pane › Symbol): **Wrap at** a
  character (or a few, up to 8), a line break wherever it occurs, left out (a space puts each
  word on its own line, `/` breaks `Zürich/Winterthur`), and **Wrap length**, the longest line in characters, broken
  between words (a longer word keeps a line of its own). **Line alignment** lines the lines up
  left (as labels always have), centred or right. A label curved along a line, character by
  character, isn't wrapped
  (`labels.style={"layer": "Cities", "wrapChar": " ", "wrapLength": 12, "lineAlign": "center"}`;
  `""` and `0` wrap none).
- **Repeat along lines**: a label placed along a line (Parallel or Curved) repeated every so many
  points (Labeling pane › Position › **Repeat**, 10 to 10,000): the one at the line's middle where
  it always is, and more either side of it, nearest first, at most 32 a line. Each is a label of
  its own: it collides like any other (one that doesn't fit is left out, the others stay), and
  Lock keeps the ones placed. The distance grows with the labels at a reference scale
  (`labels.placement={"layer": "Rivers", "position": "curved", "repeat": 144}`; `null` or `0` is
  the one at the middle).
- **Distance from the line**: a label placed along a line (Parallel or Curved) set off it, so it
  doesn't sit over the line it names (Labeling pane › Position › **Distance**, 0 to 200 points, with
  **Above** or **Below**). The distance runs from the line to the text's nearest edge, and above and
  below are as the text reads, not north and south: over a level road the label is higher on the
  screen, beside a road read downward it is to its right. Curved, each character moves off with its
  own part of the line, so the text keeps following it; where the line bends so tightly that the
  characters on the inside of the bend would run into one another, the place is left out, as one
  too sharp to curve is. Repeats and other places along the line sit off it the same way, Lock keeps
  them where they were found along the line, and the distance grows with the labels at a reference
  scale (`labels.placement={"layer": "Rivers", "lineOffset": 4}`; negative is below, `0` or `null`
  on the line).
- **Past the line's ends**: a label along a line (Parallel or Curved) may run past each end of it,
  by about three quarters of its text size unless you set how far (Labeling pane › Position › **Set how far
  past the line's ends**, 0 to 200 points). More of it labels lines shorter than their names; 0
  keeps every label within its line (`labels.placement={"layer": "Rivers", "overrun": 30}`; `null`
  goes back to that).
- **Show all labels** (Labeling pane › Position): the view's first 20,000 label candidates, by
  weight, then priority, are drawn, over the others where they crowd, rather than some left out
  (`labels.placement={"layer": "Cities", "showAll": true}`).
- **Weight** (Labeling pane › Position): where labels compete for a place, the heavier class's
  label wins, whatever its layer's place in the list, as QGIS's label priority (0 to 10, 5 to
  start with). Between equal weights the layer above wins, then the class listed first, then the
  class's **Priority field**. With **Try other places inside and around the polygon**, names that fit
  inside go next, those with the least room to move first. RustGIS estimates that room from the
  spread of the places it found inside at the chosen size, on one line if possible, otherwise on
  two if stacking is on. Among ties and names that don't fit, the bigger polygon comes first.
  With the option off, the bigger polygon still comes first. Next comes the name whose box, with its line
  breaks, is smaller, as more names fit that way (so for points and lines, which have no area;
  names sized by an expression go as the rows do, or the biggest would all come last); labels moved
  by hand still come before all of them. So the rivers' names can win over the towns' without moving
  the river layer above them, which would change what draws on top
  (`labels.placement={"layer": "Rivers", "weight": 8}`; a fraction is rounded and a number
  past 0 or 10 brought to it, with a notice; `null` is 5).
- **Priority field** (Labeling pane › Position, under Weight): where labels of one class compete for
  a place, the feature with the higher value in this numeric field wins, whatever the order of the
  rows and the length of the names, so a big city's name comes before its smaller neighbours'.
  **Lowest value first** turns the order round, as for a road class where 1 is the main road. A
  feature with no value, or one that is no number, comes after those with one (true and false count
  as 1 and 0, so `"capital = 1"` puts the capitals first). It ranks the labels
  of one class only, after the weights, the layers' order and the classes' order: values of two
  layers or two classes are never compared. It leaves no label out: a name with room shows whatever
  its value. A line's repeated labels share its value, so those of a higher line come before a lower
  line's first (`labels.placement={"layer": "Cities", "priorityField": "pop_max"}`, with
  `"priorityReversed": true` for the lowest first; the command also takes an expression, as
  `"pop_max / area"`, and `null` is none). Delete Field removes a priority that read the field, and
  a style or symbology put on a layer that can't rank by its priority leaves it out, each with a
  notice; Convert To Annotation keeps none.
- **Obstacle weight** (Labeling pane › Position, under Priority field, for a layer with points,
  lines or polygons): how much labels keep off a layer's points, lines and polygons (0 to 10, 0 to start
  with: no obstacle). A label whose class's **Weight** isn't above it isn't placed over one of
  them: it tries its other places where its class has them or its callout, else it is left out and
  shows in View Unplaced. A heavier label goes over them. A line counts as wide as its stroke,
  along its drawn length and as far as 512 points from the view; a line with no visible stroke is
  none. A stroke shifted sideways counts where it is drawn, on its side of the line, a dashed one
  across its gaps, and a stroke of marks only where each mark is drawn. A polygon counts by what is
  drawn of it: its outline, every ring, as wide as it is drawn, and its inside where it is filled
  (a fill colour that isn't clear, or a stacked fill that draws, a hatch or dots over the whole
  area), its holes left open. Labels still go inside a polygon that isn't filled, and one with
  neither a fill nor an outline is no obstacle (a wireframe view outlines them all and fills none).
  The inside is measured on a grid of 8 points, so a label may be kept up to that far from a fill's
  edge, and a part of a fill narrower than that, without an outline, may not be found. A polygon
  under 8 points across (on the globe, as drawn) is one obstacle over all of it: if filled, while
  any of its fill shows, even where a layer mask or swipe hides the rest; if only outlined, off the
  globe and where no layer mask or swipe applies to its layer. An extruded polygon counts by its
  roof only while the roof isn't raised further than its edge reaches (no height, or a scale at
  which it hardly shows): raised past it, it is no obstacle. The globe, and a tilted view while it
  moves, draw polygons flat. A label never keeps off its own feature's point, line, outline or fill
  (a border it shares with a neighbour is the neighbour's too, so it keeps off that), nor, for a
  point's label, a point in the same place on the screen in any layer (an annotation goes over the
  point it came from); it keeps off the other features, of its layer too. Only the features drawn
  count (a binned or heat map layer draws none; a clustered layer only its points alone), whether
  or not their layer's labels are on; vector tile labels keep off them too. Features that show
  nothing (a wholly transparent layer, symbol or stroke) are none. Obstacles in one point of the
  screen count as one, so a dense layer takes room as the view does, not as its rows do, and a
  marker or a stroke counts as no more than 32 points from its centre. A frame holds only as many
  obstacles as memory allows (never fewer than 250,000), and walks no more than 8 million samples
  of its lines and outlines and cells of its fills: past either, the layer's remaining features
  aren't kept off, and a notice says how many. Points a layer mask hides still count; the stretches
  of a line or outline, and the parts of a fill, a mask or the swipe divider hides don't. The
  elements of a graphics layer are no obstacle. A label moved by hand, one with Show all labels and
  locked labels are drawn where they go, over them or not. The row is the same for every class of
  the layer, and a command sets it too (`labels.placement={"layer": "Hospitals", "obstacleWeight":
  5}`; a fraction is rounded and a number past 0 or 10 brought to it, with a notice; `0` or `null`
  turns it off).
- **Label Weights** (Labeling pane › Position › **All weights…**): every weight of the map in one
  window: the **Weight** of each class of each layer with labels on, and the obstacle weight of
  each layer that can be an obstacle, listed as in the Layers pane. A weight changed there is the
  same setting as in that layer's Labeling pane.
- **Clearance** (Labeling pane › Position): the room, in points, a class's labels keep free of
  other labels (0 to 100, 2 to start with, the room every label kept before). Two labels keep
  both their clearances apart: a river's name with 10 keeps a town's with 2 at least 12 points
  away, so some labels that fitted before are left out or try their other places. 0 lets the
  class's labels come as close as their halos and backgrounds allow. It counts round the text
  only, not an icon; vector tile labels keep their style's own padding
  (`labels.placement={"layer": "Rivers", "clearance": 10}`; a number past 0 or 100 is brought to
  it, with a notice; `null` is 2).
- **Remove duplicates** (Labeling pane › Position): one label of a text where features of a class
  with the same text lie closer than a distance, in points (1 to 2000, 200 when ticked). A street
  split into many features gets one name in that distance rather than one per piece. The label
  placed first stays (the heavier class's, then the layer above); the others take no room, so
  other labels can use it, and View Unplaced doesn't show them. Only labels of the same layer and
  class are compared, by their text as drawn (case counts); a line's repeated labels aren't
  duplicates, and a label moved by hand always shows. With labels locked, the locked labels all
  show again, also where zooming out brings two of them closer (`labels.placement={"layer": "Streets",
  "removeDuplicates": 300}`; a number past 1 or 2000 is brought to it, with a notice; `false` or
  `null` turns it off).
- **Callouts** (Labeling pane › Position): a label crowded off its spot moves to the nearest free
  spot nearby, and a line is drawn from its feature to the text, as QGIS's callouts. The line aims
  at the middle of the name and stops half a millimetre from its letters. Where it would cross
  another label or be longer than **at most** allows, it goes to the nearest letter instead, and
  where that won't do either, to the edge of the room round the name. A polygon's line starts at a
  small dot on its label point, inside the polygon. A name with at least half of itself over its own
  polygon gets no line. **at most** sets how long the line may be (5 to 500 points, 40 to start
  with): a label with no free spot that close is left out, or drawn over the others with Show all
  labels. The line takes the label's colour, over its halo. Labels along lines and labels with an
  icon aren't moved (`labels.placement={"layer": "Cities", "callout": 60}`; `true` keeps the length,
  `false` turns them off).
- **Repel** (Labeling pane › Position › **Move crowded labels apart**): a point's or a polygon's
  labels that crowd are moved apart together, as
  R's ggrepel does in a plot, not one at a time. The labels are placed as usual first, callouts
  included. Then the labels of classes that repel, whatever their layer, that were left out or put
  at another of their positions, and those round them (also one a callout moved), start again at
  their own places and are moved in steps. A label that overlaps another label, the point of another
  labelled feature or an obstacle is pushed off it (of two labels, the heavier class's moves less),
  and one that overlaps nothing is pulled back towards its own place. Labels of classes that don't
  repel and labels moved by hand push but stay where they are. To keep the labels off the points of
  a layer without labels, make it an obstacle (`obstacleWeight`). The result is used only where it
  shows more of those labels than the usual placement did, and no label that placement showed is
  lost. A line, in the label's colour, joins a label moved off its own place to its feature, drawn
  as a callout's is. The dot it starts at on a polygon is kept clear of the other labels, as a point
  is. That line takes room as the label does: where it would pass through another label's text, the
  two are pushed apart (only the line's own label where the other stays), or its label goes back
  where the usual placement had it, or is left out (a text that already covers the line's own
  feature doesn't count; of the repelled ones, none ends over a polygon's dot). Two labels whose
  lines cross swap sides where that brings them nearer their features; in a dense crowd some lines
  may still cross each other. The lines of callouts stay where they are, and a label moved apart may
  end over one. All these lines are drawn under all the labels' texts. The steps are counted, not
  timed, and nothing is random, so the same map and view give the same labels; locked labels stay
  where repel put them
  (`labels.placement={"layer": "Cities", "repel": true}`; `false` or `null` turns it off).

    The settings are given as an object, set over those the class has, or over the defaults; `true`
    or an empty object turns repel on with those. These are the defaults, with lengths in points of
    1/96 inch, as a symbol's. A value out of its range is refused:
    `"repel": {"boxPadding": 2, "pointPadding": 1, "direction": "both", "maxOverlaps": 10, "minSegment": 4, "maxIterations": 2000, "breaks": 3}`.
    The pane has three of them under the box while it is ticked: **Direction** (`direction`),
    **Most lines** (`breaks`) and **Line from** (`minSegment`). The other four (`boxPadding`,
    `pointPadding`, `maxOverlaps` and `maxIterations`) are set by command only, and the pane's
    changes keep them. Turning repel off forgets them all: turned on again, it starts from the
    defaults (Undo brings them back).

    - **boxPadding** (0 to 50): the room two moved labels keep between them, besides their
      clearances.
    - **pointPadding** (0 to 50): more room a label keeps off the points of other labelled
      features.
    - **direction**: `"x"` or `"y"` moves the labels along that axis only, for a row or a column of
      names.
    - **maxOverlaps** (0 to 1000): a label crowded where it starts by more than this many others
      (labels, points and parts of obstacles; a turned or curved label counts once for each piece
      of it met) is left out, unless the usual placement showed it; `null` sets no limit.
    - **minSegment** (0 to 500): how far the nearest edge of a moved label ends from its point (a
      polygon's label point) before a line joins them. In a class with callouts the line is drawn
      from 1 point away, and it may be longer than the callouts' longest.
    - **maxIterations** (1 to 10,000): the most steps the labels are moved in.
    - **breaks** (1 to 3): the most lines a name may be broken into; 1 keeps every name on one line.
      As the labels are moved, a name takes two or three lines where that leaves it nearer its
      feature or clear of others; it may go back to one line where there is room. It is broken at
      its spaces, where the longest line has the fewest characters. A name without spaces (or with
      no-break ones), and one Wrap already put on several lines, stays as it is, and none is broken
      in the last 30 steps, which clear the overlaps left. **Line alignment** lines the lines up.

    Labels along a line, turned, curved or moved by hand aren't moved apart, nor are those of a
    class with Show all labels or Remove duplicates; a label made smaller or put on two lines to
    fit stays as it was placed. At most 300 labels are moved together in a view. A notice counts
    the labels that can't be moved for how they are drawn, and others the crowded labels past the
    300, past the work one drawing allows, or whose feature is out of sight in a tilted view.
    Breaking names into lines has a bound of its own: once it is spent, the names keep the lines
    they have, and a notice counts the crowded ones left out that could still break
    ([`approximated.label-repel`](loss-codes.md#approximated.label-repel)).

- **Callout line** (Labeling pane › Position, with Callouts or **Move crowded labels apart** on): how
  the line of a label either of them moved, or of one moved by hand in a class with callouts, meets
  its name. **Simple**, the usual one, ends by the letters. **Underline** underlines the name, as a
  technical drawing's callouts are, and the line ends at the underline: straight under the name
  where the feature is below it, or at the nearer end where it is beside it. A name on several lines
  is underlined under its last one. Only names with a line are underlined. The underline takes room
  under the name, which the labels round it keep off, so in a very full map a few more may be left
  out. Where the feature is above its name the line would cut through the letters, so that name
  keeps the simple line. Callouts put a crowded name above or beside its feature before a place
  below it that is as near; Repel pushes names to where there is room, on whichever side that is. A
  name that is turned, curved or on a background keeps the simple line too, as does one
  whose line or underline would cross another label, pass through its own letters, be longer than the
  callouts' longest, or be too short to show past the dot
  (`labels.placement={"layer": "Municipalities", "repel": true, "lineStyle": "underline"}`;
  `"simple"` or `null` sets the usual one). A project with underlined lines requires the
  `label-callout-line` capability: an older version refuses it instead of drawing and saving it
  without them.

- **Move Label** (Labeling tab › Label Placement): drag a label to where it should be, as with
  QGIS's Move Label tool. It stays there as the map moves (kept by its feature, in longitude and
  latitude, and saved with the project), is drawn whatever is under it, and the other labels keep
  off it; with Callouts on, its line follows it back to its feature, however far it went.
  Shift-click a moved label to put it back, or **Reset Moved** for all of the layer's. Dragging
  anything else pans the map; Esc leaves the tool
  (`labels.move={"layer": "Cities", "feature": 12, "to": [2.5, 49.1]}`; `"to": null` puts it back;
  `labels.resetMoved={"layer": "Cities", "all": true}`).
  A line's label whose position is **Curved** or **Parallel** slides along its line while **Slide
  along the line when moved** (Labeling pane › Position › Along lines) is on; off, as it is at first,
  a drag moves the label anywhere and sets it level, as holding **Alt** does while the box is on
  (it may be pressed or let go during the drag). With the box on, a label off its line goes back onto
  it when dragged. The box is the label class's, saved with the project, and moves no label by
  itself (`labels.class.update={"layer": "Trails", "slide": true}`). A project with a label on its line
  opens only in a RustGIS that can slide labels; the box alone doesn't ask for that.
  A sliding label keeps the class's distance from the line, bending or turning with it, and changes
  sides once it is dragged a little past the line (at a distance of 0, as at first, it is on the line
  and shows no side). **Above** and **Below** change only labels that haven't been slid: a slid label keeps the side you put it on. It goes where you put it even where the map
  wouldn't: a curved one on a smoother curve where the line bends sharply, or straight where even
  that can't follow it. As it is dragged, a dot on the line beside each end is filled where that end
  is about as far from the line as it should be. The arrow keys then move the last one slid by small
  steps while it is in view, as far as a gap in the line, a tight turn back, or a part of the line drawn the
  other way or out of order (drag it past those);
  click the map or leave the tool for them to pan again. It keeps its
  place on the line as the map zooms, as other parts of the line are edited or it is flipped, and
  when the position changes between Curved and Parallel; under any other position it goes where its
  class puts it, and back to its place on the line when that is Curved or Parallel again, unless it
  was dragged meanwhile (`labels.move={"layer": "Trails", "feature": 12, "along": 0.35, "side": "left"}`: a share of the
  line from its start, and the side as the line runs).
  The command names the feature by its id (`_id` in the assistant's `read_features`) or by its
  row (`"row": 230`, the `_row` it gives), not both, and answers with the id and the label's text
  (`{"feature": 231, "label": "Bogota"}`), so a wrong feature shows at once; a feature the
  definition query or the class's `where` leaves out is said to have a label that won't show.
  Deleting a feature removes its saved move; Undo restores it. Service refresh and Repair Data Source reset saved
  moves and old label locks because replacement data can reuse feature ids, with a counted notice
  and undo restoration. Opening a project, importing a map or styles, or adding a layer file
  reports invalid, duplicate or excess moved-label entries that were ignored, callout lengths that
  were adjusted, label weights and obstacle weights that were not a whole number from 0 to 10,
  label clearances that were not a number from 0 to 100 points, label duplicate distances that
  were not a number from 1 to 2000 points, label priorities and callout line settings that did not
  read, and Show all labels and Slide along the line settings that were not true or false. A callout length given to `labels.placement` outside 5 to
  500 points is brought within range with a notice. Clean settings give no such notice.
- **Font**: the labels' font family, any installed on the computer (Labeling pane › Symbol
  › **Font**; type part of a name to find it), or the label font the interface uses. Bold and
  italic take the family's own bold and italic faces where it has them, of normal width where the
  family also has narrow or wide ones (`Arial` draws Arial, `Arial Narrow` the narrow faces). The
  family is saved by its name, so a project keeps it on a computer that lacks it, drawing its
  labels in the label font there (the pane shows it as not installed), and in the browser, which
  reads no installed fonts (`labels.style={"layer": "Rivers", "font": "Liberation Serif"}`;
  `labels.fonts` lists the installed families, `{"font": ""}` goes back to the label font).
- **SQL**: label only the features that match a SQL clause (the language of definition
  queries), such as `pop_max > 5000000`. In the Labeling pane, Class › **SQL** › **New
  expression**: write the clause (the field and operator buttons, and the **Functions** and
  **Variables** menus, add to it), **Check** says
  whether it reads and how many of the features the layer draws at the map's scale match
  (after its definition query, display filters and time window), and **Apply** sets it in one
  undo step; **Clear** removes the chosen class's clause, leaving other classes unchanged
  (`labels.class.update={"layer": "Cities", "where": "pop_max > 5000000"}`).
- **Visibility Range**: draw labels only between two scales (Out Beyond / In Beyond), or between
  two viewing distances (Closest / Farthest). Clear Limits removes all four.
- **Placement**: automatic (above points, centred on lines and polygons), centred, or one of
  eight positions around the feature (`labels.placement={"layer": "Cities", "position":
  "aboveRight"}`). Lines can be labelled **along** them (Position › Along lines): **Parallel**
  sets the text straight, turned to the line's direction across it; **Curved** turns each
  character with the line where it bends. Both sit at the middle of the line's longest stretch
  in view, centred on the line and kept upright, and may run past its ends (how far: **Past the line's ends**, above); a
  line too short for its text, or (curved) one bending more than 25° from one character to the
  next, is left unlabelled. A text over 200 characters long is set straight rather than
  curved. Points with these placements, and polygons placed parallel, are labelled as automatic
  (`labels.placement={"layer": "Rivers", "position": "curved"}`). A polygon placed **Curved**
  has its label on one line along its centre line, the longest path down the middle of its part
  in view, as a lake's or a valley's name follows its shape: from its middle, else as near it as
  the text fits, with the polygon at least half the text's height either side and the centre
  line trimmed short of its tips. A polygon narrower than the text (a river drawn as an area, at
  a scale where it is thin) has its label along the same line moved off it to one side, above as
  the text reads or else below, clear of the outline. A polygon too short or sharply bent for its
  text is labelled as automatic (`labels.placement={"layer": "Lakes", "position": "curved"}`).
- **Guide lines**: a point's or a polygon's label can be curved along a line of another layer,
  as a range's name follows its ridge (ridge and valley lines from GeoLibre's
  `ridge_and_valley_vectors`, or lines drawn by hand; the guide layer needn't be shown). Each
  label follows the guide line with the same value in the given field as its feature has: a
  polygon's wherever that line runs in view, a point's only when it is within the text's width.
  With no field, or no such line the text fits along, a polygon's goes on the longest guide line
  in view whose stretch under the text is inside it, and a point's on the nearest guide line
  within the text's width.
  A feature with no guide line its text fits along is labelled as without a guide
  (`labels.placement={"layer": "Serras", "guide": {"layer": "Cumeadas", "field": "nome"}}`;
  `"guide": null` removes it).
- **Square to a line**: a point's label can start at the point and run square to the nearest line
  of another layer, as the name of a bridge or a gauge reads across its river (Labeling pane ›
  Position › Square to a line › **Perpendicular**, then the **Line layer**, a line or polygon
  layer; the button starts on the map's first). `to` names the layer and `within` how near its
  line must be, 1 to 500 points (20 by default); `side` runs the text `"away"` from the line, to
  the side the point isn't on (the default), or to its `"left"` or `"right"` as the line runs. A
  point with no line that near is labelled as automatic, and so is every point while the layer is
  missing (`labels.placement={"layer": "Gauges", "position": "perpendicular", "to": {"layer":
  "Rivers", "within": 30}, "side": "left"}`; another position takes it off).
- **Other places round points**: a point's label whose place another label takes tries the
  other places round the point, corners first (above right, above left, below right, below left,
  right, left, above, below, leaving out its own), and goes to the first where
  all of it shows; where none does, it stays at its own place and shows what fits there (an icon
  without its text, say), or is left out if nothing fits (Labeling pane › Position ›
  **Try other places round the point**, for point layers). Off by default: a label that moves can
  take the place a less important one had. The class's offset applies to every place, and Lock
  keeps the place each label took
  (`labels.placement={"layer": "Cities", "otherPositions": true}`).
- **Stacked labels**: a point's or a polygon's label that fits nowhere on one line tries the same
  places with its text on two lines, broken at the space that leaves the longer line shortest,
  counted in characters ("Bosnia and" over "Herzegovina"): for a point, its own place, then, with
  **Try other places round the point**, the others; for a polygon, its place, then, with **Try other
  places inside and around the polygon**, those, further inside only where both lines are inside it,
  whether or not one line would be. Before that, a polygon's label goes where all of it is inside its
  polygon, holes kept out: at the first of its places free where it is on one line, or else at the
  first where it is on two, also with no other label in its way. So a long name goes on two lines
  inside a small municipality rather than on one past its boundary, and a name that is whole inside
  neither way is placed as any other. Its lines align as the class's **Line alignment** says. Only
  where those fail too does a callout move it, on one line, and View Unplaced shows it on one line.
  Text of one word, or already on several lines (wrapping, or a line break in the value), isn't
  stacked, nor a label moved by hand or of a class showing all labels, nor one set square to a line
  or following a guide or curve where it finds one, nor a polygon's turned by an angle expression.
  Off by default: a label that now fits can take the place a less important one had. Lock keeps it
  stacked where it was; removing duplicates compares the text on one line. Turn it on at Labeling
  pane › Position › **Stack the text on two lines when it doesn't fit** (point and polygon layers),
  or with
  `labels.placement={"layer": "Cities", "stack": true}`.
- **Smaller labels**: a point's or a polygon's label that fits nowhere at its size, at any place it
  tries, tries them all again at up to three smaller sizes, spread evenly down to a minimum you
  give: a 12 pt label with a minimum of 6 tries 10, 8 and 6. The minimum is a size like the
  label's own, in points, so where a layer's reference scale makes its labels bigger or smaller the
  minimum scales with them. At each size it tries one line first, then, where it stacks, two. A
  polygon's label tries at each size the places further inside it too, and one that only a smaller
  size fits is placed there at that size; one wider than the box of its polygon keeps going round
  that box, at every size. Only where those fail too does a callout move it, at its own size, and
  View Unplaced shows it at that size. A label sized by expression shrinks from its own size, and
  one already at the minimum or under it keeps it. A label moved by hand, of a class showing all
  labels, set square to a line or following a guide or curve where it finds one, or a polygon's
  turned by its angle expression, isn't shrunk. Off by default: a label that now fits can take the
  place a less important one had. Lock keeps the place a label took and the form it took, which is
  a step down towards the minimum, not a size in points: where an expression gives the label
  another size later, it replays that form at the new one (a 12 pt label with a minimum of 6,
  locked at 10, is about 15.3 pt after the expression gives 20), and where that size has no form so
  small it keeps the place, at its size. Turn it on at Labeling pane › Position › **Make the label
  smaller when it doesn't fit** (point and polygon layers), which sets a minimum of 6 pt you can
  change under it, or with `labels.placement={"layer": "Cities", "minSize": 7}`.
- **Other places inside polygons**: a polygon's label goes where its shape fits best inside the
  polygon, as seen on the screen (the point with the most room round it for something as wide and
  tall as the text), so a name sits in the body of a lake or bay rather than against a shore. Where
  another label takes that place, it goes where it goes without this setting. With that taken too,
  a name wider or taller than the polygon on the screen (a small country, an island) goes round it:
  just off the box round it, in the order round points (above right, above left, below right,
  below left, right, left, above, below), at the places in view (on the globe, those on it). A name
  that fits that box stays on its polygon, so it never reads as a neighbour's: it tries up to 16
  more places inside, in the same order, a text box (and the class's clearance) away from the
  first place and then two, only where the whole name is inside the polygon, holes kept out, and
  in view. It is left out if every place is taken (Labeling pane › Position › **Try other places
  inside and around the polygon**, for polygon layers). A label turned by an angle expression
  tries neither the places further inside nor those round the polygon. With
  the first place inside out of view, the label starts where it goes without this. With both
  places inside out of view, it goes where its shape fits best inside the part of the polygon in
  view, the view's edges counting as the polygon's own: it follows that part as the map moves (Lock
  holds it), and if another label takes its place it goes further inside that part, or round the
  polygon, as above. On a multipolygon this is the part its label is for;
  other parts in view don't take it. On the globe only the part on this side of the horizon counts:
  the shape is fitted to it, and what is behind the horizon is out of view. On a polygon more than
  64 times longer than wide on screen, once narrowed to the text's shape, only its first 64 widths
  are searched. Curved labels and labels along a guide don't use it: the box is hidden for them,
  the command refuses to turn it on, and a setting already on has no effect. Off by default,
  as round points; the class's position and offset apply from each of the two places inside (Above
  sets the name above that point, and the same from each place further inside), the offset alone
  to those round it, and Lock keeps the place each label took
  (`labels.placement={"layer": "Lakes", "otherPositions": true}`).
- **Other places along lines**: a Parallel or Curved label whose place at the middle is taken, or
  (curved) where the line bends too sharply, tries up to seven others along the same stretch,
  nearest the middle first, and goes to the first that will do (Labeling pane › Position › Along
  lines › **Try other places along the line**). Set off the line (**Distance from the line**), it
  tries each of the four places nearest the middle on its own side first and then on the other,
  before moving on, so a name kept above a river goes below it where above is taken or (curved)
  inside a bend too tight. If none will, it is left out, as with this off. A
  line with a repeat keeps its repeats where they are, so the box is hidden while Repeat is on, and
  the setting does nothing there or at a position off the line. Off by default, for the same reason
  as round points, and Lock keeps the place each label took
  (`labels.placement={"layer": "Rivers", "position": "curved", "otherPositions": true}`).
- **Names that fit their line**: a Curved label with `"fit": "auto"` is fitted to the room its
  line gives, as hand-lettered maps name streams. A name that can't follow the line anywhere it is
  tried is abbreviated (whole words: Córrego → Cór., Ribeirão → Rib., Rio → R., Creek → Cr.,
  River → R., Arroyo → Ao., from a built-in English, Portuguese and Spanish list, or the class's
  own `"abbreviations"`, which go first) and tried again; still too long, it is left out. A name
  that takes more than a third of the line goes on its straightest stretch rather than at the
  middle: the stretch whose ends are farthest apart for its length. With other places along the
  line on, the next straightest stretches are its other places. On a line with room to spare
  (more than three times the name), the letters are spread, more as the room grows, toward
  `"stretch"` of the line (`labels.style`, 0.1 to 1; 0.6 by default), which they reach on a line
  six times the name or longer (a `"stretch"` under a sixth spreads only once the line is more
  than 1/`"stretch"` times the name). They are never more than three letters' widths apart, so on
  a much longer line the name covers less. A spread name is tried at the middle first, then
  farther along; where it can't follow the line, it is set close. A spread name follows a
  smoother course, so it can also go where the close-set name was too bent to follow. With a
  `repeat`, a line more than two spread names long gets the spread name at its middle and the
  close-set name at the repeats clear of it, as a river is named along its valley and again
  toward its ends; a shorter line keeps its repeats close-set.
  Text size by a stream's importance (a Strahler order or a class field) comes from label classes
  or `labels.by` `"size"` (`labels.placement={"layer": "Rivers", "position": "curved", "fit":
  "auto", "abbreviations": {"Creek": "Ck"}}`).
- **Stretched names**: `"stretch"` on `labels.style` (0.1 to 1) letter-spaces any other Curved
  label, along a line, a polygon's centre line or a guide line, so it covers that share of the
  line it follows, as a range's name is spread over its ridge: 0.7 covers 70 % of it. The spacing
  stays within `spacing`'s range (−5 to 50 points), so a short name on a long line covers less.
  A repeated line label covers that share of the room between its repeats. Where the stretched
  name can't follow its line (too bent for its wider letters, or outside its polygon), it is set
  at the class's spacing, as without `stretch`; with none set, spacing is as before
  (`labels.style={"layer": "Serras", "italic": true, "stretch": 0.7}`).
- **Lock** keeps the labelled features fixed while you pan and zoom (on a flat Web Mercator map
  not tilted, tile layers' own labels, such as a vector basemap's place names, are hidden from its
  next redraw while it holds; a change of projection places the labels afresh); **Pause** stops
  drawing labels for faster navigation; **View Unplaced** draws the labels that didn't fit in red
  (unavailable while Lock holds the labels, except on a tilted flat map: a locked map draws only
  the labels it locked).
  They apply to the whole map, so they are on the ribbon (Labeling › Map Labeling), not in the
  pane. Lock keeps what a map at rest shows: pressed, it keeps the labels of the view then on
  screen (where that view's frame was drawn on the GPU, or some of its line or polygon labels try
  other places, those of the first frame once the map rests), and no frame drawn while the map
  moves takes it. A project saved with Lock on opens with it on and takes the lock once the rows
  of its labelled layers are in, waiting a few seconds at most; labels left out are named in a
  notice. Pressing Lock waits for nothing. Where no window shows the map (the command line, a
  Python session, a headless server), the first Export Map with Lock on keeps its labels for the
  exports that follow; in the app an export leaves the map's lock alone.
- **Convert** (Labeling › Map Labeling, or Layers › right-click › **Convert To Annotation**) turns a
  layer's labels into an annotation layer: one point per label, carrying its
  text in a `TEXT` field, which you can then edit, move or delete like any other features.
  Each point is where the map places the label in the current view (its other places and
  callouts included, and its angle in `ANGLE`; one curved along a guide line is drawn straight
  there), and the conversion says the scale. A label drawn on more lines to fit or by `repel`
  keeps those breaks in `TEXT`, and one drawn smaller keeps that size in `SIZE` (before the
  layer's reference scale, which the annotation doesn't take). A label the
  view doesn't place stays at its feature's label point; a label moved by hand stays where it was
  put. A tilted view can't be converted from unless labels are paused. With labels locked, they
  are locked again where the map places them next, the annotation's with them, so its labels show.
  In the app the labels are placed on a thread of its own, with progress and **Cancel**, so the window stays
  usable. If the map changes meanwhile (its view, time slider, label settings or lock, or a layer's rows, name,
  query, visibility, transparency or scale range, hidden guide layers included), the conversion changes nothing
  and says so: convert again.
  While labels are paused, or with more features and vertices in the map's vector layers than the
  free memory can draw (about 100,000 simple features are always drawn), no label is placed: each
  one not moved by hand is at its feature's label point, with its class's offset and guide (one moved
  along its line is on that line),
  and the conversion says so.
  The annotation layer is held in the labelled layer's system; for a layer in
  longitude/latitude, Web Mercator or another system in degrees, in the project's coordinate
  system when it has one (not a geocentric one). In a projected system a label's point is found in its own coordinates, where a map in that system draws it; a moved label that
  can't be placed there stays at its feature's label point, and the conversion says how many. In
  longitude/latitude, a feature with a place that can't be given there, which the map doesn't draw
  either, gets no annotation, and the conversion says how many.
  A label along a line becomes an upright point at its line's middle vertex (the end of a line
  of two), which can be some way from where the label was drawn: its angle, curve, repeats and
  distance from the line are left out, and the conversion says how many, and how many of them
  belong to a class that repeats along lines (each becomes one point). One moved along its line by
  hand becomes an upright point where it was drawn beside the line, or on the line at its place there
  when the view didn't draw it, and the conversion says how many of each.
  A label the map draws a line from back to its feature (one a callout moved, or one moved by hand
  in a class with callouts; not one along a line, which becomes a point at its line's middle
  vertex and gets none) keeps that line: the annotation gets two number fields,
  `FROM_X` and `FROM_Y`, holding the feature's place in longitude and latitude as the map drew it,
  and its classes draw the line from there to the text, with the length and style of the class's
  callouts at the conversion. The fields exist only when the map draws such a line, and are empty
  for the other labels. When you move an annotation point by hand, the line stays on the feature and
  its text end follows the text. A polygon's line keeps its dot (not in a class whose
  lines start at points too, as theirs have none), and an underlined name its
  underline (the project then requires `label-callout-line` too). Turning **Callouts**
  off on the annotation hides the lines. The
  conversion says how many labels keep their feature's place, and how many lines it couldn't keep
  (a point with no longitude and latitude). A project with these lines requires the `label-callout-from`
  capability: an older version refuses it instead of drawing the annotation without them. The lines
  of labels moved apart by Repel are kept too: where their class has callouts off, the annotation's
  are turned on at their shortest length (5 points), which a kept line may be longer than. As in any
  class with callouts, a crowded label may then leave its point for a free spot, with a line of at
  most that length back to its feature (to its box: the line to an underline may be a little longer).
  A name moved by hand about as far as its class's callouts reach may lose its underline, as the
  annotation's lines keep to that length.
- **Report** (`labels.report`, for scripts and agents; no button) says which names the map placed
  and which it left out, by layer and class, without changing the project: it leaves no Undo step
  and doesn't mark the project as changed. It places the labels as the view draws them, at the map
  window's size or at `width` and `height` pixels (together at most 16 million), or, with `layout`
  (and `frame`, else the layout's first map frame), as that frame draws them, at the frame's own
  scale, turn and size and with its grid's labels taking out the names they cover (a shaped frame
  reports pre-clip placement inside its frame box, with an `approximated.label-report` notice). `layer` (one or a
  list) narrows it; with none, every visible layer whose labels are on. The answer has `layers` (for
  each class: `layerId`, `placed`, `unplaced`, and `moved`, the placed names a callout or repel put
  away from their feature), and `unplaced`, the names left out with the layer (and its `layerId`, to
  tell layers of one name apart), the feature's `_id`, the class and the text. `"placed": true`
  adds `placed`, the placed names with their centres in longitude/latitude. `limit` (100; at most
  2000) applies separately to `unplaced` and `placed`, and `truncated` is `true` when either list
  was cut at `limit` or when a placed name's centre could not be worked out. A name is one feature's
  label of one class, and counts as placed when any of its repeats along a line is. The names of a
  tile style, graphics text and the graticule are not counted, nor are those removed as duplicates;
  a name over 200 characters is cut to 200 characters including the ellipsis (`changed.cut` notice).
  The map's lock and pause are followed (labels paused is an error: there is nothing to count). A
  layer read in place is refused, in the view and in a frame (load it whole first with
  `layer.loadAll`); one that is shown but not counted is reported with an `approximated.label-report`
  notice, since its rows already read are drawn and can cover other names. `frame` needs `layout`. A
  frame is drawn without its page, so a label expression that reads the page (`@page_number`) sees
  none. Example: `labels.report={"layout": "A1", "frame": "Map", "layer": "Municipalities", "limit":
  100}` answers, say, `{"layers": [{"layer": "Municipalities", "layerId": 4, "class": "Default",
  "placed": 612, "unplaced": 241, "moved": 18}], "unplaced": [{"layer": "Municipalities", "layerId":
  4, "feature": 3106200, "class": "Default", "text": "Belo Horizonte"}], "truncated": true}`. In the
  app the labels are placed on a thread of its own, with progress and **Cancel**; the answer is the
  map as it was when the command was asked.
- **Label classes** label different features differently, such as large cities in larger text.
  Each class has a SQL clause choosing its features, and its own field, text symbol, placement
  and visibility range. Each class labels every feature its clause matches, the **Default**
  class too (with no clause, every feature). A feature matched by two classes produces a label
  candidate for each; collision rules still determine which labels fit. To avoid duplicate
  labels, use clauses that do not overlap: `pop_max > 5000000` for Large cities and
  `pop_max <= 5000000` for Default. Classes are placed in list order, Default last; a hidden
  class or one outside its visibility range labels nothing without excluding features from
  other classes. There can be up to 64 classes besides Default. In the Labeling pane, the
  **Class** list at the top, in a card with the class's actions, chooses the class every tab
  shows and edits, and **Visible** under it hides or shows that class. The row under the list has **New**, which adds a class
  with the chosen class's field, text symbol, placement and range, listed before Default;
  **Rename** and **Move Up** / **Move Down** (the arrows) for the chosen class; and, at its far
  end, **Remove** (Default can be renamed or hidden, not moved or removed). The ribbon's label groups edit the
  same chosen class, and **Labeling › Label Class › Class** chooses it as the pane's list does. By
  command, make them with
  `labels.class.add` (a new class copies Default's field, text symbol, placement and range, or
  those of the class named by `from`), then `labels.class.rename`, `labels.class.update` (`where`, `visible` or `slide`),
  `labels.class.move` (`to`: 0 first), `labels.class.remove` and `labels.class.clear` (removes
  every class but Default, even when it has been renamed; no error when there are none).
  Field, text symbol, placement and range commands take a `class`; without one they change
  Default, whatever its name. For example:

  ```text
  labels.class.add={"layer":"Cities","name":"Large cities","where":"pop_max > 5000000"}
  labels.class.update={"layer":"Cities","where":"pop_max <= 5000000"}
  labels.style={"layer":"Cities","class":"Large cities","size":14,"bold":true}
  ```

  Convert keeps the classes, with a point for each matching class and a `CLASS` field identifying
  it. Web Style and Web Layer exports (**Publish › Share As**) use Default only, and have no labels
  when Default is hidden.

<figure markdown="span">
  ![Europe with the Countries and Cities labelled; the city names sit above and to the right of their points](https://assets.rustgis.app/images/labels.webp)
  <figcaption>City labels placed above and to the right of their points, beside the country labels.</figcaption>
</figure>

## Layer properties

The **Layer Properties pane** brings together a layer's settings that are otherwise spread over the
ribbon and the layer's right-click menu. A tab per topic shows one part at a time:

- **General**: the layer's name (renamed when you leave the box or press Enter; Escape keeps the
  old one; up to 200 characters: a longer paste is cut to fit, and a note under the full box says
  so),
  **Visible**, for a feature layer **Selectable** (whether the Select tool picks its
  features on the map), and **Show legend in Layers**. Symbology and labels keep their own panes.
- **Source**: what the layer is read from (geometry, feature and field counts, source, coordinate
  system, extent and fields; for a raster, its size, bands, statistics and coordinate system), with
  the actions on the source that the layer's menu has, where they apply: **Load All Features**,
  **Repair Data Source…**, **Reload Data** (desktop) and **Define Projection…**.
  **Credit** says who the data is from: the map's credit line, PNG, SVG and PDF map exports and
  layout map frames show it after the tile layers' credits, and a GeoTIFF of the view keeps it in
  its Copyright tag. A credit too long for the credit line (500 characters) is left out of it,
  and the export says so. A GeoTIFF's copyright fills it until you type one; left
  empty, the layer shows none, and **Use the File's Credit** goes back to the file's
  (`layer.credit`). A script can give it as the data is added: `layer.addData` with `"credit"`
  sets it on each layer the file adds,
  or on the tile layer of a PMTiles or MBTiles archive.
  The vector layers a geoprocessing tool makes from vector layers, and the layers of `cube.reduce`,
  keep the credits of the layers they are made from, each once and as it was given, with a bar
  between them.
- **Display**: the visibility range (**Out Beyond**, **In Beyond**, **Clear Limits**),
  **Transparency**, **Layer Blend**, **Masking**, a raster's **Tone** or a feature layer's
  **Reference scale**, and the **Depth priority** that View › Scene › Raise and Lower Priority change (a
  higher one draws on top, whatever the layer order). A polygon layer also has its
  **Extrusion**, as Style › Extrusion, Faces and Light and Shadow set it: the **Type** (None,
  Constant height or By a numeric field) and, once extruded, the **Height (m)** of a constant
  height (the ribbon sets 50 km), **Factor**, **Base** with **Base (m)**, **Face Culling**,
  **Lighting** and **Cast Shadow**. Each change undoes on its own.
- **Query**, for a feature layer: its definition query, the SQL clause the features must match to
  draw (the grammar is in [Expressions](expressions.md)). Buttons add a field or an operator, and
  the **Functions** and **Variables** menus add a function (left open for its arguments, with what
  it gives on hover) or a variable such as `$area`. As you type, the pane shows how many features
  match the clause or says why the expression is invalid. For a layer read in place, use **Load All
  Features** to see a count for the whole layer. **Apply** (or Ctrl+Enter) sets the query and
  **Clear** draws every feature again. A clause being typed is kept while you look at another tab;
  choosing another layer or Escape in the box drops it.
- **Time**, for a feature layer: **Bound to the time slider**, and the **Date field** it is bound
  by (the list shows the fields whose values read as dates, with the share that does). Only the
  features whose date falls in the slider's window draw; the slider's span, step and playback are
  on [View › Time](workspace.md). For each date-time field, its [time zone](analysis.md#time-zones)
  is set here too. Each change undoes on its own. A layer
  [read in place](workspace.md) shows only the fields and dates of the features read for the view,
  and a slider turned on by it spans those alone: **Load All Features** first for the whole layer.

Open it with Layers › right-click › **Properties…** or **View › Windows › Layer Properties**;
**Data › Definition Query** opens it on the Query tab, and **View › Windows › Details** (for a
raster also **Data › Raster Information**) on the Source tab, which they show and hide as they did
the Details pane it replaces. It follows the selected layer, as the Symbology and Labeling panes do:
its header shows the layer's type and name, and lights up for a moment when another layer is
selected, and the pane's tab names the layer too. A name being typed is kept when you click away,
even on another layer, as Enter keeps it; Escape drops it. It runs the same commands as the ribbon,
so each change undoes on its own, except **Show legend in Layers**: like the arrow beside a layer in
the Layers pane, it changes what that pane shows, not the layer, so it isn't a step to undo.

## Layer effects

On the **Style** tab, **Masking** shows a layer only inside another layer's polygons, all of them
together (where two overlap is inside), leaving out the features the mask layer's definition
query, time window and display filters hide (a tile layer, such as a WMS map, takes one from
**Masking** in its menu in the Layers pane, or `map.setTiles` with `"mask"`, and is added already
masked with `"mask"` in `map.addTiles`, or in `service.add` for a layer added as map tiles, such
as a WMS or WMTS layer);
**Display Filters** show different features at different scales (a SQL condition per scale
range); **Aggregation** draws points as hexagon or square bins coloured by count (the darkest for the most points a bin on the map holds; the Layers pane and layout legends show a bar of these colours),
as a heat map, or near points as clusters.
**Extrusion** raises polygons by a constant height or numeric field (in metres), multiplied by
**Factor**, with **Face Culling**, **Lighting** and **Cast Shadow** controls. It draws in an
oblique view on an untilted flat map and in perspective on a tilted map; the globe draws the
polygons flat. See [Rotating and tilting the map](maps.md#navigating). On a tilted map, a masked or
swiped layer's extrusions stand up only where its ground shows them, each by the ground at its
footprint's middle, read on a margin of about 30% of each band's picture past the view's edge: a
building across the mask's edge or the swipe divider stands up whole or not at all.

**Aggregation › Heat Map** draws a point layer's density: each point spreads its weight over a disc
with a quartic kernel, and the sums are coloured on a colour ramp whose lowest fifth fades in from
transparent, so what lies beneath shows through. It is worked out again for every view, so it
follows the zoom, in the window, exports and layouts alike. The **Heat Map** menu beside
**Aggregation** sets:

- **Radius**, in **Points** (the same size on the screen at every zoom; 20 by default, 1 to 200)
  or **Metres** (the same ground at every zoom, 0.01 to 1,000,000);
- **Weight**, a numeric field (the `layer.aggregation` command also takes an expression of
  fields); with none, each point counts 1. A point whose weight is no number, or below 0, adds
  nothing. On a layer too large to read whole for this, a weight that gives no number for the
  points read is said rather than refused;
- **Fixed maximum**: off, the densest place in the view takes the ramp's end; on, the density you
  set does, so maps of several places compare. A lone point of weight 1 gives 1 at its centre;
- **Colours**, any colour ramp, the project's own among them (Inferno by default).

The Layers pane and layout legends show a heat-mapped layer as a colour bar of its ramp in place of
its symbol, the high end at the top, labelled **High** and **Low**, or with the fixed maximum and 0
when one is set. Its low end fades to clear, as on the map.

A QGIS layer drawn with QGIS's heat map renderer comes in as a heat map
([QGIS projects and styles](workspace.md#qgis-projects-and-styles)).

```text
layer.aggregation={"layer":"Museums","shape":"heatmap","radius":30,"weight":"visitors"}
layer.aggregation={"layer":"Museums","shape":"heatmap","radiusUnit":"metres","radius":500,"max":10}
layer.aggregation={"layer":"Museums","shape":"heatmap","weight":"visitors / 1000","ramp":"Viridis"}
```

The command's `weight` can also be an expression; a heat map key left out keeps the layer's heat
map setting, except that `radiusUnit` given without `radius` and changing the unit takes that
unit's default radius (20 points or 1000 metres), and a heat map saved with a radius or maximum out of range (a file edited
by hand) saves what it draws with at its next change: a radius out of range held to its range, a
maximum not above 0 replaced by the densest place (a valid maximum stays). `shape` left out turns
aggregation off, a bin shape without `size` takes 24 points, and a key of another shape (a heat
map key with `"shape": "none"` or no `shape`) is refused unless it is `null`; `size` given with
`"none"` is ignored, as before heat maps. A
project, map or layer file with a heat map lists the `heat-map` capability, so a RustGIS from
before it refuses the file instead of drawing bins.

**Aggregation › Clusters** draws points that lie near one another on the page as one circle with the
number of them written on it, as QGIS's point cluster renderer does. In the layer's order, a point
joins the cluster whose first point lies within the distance of it across and down (the one whose
middle is nearest, if more than one does), else it starts one; a cluster's circle is drawn at the
middle of its points. A multipoint of several points isn't clustered. A point with no other near it
is drawn as the layer draws it, with its own symbol, label and diagram; the points in a cluster
aren't, nor are their labels (but see a layer read in parts, below). The clusters are worked out
again for every view, so they follow the zoom, in the window, exports and layouts alike. On the
globe the distance is measured as on the flat map at the view's scale, so a click reaches the
circle's points there too. A count stays upright when the map turns, and the circle grows with the
layer's symbols at a reference scale. A QGIS style with a renderer of its own, imported onto the
layer, takes the clusters' place, as in QGIS (said). Clicking a cluster's circle identifies or
selects all its points, as a selection rectangle reaching it does; selecting by a drawn outline or a
radius goes by where the points lie. A cluster holding a selected point is ringed in the selection's
colour. A layer read from its source in parts (a large file kept in place) groups each part's points
with the clusters before it, so a point alone in its part that a later part's point joins is drawn
under its cluster's circle. A view holds only as many clusters as memory allows (at least about
a million): past that, a point that would start another is drawn alone at its own place, while a
later point near an existing cluster still joins it, and a notice (`approximated.grouping`) says how
many were left out; filtering or clipping the layer to fewer groups than that groups them all. A
click still finds such a point where the clusters would take it, as a click groups the layer in
memory without that limit. The **Clusters** menu beside **Aggregation** sets:

- **Distance**, how near on the page, in points (11.3 by default, QGIS's 3 mm; 1 to 200);
- **Symbol size**, the circle's diameter in points (15.1 by default, QGIS's 4 mm; 4 to 100);
- **Show count**, the number written in white;
- **Points' colour**: on, each circle takes its points' colour where they share one, else the
  layer's first symbol's; off, the colour you pick.

```text
layer.aggregation={"layer":"Museums","shape":"cluster"}
layer.aggregation={"layer":"Museums","shape":"cluster","distance":20,"symbolSize":16,"fill":"#2850C8"}
layer.aggregation={"layer":"Museums","shape":"cluster","outline":"#FFFFFF","count":"#000000"}
```

The command's `outline` is the circle's outline (dark grey by default) and `count` the number's
colour, or `false` for none. A cluster key left out keeps the layer's setting, and a distance or
size saved out of range (a file edited by hand) draws, and is saved at its next change, held to its
range. Bins or a heat map in the clusters' place keep none of their settings. A project, map or
layer file with clusters lists the `point-clusters` capability, so a RustGIS from before it refuses
the file instead of drawing bins. A QGIS layer drawn with QGIS's point cluster renderer comes in
as clusters ([QGIS projects and styles](workspace.md#qgis-projects-and-styles)).

**Aggregation › Displacement** draws points that lie near one another on the page apart, each with
its own symbol, around the middle of their group, as QGIS's point displacement renderer does. The
points are grouped as clusters are (above). A group's points are placed as QGIS 4.4 places them: on
one **Ring** around the middle (the first below it, the others in turn counter-clockwise), on
**Concentric rings** around the center symbol, each holding as many as fit, or on a **Grid** filled
row by row, its places joined by lines. A ring grows with the number of points and the group's
largest symbol; symbols turned or not round may still touch unless a gap is set. Concentric rings
draw the outermost one. A point with no other near it is drawn where it is. A displaced point keeps
its own symbol, size, marks and turn; its label and diagram stay at its own place, as in QGIS.
Clicking a displaced point's symbol identifies or selects that point, as a selection rectangle
reaching it does, and a selected point is ringed where it is drawn; selecting by a drawn outline or
a radius goes by where the points lie. The places are on the page, so they stay upright when the map
turns, and grow with the layer's symbols at a reference scale. On a tilted map they are grouped
and laid out at the scale the map shows, its display filters and symbol sizes by `@map_scale`
included, as a click finds them, nearer and farther alike. A layer read in parts groups as
clusters do: a point alone in its part that a later part's point joins is drawn both at its place
and in its group, and a click reaches it in its group. Past the points memory allows (each
grouped point is kept until all are in), a point that doesn't fit is drawn alone at its own place,
as for clusters, while a later one may still fit; filtering or clipping the layer to fewer points
than that groups them all. A QGIS style with a renderer of its own, or a
heat map, imported onto the layer takes the displacement's place (said); one drawn with QGIS's
point displacement renderer comes in as displacement
([QGIS projects and styles](workspace.md#qgis-projects-and-styles)). The **Displacement** menu
beside **Aggregation** sets:

- the placement (**Ring**, **Concentric rings** or **Grid**);
- **Distance**, how near on the page, in points (11.3 by default, QGIS's 3 mm; 1 to 200);
- **Gap**, more room between the middle and the ring, or between a grid's places, in points (0 by
  default; up to 100);
- **Ring width** (1.5 points by default, QGIS's 0.4 mm; up to 20) and **Show ring**, which on a
  grid are its lines;
- **Center size** (7.6 points by default, QGIS's 2 mm; up to 100) and **Show center**, a circle at
  the group's middle;
- **Center outline**, the circle's outline (dark grey by default). A clear center with no outline
  draws nothing but keeps its room, as QGIS's clear center symbol does;
- **Ring color** (grey by default), **Center color** (red by default) or **Outline color**, picked
  one at a time.

A center outline other than dark grey, or none, is saved with the `displacement-centre-outline`
capability, so a RustGIS from before it refuses the project instead of drawing it dark grey.

```text
layer.aggregation={"layer":"Museums","shape":"displacement"}
layer.aggregation={"layer":"Museums","shape":"displacement","placement":"grid","gap":4,"ring":"#2850C8"}
layer.aggregation={"layer":"Museums","shape":"displacement","center":false,"ringWidth":0.5}
layer.aggregation={"layer":"Museums","shape":"displacement","center":"#00000000","centerOutline":false}
```

A displacement key left out keeps the layer's setting; switching from clusters, or back to
them, keeps the distance. `ring` and `center` take a colour, `true` to show it (in the default
colour when it was off), or `false` for none. A number saved out of range (a file edited by hand) draws, and is saved at its next change, held to its
range. A project, map or layer file with displacement lists the `point-displacement` capability, so
a RustGIS from before it refuses the file instead of drawing bins.

An extrusion can stand on a **base**: its walls rise from the base to the base plus the height,
so a balcony or a bridge floats above the ground. The base is a numeric field's value (such as the
`base_height` the CityGML and CityJSON readers give each part), else a constant in metres, both
multiplied by the same **Factor** as the height. A value that is no number takes the constant,
and a negative base is the ground. Shadows fall from the base, roof labels sit at the top, and a
web scene (**Publish › Share As › Web Scene**) raises the parts too. Once a layer is extruded,
**Style › Extrusion › Base** chooses **Ground** (which also sets **Base (m)** to 0), a field
(**By base_height**), or the constant **Base (m)** sets, listed once it is above 0; neither changes
the height or the factor. The `layer.extrusionBase` command does the same (`field`, `base`;
`"field": null` clears the field). Turning extrusion off drops the base with it. Without a tilt,
and on a tilted map drawn without the graphics card, extrusions are painted in the order they
stand on the ground, so a part raised over a building behind it may be painted under it.

A city model (CityJSON or CityGML) comes in standing: when it is added, the polygon layers of its
volumes are extruded by `height` on `base_height`, and its surfaces stay flat (see
[Data formats](data-formats.md), CityJSON). **Style › Extrusion › Type › None** turns one off, and undo
takes the layers away with their extrusion. Other data with the same fields comes in flat.

Layers that go together, such as a city model's layers, are raised at once: pick them in the
Layers pane, right-click one of them and choose **Extrusion › None** or **By** a numeric field
every one of them has (**By height**) and, once all are extruded, **Extrusion Base › Ground** or
**By** a field (**By base_height**).
It acts on their polygon layers and says so when the others are left out, sets every one alike in
one step to undo, and leaves each one's height, factor and base as they were where the choice
doesn't set them. `layer.extrusion` and `layer.extrusionBase` take a list of layers in `layer`
for the same. A layer that isn't polygons, a field that one of them lacks, or (for the base) one
that isn't extruded yet refuses the whole list and changes none; the message names those layers
(a list whose first layer isn't polygons is refused as that one layer would be).

**Layer Blend** sets how a raster or feature layer's colours combine with what is beneath it:
**Normal**, **Multiply**, **Screen**, **Additive**, **Overlay**, **Soft Light**, **Hard Light**,
**Color**, **Luminosity**, **Darken**, **Lighten** or **Difference**. For a raster it is in **Style ›
Raster Effects**, for a feature layer in **Style › Drawing Effects**, and for both on the Layer
Properties pane's Display tab (`layer.blend`, with `"mode": "add"` for Additive). It is the whole
layer that blends, as one picture: how its own features combine with each other is its **Feature
Blend**.

**Additive** sums the layer's colours and those beneath, up to white, so bright points or lines light
up a dark basemap, and light it more where another additive layer crosses them. Other programs call
it Addition (QGIS, whose layers are read and written so), Plus or Linear Dodge. Over white or a
light basemap it shows little or nothing: use Multiply there. A PDF has no such mode, so it uses
Screen, which can be darker, and the export says so
([`approximated.pdf-blend`](loss-codes.md#approximated.pdf-blend)). An SVG has it as
`plus-lighter`, which current web browsers draw; a program that doesn't know that mode may draw
Screen or no blend.

Four modes put a relief and colours together without the darkening of Multiply:

| Mode | `"mode"` | What it does |
|---|---|---|
| **Soft Light** | `softLight` | Darkens below mid grey and lightens above it, gently; mid grey changes nothing. For a grey relief over imagery. |
| **Hard Light** | `hardLight` | The same, stronger. |
| **Color** | `color` | The layer's hue and saturation, with the brightness of what is beneath. For a hypsometric tint or a land cover map over a grey relief. |
| **Luminosity** | `luminosity` | The layer's brightness, with the hue and saturation of what is beneath. For a grey relief over a coloured map. |

QGIS has the first two; a layer with either of the others is exported to a QGIS style as Normal, and
the export says so.

**Feature Blend** sets how a feature layer's features combine with each other where they overlap, in
the same modes: at the end of the **Layer Blend** menu and on the Display tab (`layer.blend` with
`"features": "add"`; QGIS's feature blending mode, read and written). With **Additive**, faint points
or lines light up where many gather, and with **Multiply** they darken. Each feature is one picture,
its outline over its fill as ever, drawn on the layer's own: features don't blend with the map
beneath, which **Layer Blend** is for, so set both to Additive for lights that add to each other and
to a dark basemap. In symbol levels, each feature's part at each level blends on its own. Labels,
charts, the selection's highlight (but a displaced point's, drawn with its symbol), heat maps, bins
and clusters aren't blended, nor are extruded polygons, which the drawing says
([`dropped.effect`](loss-codes.md#dropped.effect)). Overlapping features take longer to draw so, and
make a larger PDF or SVG, where each is a group of its own.

For a raster layer, the **Style** tab also has **Swipe** (the layer shows only left of a divider you
slide, to compare it with what's beneath), **Masking**, **Rotation** and **Tone**.

**Tone** changes the colours of one raster or tile layer and of nothing above or below it:
**Saturation** (-100 is grey), **Brightness** (-100 is black, 100 white) and **Contrast**, each 0 as
the layer is. Greyed and lightened, imagery or an OpenStreetMap basemap steps back behind the data
drawn over it, or behind a copy of itself in natural colour shown only inside the study area with
**Masking**. The numbers mean what they do in **View › Postprocessing**, which changes the whole
view. What is transparent stays so, the layer's transparency, blend and mask work as before, and a
page, a PNG, a PDF, an SVG and the web app draw it alike. For a raster it is on the **Style** tab
and in the Layer Properties pane's Display tab; for a tile layer (which draws its labels in the tone
too) in its menu in the Layers pane. A toned tile layer is slower to pan and zoom in the window, as
a masked one is: it is drawn as a picture instead of tile by tile on the graphics card. The legend
keeps the layer's own colours, and **Export Raster** its own values. Feature layers take no tone:
their symbols have colours of their own.
`layer.tone` sets it (`saturation`, `brightness`, `contrast`, each -100 to 100; `"reset": true`
takes it off), on a raster by `"layer"` and on a tile layer by its name in `"layer"` or its
`"index"`: `{"layer": "OpenStreetMap", "saturation": -100, "brightness": 25}`.
Its `"mask"` applies the tone only inside the shapes of a polygon layer, or with `"inside": false`
only outside them, so one layer can show the study area in natural colour and everything round it
greyed and lightened: `{"layer": "OpenStreetMap", "saturation": -100, "brightness": 25, "mask":
{"layer": "Study area", "inside": false, "feather": 3}}`. `"feather"` is how many millimetres on the
page (0 to 50) the edge fades over, outward from the shapes; a tilted view fades it over the same
ground near and far. The polygon layer may be hidden. Moving a slider keeps the mask, unless it
puts all three at 0, which takes the tone off, mask and all. `"mask": null` applies the tone to the
whole layer again, and removing the polygon layer takes the mask off and says so. **Raster to
PMTiles** and **Hosted Imagery** refuse a raster with a mask, its tone's or its own, as web tiles
have no page to measure the edge on; a web map, web layer, web style or web scene draws its layers
without masks, and says so.

**Masking** can also show a layer only where a raster's values are in a range, such as a rock
texture on slopes above 25° or a shading on the plains below 300 m. Pick the **Raster** (a slope
or height raster made by a tool, or any other), a **Min** and a **Max** (leave either blank for an
open end) and a **Feather** in the raster's units: past an end the layer fades out over that width
instead of being cut, so a feather of 5 on a minimum of 25° fades it in from 20°. **Show it outside
the range** turns it round. Where the raster has no value, the layer is hidden. The raster is read
as the map draws it, and it may be hidden itself. The Layer Properties pane's Display tab has the
same choices (`layer.mask` with `{"raster", "min", "max", "inside", "feather"}`).

A feature layer can cast a **Drop Shadow** (**Style › Drawing Effects › Drop Shadow**): a soft copy
of its features, offset **Across** and **Down**, with a **Blur** (all in points, so the view and an
export look alike), an **Opacity** and a **Colour**, drawn just beneath the layer. Its labels cast
none; a diagram's value or percent text, drawn with its chart, casts one with it. The layer's transparency, blend and mask apply to the layer and its shadow together, so a
polygon masked by the area around it shows only the shadow it casts there. A PNG draws the shadow
at the export's resolution; a PDF or SVG keeps the layer as vectors over one picture of its shadow,
unless something else already makes the layer a picture there (a mask, for one). Features just
outside the map's edge cast their shadows onto it, except a water layer's shore band and, in a PDF
or SVG, what is drawn there as pixels (a shapeburst fill, a heat map); a heat map without the memory
for its heat past the edge casts none from there, and says so. A tilted view's extrusions cast none (the frame says so). When there
isn't memory for the pictures a shadow is cast with, the layer is drawn without it, and the frame
says so. These notices carry the loss code [`dropped.effect`](loss-codes.md#dropped.effect), so
`rustgis-cli run --strict` stops at them unless `--allow dropped.effect` (or `dropped`) is given.
`layer.shadow` sets it (`dx`, `dy`, `blur`, `color`, `opacity`; `"off": true` removes it,
and clears one saved with a raster layer, which casts none).

A feature layer can also have an **Outer Glow** (**Style › Drawing Effects › Outer Glow**): a soft
halo round its features, widened by a **Spread** and softened by a **Blur** (both in points), with
an **Opacity** and a **Colour** (white, at 90%, by default), so a small coloured symbol reads over
any part of an aerial photo, or a line glows on a dark basemap. It is drawn just beneath the layer
and over its drop shadow, each cast from the layer's own features, and everything said above of
the shadow holds for it: labels cast none, the layer's transparency, blend and mask apply to it,
a PDF or SVG keeps it as one more picture under the layer's vectors, and features just outside the
map's edge cast theirs onto it. What is drawn at a quarter of full opacity or more is widened as
an opaque feature is, and before the blur the glow under it is no stronger than it (the blur can
then spread a stronger part's glow under it). Fainter parts (a fill under a quarter of full
opacity, a line thinner than a quarter of a pixel) are blurred but not widened, and within the
spread of a stronger part (a faint fill inside an opaque outline) the glow under them is as strong
as round that part. When there isn't memory for one of them, the layer is drawn without both, and
the frame says so, with the same [`dropped.effect`](loss-codes.md#dropped.effect) code. `layer.glow` sets it (`spread`, `blur`, `color`, `opacity`; `"off": true`
removes it, and clears one saved with a raster layer, which casts none).

A layout's legend draws both under the layer's rows, cast from each row's symbol as the map casts
them (from a block of nested sizes as one), at the symbol's own size, in a PNG, PDF or SVG.
A row cuts them where it cuts its symbol: at its top and bottom, at its column's indent (the
legend's edge, in the first column) and before its text; a block of nested sizes is cut at its
bottom: its base, or its lowest label. A drop shadow whose offset moves its symbol mostly outside
its row is drawn as far as the row reaches, and the export says so; a taller legend patch or a
smaller offset may show it. When there isn't memory for the pictures a row casts them with, the
row draws its swatch without them, and the export says so. Both notices carry the
[`dropped.effect`](loss-codes.md#dropped.effect) code, as the map's do. The Layers pane, and a line layer's widths "In the legend" in the Style
pane, draw both as a soft shape round each row's patch (a circle for a point, a band along a line, the
patch's box for an area, whatever marks or fills it stacks), with its offset, spread and blur each
drawn at most 3 points, so that it stays beside the patch; a layer that is itself wholly
transparent shows neither.

## Graphics

**Edit › Graphics** draws shapes in a graphics layer (**Home › Add › Add Data › Graphics Layer**, or
one is made with the first graphic). Click once for a Point. Line, Curve and Polygon are clicked
vertex by vertex (double-click to finish); Freehand, Lasso, Rectangle, Circle and Ellipse are
dragged. A dragged Rectangle, Circle or Ellipse is built in the map's own coordinates as the view
faces, so the graphic is the outline the drag previews on any map: on a map in UTM or Swiss LV95,
or turned, a rectangle keeps the view's square corners and a circle is round there; on a map that
shows a pole, a graphic clicked or dragged past 85° stays there (a Web Mercator map, which can't
show a pole, keeps it at 85° and says so). A shape reaching past what the map's projection shows is refused,
not drawn folded. A Curve is smoothed in the
same plane. A picture's rectangle stays a box of longitudes and latitudes, drawn upright. A
`graphics.add` command builds them in Web Mercator facing north, as before, unless it gives
`"frame": "view"`. **Edit › Graphics and Text › Text** places a text where you click, as a layout's text
is placed: it says "Text", is selected, and opens in the **Format** pane (beside the other
right-hand panes) with its text selected, so you type over
it. Shift+Enter starts a new line, and Enter ends the text. Dynamic Text is a menu of values that
update as the map changes (map name, scale, date, time, coordinate system, number of layers, map
centre; the date and time are the computer's, in its time zone): pick one, then click the map,
and the text starts with its token (`{map}`, `{scale}`, `{date}`, `{time}`, `{crs}`, `{layers}`
or `{center}`); the pane's **Insert Dynamic Text** menu adds more. Picture: drag a
rectangle, then pick a PNG or JPEG image to stretch over it. Tools return
to Explore after each graphic unless Keep Tool is on. Each graphic keeps its own fill, outline,
width, text size, bold, italic, alignment and letter spacing in the layer's attributes, so you can
edit them in the attribute table or with `graphics.style`. To change a text later, click anywhere
on it (with Explore or Select): selected alone, it opens in the Format pane, with the same form a
layout's text has there: text, size, colour, bold, **Italic** (slanted), **Alignment** (how the
lines of a text of several lines line up; the text stays centred on its point) and **Letter
spacing** in points (spaced-out names such as O C E A N O, or a negative value to tighten). A text
looks the same on the map and in an exported map. Each change is one undo step on that text only
(`graphics.edit` does the same by layer and row, with `text`, `fontSize`, `fill` for the colour,
`bold`, `italic`, `align` and `letterSpacing`). Once a text is selected, drag it by
its text to move it, as one undo step (`points` on `graphics.edit`); a drag anywhere else, or on a
text that isn't selected, pans the map as usual. Any graphic, of any shape, is moved by `move` on
`graphics.edit` (`{"from": [lon, lat], "to": [lon, lat]}`: every point goes by what the map shows
between the two places, on a map in any flat projection and on a turned one; the globe moves as
Web Mercator), with editing off, as one undo step; it can't be given with `points`. On the globe
and on a regional or a polar view, where a longitude and the same a whole turn on are one place,
longitudes more than half a turn apart are read the short way round. On flat Web Mercator, which
draws a graphic once, at the longitude it is stored at, and on a projection that draws the world
once, the drag is what is given, so the place grabbed lands where it is dropped. A move of no
distance changes nothing. A move that would put a part of the graphic where the map doesn't show it
(past 85.05° of latitude on Web Mercator, or off a world drawn once) is refused, and so is one that
would leave it past 540° of longitude, what a graphic is kept within (where a whole turn is the
same place, the graphic is first brought back by whole turns). On a world drawn once a move is also
refused when it would leave a place on the edge of that world, or for a graphic that lies in more
than one copy of it; a graphic that starts on the edge can still be moved inward.

Select a graphic of any shape but a text, with nothing else selected on the map, and with the
Explore or Select tool drag it by the shape to move it: a preview shows where it will land, and it
is one undo step. It is grabbed inside it (a closed shape) or on its outline, within 6 px (10 px for
a point), whatever size it is drawn at; a line or a point is grabbed only on itself. A drag that
starts anywhere else does what it does with that tool (it pans the map with Explore and draws a
selection box with Select), and so does a drag with Shift or Ctrl held. A selected shape that fills
the view takes every left-button drag that starts on it: pan then with the middle button. A touch
never starts the drag, so on a phone a one-finger drag does what it did (it pans with Explore and
draws a selection box with Select); neither does one while a plugin waits for a box. A move the map
can't show (see above, or a drop where the map shows no place) is said in the status bar and leaves
the shape. A shape on a hidden layer, or in a row the map doesn't draw (a filter, the time, the view
clipping distance), isn't grabbed, and one held while it stops being drawn or selectable is let go;
so is one held while the selection, the tool, the map or the project changes, or the window loses
focus, or Esc is pressed, or the place held turns behind the globe (said in the status bar). On a
projection that draws the world once, a shape across its edge isn't grabbed. On the globe the
preview slides the shape across the screen; it lands where the move puts it, which can differ in
size and outline. There a shape is grabbed and previewed by its places joined by straight edges,
where the map bends a long edge along the globe; a line or a shape with a place behind the globe is
grabbed on the stretches of it that the map shows (no edge is made across what is hidden), and one
of them with such a place isn't grabbed inside. A picture is grabbed where the map draws it: the
upright rectangle between two opposite corners of its extent, as the map draws it on a turned map,
on the globe or in another projection, whatever it lands as. A graphics layer that isn't **Selectable**
keeps its texts and shapes from being picked, moved or edited. Closing the
pane keeps the text selected; double-clicking it or right-clicking it › **Edit Text…** opens the
pane again. Text sizes go from 2 to 400 points, on the map as on a layout page.
