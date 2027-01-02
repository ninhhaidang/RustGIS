# Layouts and Reports

## Layouts

<figure markdown="span">
  ![A landscape A4 page layout with a map frame, title, legend, north arrow and scale bar, and the Publish tab open](https://assets.rustgis.app/images/layout.webp)
  <figcaption>A page layout with a map frame, title, legend, north arrow and scale bar.</figcaption>
</figure>

Home › New Layout adds a page layout (Letter, Legal, Tabloid or A5 to A0, landscape or portrait)
with a map frame, title, legend, north arrow, scale bar and a dynamic credits line. The title is
the dynamic text `{map}`, so it follows a rename of the map in the first map frame; replace it
with your own text for a title that stays. The command
`layout.new` also accepts custom `width` and `height` in millimetres and `"template": "blank"`.
Both `layout.new` and each layout in `info` include an `elements` array with each element's
`element` ID, `name` and `kind`, ready to use in `layout.update` or `layout.removeElement`.
The existing layout index, name and `info` map-frame summaries keep their meanings.

A name is an element's own within its layout, ignoring ASCII case: a new or duplicated element whose
name is taken is numbered (`Text 2`), and a rename to a name in use is refused. The `element` of every
`layout.*` command takes the ID or the name, `"element": "Title"`. A project saved with repeated names keeps
them, and such a name asks for the ID. To visit a family of elements, filter `info`'s list by name.
A command's `frame` takes a map frame's ID or its name too (`"frame": "Inset"`): a name no
element of the layout has, an element that isn't a map frame, and a `frame` that is neither an ID
nor text are refused, never read as the first map frame. An anchor's `frame` and an
extent indicator's `of` still take the ID only.

Layouts open as tabs next to the maps; while one is open, its groups lead the Publish tab:

- **Publication layouts**: Home › New Layout › **Publication Layout** builds a finished sheet or
  figure of the map view in one step, with `layout.publication` behind it:
  - **Paper sheets** (Letter, Legal, Tabloid and A5 to A0,
    portrait or landscape; the menu lists the sizes, each with its styles under Portrait and
    under Landscape): a frame and margin, the title and subtitle,
    the map, and a footer of two boxed columns (sources, and the cartographic reference; one
    with nothing in it is left out, the other taking the width) with a note and the authorship
    under them. Without an explicit `"sources"` list, a sheet fills Sources with the distinct
    credits of the visible layers (tile basemap and overlay attributions last) and warns about any
    visible layer that has no credit (or whose tile metadata isn't read yet); pass `"sources": []`
    to leave Sources empty. When the legend sits at the right of the map (its right edge in the frame's
    right tenth), starting between 45 % and 70 % of the frame's width, the right column starts
    where the legend does, unless its texts would then need a taller box. Text sizes follow the
    sheet's short side: an A3's are 1.41 times an A4's, an A0's four times. So do the legend's
    text size, the scale bar's and the graticule's (9, 8 and 8 points on A4) and the strips the
    graticule's labels take inside the frame. Given its size alone
    (`"a4"`, the default, or any other: `"letter"`, `"a0"`…), a sheet is turned to
    portrait or landscape, whichever the map comes out larger on: the area's extent east to west
    against north to south, on the map's projection, with the room the style leaves the map. The
    result names the profile chosen (`"profile": "a4-landscape"`); give it with its orientation
    (`"a4-portrait"`) to have the other.
  - **Slides**: `slide-16x9` (about 338.67 × 190.5 mm) and `slide-4x3`
    (254 × 190.5 mm) create landscape canvases. They default to **Panel**, with the map
    beside the title, locator, legend and reference; every sheet style can also be chosen
    explicitly. Titles are 30 pt, subtitles 16 pt, and footer captions at least 12 pt. Margins
    keep their own scale, so larger text does not enlarge the decorative spacing. Unlike paper
    Panel and Editorial layouts, slides do not shorten their canvas to fit a wide map: the generated
    aspect ratio stays 16:9 or 4:3 for export. At 96 dpi these sizes export to 1280 × 720 or
    960 × 720 pixels. Choose them in the wizard's **Size** step (Landscape is fixed), or in
    **New Layout** and **Page Size** for a blank or existing layout. A portrait canvas can use
    custom width and height instead of a slide preset. Layouts save dimensions, not a permanent
    slide identity: after creation, **Page Size → Portrait** (or `layout.page` with only
    `"orientation": "portrait"`) rotates the page into a custom portrait canvas. Resizing is also
    allowed. These edits change the original slide ratio; Undo restores it. Passing a named slide
    preset together with Portrait is refused.

    ```text
    layout.publication={"profile": "slide-16x9", "title": "Europe at a glance", "extent": [-10, 35, 30, 60]}
    ```

  - **Figures** for a journal (90, 140 or 190 mm wide, as tall as the map's shape asks) or a
    thesis (160 × 225 or 160 × 110 mm): the map edge to edge with a line of its projection and
    datum under it, at 7 pt. A figure's title and sources belong in its caption, so they are
    left out, and the result says so.
  - **Step by step**: **Layout Wizard…**, first in Home › New Layout and on Publish › New,
    asks for the size
    (a sheet turned Auto, Portrait or Landscape, or a figure), the map extent and the layout's name,
    the style (each beside an outline of where its title, map and footer go, and its column or panel
    if it has one, with the accent colour picked, or else its own, where the sheet takes it, which
    Classic's doesn't; a click on the outline picks the style), the elements, the placement, the
    texts (title, the active map's name until one is typed; subtitle, note and credit line, or none;
    an Editorial sheet's column heading; an Edge sheet's kicker; the headline figures of an Edge or
    Panel sheet, up to three, each a value and its label), the sources and reference (each one per
    line, with its heading; the reference can be left out) and the accent colour, with an Edge
    sheet's paper (the texts' colour follows it as the sheet is made, which Page Color afterwards
    doesn't change), then shows what was picked. There **Preview** draws the sheet Create would
    make, with Create's warnings under it, or its refusal in its place; no layout is made. In the
    desktop app, and in the phone's desktop interface (More › Use the Desktop Interface), it
    draws while the window stays usable, with **Cancel preview**; Preview waits for a cancelled
    drawing to end. The drawing doesn't wait for tiles, cast shadows or legend pictures still on their way, and says so. The
    picture goes when a choice, the project or the map's view changes; Preview draws it again;
    **Create** makes the layout as the menu does. **Insert Statistic**, on the texts and sources
    steps, adds a layer figure of the active map to the field the cursor was last in there (the note
    or the sources, where it was in none). The map extent is the view, the features one layer shows
    (hidden or not, in their longitude/latitude box) or the selected features (a point or a straight
    line is widened to 0.01°, and what lies past ±180° or ±90° is left out of the frame; an area
    with nothing to frame, one gone by Create, or one picked before the map or the project was
    switched or the map renamed, is said and nothing is made); without a name the layout is
    `Publication`; the review says when a layout has that name, so the new one is numbered. It can
    also be **Coordinates**: West, East, South and North, filled from the view when first picked,
    West less than East and South less than North. On a map of the Earth in a projected system of
    its own with an EPSG or ESRI code (UTM, a national grid; not Web Mercator, a world
    projection or a local view, nor one whose axes don't point east and north) they are easting
    and northing in its units, the step naming the system, and the sheet frames that rectangle;
    a comma followed by exactly three digits isn't read there, as it may part the thousands, nor a
    value written with another unit or the other axis (`ftUS` on a map in metres, `mN` in West).
    On every other flat map they are longitude and latitude (WGS 84) in decimal degrees. After the
    map's projection changes, the Map step converts them (to the box around the area, which can grow
    each time), saying when part of the area has no place there and is left out, when it cuts an
    area over ±180° there in degrees, or when it starts again on the view because no part of it has
    a place or its sides were out of order; Create says to go back to the step first. They are asked
    as the sheet is made (the frame's properties don't take them afterwards, and what the sheet
    derives from the area stays as made); in degrees an area crossing ±180° isn't taken (a view that
    crosses it is cut there, as with View), and the choice is off for a map on the globe.
    The **elements** are what is drawn around the map: the locator (the default, named as what it
    will be, a globe, an inset, an inset and a globe, or none), the north arrow (auto, always or
    none) and its style, the legend or not and its title, the colorbar, the scale bar with its units
    and style, and the frame
    grid or not (without it the default reference leaves the graticule out), and, apart from it,
    **Map graticule**, the map's own graticule where the map view has it on.
    **Advanced**, closed at first, holds the finer settings, its header counting those
    changed: the legend always on a box, its context layers listed, its columns
    (Auto, or 1 to 6) and the layers ticked to be left out of it (every layer of that name, in a
    list that scrolls), whether the map may be veiled for the legend's room, and the decimal mark. A
    choice the sheet can't use is off and isn't sent. The
    **placement** is the arrangement (below): `best`, the favourite, one by name or one saved, or
    **Custom**, a corner for each surround (a corner another has swaps the two; on Panel, Editorial
    and Modular only the north arrow and scale bar take one, the locator and legend sitting in the
    column; a surround left out in the elements takes none, as a figure's locator unless asked for);
    a chosen one can be made the favourite, once the layout is
    made. A saved one removed after it was picked is said at Create and nothing is made. A figure
    goes from its size to its map, its elements, its placement, its reference (each line typed; with
    no heading, and it can be left out) and the review, as it takes no style, accent or other text.
    A field left empty is left out (for the credit line, the reference and the headings, the
    command's default applies); the title is the exception: empty, it means no title. A layout the
    command refuses is said, and the wizard stays open. A mosaic sheet has a **Panels** step after
    the style (below). The window can be resized. Its steps are
    listed on the left, and a click goes to one; a narrow screen leaves the list out, and the
    heading still says which step this is.
  - **The map**: the `extent` given (or the view) fitted north-up, without tilt, at a round scale,
    two significant figures, rounded up so it still fits within the strips the graticule's labels
    take inside the frame. With `"labelPosition": "outside"` there are no strips inside: the frame
    is smaller instead, by a ring for the labels on each labelled edge, and a `labelSize` whose ring
    would take more than half the frame is refused. A graticule's step follows the extent (2° for a
    state, 15′ for a city), with labels on every edge of a sheet. With `crs`, the map's own
    coordinate system (`"crs": "EPSG:32633"` on a map in it), `extent` is a rectangle in that
    system's units, and the frame fits the rectangle itself rather than the box in degrees around
    it, which is larger where the projection curves. Any other system is refused, as are the globe,
    world projections other than Web Mercator, local views, another body's map and a rectangle more
    than twice the Earth's circumference across.
    The north arrow, the legend (sized to what it lists), the scale bar with the numeric scale
    under it (in a box the size of the bar) and the locator sit in the frame's corners, clear of
    the graticule's labels. The **arrangement** says which corner is each one's. `classic` (the default favourite) puts the
    locator at the top left, the arrow at the top right, the legend at the bottom left and the
    scale at the bottom right. `mirrored` swaps left and right, `legendRight` swaps the legend and
    the scale, and `legendTop` swaps the legend and the locator. `"arrangement"` also takes a
    corner for each (`{"locator": "top-left", "northArrow": "top-right", "legend": "bottom-left",
    "scaleBar": "bottom-right"}`).
    A surround over what the map draws in its corner (its layers and labels, not the basemap; more
    than 0.5 % of the surround) moves off the corner, to the freest place in the frame. It keeps
    2 mm clear of the others, stays near its corner, and lines up with the frame's edges or centre or
    with another surround. The largest is placed first (the legend, as a rule), so it takes the
    freest place, and a smaller one whose corner it took moves out of its way.
    Your favourite arrangement, set with **`layout.arrangement {"favourite": …}`** and kept with
    the app's preferences, is the one tried first. Arrangements of your own are saved by name with
    **`layout.arrangement {"save": "Atlas", "arrangement": {…}}`** (up to 20, kept with the
    preferences too) and removed with `{"remove": "Atlas"}`; `"arrangement": "Atlas"` then takes
    one as it takes a built-in one, and a favourite can name one. `"arrangement": "best"`, the
    default, lays out the favourite, every arrangement by name and every saved one, and keeps the
    one that moves the least
    (by area, so moving the north arrow costs less than moving the legend), then the one leaving
    the least over the data; the favourite wins a tie. `"favourite"` always takes the favourite.
    The answer names the arrangement taken (`"arrangement"`) and the surrounds
    moved off their corners (`"moved"`). Where nowhere is freer, a surround stays. One warning
    names those left with more than a quarter of their area on the data while a corner of their
    size had more than a quarter less, to move by hand if that matters (data under every corner
    alike, such as a context layer filling the frame, isn't worth a warning); two that overlap (a
    frame too small) are said too. To see why a surround moved or stayed,
    **`"coverage": "grid.png"`** writes the grid the placement searched: what the map draws dark,
    the free cells white, the strips the graticule's labels keep tinted blue, and the surrounds
    placed over the map outlined in red. It shows the map's frame only: what sits outside it (a
    side column's locator and legend, as `"style": "panel"` places them, the titles and the
    footer) isn't on it.
    The top visible raster with a colour scale, not drawn by classes (Stretch, a tinted hillshade),
    gets a colorbar beneath the legend; RGB and untinted hillshade do not, so an RGB composite over
    a DEM leaves it to the DEM. A raster drawn by classes (Colormap, Unique Values, Classify) has
    its classes in the legend's rows instead, so a map whose only theme is a land cover gets a
    filled legend and no colorbar; a colour table over more values than a legend lists (over 256, or
    not whole) has neither, and a warning says so. A raster on a ramp on top that is still reading
    gets no colorbar either, rather than the one of a raster under it, and a warning says so too.
    The colorbar's title is the raster's name: the legend's box widens for it, up to its cap (45% of
    the frame's width, or the side column's), and a longer name wraps there, the box taller by its lines.
    `"colorbar": "none"` leaves it out, and the legend's box is sized for the legend alone: hiding
    the colorbar afterwards would leave its room empty in the box. The publication lays its legend
    in the fewest columns, up to three (a legend takes up to six, below), that fit the largest
    rectangle the map leaves free; when none fits, a long one is laid in more
    when that shows more of it, or as much while covering at least a quarter less of what the map
    draws (the answer's `legendColumns`); in a side column it stays in one. Polygon layers with no
    fill and no labels, such as neighbouring borders, don't count as what the map draws here, unless
    nothing else is shown, nor do polygon layers in one colour with no labels that run on past the
    frame, such as neighbouring states, beside a layer drawn by classes or a raster. When no shape
    of the legend fits, the map is first moved towards an edge, by a quarter, a half, three quarters
    or all of the way the asked extent can go and stay in the frame, so the room on both its sides
    joins (the answer's `mapShift`, in mm right and down, and a warning). Of the moves that need the
    fewest legend columns, the one that leaves the extent's centre nearest the page's visual centre
    (in the middle across, 45% of the way down) is kept: a move away from that centre goes only as
    far as makes room, one towards it as far as keeps it nearest. Of the moves within 1 mm of the
    nearest, the one with the most room is kept. Where the projection stretches, as Web Mercator
    does away from the equator, the
    moved frame is drawn at its new centre's ground scale, and the extent has to stay whole at that
    scale and keep its size within 20%: a move that would draw it 20% larger or smaller isn't made.
    Only when no move makes room for it, a continuous map with a long legend is veiled: at
    the asked scale, at least 80% of the extent's part of the frame and 30% of the rest are drawn
    (not counting the layers just named), and the legend's box in one column, its colorbar included,
    is taller than a quarter of the frame; a sparser map stays unveiled. The veil covers what is
    outside the extent's bounding box in the map's projection, but for the strips under the
    graticule's labels (so an extent whose edges curve there, as in a conic or polar projection,
    keeps the box's corners outside it unveiled), and the surrounds group in its widest band (the
    answer's `veiled`, `arrangement` `"veil"` and `moved`, and a warning), at up to about half the
    scale on a sheet (each scale tried is rounded up to two significant figures) when the frame
    leaves too little of it, which the result says too. When neither makes room, the map stays
    centred and unveiled, and the legend is laid out as above. The veil and the surrounds are
    ordinary elements, to move or delete as any other; `"veil": false` leaves the map unveiled and
    at its scale. If the legend or colorbar cannot fit, the result warns about clipping or resizing.
    A streamed layer still loading gets a fixed-size legend to adjust by hand.
  - **Context and north**: the layers the placement takes as context around the data (polygons
    only outlined, and polygons in one colour that run on past the frame beside a layer drawn by
    classes or a raster) are left out of the legend too, which a warning names;
    `"contextInLegend": true` lists them. A name is left out only when every layer shown under it
    is context. When the extent spans 20° or more on its longer side (its width taken at its middle
    latitude), the layout has no north arrow: the graticule gives north there, and one arrow can't
    point north across the whole frame. A warning says so; `"northArrow": "always"` draws one, and
    `"none"` leaves it out at any span.
  - **On the globe**: with the map on the Globe projection and no `extent`, the sheet shows the
    globe whole. The globe nearly fills the frame, centred where the view looks, and the
    surrounds go in the room around it. It has no scale bar, since a globe's scale holds only at
    its centre. A sheet has no locator by default either, since it would only show the same globe
    again, smaller; `"locator": "globe"` or `"inset"` still adds one. Warnings say both. Near a
    pole the frame can't draw the globe that small at the view's latitude, so the globe is
    centred as near it as fits, and a warning says where. With an `extent`, a sheet on the globe
    is laid out as on a flat map. In any frame on the globe, the light space around the globe is
    room for the surrounds, as the blank page is.
  - **Grid, scale bar and north arrow**: `"grid"`, `"scaleBar"` and `"northArrow"` each take
    `"none"` to leave that part out, or an object with its options, and a key the part doesn't
    read is refused. `"grid"` takes a frame grid's options (`{"step": 5}`,
    `{"type": "measured"}`, `{"edges": ["bottom"]}`; a graticule takes no `crs`, `short` or `mgrs`,
    and a measured grid no `format` or `hemisphere`); the strips inside the frame follow its
    labels, edges and `labelSize`. A measured grid given no `step` keeps the round one the frame
    draws (one past the widest a grid stores, 10,000,000 units, is picked again when drawn). The
    reference text names the step drawn ("UTM grid: 1 km", or "Grid: 1 km" in another system),
    which for a `step` too fine for the frame is the wider one drawn instead, and a system other
    than the map's with it ("UTM grid (EPSG:32723): 1 km"); the answer's `grid` gives its `type`,
    `crs` and `step` (and `stepY`, when given). Without a grid drawn (none asked, or a local
    engineering drawing's measured grid) the reference names none
    (a `{grid}` you type reads `—`). `"scaleBar"` takes a scale bar's options
    (`{"units": "miles", "style": "line"}`), its box growing with a larger `textSize`. A `textSize` or `labelSize` you give is in points
    as written: unlike the defaults, it isn't scaled with the sheet.
    `"northArrow"` also takes `{"show": "auto"|"always", "style", "fill", "outline"}`.
  - **Legend**: `"legend": "none"` leaves it out, and a raster's colorbar keeps its box; the answer's
    `legendColumns` is then `null`.
    `{"title": "Key", "columns": 2, "exclude": ["Rivers"]}` gives it a title (its box grows to
    hold it), a fixed number of columns (1 to 6; otherwise the placement picks 1 to 3) and layers
    to leave out besides the context ones. A title wider than the box is said in a warning. An
    unknown layer or key is refused.
  - **Legend box**: over the map, the legend's box is left clear where the map shows nothing under
    it but its light plain paper or water: no layer, label, context layer, basemap shape or graticule
    line, no web tiles, and no veil. Dark basemaps keep a white backing so the dark legend text
    stays readable. Over light water its text sits on the page as on open sea. The answer's
    `legendBox` says whether it has one; the clear box is still an element, to fill by hand, and
    `"legendBox": "always"` keeps it white. A legend in a side column or on a card keeps its box
    (`legendBox` is `true`).
  - **Decimal comma**: `"decimal": ","` prints the graticule, scale bar and colorbar numbers and
    `{scale}` with a decimal comma and points between thousands (`0,05`, `1:6.300.000`). A legend's
    Proportional Symbols values, Graduated Colors ranges and sizes by field take the decimal comma
    only, as the legend writes no thousands separators (`9,5M`, `9999`).
    `layout.page={"decimal": ","}` sets it on any layout; `"."` restores decimal points.
    This changes generated numbers, not numbers typed into text. A classified raster's legend
    labels keep their points.
  - **Language**: `"language": "pt"` or `"es"` writes the sheet's own words in Portuguese or
    Spanish: the two headings ("FONTES", "REFERÊNCIA CARTOGRÁFICA"), the reference lines
    ("Projeção: UTM fuso 24S"), the default credit ("Feito com o RustGIS · {date}") and `{date}`
    day first (04/12/2026), with a decimal comma unless `"decimal"` says otherwise. `headings`,
    `reference` and `author` you give are kept as written. English (`"en"`) is the default; the
    Publication wizard passes the interface's language when a sheet is written in it.
    `layout.page={"date": "dd/mm/yyyy"}` dates any layout day first, and `"yyyy-mm-dd"` gives the
    default back.
  - **Scale**: `"scale": 9000` draws the map at 1:9,000 exactly, centred on the extent's centre
    (the view's without an extent), with the surrounds, scale bar and locator placed for it. An
    extent that doesn't fit at that scale is drawn with its edges left out, and a warning gives
    the scale it needs. An asked scale is kept when the legend looks for room: the map may move
    or be veiled, but isn't drawn smaller, and a warning says when the legend has no room of its
    own.
  - **Locator map**: with `"locator": "inset"`, `"locatorMap": "Localização"` draws the inset from
    that map of the project, its own layers and basemap, showing its layers whole (the same on
    every sheet of a series), with the main frame's area outlined on it. An unknown map is
    refused with the project's maps.
  - **Texts**: the title, subtitle, footer lines and authorship are measured with the layout's
    font (the title and headings bold, as drawn) and wrapped to their box, so none runs past it,
    and each box grows to hold them. `{projection}`, `{datum}` and
    `{grid}` are filled from the map when the layout is made. `{date}` and the other dynamic text
    tokens stay live, except in the credits that **Sources** fills in by itself, which are drawn as
    written. The reference defaults to the projection, datum and grid (the
    projection and datum alone with `"grid": "none"`), and the authorship to
    "Made with RustGIS · {date}" (`"author": ""` leaves it out). `headings` renames the two columns.
  - **The locator** (at the frame's top left unless the data is there): `"locator": "globe"` (a
    sheet's default) adds a separate globe map with simplified copies of the map's visible polygon
    layers held in the project. Streamed layers, rasters, points, lines and labels are left out.
    What simplifying changes or leaves alone there (a vertex past a pole taken to the pole, a
    polygon left as it was for a missing coordinate, or too intricate to simplify whole) is said
    in the layout's warnings; one kept as it was because its ring would collapse is not. The
    globe is whole in its circle: near a pole, where it can't be drawn that small at the area's
    latitude, it is centred as near the area as fits, the area still outlined on it, and the
    warnings say so. A locator too small for the whole globe anywhere (a figure's, under about
    20 mm), or one that would have to move so far that the area went behind the globe's rim,
    stays centred on the area, its circle clipping the globe, which the warnings also say.
    It uses the map's basemap, not its web tiles, in a round frame, the globe
    nearly filling it and the area outlined in red; `"inset"` shows the surrounding region (about
    four times the area across) on the map itself, outlined the same way; `"none"` (a figure's
    default) leaves it out. `["inset", "globe"]` draws both side by side in the locator's corner
    (or at the top of a style's column, sharing its width): the inset outlines the area, and the
    globe outlines the inset. Their order in the list changes nothing, and the answer's `locator`
    names both maps, the inset's first. The legend stops short of the locator; a frame with no room
    for a legend beside it leaves the legend out, with a warning. Undo takes the globe's map away with the layout; a
    globe map no layout shows any more (its layout deleted) is replaced by the next sheet's rather
    than left beside it, which a warning says.
  - **The style** (`"style"`, on any sheet, portrait or landscape): `"classic"` (the default) sets
    the title over the map and the footer's boxes under it; `"banner"` puts the title and subtitle
    in a band of the accent colour across the top, the title in white; `"panel"` sets the map at
    the left and a pale panel at the right with the title, subtitle, locator and legend, and the
    sources and reference at its foot, the note across the bottom; `"editorial"` sets the title
    large in serif and a column at the right under a rule, with a heading (the third of
    `headings`), the note, the locator and the legend; `"modular"` sets cards with rounded
    corners on a light page: the map in one, the locator and the legend in one each beside it,
    the sources and reference in tinted ones under them; `"poster"` colours the whole page, sets
    the title and subtitle in light text across the top, the map in a light card and the footer
    in darker blocks with amber headings; `"edge"` runs the map from one side of the page to the
    other with no border, a kicker, the title and subtitle over it and the footer with no boxes
    under a thin rule. An edge sheet also takes `"paper"` (`#RRGGBB`, the page's colour; on a dark
    one the texts are light), `"kicker"` (a short line in spaced capitals over the title) and
    `"figures"` (up to three `{"value", "label"}`, the label optional, in columns of one width
    under the map, the value large and bold; a value or label may hold layer statistics such as
    `{count:Cities}`). A panel sheet takes `"figures"` too, stacked in its panel under the title
    and subtitle, over the locator and the legend; it refuses `"paper"` and `"kicker"`, and the
    other styles and figures refuse all three. An edge sheet's graticule labels sit at the page's side
    edges, so a printer with no bleed may clip them. `"accent"` (`#RRGGBB`) colours the
    band, the panel's tint, the headings and rules, a poster's page and an edge sheet's kicker (a
    deep brown, green or blue by default, a brick red on an edge sheet). Where the accent would be
    hard to read on an edge sheet's paper (under 4.5:1 contrast), the kicker takes it lightened or
    darkened toward the texts' colour, as the sheet is made.
    A figure leaves the style to its caption. In the menu, each sheet opens a list of those seven
    styles, each saying what it looks like, in its default accent (`"accent"` in the command
    picks another).
  - **A mosaic** (`"style": "mosaic"`, from a script or the Layout Wizard; not in the one-click menu) is a
    classic sheet whose map area holds a key map and 1 to 6 detail maps of the same map, listed in
    `"panels"` as `[west, south, east, north]` in degrees. The key map takes the left of a wide
    area, or the top of a tall one, with the grid, legend, scale bar, north arrow and locator; the
    detail maps sit in rows in the rest, each fitted at a round scale, with no grid. Each is
    numbered in its top left corner, and the key map outlines it with the same number (see
    **Extent indicators**). Without `"extent"` the key map holds every panel with a little room
    around them; the panels whose middle lies outside what the key map shows, which it can't
    number, are named in one warning. Panels stay in degrees where `"extent"` is given with `"crs"`.
    The Layout Wizard offers it as the eighth style, with a **Panels** step after it: 1 to 6 panels,
    each its west, south, east and north in degrees (on any map) or a bookmark of the map, an
    optional label and an optional scale. A bookmark is followed by its name, as `layout.publication`
    takes it: one updated, or made again under that name, moves the panel. On a mosaic its Map
    step's first choice reads **Around the panels**, and the review lists the panels; one whose
    sides are out of order, or whose bookmark was deleted or renamed, or was picked in a map or
    project since switched or renamed, is said in its step, and Create says which and makes nothing.
    A panel may also be an object: `{"extent": [w, s, e, n]}` or `{"bookmark": "name"}` (what that
    bookmark of the map covers, as a map view of the app's size shows it: the sheet can differ
    where the view's size does), with a `"label"` and a `"scale"` if it
    has them. A label widens the number's plate to read "1 · Name" (cut with "…", and said, where
    the panel has no room for it all), and a scale puts the panel at 1:N, centred on its extent
    (kept, and said, where it doesn't show the whole extent). A bad one is an error naming
    `panels[i]`.

    ```
    layout.publication={"profile": "a4-landscape", "style": "mosaic", "title": "Three study areas",
      "panels": [[-46, -11, -43, -8], {"extent": [-42, -8, -39, -5], "label": "Delta"},
        {"bookmark": "Port", "scale": 5000000}]}
    ```
  - Every element is an ordinary one, to move or restyle afterwards. The command returns element
    IDs for `layout.update`, and `warnings`. Running it again with another `profile` makes
    another layout of the same map.

  ```
  layout.publication={"profile": "a4-portrait", "extent": [-46.8, -11.6, -38.5, -2.2],
    "title": "PIAUÍ", "subtitle": "Greening and browning of vegetation: NDVI trend, 2001–2025",
    "sources": ["NDVI: MOD13Q1 v6.1 (NASA LP DAAC), via the Brazil Data Cube (INPE)", "Boundaries: IBGE 2022"],
    "note": "Only cells with a significant trend (p < 0.05) are coloured."}
  ```

- **Page colour**: Publish › Page Size › **Page color** paints the whole page a colour under
  every element, in the view and in PNG, PDF and SVG exports; **White** gives the white page back.
  `layout.page={"color": "#0B1B2B"}` sets it, `null` or `"#FFFFFF"` restores white. It is
  opaque: a page has nothing under it to show through. The elements keep their own colours: on a
  dark page, give texts a light colour, and legends, colorbars, tables and charts a light **Ink**
  (below). A map frame keeps its own map's background; give the frame the blank basemap with a
  paper colour to match a coloured page.

- **Map frames**: rectangle, circle and ellipse frames, or polygon and lasso frames drawn on the
  page. A frame can also take its shape from the polygons of a layer of its map, so a massif,
  a basin or an island is drawn alone with its outline as the map's edge (#3457): pick
  **Polygons of** the layer in the frame's **Shape** box in the Format pane, and type a **Filter**
  to keep some of them (empty: all), or run `layout.addFrame` or `layout.update` with `"shape": {"layer": "Massif", "where": "name =
  'Caparaó'"}` (the `where` is optional; the layer's definition query applies too). Check
  **Selected only** (`"selectedOnly": true` in the shape) to take only the layer's selected
  features, of those the filter keeps: the frame then follows the selection, and while nothing is
  selected it is drawn as its rectangle, which is said. Such a frame doesn't highlight that
  layer's selection. The outline
  is worked out each time the frame is drawn, so it follows a pan, a zoom, a new scale or bearing
  and edits to the layer; holes are kept, and polygons that overlap are joined into one map,
  though the border runs along each polygon's own edge. Polygons that reach past the frame are
  cut to its box, and no border is drawn along the box there. A **Buffer** in millimetres on the
  page (`"buffer": 2` in the shape, from -100 to 100) widens the outline by that much all round,
  with round corners, or narrows it when it is negative, so the margin is the same at any scale;
  where the frame's box cuts the polygons, the cut stays at the box. With a buffer, polygons that
  overlap are joined first, so the border runs round them as one; detail finer than 0.1 mm on the
  page is left out, and gaps and holes up to 0.3 mm wide (twice the buffer, for an outward
  one under 0.15 mm) are closed, so the hairline gaps thinning
  leaves between neighbours don't open when they are narrowed. A hole of the polygons' own that
  an inward buffer closes so, where it would have widened it, is said. Outside it
  the page and the elements under the frame show through, and the frame's border runs along it.
  The outline is thinned: as a block diagram's cut is, or, where that would be coarser than 0.1 mm
  on the page (polygons that reach far past the frame, or a large page) or leave polygons out, to
  about 0.05 mm on the page for the part the frame shows. Where a polygon of the layer can't be
  placed on the frame's map, or crosses that map's edge, the frame keeps the coarser one, and says
  so. Rings narrower than that spacing are left
  out, which is said ([`approximated.frame-shape`](loss-codes.md#approximated.frame-shape)),
  and the outline stops at 85.05° north and south. The frame's box
  stays a rectangle for moving and aligning. A frame whose map has no polygon layer of that name
  (or more than one), whose layer is read in place, whose filter doesn't read or picks no
  polygon, whose polygons lie wholly outside it or can't all be placed, whose inward buffer leaves
  nothing of them in the frame, whose buffer is too much to work out (a wide one round
  thousands of corners, of many separate polygons or a detailed outline, or any round thousands of
  polygons that overlap: use a smaller buffer, or a filter that takes fewer), or that is on a globe, is
  drawn as its rectangle, and that is said
  ([`changed.frame-shape`](loss-codes.md#changed.frame-shape)). Removing the layer says which
  layout elements named it, as it does for tables and charts, and renaming it renames it in the
  shape. `"shape": "rectangle"` brings the
  rectangle back. The credits of a frame's tile layers are written inside its shape, their ends
  cut only when they are wider than it. Each frame shows a map of the project at its own centre and
  scale. Turn on **Pan/Zoom Map** (Map Frames group, or a frame's properties) to drag inside
  frames to pan their maps and turn the wheel to zoom them about the pointer; Esc turns it off.
  Without it, Shift-drag a frame to pan its map. Double-click a frame to match the map view, or
  set the scale in its properties: from the whole world down to site plans at 1:20, finds at 1:1
  and 2:1 (a scale of 1:0.5).
  A frame can be turned and tilted like the map view: a new frame, or one matched to the view,
  takes the view's bearing and pitch, and **Bearing** and **Pitch** in its properties (or
  `layout.update` with `bearing` and `pitch`) set them. A frame draws the map's own graticule
  where the map view has it on; untick **Map graticule** in its properties to leave it out of the
  frame, the map view keeping it (`"mapGraticule": false` on `layout.addFrame` or
  `layout.update`, and on `layout.publication` for every frame of the sheet). Its north arrows turn
  with it. **Grid** draws a labelled graticule over a frame; **Section Lines** draws the traces of
  cross-sections; **Extent Indicator** outlines another frame's extent (an overview map).
- **A frame that follows a map theme**: a frame shows the layers its map shows. To put two versions
  of one map side by side, relief and land use, give each frame one of the map's
  [themes](maps.md#map-themes): **Map theme** in the frame's properties (listed once the map has a
  theme), or `"theme": "Land use"` on `layout.addFrame` or `layout.update` (`null` for none). The
  frame, its legend and the other elements that read its layers then show the layers, groups and
  web tile layers the theme records as shown, on the page and in every export, whatever the map
  view shows, and drawing it changes nothing in the map. What the theme doesn't record follows the
  map, and that is said when the theme is given. Renaming the theme renames it in the frame, and
  updating it changes the frame. A frame whose map doesn't have its theme (the theme removed,
  another map picked for the frame, a layout file read into a project without it) shows the layers
  its map shows instead, and a notice names the layout, the frame and the theme. Undo takes the
  whole change back: the theme or the frame's map returns and the frame follows the theme again; a
  layout read from a file leaves the project. Another map with a theme of the same name keeps it. A
  project or layout file with such a frame can't be opened by an older RustGIS.
- **Frame borders**: the **Border** section of a frame's properties sets the line drawn round it,
  along its shape for a round or polygon frame: its **Color** and **Line width** (dark grey and
  0.8 pt to begin with, up to 20 pt). The line is centred on the frame's edge, as a rectangle's
  outline is, so a wide border reaches half its width past the frame. A width of 0 draws no
  border, so a frame on a coloured page (a blank
  basemap with a paper colour) blends into it; **Default Border** brings the dark grey line back.
  Scripts set the same with `layout.update` and `"border": {"color": "#C8B89A", "width": 0}`
  (the keys not given keep theirs; `null` gives the default back).
- **Extent indicators**: an overview frame outlines up to 16 other frames, one added at a time with
  **Extent Indicator**, whose menu ticks the ones it outlines already. The **Extent Indicator**
  section of its properties (**Extent Indicators** with more than one) sets each outline's **Color**
  and **Line width** (red and 2 pt to begin with), so it can sit quietly on a muted page, and
  **Remove Extent Indicator** takes that one away. **Fill** paints what the outline encloses, under
  the outline and the map's credit, in a colour of its own (the outline's at a quarter of its
  strength to begin with, so the map shows through); a fill with no opacity draws nothing. An outline with a gap, where an edge
  of the outlined frame has no place on the Earth, is drawn without its fill. Scripts set the same
  with `color`, `width` and `fill` on `layout.addElement` (`kind` `extentIndicator`, with `of` the
  frame to outline), or `layout.update` with `"extentIndicator": {"color": "#555555", "width": 1,
  "fill": "#55555540"}` (`"fill": null` takes the fill away). With several indicators, `of` says
  which: `{"of": 3, "width": 1}`, or `{"of": 3, "remove": true}`; `false` removes them all. **Number
  them**, in the same section, draws 1, 2, 3… in their order at the centre of each outline, in its
  colour, so a key map points to numbered detail maps; the numbers of outlines that would fall on
  one another (one centre, or close ones) go side by side in a row there (where the whole row fits
  the frame and clears the other numbers; otherwise they keep their places). Removing one renumbers
  the rest, and an outline centred off the frame has no number (`layout.update` with
  `"extentNumbers": true`). The frame keeps the setting when all its indicators are removed, so the
  next one added is numbered. An outline breaks where the other frame's edge leaves the Earth (off a
  globe's disc, or past the edge of its projection's world) and runs up to it there, and where the
  overview's own projection can't show the place. An outline across the overview map's edge (on a
  world projection, the meridian opposite its central one) is cut there, each piece on its side of
  the map, and so is a frame on the globe around a pole outlined on Web Mercator, at ±180°.
- **Grids**: the **Grid** section of a frame's properties turns the grid on and sets its
  **Interval** in degrees (**Auto** picks one from the frame's extent), its **Style** (full lines
  across the frame, ticks along its neatline only, or both, with the **Tick length**), its colour
  and **Line width**, and its labels: decimal degrees (`112.5°W`, as many decimals as the
  interval needs) or degrees, minutes and seconds (`112°30′W`), with a hemisphere letter or a
  sign (`-112.5°`), on any of the four edges (longitudes along the top and bottom, latitudes along
  the left and right; the bottom and left to start with), the side labels horizontal or
  running along the edge, written inside the frame over the map or, with **Labels at** set to
  Outside (`"labelPosition": "outside"`), on the page around it, where map labels and credits no
  longer keep clear of them (MGRS square names stay inside; the frame doesn't move to make room,
  so a profile on a labelled side may need a wider gap; an export says when labels run off the
  page; `layout.publication` leaves a ring for them round its frame on the labelled edges, but an
  edge sheet, whose map runs to the page's edges, refuses it), and their **Label size**
  (`"labelSize"`, 4 to 100 points, 8 by default; their room from the frame's edge and a measured
  grid's MGRS square names follow in proportion, labels that would then touch, or that reach further
  in than the frame is across, are left out, and `null` gives the default back). A map label that
  would fall under a grid label, or under a halo of the grid's own round it, is left out too, except
  text graphics and a label whose icon needs its text (section names aren't covered, nor MGRS square
  names with their usual border).
  From a command:
  `layout.addElement={"kind":"grid","step":0.5,"style":"ticks","format":"dms","edges":["top","bottom","left","right"],"labelOrientation":"vertical"}`
  (given again, it changes only the options it names; `"stepY"` spaces the lines across, latitudes
  or northings, apart from `"step"`, which then spaces the ones up; 0 or null makes it the same as
  `"step"` again, and a negative one is refused. A graticule draws at most 200 lines up and 400 across with a `"stepY"` (without one, the two share a budget of 400, and one step serves both); a step that would take more is widened to about 50 lines, each way over its own side of the frame with a `"stepY"` and over the longer side without, and a notice (`changed.grid-step`) says so, rather than the lines covering only the first part of the frame. A step that fits is left as it is. A change of grid type clears both steps, as degrees and map units don't carry
  over, and a notice (`changed.grid-type-step`) names the ones it cleared; a step given with the
  type takes the old one's place. An MGRS grid has one step: a stored step across is kept for when MGRS is off and not drawn
  while it is on, and giving `"stepY"` with MGRS is refused), or `layout.update` with
  `"grid": {…}` (`false` removes the grid). On a map on the globe the lines are drawn on the
  globe, and stop at its horizon. A frame that shows the whole globe has nothing beyond its rim,
  and so no labels along its edges. Its labels and MGRS square names have a thin white border, their
  **Halo** (`"halo"`, `"haloColor"` and `"haloWidth"` in a grid's options, on to start with):
  turned off they have none, and given a **Halo color** or **Halo width** (0 to 10 points) they get
  a halo all round, every one drawn before any label, inside the frame or outside it, which moves
  none of them. PDF and SVG keep it as vector.

  A frame holds up to four grids, drawn in order (a graticule under a measured grid, say). **Add
  Grid** adds one, and each then has its own rows and **Remove Grid**. Every grid's lines are drawn
  before any label; a later grid's edge label that would touch an earlier one's, on the same edge
  and the same side of the frame, is left out. From a command, `"index"` (0 to 3, the first without
  it) says which grid is changed; an index equal to the number of grids the frame has adds one:
  `layout.addElement={"kind":"grid","index":1,"type":"measured","labelPosition":"outside"}`
  (`"off": true` removes that one, the later ones moving up, and `layout.update` with
  `"grid": false` removes them all). A publication takes one grid.
- **Section lines**: the **Section Lines** section of a frame's properties draws the traces of
  cross-sections over its map, up to 26 a frame. **Add Horizontal** and **Add Vertical** add one
  across the whole frame, straight on the page, through the place at the frame's centre, its name in
  a box at both ends (A and A'); its **Name**, **Direction**, place (**Longitude** and
  **Latitude**), **Dash**, **Color** and **Line width** are below. With the frame selected, a line
  can also be dragged across its map, up or down, or sideways for a vertical one. The place is what
  is kept, so the line follows it when the frame is moved, turned or rescaled, and on each page of a
  map series; the line runs to the frame's edge, or to the outline of a round or polygon frame. A
  line whose place is outside the frame, or that the frame's map can't show, isn't drawn: its
  properties, the layout view and exports say which and why (for a map series' PDF, on how many of
  its pages). On a tilted frame or one on the globe, the line runs through the place as the grid
  puts it there, only as far as there is ground along it; it is straight on the page there, and not
  a straight section of the ground. From a command:
  `layout.addElement={"kind":"section","frame":1,"name":"A","direction":"horizontal","at":[-44.66,-22.38]}`
  (the name defaults to the first free letter, the place to the frame's centre), then
  `layout.update={"element":1,"section":{"name":"A","at":[-44.7,-22.4],"color":"#1F5C84"}}`
  (`"newName"` renames it, and `"remove": true` removes it).
  Commands also add a section over the ground (#5194): `"direction":"line"` with `"from"` and
  `"to"` (`[longitude, latitude]`), or `"direction":"path"` with `"layer"` (a line layer of the
  frame's map) and `"where"` (matching one feature):
  `layout.addElement={"kind":"section","direction":"path","layer":"Ridges","where":"name = 'A'"}`;
  or with `"points"`, the line's own `[longitude, latitude]` vertices.
  It runs straight in longitude/latitude between its places, and a path keeps a copy of the
  feature's vertices (up to 10,000), which editing the layer doesn't change. It is drawn only
  when all of it is inside the frame, and isn't dragged. Its two names are placed whole inside the
  frame's shape and clear of each other, further along the line, beside its end or smaller where
  they need to be; where there is no room for both, neither is drawn, and the same places say so.
  Its profile takes `"x"`, `"y"`, `"w"` and `"h"` (mm) instead of a side, its distance axis
  counting from A along the ground, and it is read even on a tilted frame or the globe.
  `"ticks": 5` marks a section every 5 km of ground from its A end (the first 100 marks; more are
  counted in a notice), on the frame and on its profile's curve; `null` removes them.
- **Profiles**: **Profile** in *Publish › Map Surrounds* draws, beside a frame, the profile of a
  raster along one of its section lines (#2863): under or over the frame for a horizontal line,
  right or left of it for a vertical one. It is lined up with the map: each sample is read at its
  point of the line on the page, taken back through the frame's projection to the ground, so each
  point of the curve is straight across from the place it comes from, whatever the projection or
  the frame's bearing. That line is neither a parallel nor a straight line between the longitudes
  and latitudes of its ends, which `profile.create` follows: on a map in UTM 37 km wide the two
  part by metres. The profile takes the frame's side along its length, and keeps to it when the
  frame is moved or resized; dragged, it moves away from the frame or nearer, and resized, it grows
  thicker or thinner. It reads one band of any georeferenced raster held whole (not one read in
  place, such as a web address's cloud-optimised GeoTIFF, which gives only the overview the view
  draws), bilinearly, a sample a cell up to 10,000, nothing smoothed; where the raster has no data
  the curve breaks. Read bilinearly, a raster of classes (land cover, soil types) gives values
  between its codes, so it makes no curve worth reading: a profile is for a measured surface.
  The curve can be filled under it in one colour; its value axis has round numbers on guide lines
  (or the **min** and **max** given, so that two profiles share a scale), with a unit after them;
  its distance axis counts along the ground from the line's A end in the units a scale bar takes;
  and the section's names stand at its ends. A tilted frame or one on the globe takes no profile
  (a line straight on the page there isn't a section of the ground), nor does a section line
  running the other way: the profile draws its placeholder, and the layout view, its command and
  exports say why. It follows its section line and layer when they are renamed, and goes with its
  frame. From a command:
  `layout.addElement={"kind":"profile","frame":1,"section":"A","layer":"DEM","side":"bottom","unit":"m"}`
  (the section defaults to the frame's first, the layer to the top raster shown that it can read,
  passing over one read in place, the title to the layer's name; `"band"`, `"gap"`, `"thickness"`,
  `"lineColor"`, `"lineWidth"`, `"fill"` (null for none), `"min"`, `"max"`, `"units"`, `"guides"`
  and `"color"`, its ink, are its options). `"exaggeration"` (0.01 to 10000) sets the vertical
  scale against the horizontal one, the raster's values taken as metres: the value axis then runs
  as high as the box holds, `"max"` isn't read, and samples over the top are drawn flat there,
  which a notice and exports say.
  `"scale": "frame"` makes a profile of a line or path section as wide as the section's ground
  length at its frame's scale (the map's scale at the frame's centre), so the two share a
  horizontal scale; it follows the frame's scale, and a width given isn't used. Past the widest an
  element can be (5 m) it is held, and said. A profile beside its frame needs none: it is at the
  map's scale already.
  `"fills": {"layer": "Geology"}` colours the area under the curve where the section line crosses
  a polygon layer of the frame's map: each part in the colour the layer draws its polygon (its
  patterns aren't drawn, which a notice says), `"fill"` elsewhere. Only the polygons the map
  draws there count (its definition query, filters and classes switched off), the layer shown or
  not. `"labels": true` writes each part's label where it fits: the value of `"field"`, by default
  the class's label in the legend. `"fills": null` removes them.
  `"highlight": {"from": 2.5, "to": 4, "label": "Fault zone"}` marks the stretch between two
  distances in km from the section's A end: its own colour (`"color"`, a translucent orange by
  default) under the curve and on it, and the label over it. A stretch past the section's end is
  drawn to the end or not at all, and a label with no room is left out; notices say each.
  `"highlight": null` removes it. The frame's section line isn't marked.
  The **Profile** pane's **Add to Layout** button puts the line it has profiled on a layout (the one
  open, or one picked), on a frame of the map being shown: a path section of the line's vertices and
  its profile under the frame, or over the frame's lower part where the page has no room under it (kept on the page, so it covers more of a short frame).
  Both are added in one undo step. With imperial measurement units the profile's distances are in feet, or miles from 1 mile.
  The axes' numbers take the layout's decimal mark and have their thousands apart.
  `layout.update` changes them, the frame aside:
  `layout.update={"element":7,"section":"B","thickness":40,"min":null}`.
- **Measured grids**: a grid's **Type** is a **Graticule** (latitudes and longitudes, as above)
  or a **Measured grid**, as ArcGIS Pro has them: eastings and northings in a projected coordinate
  system, for maps read with UTM or national grid coordinates (a hiking map at 1:25,000 with a
  line every kilometre). Its **Coordinate system** is the one typed (`EPSG:25832`, WKT or a PROJ
  string); left empty, the map's own when the map is in a projected system, else the UTM zone
  (WGS 84) at the frame's centre. Its **Interval** is in that system's units, metres for UTM
  (**Auto** picks 1, 2 or 5 times a power of ten that suits the frame; one too fine for the frame
  is widened to about 50 lines). Its lines are drawn through the coordinate system onto the map,
  so on a map in another projection they lean or bend as they do there; eastings are labelled
  along the top and bottom and northings along the sides, whole (`543000`) or, with **Short
  labels**, as topographic maps print them, the kilometres' last two digits (`43`). Style, ticks,
  colour, width, edges and side label orientation are as for a graticule. A system that isn't
  projected (a latitude/longitude one) is refused: that is a graticule's job. From a command:
  `layout.update={"element":1,"grid":{"type":"measured","crs":"EPSG:25832","step":1000,"short":true}}`;
  a change of type without a step picks one, as degrees and map units don't carry over.
- **MGRS labels**: a measured grid's **MGRS labels** name each 100 km square that shows with
  its grid zone designation and square letters (`32T MT`), in the middle of what shows of it, and
  label the lines by their kilometres' last two digits (`05`; whole, at an interval of 100 km or
  more), as military and rescue maps print them; **Auto** picks an interval of at most 100 km, so
  the squares' edges are drawn (on a frame over 10,000 km across, where a 100 km grid would be a
  blur, it is widened as for any measured grid). The grid is then in a WGS 84 UTM zone: the one typed as
  its EPSG code (`EPSG:32632`, or 32601–32660 north and 32701–32760 south), else the map's own
  when the map is in one, else MGRS's zone at the frame's centre (southern Norway's 32V and
  Svalbard's wider zones included). Another system is refused while MGRS labels are on, and a UTM
  zone typed as WKT or a PROJ string isn't read as one; a switch to a graticule turns them off. A
  square is named where all of its label fits in it, clear of the edge labels: a frame too small
  for one names none. A frame centred north of 84° N or south of 80° S, where MGRS leaves UTM
  for the polar grids (UPS), is drawn in the UPS grid of that pole, unless a UTM zone is typed or
  the map is in one, and its squares are named by the half's letter and their own letters, such as
  `Z AH`. Across the Equator, the squares on the other side are named as MGRS names
  them there. On a frame across a zone's edge, only the zone the grid is in has its squares named,
  as the lines past its edge are that zone's eastings and northings carried on, not the next
  zone's. From a command: `layout.update={"element":1,"grid":{"type":"measured","mgrs":true}}`. A
  project with MGRS labels on a graticule or naming another system (a hand-edited file) opens with
  them off, and says so.
- **Map surrounds**: north arrow, scale bar, legend, colorbar, bivariate key, table frame (a layer's attribute table) and
  chart frame (a bar chart of a numeric field), plus a neatline or backdrop. A north arrow's
  properties pick its **Style** (classic arrow, compass rose, triangle or star) and its **Fill**
  and **Outline** colours (`"style":"compass","fill":"#B91C1C"`), and the **Font** of its N
  (sans-serif by default), with its **Fallback**, both chosen as a text's are (`"font":"serif"`,
  or an installed family's name, with `"fallback"` if wanted). Over a dark or busy map, tick
  **Halo** to draw one behind the N (not the arrow): its **Halo color** is automatic (white behind
  a dark N, dark behind a light one) unless picked, and its **Halo width** is how far it reaches
  beyond the letter (0 to 10 points, 1 by default). From a command, `"halo":true`, `"haloColor"`
  and `"haloWidth"`; turned off, the colour and width are kept. PDF and SVG keep the halo as text.
  To use your own north symbol, click **Choose File…** under **SVG** (desktop only) or give the
  north arrow an SVG from a command (`"svg"` with its text, or `"path"` with a file on this
  computer). **Remove**, or `"svg":null`, brings the arrow back. While the SVG is drawn, **Style**,
  **Font** and the halo are dimmed. The SVG replaces the whole box, the N too, which the SVG
  draws itself as paths, with **Fill** and **Outline** set
  where the SVG has `param(fill)` and `param(outline)`, and turns with the map, N included. It is
  read as a marker's SVG is: one with filters, text, images, links to other files or animation, or
  with more to draw than a marker's may, or over 256 KiB of text, is refused and the layout left
  as it was. The arrow's `"style"`, `"font"`, `"fallback"` and halo are kept but have no
  effect while it has an SVG, and a command that gives them says so. A saved SVG that can't be
  drawn (a file written by another version, or damaged) leaves the built-in arrow, and the view and
  every export say so, naming the arrow, as the loss
  [`dropped.north-svg`](loss-codes.md#dropped.north-svg); **Remove** or `"svg":null` takes it away. A colour
  (`"fill"`, `"outline"`) reaches the SVG only through its `param(fill)` and `param(outline)`, and
  its opacity only through `param(fill-opacity)` and `param(outline-opacity)`; a command that gives
  a colour the SVG takes in none or in part says which part isn't applied. PDF and SVG exports carry it as an
  image, said as the loss [`approximated.north-svg`](loss-codes.md#approximated.north-svg), drawn at
  256 to 700 pixels on its longer side whatever the export's resolution, so a large arrow in a
  high-resolution print is softer than the built-in vector one; a page that enlarges the picture,
  a PNG too, says so the same way.
  A scale bar's pick its
  **Style** (alternating bar, stepped line or single line), its **Units** (metres or kilometres
  to suit the scale, or kilometres, metres, miles or feet), its **Divisions** (1 to 10), each
  labelled where there is room (the ends always are; where labels would touch, those between
  are thinned evenly from zero, every second or third one and so on as the divisions after zero
  allow, so a bar of seven divisions then labels only its ends), its **Color** (the lines, the
  dark divisions and the labels), its **Fill** (the alternating bar's light divisions) and its
  **Text size** (`"textSize"`, 4 to 100
  points, 8 by default; the room over the bar and between the labels follows, the bar keeps its
  length and height and moves down, and right, in its box to make room for larger labels, which
  reach no further past its top and left than the default size's, and `null` gives the default
  back) and the **Font** of its numbers and unit (sans-serif by default), with its **Fallback**,
  both chosen as a text's are; its labels are measured in it, a wider family taking more room.
  Over a dark or busy map, tick **Halo** to draw one behind the numbers and unit (not the bar): its
  **Halo color** is automatic (white behind dark text, dark behind light) unless picked, and its
  **Halo width** is how far it reaches beyond the letters (0 to 10 points, 1 by default). From a
  command, `"halo":true`, `"haloColor"` and `"haloWidth"`, as `labels.style` takes them; turned
  off, the colour and width are kept. PDF and SVG keep the halo as text
  (`"style":"line","units":"miles","divisions":2,"color":"#1F4E79","textSize":12,"font":"serif"`). A box too
  small for its labels and bar (too short, which draws the bar below it, too narrow for its last
  label, or so narrow that a larger last label runs into the first), or a label that runs off the
  page, is said when its place, size, text size, units, divisions, details or font change or its frame is
  drawn at another scale, and an export reports it as cut off, as it does a text. A locked scale bar
  refuses a new text size, `null` included. It also takes the details printed maps commonly use: **Subdivisions** (0 to 10: the first
  division after zero cut into unlabelled parts), **Divisions before zero** (0 to 2, counted toward the ten in all, labelled with
  negatives; it and **Divisions** are at most ten together, and more is refused), **Label position** (above or below the bar), a **Unit label** (the unit's name as
  printed: its abbreviation unless set; untick **Show unit label** for none) and its **Unit label
  position** (after the labels, after the bar, or on a line of its own above or below),
  **Decimals** (Automatic, or 0 to 3 fixed with the thousands set apart; Automatic gives each label
  the decimals it needs, as before; the layout's decimal comma applies; `"auto"` or a number, as a
  chart's) and a **Fit** for when round divisions don't fill the box: *Adjust division value* (the
  default) divides the roundest length that fits, so a division may not be round; *Adjust number of
  divisions* keeps a round division and adds or drops divisions, at most ten in all, the divisions
  before zero included, to fill the width;
  *Adjust width* keeps the divisions and draws the bar only as wide as they need
  (`"subdivisions":4,"divisionsBeforeZero":1,"labelPosition":"below","unitLabel":"Kilometres","unitLabelPosition":"afterBar","decimals":1,"fit":"adjustWidth"`).
  **Fixed division length** gives each division a length of your choosing in the bar's units
  (metres with automatic units, from 0.001 to 10⁹), such as two divisions of 200 m (`"divisions":2,"divisionValue":200`):
  the bar is as long as they make it whatever its box's width, and the fit isn't read, so a series
  of sheets at one scale shares one bar. A bar longer than its box is drawn whole past the box's
  right edge, and a warning gives the width the box needs; `"divisionValue": null` gives the fit
  back. A scale bar drawn shorter than its box (*Adjust width*, or a fixed length) has its
  background around what it draws, from the box's left edge; the other fits fill their box and
  keep its background.
  Their labels and unit label are drawn at its **Text size**, the lines above the bar reaching no
  higher than its box's top and those below it no lower than its foot, the bar moving to make
  room; a box too short for them all is said, and reported by an export, as for a larger text size.
  A unit label too long for its room is shortened with an ellipsis, or left out when not even its
  first letter fits; that is said, and reported by an export, too.
  Each change is one undo step, and a value set back to its default is no longer saved. A project that uses them can't be opened by an
  older RustGIS, and a layout file (`.rgislayout`) with such a bar lists them in its header, so an
  older RustGIS refuses it as well. A legend's
  parts:
  - **What a legend lists**: what its frame draws: only layers with a feature in the frame at
    its scale (through their definition query, display filters and scale range) and, for Unique
    Values, only the classes those features have, with `<all other values>` only when some
    feature falls in it and its symbol is not fully transparent. A feature counts when its shape
    meets the ground the frame shows, its box at its centre, scale, size and rotation, so each
    page of a map series lists its own classes and a frame zoomed in on part of a layer lists
    that part's. A frame shaped as a circle, an ellipse, a polygon or a layer's shapes, one on
    the globe that shows the edge of the Earth, or one across the antimeridian or past the edge
    of the world counts every feature at its scale, one without a shape too. Otherwise a feature
    without a shape, or with an empty one, isn't counted, whether the frame shows all of the layer
    or part of it. A raster drawn
    by classes is listed when its extent meets the frame, with the classes it holds anywhere.
    Graduated Colors and
    Proportional Symbols list their classes as they are (they are taken from the kept features
    when the symbology is applied). A layer that draws nothing there, such as an empty one, is
    left out, in layouts saved before this too. Tick **All classes** in its properties
    (`"allClasses": true`) to list every class of every visible layer instead, and **Hide other
    values** (`"hideOther": true`) to leave `<all other values>` out of the legend in either
    mode (the features it stands for are still drawn).
  - **Show no data** (`"showNoData": true` on `layout.addElement` or `layout.update`) adds a
    **No data** row for a Graduated Colors layer's missing numeric values, using the same
    symbol as the map. It follows the frame's definition query and display filters; with
    **All classes**, it lists the symbol even when unused. It is off by default, including in
    older saved layouts. It changes only the legend; other renderer kinds keep their entries.
  - **Heat maps**: a point layer drawn as a [heat map](cartography.md#layer-effects) is listed
    under its name with a colour bar of its ramp, the high end at the top, in place of its symbol,
    classes, sizes and diagram categories, which the map doesn't draw. The bar is labelled High and
    Low, or with the fixed maximum and 0. The name stays with **Layer names** off. `labels` renames
    the layer and `exclude` leaves it out; it has no classes for `classLabels` or `hiddenClasses`,
    and takes no patch (`null` or `{}` still takes away one kept from before). `patchWidth` sizes the
    bar's width; `patchHeight` doesn't change it.
  - **Bins**: a point layer drawn as hexagon or square bins is listed in the same way, with a bar of
    the colours the map fills the bins with, High for the most points a bin on the map holds and Low
    for a single point. When no bin holds more than one point, all are in the High colour.
    What a legend keeps for the classes and patches of a layer changed to a heat map or bins stays in
    the project: the change says that it doesn't show, and it applies again once the points are drawn.
  - **Rasters drawn by classes** (Colormap, Unique Values, Classify) are listed under their name
    with the rows the Layers pane shows for them: a swatch of each class's colour and its label,
    the class name in the file when it has one, else the value or the range. The legend lists the
    classes the raster holds (the values in its statistics, without those its mask hides). On a
    raster with too many values to list (over 256, or not whole) it lists every Unique Values
    class, and for Classify the classes from its lowest value to its highest. With **All
    classes** it lists every class of a Unique Values or Classify renderer. A
    colour table lists the values the raster holds either way: its 256 entries have no
    meaningful "all". The rows are the Layers pane's, and the legend also lists them under a mask
    where the pane doesn't yet: a colour table over too many values lists those its mask leaves
    when they are few enough. Rasters on a ramp (Stretch, a tinted hillshade) and RGB composites are left out: a
    colorbar keys the ramp. **Exclude** leaves a classified raster out by its name. A
    cloud-optimised GeoTIFF read in place keeps an overview, and its classes are those of the
    overview, which can miss a rare one the map draws at full resolution; so can the classes of a
    raster under a mask with more than about four million cells, whose masked statistics read a
    sample of them: adding the legend, and `layout.publication`, say so.
  - **Columns** (`"columns"`, 1 to 6): its rows side by side under its title, as even as they go,
    each column as wide as its widest row, with its own column of symbols, and a layer's name
    staying with the row under it. The box keeps its size, so widen it for the columns: in a box
    too narrow they close up and long labels run into the next or past the box, and a box too
    short fills each column in turn and leaves out the last rows (a **Fit**, below, can change
    that).
    A legend says when its box loses rows, closes its columns up or is too narrow for one column's
    labels, which then run past it: when it is added, when it is given `"w"`, `"h"`, `"columns"`,
    `"textSize"` (`null` included), `"showNoData"`, `"labels"`, `"classLabels"`, `"hiddenClasses"`,
    `"headings"`, `"classDetails"`, `"patches"`, `"fit"`, `"showLayerNames"`, `"showCounts"`,
    `"title"`, `"subtitle"`, `"sizes"`, `"patchWidth"`, `"patchHeight"`, `"wrapWidth"`, `"font"`,
    `"fallback"`, `"titleBold"`, `"layerNameBold"`, `"labelBold"`, `"titleSizeFactor"`,
    `"layerNameSizeFactor"` or `"labelSizeFactor"` (each of these six also when it is `null`), and
    when the order of its layers or what it lists changes. When its map has a layer read in place,
    which the check reads whole, a legend of one column at the usual text size with no fit is
    checked only when it is given one of these other than its box. Every export checks it again and
    says, in the same words, when rows are left out or columns close up (a layer added to the map,
    the frame's scale changed): with the loss code [`changed.cut`](loss-codes.md#changed.cut) where
    rows are left out. A legend with a fit is fitted again on every draw, as below.
  - **Title** (`"title"`): a title wider than the legend's box wraps to it, as a colorbar's does,
    and the rows start under its last line, so a long title leaves them less room (said as above).
    Lines that don't fit the box's height are left out, and the cut-off notice counts the legend. The
    lines that don't fit are the ones past the first: a box shorter than one line still draws the first.
    A publication's legend says them too, when its box has no height for the title's lines.
  - **Fit** (`"fit"`): what gives way when the rows don't fit the box. **Manual** (`"manual"`, the
    default) keeps the text's size and the columns and leaves out the last rows, as legends always
    have. **Shrink the text** (`"adjustSize"`) draws the rows' text a quarter point smaller at a
    time, down to 4 points, until they fit; **Add columns** (`"adjustColumns"`) adds columns, up to
    six, until they fit, never more than fit across the box, so columns never run into each other
    because a column was added; **Add columns, then shrink the text** (`"adjustColumnsAndSize"`)
    adds columns first. Under a fit, **Text size** is the size the text shrinks from. **Columns**
    is the fewest columns a fit that adds columns starts at; under **Shrink the text** the rows are
    laid in exactly the columns set. Both stay settable. The title keeps its size, and point
    symbols keep the size the map draws them at (a row is never shorter than its symbol) unless
    **Point symbols** (below) has them follow the text, but a web
    layer's legend picture and the length and height of line and polygon swatches shrink with the
    text. A fitted legend is drawn just as a manual one of the size and columns it fitted to, in
    the layout view and every export, and it fits itself again on every draw, so when the map's
    layers change it follows them. A legend that can't fit even at 4 points or in the most columns
    its box takes says so, naming what it tried; one that fits says nothing.
  - **Subtitle** (`"subtitle"`, none by default; up to 200 characters): one line under the title,
    not bold, at 17/18 of `"textSize"` (8.5 points at the default 9, the class labels' usual size;
    `"labelSizeFactor"` doesn't change it) and in the legend's ink; without a title it is the first
    line. The rows start under it, so a box holds one row less, which the fit and its warnings
    count; a fit shrinks the rows, not the subtitle. A line wider than the box runs past it. `""` takes it away.
  - **Sizes** (`"sizes"`, picked in the Format pane or set with a command): how the legend draws the rows that show a point
    layer's marker sizes, those of Proportional Symbols and those a layer sized by a field lists
    after its classes. `"rows"`, the default, gives each its own row. `"nested"` draws a layer's
    as one block: the markers one inside another, the largest first, on a common base, each with a
    thin line from its top to its value. A marker that shows and has no
    outline (each such mark of a stack of markers) gets a thin one in the legend's ink. The markers
    keep the size the map draws them at, unless scaled (**Point symbols**, below), and the block is
    never split between columns. Class rows stay as rows.
  - **Wrapped names and labels** (`"wrapWidth"`: 5 to 2000 mm; 0, the default, for none): a layer
    name or class label wider than this is broken into lines, at spaces and inside a longer word.
    Its row grows by them, its patch beside the first one, and the legend's columns, its fit and its
    cut-off notice measure the lines; a row the box has no height for is left out whole. The lines
    are the same in every export. A line can be wider than the width by up to 0.01 mm, and a single
    character wider than the width is never split: it has a line of its own. A name that would take
    more than 200 lines stays on one. A block of nested sizes and the subtitle stay as they are. A
    class's text (below) is broken at the same width. In the Format pane, the Wrap names box turns
    it on at the room a class label has in its column (the box less the patch, the label's indent
    and the gaps between columns), and Wrap width sets it. The start counts a column for each class
    in one row and one more than the column breaks; a fit that adds columns picks its own count,
    which it doesn't know.
  - **Area patch shape** (`"patchShape"`: `"rectangle"`, `"rounded"` or `"circle"`; a rectangle
    unless set; **Area patch** in the Format pane): the shape of the patch of a polygon row, a
    classified raster's class or a layer without geometry. `"rounded"` rounds its corners by a
    quarter of its shorter side; `"circle"` is a circle as wide as that side, in the patch's
    middle. Fills, hatches and outlines follow the shape, and rows and columns keep the patch's
    size. Line patches and point symbols don't change.
  - **Line patch** (`"linePatch"`: `"zigzag"` or `"straight"`; a zigzag unless set; **Line patch** in
    the Format pane): how every line row of the legend is drawn, with the layer's dashes, markers
    and stacked strokes. `"zigzag"` bends up and down within the patch's height; `"straight"` is one
    horizontal line across the patch's width, at its middle, its stacked strokes at their offsets
    above and below it, so a dashed or dotted class shows its pattern evenly:
    `layout.update {"element": 3, "linePatch": "straight"}`. It also draws the rows whose patch
    (**Patches**, below) is a `"line"`. Rows keep their height and columns their width. `null` gives
    the zigzag back.
  - **Point symbols** (`"pointSymbols"`: `"map"` or `"text"`; the map's size unless set) and **Point
    scale** (`"pointScale"`, 0.5 to 4, 1 unless set; in percent in the Format pane): how large the
    legend draws every point layer's symbols, nested sizes too. `"map"` keeps the size the map draws
    them at; `"text"` multiplies it by the text size over 9 points, so on a poster the symbols grow
    with the text: `layout.update {"element": 3, "textSize": 24, "pointSymbols": "text"}`. Under a
    fit it is the size the text shrinks to. The point scale multiplies either. The whole symbol
    grows, its outline too, and so do its row and the column of symbols, up to 2048 points. A legend
    of sizes no longer matches the map when they aren't drawn at its size. `null` gives each its
    default back.
  - **Row spacing** (`"rowGap"`, 0.5 to 3, 1 unless set; in percent in the Format pane): how far
    apart the rows of layers and classes are. At 2 a plain row is twice as tall, and a taller one
    (a large symbol, a broken name) has as much more space round it; below 1 rows come closer, but
    stop where their texts or the ink of their symbols would touch. With the usual symbols and Segoe
    UI, a layer's row stops at about 95 percent of its height and a class's at about 90, so lower
    values change nothing more; a name broken into lines stays as far from the next as its lines are
    from each other. A block of nested sizes, or the bar of a heat map or bins, takes
    the space round it, not inside, and never less than now. The title, headings, names over
    classes, web layers' legend pictures and the gap between columns don't change. The columns, the
    fit and the cut-off notice count the new heights. `null` gives the usual back.
  - **Patch size** (`"patchWidth"` 4 to 100 and `"patchHeight"` 3 to 100, in points at the default
    text size; 16 and 9 unless set; **Patch width** and **Patch height** in the Format pane):
    how wide and how tall the patch of a line or polygon row, or of a classified raster's class, is.
    They grow and shrink with the legend's text size, as its rows do. A taller patch makes the
    rows of lines, polygons and raster classes taller (a row is never shorter than the default's), and a wider one
    widens the column of patches, so the labels stay lined up. A point symbol keeps the size the
    map draws it at unless **Point symbols** (above) scales it, and its column is as wide as the wider of it and the patch; a layer's name
    and a web layer's legend picture don't change, and a nested block keeps its marker sizes, though its
    markers and labels move with the widened column. The column is as wide as the patch even for a
    legend of point layers only, which draws no patch: the width is the legend's, so it leaves that
    room before the labels. `null` leaves each as it is.
  - **Title, layer names and class labels** (`"titleBold"` and `"titleColor"`, `"layerNameBold"`
    and `"layerNameColor"`, `"labelBold"` and `"labelColor"`; **Title style**, **Layer name
    style** and **Label style** in the Format pane, or set with a command): the weight and colour
    of each of the three. Unset (**Usual** and **Legend ink** in the pane), the title and the names
    over classes are bold, the name of a layer drawn in one symbol and the class labels regular,
    and all are in the legend's ink; a weight that is set applies to every name of its level. The
    subtitle, the patches and the lines to nested marker sizes keep the legend's ink. The columns,
    a **Fit** and the warnings measure in the weight drawn. `null`, or `""` for a colour, gives a
    level its own again. Unticking **Legend ink** gives a level a colour of its own, starting at the
    legend's ink; a later change of that ink doesn't change it. A project with a level set can't be
    opened by an older RustGIS.
  - **Their sizes** (`"titleSizeFactor"`, `"layerNameSizeFactor"` and `"labelSizeFactor"`, 0.5 to 3;
    the percent in those rows, 50 to 300, or set with a command): how many times its usual size
    each of the three is drawn at, on top of the legend's `"textSize"`. Usually the title is 4/3
    of `"textSize"`, layer names are at it, and class labels are 17/18 of it, so a
    `"labelSizeFactor"` of 18/17 (about 1.06) draws class labels at the text size itself. A
    **Fit** still picks `"textSize"` for all of them together. A larger level's rows, and the room
    its title takes, grow with it; a smaller one's keep their height. `null`, or 1, gives a level
    its usual size. A project with a size set can't be opened by an older RustGIS.
  - **Font** (`"font"` and `"fallback"`, sans-serif by default; **Font** and **Fallback** in the
    Format pane): the family of all its texts, the title, subtitle, layer names, class labels and
    counts, chosen as a text's is (`"font":"serif"`, or a family's name, kept and drawn in its
    `"fallback"` where it isn't installed). The columns, a **Fit** and the warnings about a legend
    that doesn't fit measure in it, so a wider family takes more room. A web layer's legend picture
    and a publication's legend don't change.
  - **Halo** (`"halo":true`, `"haloColor"` and `"haloWidth"`; **Halo** in the Format pane): one
    behind all its texts, to lift them off a dark or busy map. Its **Halo color** is automatic
    (white behind a dark text, dark behind a light one, each level by its own colour) unless picked,
    and its **Halo width** is how far it reaches beyond the letters (0 to 10 points, 1 by default).
    Every halo goes under the whole legend, so a wide one covers no text or patch. Patches, the
    codes in them, the lines to nested marker sizes and web layers' legend pictures take none, and the columns and a
    **Fit** don't change. Turned off, the colour and width are kept. PDF and SVG keep it as vector.
  - **Layer names** (`"showLayerNames"`, on by default): off, the name over each layer's classes,
    and over a web layer's legend picture, is left off. A layer drawn in one symbol keeps its name
    beside its swatch, since that is what labels it, and a heat map or bins keep the name over their
    colour bar; classes that carry no label of their own
    (some raster classes) are then drawn as bare swatches.
    With the names off, a layer's classes start at their column's left edge, in line with those
    layers: each class row takes one indent (about 1.6 mm at the default text size) less room across, so
    the legend can be narrower, by that much when the class rows decide its width.
  - **Feature counts** (`"showCounts"`, off by default): on, each class row, and the row of a
    layer drawn in one symbol, ends in the number of features it stands for, such as
    `Highway (12)`: those the layer's definition query, display filters and time window keep (the
    page's in a map series), wherever the frame looks. A class with none shows `(0)` where every
    class is listed. A layer read in place from a Shapefile, GeoPackage, FlatGeobuf or GeoParquet
    file on this computer is counted by reading the whole file each time the page is drawn. With
    the classes limited to what the frame draws, the legend lists those, numbered with the
    features of the whole layer; a file that can't be read a part at a time lists every class
    it counts there. Rasters,
    web layers, size and diagram rows, layers read from a database, over the web or a view at a
    time from other files, and Unique Values by an expression over too many features and classes
    show no number.
    A project with such a legend can't be opened by an older RustGIS.
  - **In scripts and files**: scripts set `"fit": "adjustSize"` and `"showLayerNames": false` on
    `layout.addElement` and `layout.update` (a scale bar's `fit` takes its own values); an unknown
    fit is refused, and `null` leaves each as it is. Each change is one undo step, and a value set
    back to its default (`"manual"`, names on) is no longer saved. A project with a legend that has
    a fit, leaves its layer names off or has more than three columns can't be opened by an older
    RustGIS, and a layout file (`.rgislayout`) with such a legend lists that in its header, so an
    older RustGIS refuses it as well.
  - **Class labels** (`"classLabels"`, or the boxes in the Layers section): the legend's own text for a
    class, leaving the layer, the Layers pane and every other legend as they are:
    `layout.update {"element": 3, "classLabels": {"Roads": {"Primary": "Main roads"}}}`.
    A class is named by the label the layer shows for it, a range or `<all other values>` included
    (a range or number with its points, as the layer shows it, on a layout with a decimal comma too);
    its text is up to 200 characters. A text for the missing-value row shows when `"showNoData"` is
    on. Each entry replaces that class's text; `null` or `""` shows the layer's label again, a
    layer's `null` all of its own, and `{}` every layer's. A layer or class that isn't there is
    refused, and a layer drawn in one symbol has no classes to rename (use `"labels"`). The text
    follows a renamed layer, unless another layer has the new name: then it is dropped, said with
    [`dropped.legend-setting`](loss-codes.md#dropped.legend-setting), and the layer takes the text
    the legend gives that name's classes. If the layer's label for a class changes later, the legend shows the
    new one. A project or layout file with such a legend lists it in its `requires`, so a RustGIS
    that checks that list and doesn't know the capability refuses to open it.
  - **Hidden classes** (`"hiddenClasses"`, or the box beside each class in the Layers section): the
    classes a legend leaves out though the map draws them, a white class on white paper say:
    `layout.update {"element": 3, "hiddenClasses": {"Streets": ["Local street"]}}`. A class is named
    as in `"classLabels"`, by the label the layer shows for it, `<all other values>` included; a
    layer with every class left out goes from the legend, its name too. Each layer's list replaces
    the one it had; a layer's `null` or `[]` lists all of its classes again, and `{}` every
    layer's. A layer the map hasn't is refused, and so is a class the layer doesn't list unless the
    legend already leaves that class out; a layer with no class rows has none to leave out (use
    `"exclude"`). The list follows a renamed layer, unless another layer has the new name: then it
    is dropped, said with [`dropped.legend-setting`](loss-codes.md#dropped.legend-setting), and the
    layer leaves out what the legend leaves out for that name. If the layer's label for a class
    changes later, the legend lists that class again. A project or layout file with such a legend lists it in its
    `requires`.
  - **Headings** (`"headings"`): a list of headings, each starting a block of the layers and classes
    it names, as a geological sheet groups its units by age:
    `layout.update {"element": 3, "headings": [{"text": "Cenozoic", "classes": {"Geology": ["Q", "N"]}}, {"text": "Mesozoic", "layers": ["Intrusions"]}]}`.
    A class is named as in `"hiddenClasses"`, by the label the layer shows for it, and goes under
    the heading that names it rather than the one naming its layer; a layer's name is drawn over its
    classes in each block that holds some. A point layer's nested sizes (`"sizes": "nested"`) make
    one row, which stays together under the first heading that names one of them; a size named
    under another heading is said as not shown. Within a block the rows keep the map's order, and what no
    heading names stays first, before the first heading. A heading is bold and a little larger than
    a layer's name (10.5 points at the default text size), in the layer names' colour, weight and
    size factor. Blocks are laid in the legend's columns as rows are: a block isn't split across
    columns unless it is taller than one. At most 100 headings of 200 characters each, naming 1000
    layers and classes in all; a blank or longer text, a heading that names nothing, a layer the
    map hasn't, a class its layer doesn't list, or a layer or class named twice is refused, and so
    are headings beside `"oneRow"` or `"columnBreaks"`. A name the legend's headings hold already
    is kept even once it no longer matches (its class gone with a change of the layer's style, or
    its layer not in the map the frame now shows), so the rest can still be edited. When the legend is added,
    or given what changes what it lists (`"headings"`, `"exclude"`, `"hiddenClasses"`,
    `"allClasses"`, `"hideOther"`, `"showNoData"`, `"sizes"`) or what its fit is checked for, what a
    heading names that the legend doesn't show under it (a layer left out, a class hidden or not
    drawn in the frame; all of it when the frame shows no map of the project) is said; a move, a
    change of its look or a later change to the map alone says nothing, and a heading with nothing
    under it isn't drawn. `[]` takes them off; the Format pane lists
    them, with their names on hover, and takes one off with **Remove**; while a legend has
    headings, **One row** and the column marks are off. They follow a renamed layer as its class
    labels do: renamed onto the name of another layer, or one a heading names already, its places
    under headings are dropped, which is said; a heading left naming nothing, by a rename or a
    layer removed, is taken off, which is said too. A project or layout file with such a legend
    lists it in its `requires`; one whose heading names nothing, or a layer or class twice, is
    brought into range on opening.
  - **Class titles** (`"classDetails"`, set by commands): a title the legend writes for a class, in
    bold by default (or regular when `"labelBold"` is `false`) in place of its label, as the sheets
    of geological and soil maps do:
    `layout.update {"element": 3, "classDetails": {"Geology": {"Qa": {"title": "Alluvium"}}}}`. A
    class is named as in `"classLabels"`, by the label the layer shows for it. The title takes the
    label's place, so a class can't have one and a text in `"classLabels"` too: the second is
    refused, in the class's label box of the Format pane as well, saying how to take off the first
    (if a file gives a class both, the title is drawn and the skipped `"classLabels"` text is said
    when the legend is drawn).
    `"showCounts"` still writes the count after a title. A class with no title keeps its row as it
    was, and a hidden one shows none. At most 200 characters a title, for 1000 classes; more is
    refused, and so is a layer the map hasn't or a class its layer doesn't list. `null` or `{}`
    takes off all a class has (a blank or `null` `"code"`, `"title"` or `"text"` takes off that one alone, and
    one the command doesn't name stays), a layer's `null` or `{}` all of its classes', and `{}` the whole
    legend's. Sizes drawn one inside another (`"sizes": "nested"`) keep their labels, which is said
    when the legend is drawn. Codes, titles and texts follow a renamed layer as its class labels do; when a class's
    own label changes, its title waits for it under the old one, as its class label does. A project
    or layout file with such a legend lists it in its `requires`, and longer titles (past 200
    characters), codes (past 20) and texts (past 1000) in one are cut on opening, and said.
  - **Class codes** (`"code"` in `"classDetails"`, set by commands): a map unit's code, written in the
    middle of its class's patch:
    `layout.update {"element": 3, "patchWidth": 24, "classDetails": {"Geology": {"Qa": {"code": "Qa", "title": "Alluvium"}}}}`.
    It is black or white, whichever stands out more from the patch over the page's paper
    or the legend's background (a map under a legend with no background isn't looked at), in the
    labels' font and size, or smaller to fit inside the patch's outline; a class with a code and no title keeps its
    label, or its `"classLabels"` text. At most 20 characters. One that would be written at less than
    half the labels' size is left out: a larger patch (`"patchWidth"`, `"patchHeight"`) makes room for it. So is that
    of a line or point row, which has no box to write it in (a line's can be given one, with
    `"shape": "box"` in `"patches"`), and that of sizes drawn one inside another. What is left out is
    said when the legend is drawn.
  - **Class texts** (`"text"` in `"classDetails"`, set by commands): a paragraph that describes the
    class, under its title or label:
    `layout.update {"element": 3, "wrapWidth": 60, "classDetails": {"Geology": {"Qa": {"title": "Alluvium", "text": "Sand and gravel of the present rivers."}}}}`.
    It is written in the labels' font and colour at nine tenths of their size, and the rows below
    move down by its height. It is broken into lines at `"wrapWidth"`; without one, only at its own
    line breaks and past 500 characters, so a long text needs a width. At most 1000 characters and
    200 lines: the rest is left out, and said when the legend is drawn. Under a fit with very long
    texts (over 10,000 characters together), the search between sizes steps wider than a quarter
    point so fitting stays bounded. Like a name's lines, a text stays whole with its row: a row the
    box has no height for is left out, and said. Sizes drawn one inside another have no room for
    one.
  - **Class details from fields** (`"classDetails"`, set by commands): in place of its classes, a
    layer is given the fields its codes, titles and texts are in:
    `layout.update {"element": 3, "classDetails": {"Geology": {"code": "SYMBOL", "title": "NAME", "text": "DESCRIPTION"}}}`.
    Every class of Unique Values or Graduated Colors gets the values of its first feature, in the
    layer's order, among those the legend's map frame draws: the ones that the definition query, the
    time window and the display filters for its scale keep on the map series page shown, wherever the
    frame is. A layer that is off or out of its scale range is read too, as it would be drawn; of two
    layers of one name, which share their details, the one drawn comes first. A part no field is named
    for stays as it was. They are read once, when the command runs, and kept as if given class by
    class: change one with its label, and run the command again after the data, the classes or the
    filters change. A field's name is a text, while a class is given an object or `null`, so a class
    called `code`, `title` or `text` can still be given details by its label; the two forms can't be
    mixed in one layer. What isn't taken whole is said:
    - a class whose other features have different values, which gets its first one's;
    - an empty or null value, which takes that part off the class;
    - a value past a part's limit, which is cut to it;
    - a class without a feature that is drawn, which keeps the details it had;
    - `<all other values>` and `No data`, when features fall there (and a class under that same
      label): they may be of several kinds, so one feature's details don't name them. Give them
      details by that label.

    A field the layer hasn't is refused, and so are a layer with no class that has a feature, one
    drawn without classes (or by sizes alone), one with too many features to class by its expression,
    and one read from its file a part at a time: load all its features first (**Layers › Load All
    Features**). Titles are refused too while a class that gets one has a text in `"classLabels"`.
  - **Patches** (`"patches"`, or the colour button beside a class in the Layers section): a patch
    of the legend's own for a layer or a class, drawn in place of its symbol's colours while the map
    keeps the symbol, a white outline on white paper say:
    `layout.update {"element": 3, "patches": {"Study area": {"fill": "#8C8C8C", "outline": "#FFFFFF", "width": 2}}}`
    gives the layer's row a grey box with a white outline. A patch takes `"fill"` (an area's or a
    point's), `"outline"` (a line's colour, an area's or a point's outline), `"width"` (of the line
    or outline, 0 to 20 points) and, for a line or polygon layer, `"shape"`: `"box"` or `"line"`
    draws the row as a polygon's patch or a line, as **Line patch** says (a line drawn as a box is
    clear inside unless given a fill). A point marker keeps its shape and size.
    Each key left out keeps what the row draws on the legend without a patch:
    - A line drawn with stacked strokes (`layer.lineStrokes`) keeps them unless the patch gives an
      `"outline"`. `"width"` draws them larger or smaller as a whole: it is the widest stroke's, and
      the other widths, the dashes and the offsets change in proportion, so a dashed line keeps its
      gaps. The offsets grow only as far as the strokes stay in their row. Markers and arrows along
      the line keep their size, and their outline's width unless there is no stroke beside them.
    - As a `"box"`, a line's strokes are drawn on the box's edge. A box leaves out their offsets, and
      the markers and arrows along the line; a line of nothing else has one solid outline in their
      colour.
    - With an `"outline"` a line, or the box it is drawn as, is one solid line in that colour, as
      wide as the widest stroke unless `"width"` is given.
    - A polygon's stacked fills, hatches say, stay unless the patch gives a `"fill"`, which is
      solid, or draws the row as a `"line"`.
    - A point's stacked markers aren't drawn: the patch goes to its symbol's own marker.

    In a block of nested sizes a patched marker takes the patch too,
    and one whose patch gives a width gets no edge in the legend's ink. `{"<layer>": {…}}` gives one patch to all of a layer's rows, and
    `{"<layer>": {"<class label>": {…}}}` one to a class, named as in `"classLabels"`. A layer's
    patch replaces what it had, a class's that class's; a class's patch on a layer of one patch
    keeps the layer patch's keys it doesn't give (rather than the symbol's) and gives that patch to
    its other classes, each its own from then on. A layer's or class's `null`
    or `{}` gives back its symbol (as does a layer's object of only `null`s for the patch's keys:
    a class labelled `fill`, `outline`, `width` or `shape` is given its patch as an object), and
    `{}` every layer's. A layer or class it can't find is refused, and so is a
    shape for a point layer or a patch for a web layer, whose legend is its service's picture. In the
    Format pane, the colour button sets the fill (a line's colour) of a class, or of a layer drawn
    in one symbol, one undo step a press; **Reset** beside it gives back the symbol. The patches
    follow a renamed layer as `"hiddenClasses"` does, and a project or layout file with them lists
    them in its `requires`.
  - **Text size** (`"textSize"`, 4 to 100 points, 9 by default; a size outside that range is
    refused): the size of its layers' names. Its class labels and subtitle are drawn at 17/18 of
    it (8.5 points at the default 9). Its title, rows, indents and the
    gap between columns follow in proportion, and so do a web layer's legend pictures and the length
    and height of line and polygon swatches, whose lines keep the width the map draws them at (a
    swatch's line or outline that reaches past its row is cut at the row's top and bottom, so it
    doesn't cover the rows beside it, and at its sides where its text starts, the column before it
    or the legend's edge begins, so it doesn't cover its label, another column or what lies past
    the legend). A
    point symbol keeps the size the map draws it at, its row growing only when the symbol needs it,
    so a legend of proportional symbols still matches the map, unless `"pointSymbols"` is `"text"`
    or `"pointScale"` isn't 1.
    `"textSize": null` gives the default
    back. A size its box no longer holds says what the legend loses, and so does a box made too
    small for a legend with a size of its own (see Columns for when a legend says so).
  - **Point symbols**: a point layer's symbol is drawn as the map draws it: its marker or the
    stacked marks of its class or layer, its size and outline, the transparency of the layer and
    its groups, and its reference scale at the frame's scale, unturned, at that size unless scaled (above). A row has one symbol, so
    it leaves out what changes from feature to feature (a symbol by expression, a marker's
    rotation by a field), and it doesn't take the layer's blend mode. The row and the column of
    symbols grow to hold a large one, up to 2048 points, past which the symbol is cut. A legend
    already on the page keeps its size, so with a larger symbol its last rows may be cut and its
    labels run past its right edge: make it larger to fit.
  - **Line and polygon symbols**: a line's swatch is drawn with the stacked strokes of its class or
    layer (casings, offsets, dashes, markers and images along it, by symbol level when the layer
    draws by levels), and a polygon's with its stacked fills (hatches, dots, gradients,
    shapeburst), as the map draws them, with the transparency of the layer and its groups and its
    reference scale at the frame's scale. A stroke wider than the row, or shifted off it, is cut at
    the row; the row keeps its height. A diagram's categories keep their own colour. A layer with
    no stacked strokes or fills keeps its plain swatch, see-through with the layer.
  - **Web layers**: a visible WMS or WMTS layer with a legend is listed by its name over its
    service's legend picture, the one for the frame's scale (as the Layers pane shows it), a
    pixel a point and narrowed to fit the legend's width, in the order the map draws its layers
    (as the Layers pane lists them); one whose picture can't be loaded (or is wider or taller
    than 2048 pixels) is left out. The Layout view does not wait for pictures on either desktop
    or browser: it draws what has arrived, then redraws once the pending legend pictures finish,
    not on every unrelated download. Desktop exports wait up to half a minute in all for each
    page's legend pictures (each page of a map series has its own wait), as they wait for the map's
    tiles. A page drawn while a legend picture is still on its way stops the export, even if the
    picture lands afterwards, rather than leave the file silently incomplete. The browser cannot wait:
    export again once the pictures have arrived.
  - **Its Layers section**: a checkbox for each layer of the frame's map (and each WMS or WMTS
    layer with a legend): untick one to leave it out of the legend while the map still draws it (a
    mask, a highlight, a basemap-like layer). Scripts give the same with `"exclude": ["Graticule"]`
    on `layout.addElement` or `layout.update` (`[]` lists every layer again); a renamed layer stays
    left out. The section lists the layers in the order the legend draws them; ▲ and ▼ move one a
    place, each move one undo step. **Select All** and **Select None** tick or untick every layer
    shown, and **Reset** lists every layer again in the map's order, keeping the legend's own
    texts; each is one undo step. The rows scroll in a box of their own, and over eight layers
    **Filter layers** keeps those whose name, or the legend's own text for it, contains the text,
    in any case; **Select All** and **Select None** then act on those alone, and ▲ and ▼ swap a
    layer with the nearest one shown. The arrow beside a layer opens its labels: a **Label** box
    for the legend's own text for the layer (the layer's name while empty; with a text, the row
    shows it followed by the name) and, for a layer drawn by classes, a box for each class it can
    list, beside the label the layer shows for it (also the box's hint while empty). Leaving a box
    sets that text, one undo step, and emptying it shows the original again, as `"labels"` and
    `"classLabels"` do. The box before a class's label leaves it out of the legend when unticked,
    as `"hiddenClasses"` does, one undo step each. The colour button beside it sets the colour of
    its patch, as `"patches"` does.
  - **Layer order** (`"layerOrder"`, or ▲ and ▼ in the Layers section): a legend lists its layers as the
    map draws them, top first, unless it is given its own order:
    `layout.update {"element": 3, "layerOrder": ["Rivers", "Roads"]}` lists those layers first, in
    that order, and the others after them as the map draws them, a layer added to the map later
    among those. The map is not changed. `[]` returns to the map's order. A renamed layer keeps
    its place.
  - **Column breaks** (`"columnBreaks"`): a legend shares its rows out among its columns by
    itself, unless it is told which layers start one:
    `layout.update {"element": 3, "columnBreaks": ["Rivers", "Roads"]}` draws what is listed before
    Rivers in the first column, from Rivers in the second and from Roads in the third, up to six
    columns. Layers are named as in `"layerOrder"`, and the columns follow the order the legend
    lists them in. The first layer listed starts the first column anyway, and a layer the legend
    doesn't list starts none; of layers sharing a name, only the first listed starts one. The
    breaks set the columns, so `"columns"` above 1 and the fits that add columns are refused beside
    them (send `"columns": 1` and `"fit": "manual"` in the same call to a legend that has them);
    `"fit": "adjustSize"` still shrinks the text. A column taller than the box loses its last rows,
    which is said. `[]` takes the breaks off. A renamed layer keeps its column. In the Format
    pane, the ↵ check beside a layer in the Layers section starts a column at it; the first break
    sets Columns to 1 and a fit that adds columns to the one that doesn't, in one undo step, and
    both stay disabled while a break is set. **Remove Column Breaks**, under Columns, takes every
    break off, one on a layer the legend no longer lists too.
  - **One row** (`"oneRow": true`, **One row** under Columns in Format): every entry side by
    side in one row, however many there are. With layer names shown, the names are on a line of
    their own, each over its layer's classes, and every entry is on the line under them; a name
    wider than its classes moves the next layer along. One row sets the columns, so `"columns"`
    above 1, `"columnBreaks"` and the fits that add columns are refused beside it, and checking it
    in Format takes them off in the same step. A row wider than the box closes up, as columns do;
    **Shrink the text** (`"adjustSize"`) makes the text smaller, down to 4 points, to fit it. Point
    symbols keep their size unless they follow the text, so a row can still be wider than the box,
    which is then said.
  - **Labels**: a legend can show a layer under a label instead of its name, so a layer named for
    a plugin or a script (`BrasilData: Setores censitários 2022 (MG)`, `setores_mg_2022_clip`)
    reads well on the page while it keeps its name everywhere else. Scripts give
    `"labels": {"BrasilData: Setores censitários 2022 (MG)": "Setores censitários"}` on
    `layout.addElement` or `layout.update`: the layer by its name (any case), as `exclude` names
    it, and a layer the map hasn't is refused. Each entry replaces that layer's label and leaves
    the others; `null` or a blank label shows the layer's name again, and `{}` every layer's. The
    label goes in the layer's row, or over its classes; a WMS or WMTS layer's goes over its
    picture. It is up to 200 characters (a longer one is refused), and the legend measures it, not
    the name, so sizing a legend to its content and the warnings on its fit follow the label. Two
    legends can label a layer differently (in two languages, say). A renamed layer keeps its label
    (not when another layer has its new name, which is said); a removed one's is dropped, so a later
    layer of that name isn't labelled unasked. Labels are saved with the layout, in the project and
    in a `.rgislayout` file.
- **Colorbar**: the colour scale of a raster layer in the frame's map, as the map draws it (its
  stretch, colour ramp and enhancement): a gradient bar for a stretch or a tinted hillshade,
  steps labelled at their breaks for Classify, and a block per value for Unique Values and colour
  tables. A vector layer drawn by **Graduated Colors**, when picked, shows a box per class, all
  as wide, in its symbol's colours (a polygon's or a point's fill, a line's stroke), its breaks
  at the boxes' edges with the layout's
  decimal mark, and no number at an open first or last class, so that edge stays bare. Classes
  switched off are left out, and adding or picking the layer says which (an edge where one was
  left out shows both its neighbours' bounds); with every class off it draws an empty
  placeholder and says so. A bound that isn't a number is left unwritten, and said. A layer
  drawn with stacked strokes or fills (its own or a class's) is refused, saying why, as is any
  other vector layer, and points drawn as bins or a heat map, with what a colorbar can show; a layer restyled so after it was picked draws an empty placeholder, which an export
  says with the reason. Its properties pick the **Layer** (the
  map's rasters and Graduated Colors layers; unless one is picked, the top visible raster with a
  colour scale, not drawn by classes: a legend lists a land cover's classes, and a colorbar
  added over a map with only such rasters draws an empty placeholder and says so), the
  **Title** (the units, such as `Elevation (m)`; the layer's name to start with; a title wider than the colorbar
  wraps at spaces onto more lines, with the bar under them), the
  **Orientation**, which side the **Labels** go on, how many **Ticks** a gradient labels (2 to
  21, the ends included), the labels' **Text size** (4 to 100 points, 8 unless set; the bar makes
  room for them), their **Decimals** (Automatic, or 0 to 6 with the thousands set apart and the
  layout's decimal mark, never shortened to `K` or `M`; too few for the ticks' step repeats a
  label) and **Reverse** (high values first). A raster coloured at fixed values (`stops`) has the
  bar run from its first value to its last, whatever the stretch, and its own values labelled in
  place of the ticks, each where it stands; stepped, it has a box for each colour, all as wide,
  with the value the colour starts at on its edge. Of its labels, one that would touch the label
  before it or the last is left out, and that is said with the page's cut-off texts. Colours closer
  together than the page can show look like one. On other colorbars, where labels would touch, the
  first and last that fit in the box are drawn and those between are thinned evenly, as on the
  scale bar, so an
  end label that doesn't fit gives way to the next one that does; where even those two would
  touch, only the one nearer the left, or the top, is drawn. Labels that don't fit in the box,
  and an end left out because the two would touch, are said with the page's cut-off texts. An RGB
  raster or a hillshade
  with neither a tint nor values of its own has no colour scale and shows a placeholder, as does a picked layer that was
  renamed or removed (it is kept by name, like a table or chart frame's layer) until another is
  picked. From a command:
  `layout.addElement={"kind":"colorbar","layer":"DEM","title":"Elevation (m)","orientation":"vertical","ticks":3,"textSize":12,"decimals":1}`.
  For a Graduated Colors layer: `layout.addElement={"kind":"colorbar","layer":"Countries","title":"Population"}`.
- **Bivariate Key**: the key of a map coloured by two variables at once, as a square
  grid of the layer's class colours: the classes of the first variable grow to the right, those of
  the second upward, with an arrow along each side. The layer is a vector layer drawn by
  **Unique Values**, by a field or by an expression, each class value naming its class of both
  variables, the horizontal one first, joined by one mark: `1-1` to `3-3`, `Low|High` or
  `0-10_High`; 2 to 6 classes each. Where more than one mark could join them, the key takes the one
  that leaves the fewest cells empty, and of those that leave as few the first of `|`, `;`, `/`, `\`,
  `:`, `_`, `-`, `–`, `,`, `+` and `&`, then a space and `.`. An expression that classes two fields is
  `case when income < 20 then '1' when income < 50 then '2' else '3' end || '-' || case when forest < 0.3 then '1' when forest < 0.6 then '2' else '3' end`.
  A layer that doesn't fit, one drawn with stacked strokes or fills or with image markers, or one
  whose colours an expression sets (`layer.symbolBy`), is refused, saying why.
  Its properties pick the **Layer** (to start with, the top visible one that fits, other than one
  whose values split only at a space or a decimal point), the **X title** and **Y title** (none to
  start with; a long one is broken to up to three lines along its axis), the **X classes** and
  **Y classes** in order, low to high, the **Text size** and the **Ink**. Without an order given,
  classes that are numbers go by value, and words in the order of the layer's class list, which goes
  by the legend labels given to classes too: `High, Low, Medium`, unless reordered there. A notice
  says that order. The boxes part the classes at commas: a class with a comma in its name is put in
  order by a command, in `"xClasses"` or `"yClasses"`. Another layer whose classes an order doesn't
  name drops that order, which a notice says. **Shares** writes in each cell its share of the
  features in the key's classes, in black or white, whichever stands out, adding up to 100%: those
  a legend's **Feature counts** count, wherever the frame looks. A layer whose features they don't
  count (read from a database, over the web or a view at a time, or in Unique Values by an
  expression over too many features and classes) has no shares, which a notice says.
  The key follows the layer's colours. A combination that no class has, or whose class is switched
  off, is an empty outlined cell, and a class of missing values (`<Null>`) has no cell: a notice
  says so, as an export does. When the layer is removed, or drawn another way so that it no longer
  fits, the key is an empty placeholder, which an export says, until it is put back or another one
  is picked. Titles or shares without the room to be written whole are said with the page's cut-off
  texts.
  From a command:
  `layout.addElement={"kind":"bivariate","layer":"Municipalities","xTitle":"Income","yTitle":"Forest cover","xClasses":["Low","Medium","High"],"shares":true}`.
- **Shapes**: **Rectangle**, **Circle**, **Ellipse** and **Line** add a shape in the middle of
  the page, to frame, highlight or divide parts of it. The Line menu starts a horizontal, vertical
  or diagonal line; turn it to any angle with its rotation handle or properties.
  A circle is an ellipse in a square box. The properties set a shape's fill, outline and
  outline width (0 for none; a fill with no opacity leaves only the outline), a rectangle's
  rounded corners (`"radius"`, in mm), and a line's colour, width, arrowheads and angle. From a
  command:
  `layout.addElement={"kind":"line","dir":"falling","color":"#C0392B","width":2}`.
  A colour goes only to the elements that draw it, and is refused for the others. `color` is a
  text's, a line's, an arrow's or a scale bar's, and sets a shape's outline unless `outline` is
  also given; when adding, it is also an extent indicator's or a grid's. `fill` is a north
  arrow's, a shape's or a scale bar's, and `outline` a north arrow's or a shape's. A legend,
  picture, table and the like take none.
  A line and the outline of a rectangle, circle or ellipse can be dashed: **Dash** in their
  properties offers the Symbology pane's patterns (Solid, Dashed, Dotted, Dash-dot, Long dash),
  scaled by the width as there, for a dashed leader, a box marking a study area or an inset's
  extent, or a dotted neatline. On an arrow only the shaft is dashed; its heads stay solid. A
  command gives the pattern as a line layer's stroke takes it, lengths in points, dash and gap in
  turn (at most 8, each up to 500): `layout.update={"element":7,"dash":[4,2]}`, with `[]` or
  `null` for solid again. Every export draws it, SVG as a `stroke-dasharray`.
- **Arrows**: **Arrow** adds an arrow pointing right. Drag the round handle above a selected arrow
  or line to turn it about its centre: it snaps to level, upright and diagonal within 3°, and
  **Shift** turns it in 15° steps. **Angle** in its properties sets it exactly (0° points right,
  90° up), and **Arrowheads** puts heads at its end, its start, both or neither, so any line can
  be an arrow. From a command:
  `layout.addElement={"kind":"arrow","angle":30,"length":60}`, or
  `layout.addElement={"kind":"line","x":20,"y":120,"length":200}` for a level line 200 mm long (`length`
  without `angle` follows `dir`, and is not given with `w` or `h`), or
  `layout.update={"element":7,"angle":-90}` to turn one.
- **Curved lines and arrows**: a line or arrow can go round the map's content in a smooth curve
  through 2 to 32 points, given by a command in millimetres from the page's top left:
  `layout.addElement={"kind":"arrow","points":[[20,60],[45,30],[80,40]]}`. It passes through every
  point, from the first (its start) to the last (its end), and each arrowhead follows the curve's
  direction there. The points set its box, so they are not given with `x`, `y`, `w`, `h`, `dir`, `angle`
  or `length`. Moving the box afterwards takes the curve with it; resizing it stretches the points
  apart, and the box then closes on the curve through them. `layout.update` with `points` curves an
  existing line or moves its points, and with `"points":null` makes it straight again, from its first
  point to its last. A curved line has no **Angle** and no rotation handle. Colour, width, dash and
  arrowheads work as on a straight one, and every export draws it.
- **Text clipping**: the layout view and PNG, PDF and SVG exports warn when a text element or
  legend title runs off the page or loses lines to its box, or a text element has more lines than
  its height allows.
  The notice counts and names the affected elements with their IDs. Exporting a report that draws
  a layout as a page says the same of that page's texts, in a notice for each such layout that
  names it. A line may extend beyond its element's width while remaining on the page; that alone
  is not clipped. Reduce the size, add line breaks, turn on **Wrap to the box**, or resize or move
  the element to keep all its text;
  when every text it names is already wrapped (a legend's and a colorbar's titles always are), the
  notice suggests only the size and the box, and for colorbars alone a larger colorbar or a
  shorter title. Lines left out below a text's
  box are said as soon as they are: `layout.addElement` and `layout.update` warn how many lines
  don't fit when they set a text, its size, font or fallback font, bold, italic, alignment,
  spacing, line spacing, case, wrap or box, or show it, and the Format pane shows the count under
  **Wrap to the box** (a text wrapped past the 200 lines a text draws counts them as "or more"). A
  text draws 200 lines at most, whatever its box: lines past them are said apart, with the advice
  to split the text into more than one, since a taller box doesn't draw them. A text whose ink
  crosses the page's edge is said in a notice of its own when one of these commands puts it there,
  so a text both cut below its box and past the edge is told each: `layout.addElement` and
  `layout.update` add a text whose ink crosses it, set what its lines or box are, show it, move it
  (`x`, `y`), turn it (`rotation`) or set its vertical alignment (`valign`), and
  `layout.duplicateElement` copies it past the edge, and each advises moving it inside the page,
  resizing it or reducing its size. A move, a turn, an alignment or a copy alone says only that, not
  the lines again; a text turned within the page, or with no letter or ink to show, says nothing.
  Resizing or turning the page (`layout.page`) names, in one notice, the texts and scale bars whose
  ink the new page cuts, with the other elements it leaves past its edge.
- **Elements past the page's edge** (#3389): a line, shape, picture, legend, chart, table or other
  element whose drawn box (its outline or arrowheads, and its background with the padding,
  included) crosses the page's edge is cut there by every export, and one wholly off the page is
  left out; a text's or scale bar's background that shows counts too, turned with the text. An
  unrotated rectangle without a background that sits on the page edges serves as a neatline,
  so the notice leaves it out.
  `layout.addElement`, `layout.addFrame`,
  `layout.duplicateElement`, and `layout.update` when it moves, resizes, turns, widens, outlines
  or shows one (a frame's profiles moving with it), say how far past which edge it runs
  (`"Rule" (7) runs 40.2 mm past the page's right edge…`) or that it is off the page; a change
  that leaves it as far past, such as a colour, says nothing again. A smaller or turned page
  (`layout.page`) names those it leaves past its edge. A map frame is said only when more than
  half of it is off the page, as a frame may bleed past the edge on purpose. PNG, PDF and SVG
  exports, a map series and a report that draws the layout say them again in one counted notice
  with the loss code [`dropped.off-page`](loss-codes.md#dropped.off-page), which `--strict`
  refuses.
- **Text** and **Dynamic Text**: `{date}`, `{time}`, `{scale}`, `{map}`, `{crs}`, `{page}`,
  `{pages}`, `{pageName}` and `{layout}` fill in when the page is drawn, the date and time as the
  computer's clock shows them, in its time zone (in the web app, the browser's); the Format pane's
  **Insert Dynamic Text** menu, under the text, lists each with what it shows. A layer's figures
  fill in too (#2853): `{count:Cities}` is how many features the layer has, and `{sum:Cities:pop}`,
  `{mean:Cities:pop}`, `{min:Cities:pop}` and `{max:Cities:pop}` add up, average or pick the least
  or greatest number of a field, read as a chart reads its values. **Layer statistic** writes them,
  in a layout text's **Insert Dynamic Text** menu and in **Publish › Text › Dynamic Text** (which
  adds a text holding one): a submenu for each layer of the first map frame's map, with **Count**
  and, under each numeric field, **Sum**, **Mean**, **Least** and **Greatest** (raster layers,
  graphics layers and names a token can't hold are not listed). They follow the layer's
  definition query (one that no longer compiles keeps every feature, as the map draws it), take the
  map of the layout's first map frame (in a series, the whole layer, not the page's part of it, so
  a definition query that reads the series page's values keeps nothing there), and are written as a
  chart writes its values: thousands apart, up to two decimals with the zeros at the end dropped,
  and the decimal comma when the layout uses one. Renaming the layer renames it in these tokens, as
  it does for a chart's or table's layer (in the layouts whose first map frame shows its map, and
  in a presentation's map pages of it); a text that a longer name would take past the characters a
  text holds, or that a name with a brace (which a token can't hold) would break, keeps the old
  name, and the rename says so; deleting it leaves them as written, and when layout elements still
  name it (a text's tokens, or a chart's, table's or colorbar's layer), says how many. It also says
  how many map series (by their index layer) and presentation map page titles (by their tokens)
  name it. A layer read in place covers what is loaded, as a chart does, and a warning says so. A
  token with no figure (no such layer or field, a field with no numbers, a raster layer, or a sum,
  mean, least or greatest written without its field) stays as written, and a warning names what is
  missing.
  Both warnings come when the text is added or changed, or its layout is made or imported, or when
  another map frame becomes the first (it is given another map, the one before it is deleted or
  drawn over it, or its map is deleted), not when the page is exported. A presentation map page's
  title is checked against the page's map when the page is added with it, when it is changed or
  when the presentation is imported. The text, its size (2 to 400 points, as text graphics on the
  map), colour, bold, **Italic** (slanted, as water and ocean names are; the built-in fonts have
  no italic face, so the letters are slanted 12°), **Alignment** (left, center, right or justify
  within the element) and **Letter spacing** in points (spaced-out names such as O C E A N O, or
  a negative value to tighten) are the same form a text on the map has in the pane, which offers
  every alignment but justify; Enter ends the text and Shift+Enter starts a new line. Scripts set them with `italic`, `align` and
  `letterSpacing` on `layout.addElement` and `layout.update`.
  A layout's text also takes a **Font**:
  Sans-serif (the default) or Serif, for a title or a classic atlas look. The serif is one installed
  on the computer (Georgia or Times New Roman on Windows and macOS, Noto, DejaVu or Liberation Serif
  on Linux), with its own bold and italic faces, so italic there is a true italic rather than
  slanted letters (a family with no bold or italic file draws that style from its regular face:
  italic slanted, bold as the regular); RustGIS bundles no font. The project saves only the family,
  so it opens anywhere. Where no serif is installed (the web app, a minimal Linux), the text is
  drawn in the sans-serif and the pane says so, as `layout.addElement` and `layout.update` do in a
  `warning`. Scripts set it with `"font": "serif"` or `"font": "sans"`.

  The Font list also has **every font family installed on the computer**, after Sans-serif and
  Serif, so a figure can match the typeface a journal or a series names (Times New Roman, Arial,
  Garamond, a condensed face for long names). Type part of a name to find one. Its bold and italic
  come from the family's own faces, as for the serif, and characters it lacks from the sans. A
  family with faces of more than one width draws its normal-width ones. On Windows, Arial Narrow
  is part of the family Arial, so `Arial` draws Arial, and `Arial Narrow`, listed on its own,
  draws the narrow faces. A named family keeps a **Fallback**, Sans-serif or Serif, for a
  computer that doesn't have it (a project opened elsewhere, the web app): there the text is
  drawn in the fallback, and the pane and the commands say so. A family that is installed but
  whose file can't be read (too large, damaged) is drawn in the fallback too, and the command that
  names it says so. The fallback starts as the family's own class (a serif's is Serif).
  **Wrap to the box** breaks a text into lines at spaces to fit the width of its box, for a note,
  a source line or a caption: the lines follow the box when it is resized and the text when it is
  edited or its size changes, so there are no line breaks to put in by hand. It is off by default,
  so a text breaks lines only where it has a line break, as before. Dynamic text wraps once filled
  in, the text's own line breaks are kept, a word wider than the box (a long address) is broken
  across lines, a no-break space keeps its words on one line, and a turned text wraps to the
  width of its unturned box. The layout view and every export (PNG, PDF, SVG) break the same
  lines. Spaces running together in a wrapped text are drawn as one, and no ordinary space is
  kept at a line's start or end. Lines that don't fit the box's height are left out, and the
  commands, the Format pane and the export notice above say so. Scripts set `"wrap": true` on
  `layout.addElement` and `layout.update`. A project with a wrapped text needs this release or a
  later one to open.

  - **Justify** (#5198), as a layout text's **Alignment**: with **Wrap to the box** on, each
    line the wrap breaks off a paragraph is spread to the box's width by widening its spaces,
    while a paragraph's last line, and a line without a space, stay at the left, as does a line
    that a negative **Letter spacing** would push past the box once spread. Without the wrap no
    line is spread, and `layout.addElement` and `layout.update` say so. Scripts set
    `"align": "justify"`.

  - **Read marks** (#5198) draws parts of a text in a look of their own: `**bold**`, `*italic*`,
    `{color=#A8431F}a colour{/color}` (`#RRGGBB`, or `#RRGGBBAA` with its opacity) and
    `{size=8}a size{/size}` (in points, 2 to 400). The marks
    aren't drawn. They nest and may span lines, but stars don't reach across the ends of a colour
    or a size. The parts of a line share its baseline, and a line is as tall as its largest part,
    so a smaller second line sits closer, and the block is aligned by its real height.
    A star next to a space on its inner side is no mark (`2 * 3`), a mark without its other end is
    drawn as typed, and a backslash draws the star or backslash after it as it is (`\*`, `\\`).
    Dynamic text is filled in after the marks are read, so a star in a value it shows is
    drawn. Wrapping, justifying, case, outline and hatch work on the marked parts; a halo keeps the
    text's one colour. Any other word in braces, such as `{weight=…}`, isn't read, and
    `layout.addElement` and `layout.update` say which marks in braces are drawn as typed. PDF and
    SVG keep each part as text. It is off by default. Scripts set `"markup": true`. A project with
    such a text needs this release or a later one to open.
    **Fill in dynamic text**, turned off, draws `{date}`, `{map}` and the like as typed, as in a
    credit someone else wrote. Scripts set `"literal": true`. A project with such a text needs this
    release or a later one to open.

  Scripts give the family's name: `"font": "Garamond"`, with `"fallback": "serif"` if wanted;
  `labels.fonts` lists the installed families. The project keeps the name, never a file. A PDF
  sets its text in the letters' own outlines, so it shows the family wherever it is opened, and
  the text can still be searched and copied; no font file goes into it.
  Over a dark or busy map, tick **Halo** to draw one behind a text's letters: its **Halo color** is
  automatic (white behind dark text, dark behind light) unless picked, and its **Halo width** is
  how far it reaches beyond the letters (0 to 10 points, 1 by default). Every line gets it, turned
  with the text. From a command, `"halo":true`, `"haloColor"` and `"haloWidth"`; turned off, the
  colour and width are kept. PDF keeps the halo as a copy of the text, and SVG as a stroked copy
  under the text, which stays editable.
  Tick **Outline** to draw a line along the edge of each letter, centred on it with round joins:
  its **Outline color** starts as the text's own colour, and its **Outline width** is 0.1 to 5
  points (0.5 to start with). With an outline, **Fill** can be **None**, which leaves the letters
  empty, as atlases set big region names over the relief; **Solid**, the default, fills them in
  the text's colour, and a thin outline in another colour holds the letters over a busy map. A
  text without an outline is always filled, and taking the outline away fills it again. A halo
  still spreads behind letters without a fill, so their inside shows the halo's colour, not the
  map: turn the halo off to see through them. From a
  command, `"outline": {"color": "#1B1815", "width": 0.6}` (either key kept when left out, `null`
  for none) and `"fill": "solid"` or `"none"`. In a PDF, an outline over filled letters is a path
  drawn over them, as the picture draws it, and the letters stay text that can be searched and copied; letters without a fill keep the outline as
  the text's own stroke, so they stay text too. In a PDF set in outlines, letters without a fill are
  only that path. SVG keeps the outline as the `<text>`'s stroke. A
  project with an outlined or unfilled text needs this release or a later one to open.
  **Fill** can also be **Hatch**, with or without an outline: fine parallel lines in the text's
  colour inside each letter, as old maps engraved their titles. **Hatch angle** turns the lines
  counter-clockwise from the baseline (0, level, to start with), **Hatch spacing** sets the
  points between them and **Hatch width** their width: 0.9 and 0.35 points at 30 points to start
  with, in step with the text's size until you set them. A spacing under the width would fill the
  letters, so it is refused, naming the smallest spacing. From a command,
  `"fill": {"hatch": {"angle": 45, "spacing": 0.9, "width": 0.35}}` (each key kept when left out,
  `null` for its default) or `"fill": "hatch"`. A PDF keeps the letters as text, invisible, made
  the clip the lines are drawn in, so they can still be searched and copied; in a PDF set in
  outlines the lines are clipped to the letters' outlines, which aren't text. SVG fills the `<text>`
  with a `<pattern>` of the lines. In a PNG or PDF, a line of text that would take more than 50 000
  lines (very large letters at the closest spacing) is drawn filled instead, and said as the loss
  [`approximated.text-hatch`](loss-codes.md#approximated.text-hatch). A project with a hatched text
  needs this release or a later one to open.
  **Vertical alignment** puts a text's block of lines at the **Top** of its box (the default, as
  texts always were), in its **Middle**, or at its **Bottom**, its last line on the box's lower
  edge: a caption under a picture, a note at a panel's foot. A block taller than its box is drawn
  from the top whatever its alignment, so its first lines are kept and the last ones left out, as
  for a top-aligned text, and said. **Line spacing** sets the distance between lines as a multiple
  of the usual (0.5 to 3, default 1): tighter for a long address, looser for a title over two
  lines. **Case** draws a text in **Upper case** or **Lower case** whatever was typed, once its
  dynamic text is filled in (`{map}` and `{date}` too), before it wraps; the text itself is kept
  as typed, so it can be set back to **As typed**. The layout view and every export (PNG, PDF,
  GeoPDF, SVG) draw them alike. Scripts set `"valign": "middle"`, `"lineSpacing": 1.5` and
  `"case": "upper"` on `layout.addElement` and `layout.update`; a name not listed or a spacing
  outside 0.5 to 3 is refused, and `null` leaves each as it is. Each change is one undo step, and
  a setting put back to its default is no longer saved. A project that uses them can't be opened
  by an older RustGIS, and a layout file (`.rgislayout`) with such a text lists them in its
  header, so an older RustGIS refuses it as well.
  **Picture** places a PNG or JPEG. A JPEG, such as a phone photo, is shown upright, as its EXIF
  orientation says. A picture added from a file remembers the file. Its image is
  kept in the project, so the page doesn't need the file; but a picture that has no image (a
  layout another program wrote without one, say) is drawn as a grey box with its file's name in
  it, and its file can be read again: select it and use **Choose File…** in the **Format** pane,
  which shows the file's name under **File** (the whole path when you hold the pointer over it).
  Choosing a file again also brings a picture up to date when its file has changed. Only the file's
  name is drawn or said (on the page, in a notice, in a refusal), never its folders. A picture
  on the page that has no image or one that can't be drawn is drawn as a grey box, and the layout
  view and every export (PNG, PDF, SVG, reports, and the Assistant's view of the layout) say so,
  naming it. A picture is never read from its file by itself: not when a project or layout opens,
  nor when it is exported. Scripts give `layout.update` a picture's `"path"` to read it again (a
  missing file, one over 16 MiB, not a PNG or JPEG, or one that can't be drawn is refused and the
  picture left as it was) or its `"image"` (its file is then no longer remembered, which is said); `null` leaves
  each as it is. Each change is one undo step. A project with a picture that remembers its file
  can't be opened by an older RustGIS, and a layout file with one lists it in its header. In the
  browser, which has no file paths, a picture is added from the file's contents and doesn't remember
  the file, and a script's `"path"` is refused before anything is read: give its `"image"`.
  A picture's **Shape** in the **Format** pane cuts it to a **Circle** (the largest one centred in
  its box), an **Ellipse** (filling its box) or a **Rounded rectangle**, whose **Corner radius** is
  0 to 50 mm (3 mm to start with). **Rectangle**, the default, draws it as before: the whole image
  fitted in its box. Cut to any other shape, the image covers the shape, centred and cut at its
  edges, never stretched. Outside the shape the page shows through, and a PNG of the picture alone
  is transparent there; a PDF or SVG cuts the image itself with a clip path rather than holding a
  picture of it cut. A background follows the shape, grown by its padding, its fill under the
  image and its outline drawn round the shape over it. A picture keeps its corner radius when its
  shape changes, so going back to a rounded rectangle gives the same corners. Scripts give
  `layout.addElement` and `layout.update` `"clip": "rectangle"`, `"circle"`, `"ellipse"` or
  `"rounded"` and, with `"rounded"`, `"radius"` in millimetres; another name, or a radius that is
  negative, not a number, or given with another shape, is refused, and `null` leaves each as it
  is. Each change is one undo step. A project or layout file with a cut picture can't be opened by
  an older RustGIS.
- **Map Series**: one page per feature of an index layer; see [Map series](#map-series) for setup,
  page names, scales and a locator.
- Click an element to select it, drag to move, drag its handles to resize, and edit it in the
  **Format** pane, which opens as a tab beside the other right-hand panes. Closing the pane keeps
  the element selected; selecting an element, or clicking the selected one, opens it again. With
  the layout in a [window of its own](#a-layout-in-a-window-of-its-own), the pane is in that
  window, beside the sheet, and stays there. With a map frame selected, use **Full Extent** near
  the top of the **Format** pane to fit its map after resizing the frame.
  The wheel zooms the page, and each layout keeps its own zoom and pan while the project is open.
  **Delete** (or **Backspace**, the delete key on a
  Mac) deletes the selected element, and **Ctrl+D** (**⌘D** on a Mac) duplicates it: the copy is
  placed 5 mm down and to the right, on top, and selected. The **arrow keys** nudge it 1 mm, or
  10 mm with **Shift**, and keep it moving while held; a run of nudges is one step to undo. After
  a click or a scroll in the attribute table, the arrows move between its cells instead.
  **Right-click** an element to select it and open a menu of Duplicate, Delete, the four Arrange
  steps and, on a map frame, **Zoom Frame** (the map view's extent, as a double-click does).
- **Arrange**: elements later in the layout are drawn over earlier ones, and a click picks the one
  on top. An unrotated, unfilled rectangle drawn round other elements, such as a page frame or
  neatline, lets clicks through to what lies inside it while staying selectable along its border.
  Under Duplicate and Delete, **Bring to Front** and **Send to Back** put the selected
  element over or under every other, and **Bring Forward** and **Send Backward** move it one
  place, to put a legend over a map frame, say. A locked element keeps its place. From a command:
  `layout.arrange={"element":4,"to":"front"}` (`front`, `forward`, `backward` or `back`).
- **Align and distribute** (from a command for now; the layout view selects one element at a
  time): `layout.align={"elements":[4,5,6],"to":"left"}` lines the elements up with the left edge
  of the box they take up together (`left`, `centerH`, `right`, `top`, `middle` or `bottom`), or
  with the page's edge with `"relativeTo":"page"`, which also takes a single element.
  `layout.distribute={"elements":[4,5,6],"axis":"horizontal"}` keeps the first along the axis where
  it is and spaces the others after it, up to the furthest edge of the row, with equal gaps or,
  with `"by":"centers"`, equal distances between centres; it needs three elements that can move,
  and, by gaps, refuses boxes wider together than the row they span (by centres they may overlap).
  A move that would take an element the command moves itself past ±5000 mm is refused, and
  nothing moves. A turned element lines up by the box its turn takes up, and a hidden one counts
  like any other. An element that is locked is left where it is, with a notice; it still marks the
  edge the others line up with in `layout.align`, and is left out of the row in
  `layout.distribute`. One drawn where its frame's map shows a place, or a profile beside its
  frame, is not moved on its own either, and a notice names it: it goes where its frame goes, so
  it moves when the frame does. The answer's `moved` lists the stored x and y that changed, so a
  profile is listed and an anchored element is not, and a profile may end past ±5000 mm beside a
  frame at the page's edge. A notice also says which elements the move takes
  past the page's edge. A command that moves nothing is no step to undo.
- **Locked**, at the top of the Format pane, keeps a finished element from being changed by
  mistake: it can still be selected (a lock marks its corner, and it has no handles), but not
  moved, resized, deleted or edited, and a locked map frame's map isn't panned or zoomed. A map
  series still turns its pages. **Duplicate** makes an unlocked copy, and a map frame isn't
  deleted while one of its surrounds is locked. Scripts lock and unlock with `layout.update`
  `{"locked": true}` or `{"locked": false}`.
- **Anchor to map**: an element other than a map frame, a line or a profile can follow a place on
  a map frame's map, a mark or a label that stays on its city when the frame is panned or zoomed.
  Tick **Anchor to map**, under **Visible** in the Format pane, with the element over the frame:
  it stays where it is drawn and is anchored to the place its centre shows. **Frame**,
  **Longitude** and **Latitude** then say where, and **X** and **Y** only show where the page draws
  it. Drag an anchored element to move its anchor within its frame (dropped where the frame shows no
  place, it stays where it was), drag a handle to size it about the anchor (the pointer's change counts on both
  sides), or use the arrow keys to nudge the anchor by the same distance on the page. Untick **Anchor to map**
  to leave the element where it is drawn. An element whose place the frame doesn't show (outside
  it, or off the Earth) isn't drawn, and the frame's **Anchored elements** section lists each of
  them as *not shown*, with a **Select** button for every anchored element. From a command:
  `layout.update={"element":7,"anchor":{"frame":2,"lon":-74.08,"lat":4.6}}`, or `"anchor":null`,
  which only clears the anchor: the box stays where it is stored, so send `"x"` and `"y"` with it
  to keep the element where it is drawn.
- **Rotation**: every element but a map frame, a line or an arrow turns with **Rotation**, under
  **Visible** in the Format pane, in degrees clockwise about the centre of its box, as a map frame's
  bearing turns: 90 reads a text top to bottom and -90 bottom to top, for a source line up the
  margin, a vertical coordinate or a name along a river. The 0°, 90° and -90° buttons beside it set
  those. The element keeps its unturned box (X, Y, Width, Height), so moving and aligning work as
  before; its selection and handles follow the turned box. Every export draws it turned (PNG, PDF,
  GeoPDF, SVG). A north arrow's Rotation is added to its frame's bearing, so leave it at 0 for the
  arrow to point north. A profile turns about the middle of its own box: turned, it no longer lies
  along its side of the frame, and it can cover the map or run off the page. Scripts set
  `"rotation": 90` on `layout.addElement` and `layout.update`; an angle outside -180 to 180 is kept
  as the same turn within it (450 is 90). Map frames turn with **Bearing**, lines and arrows with
  **Angle**, and the grids, extent indicators and section lines drawn on a frame take no rotation.
- **Background**: every element but a map frame can have a box drawn behind it, which moves,
  resizes, hides and turns with it, in the app and in PDF, PNG and SVG exports: a light box under
  a legend or a scale bar over a busy map, or under a text on a dark page. Turn on **Background**
  in the Format pane, then pick its **Fill** and **Outline** colours, the **Outline width** (0 for
  none), the **Corner radius** and the **Padding**, how far the box reaches past the element on
  every side; the element itself is drawn as before. It starts white with no outline, and a
  duplicate keeps it. From a command:
  `layout.update={"element":4,"background":{"fill":"#FFFFFFCC","radius":1,"padding":1.5}}`; the keys
  not given keep theirs, and `"background":null` removes it. `layout.addElement` takes it too. A
  map frame draws its own map and paper, so a background on one is refused.
- **Shadow**: a rectangle, an ellipse, a map frame, a picture or a text with a background can cast
  a soft shadow on what is under it, to lift a box, a card, an inset map or a badge off the page.
  The shadow follows what the element draws: a rectangle's or an ellipse's fill and outline (an
  ellipse's is round); a map frame's shape and border, so a circle, an ellipse, a polygon or a
  frame shaped by a layer's polygons casts along its shape, not its box (one whose polygons can't
  shape it is drawn as its rectangle and casts as one); a picture's opaque pixels, so a logo with a
  clear background casts the shadow of the logo; and a text's background box, padding and rounded
  corners included. A text casts one only with a background: its Shadow box is greyed until
  **Background** is on, and taking the background away takes the shadow too, and says so. The
  shadow is moved right and down, blurred, and drawn just under the element, over what is lower on
  the page; it moves, resizes, hides and turns with the element, and still falls right and down on
  the page when the element is turned. Turn on **Shadow** in the element's Format pane, then set
  its **Offset across** and **Offset down**, its **Softness** (how far its edge spreads), its
  **Color** and its **Opacity**; each change is one undo step. From a command:
  `layout.update={"element":4,"shadow":{"dx":1.5,"dy":2,"blur":3,"color":"#000000","opacity":0.35}}`,
  in millimetres (offsets -25 to 25, blur 0 to 12) and an opacity of 0 to 1; those are the defaults,
  which `"shadow":{}` gives a new shadow (one already there keeps its values), the keys not given
  keep theirs, and `"shadow":null` removes it. `layout.addElement` takes it too, for a rectangle,
  an ellipse, a circle, a picture, and a text given a background in the same call. A PNG export
  draws it at the export's resolution; in a PDF or SVG it is a picture of up to 300 dpi under the
  element, which stays as it was. Other kinds (a line, a legend, a scale bar…) refuse a shadow.
- **Ink**: a legend, a colorbar, a table and a chart draw their text and lines in dark grey; turn on
  **Ink** in the Format pane and pick its colour to read them on a dark page or over imagery. It
  starts white when the colour shown at the element's centre is dark, and dark grey otherwise: that
  colour is the page's, with the backgrounds, rectangles and ellipses under the element and its own
  background over it (a map or a picture there isn't read and hides what is under it). Turned off it
  is the dark grey again. A legend's title, layer names and class labels, a colorbar's title,
  outline, ticks and labels, a bivariate key's titles, arrows and outlines, a table's text and a
  chart's title and labels take it; a chart's bars and a colorbar's or a bivariate key's colours keep
  theirs. A table with an ink draws no white cells of its own, only
  its header and every other row in a light tint of the ink, so it reads on whatever is behind it:
  give it a **Background** for a box. From a command:
  `layout.update={"element":5,"color":"#FFFFFF"}`, and `"color":null` for the default;
  `layout.addElement` takes it too.
- **Table frame**: a layer's attribute table, of the features its definition query keeps on the page
  (display filters and the time window don't narrow it). Its properties set the **Rows** (1 to 500),
  the **Text size** (4 to 100 points, 8 unless set; rows and columns follow it) and the **Header**,
  the row of field names. It shows the layer's fields in their order, as many as its box holds. The
  **Columns** section below picks which and their order: tick or untick each field, and move a
  ticked one with ▲ and ▼, each one undo step. Ticked fields are listed first, as drawn, and a
  field ticked goes after them. **Select All** and **Select None** tick or untick every field
  shown, one at least staying ticked, and **Reset** shows every field in the layer's order again.
  Over eight fields **Filter fields** keeps those whose name contains the text, in any case; the
  buttons and arrows then act on those. From a command, `"fields"` does the same:
  `layout.update={"element":6,"fields":["NAME","POP"],"textSize":10,"header":false}`. `"fields":[]`
  shows every field again, and another layer without fields of its own does too. A field removed or
  renamed afterwards keeps its column, headed by that name over a dash in every row, until the
  layer has a field of exactly that name again, which the column then shows; a new list of
  `"fields"` may still name it, spelled so. It lists the layer's first rows in the layer's order.
  **Sort by** a field lists the first rows in that field's order instead: empty values first,
  numbers by value, dates by instant, text ignoring case (then by case), equal values in the
  layer's order; in a field holding several kinds of value, yes or no come first, then numbers,
  dates and text. **Descending** turns it round. **Selected only** lists the layer's selected
  features that the query keeps, and no rows while none is selected. **In map frame only**
  (`"inFrameOnly":true`) lists only the features the table's map frame shows: those reaching into
  the frame's shape that pass the query, the time window and the display filters at the frame's
  scale (on a tilted frame, the scale at its middle). Turning the layer off, going past its scale
  range or masking it by polygons leaves them listed, and a frame shaped by a layer's polygons
  counts its whole box. It combines with **Selected only**. From a command:
  `layout.update={"element":6,"sort":"POP","descending":true,"selectedOnly":false}`, `"sort":null`
  returning to the layer's order; another layer without a sort of its own drops it. A sort field
  removed or renamed afterwards is kept by name and its rows come in the layer's order; a change
  to the table's box or to what it lists says so, as an export and a report do. When its box doesn't
  hold the rows and columns it is asked to show, adding or changing the table says how many it
  shows, and so does an export or a report. With **In map frame only**, adding or changing the
  table says nothing of its rows, which only an export or a report counts.
  A layer read in place lists only the rows its map frame has read for its view (a map series, the
  rows of each page), which adding or changing the table, an export and a report say; **Load All
  Features** lists every row.
- **Chart frame**: a bar chart of a layer of the frame's map, of the features its definition query
  keeps on the page (display filters and the time window don't narrow it). Its properties pick the
  **Layer** and the numeric **Field**, and by default draw a bar per feature, the largest first,
  each labelled by the **Label** field. **Group by** a field draws a bar per value of that field
  instead, its **Statistic** of the field over that value's features: sum, count (features,
  numbers or not, so a count can chart a text field), mean, minimum or maximum. Values are
  grouped as they are stored, capitals and spaces included: "North" and "north " are two bars.
  Features with no value, or one that is only spaces, are one "(blank)" bar. A text field
  charted that way gives way to the layer's first numeric field when the chart stops grouping
  or counting, and the chart says so. **Order** puts the largest first, the smallest first, the
  labels A to Z or the bars in the layer's order. **Bars** sets how many are drawn (1 to 100,
  20 by default); **Past the limit** leaves the rest out, which the chart says, or gathers them
  in a last **Other bar**, its statistic over their features (their sum when not grouped), last
  whatever the order. A negative value is drawn the other way from a line at zero. Features
  with no number in the field are left out, and the chart says how many; a count counts them,
  since it reads no number. A group or stack field with more distinct values than this computer can
  tally (an id of its own on every feature, on a large layer) is not charted: the chart draws as a
  placeholder and says to group by a field with fewer values, or filter first. From a command:
  `layout.update={"element":6,"group":"region","statistic":"mean","order":"category","bars":8,"other":true}`,
  and `"group":""` for a bar per feature again; `layout.addElement` takes them too.
- **Chart look**: **Orientation** draws bars running across (the default) or **Vertical**
  columns standing on the bottom, each label centred under its column and cut to its width.
  **Title** is the one the chart is given (its field, or the statistic of its field by the
  group), **None**, which leaves its room to the bars, or **Own**, typed in **Title text**.
  **Values** writes each bar's value past its end, its thousands apart with commas (points
  with a layout's decimal comma), with up to two **Decimals** by default, the zeros they end
  in dropped, or a fixed 0 to 6; on narrow columns, or beside bars they would leave less than
  half the chart, they are written smaller to fit. **Bar color** sets the bars' colour.
  **Color by class** draws each bar in the colour its features have on the map, by the layer's
  symbology: a bar per feature in its feature's, a grouped bar in the colour its features share,
  so grouping by the field the layer's Unique Values class by gives each bar its class's colour.
  The colour is a symbol's fill (an outline's where the fill is clear, a line's stroke), by
  each feature's own geometry, as the chart's map frame draws it (at its scale, and on its
  series page), not its patterns or stacked strokes, nor the layer's transparency: the bars
  are drawn whole. Features of a hidden class, or points drawn as an image, show none and
  leave the bar to the others. A bar whose features have several colours or show none,
  and an Other bar, keep the bar colour, and the chart says how many bars do, and why, when it
  is added, told what to draw or colored by class, and when the layout is exported. The bars follow the symbology when it
  changes. The bars take the layer's colours whether the frame draws the layer or not: a layer
  turned off, or outside its visible scale range, still colours them.
  **Labels** puts the labels of bars running across at the left of their column, or **By the
  bars**, against them. Keep a title out of the chart to style it as you like with a text
  element. From a command:
  `layout.update={"element":6,"orientation":"vertical","values":true,"decimals":0,"title":"","barColor":"#C2185B","labelAlign":"right"}`,
  `"title":null` for the title it is given again and `"barColor":null` for the default blue;
  `"classes":true` colours the bars by class;
  `layout.addElement` takes them too.
- **Stacked bars**: a chart that groups and sums or counts can **Stack by** another field. Each
  bar is then split by that field's values, a stretch per value, and a key under the title names
  them: the population of each continent split by income group, for example. The stretches add
  up to the bar, so the row is shown only for a sum or a count. The key lists the values the
  bars drawn show, by their total over them, the largest first (A to Z when the bars go by
  label); past 8 values, it keeps the 7 with the largest totals and gathers the rest in a grey
  **Other**, and the chart says how many it gathers. The stretches take the colours diagrams
  take, or, with **Color by class**, the colour each value's features share on the map, so
  stacking by the field the layer's Unique Values class by gives each stretch its class's
  colour; a value whose features have several colours, or show none, keeps its palette colour,
  and the chart says how many do. Stretches below zero run the other way from the zero line, and
  **Values** writes the bar's total. An Other bar is stacked too, from the bars it gathers. A
  box too short to leave the bars room under the title and key shows the chart's placeholder:
  make it taller. A stack field deleted from the layer leaves the bars whole, and the
  chart's next change lets the stack go, saying so. Turning grouping off, taking a mean, minimum
  or maximum, or moving the chart to a layer without the field lets the stack go, and the chart
  says so. From a command:
  `layout.update={"element":6,"group":"continent","stack":"income_grp"}`, and `"stack":""` for
  whole bars again; `layout.addElement` takes it too.
- **What a chart says**: exporting a layout (or the Assistant viewing it) says again what each chart it shows leaves out, and
  whether its box is too small for it, read as the exported page draws it, on every page of a map
  series it exports: charts with the same notice are named together in one, by name and element
  number, the first ten and how many more there are. Exporting a report that draws a layout as a
  page says the same of that page's charts, naming each with its layout. A box is too small when
  columns are left no height by their labels and values (the chart shows its placeholder), when
  bars, or the room they run in, come under a point, or when a treemap's boxes are too small for
  their names. The chart also says that when it is added,
  resized, retitled, turned, or given or denied values or labels.
- **Facing charts**: two charts side by side compare two fields per category back to back, such
  as the share of businesses against the share of people in each district. **Mirror** draws a
  chart as its mirror image, its text reading as ever: bars running across start from the right
  with their labels at the right, and columns hang from the top with their labels over them.
  **Maximum** fixes the value at the far end of the bars' room (**Automatic**, the default, takes
  the largest bar, where a fixed one starts), so two charts given the same one share a scale; a
  bar past it runs to that end, and the chart says how many do. **Hide labels** leaves the labels
  out and gives their room to the bars. Mirror the left chart, leave the right one as it is and
  hide its labels: the categories are then named once, between the two. From a command:
  `layout.update={"element":6,"mirror":true,"max":40,"hideLabels":true}`, `"max":"auto"` (or
  `null`) for the bars' own again; `layout.addElement` takes them too.
- **Bar outline**: a chart's **Bar outline** draws a line round each bar, and between the
  stretches of a stacked one, in the colour and width beside it: dark grey and half a point when
  first turned on, up to 5 points. Light bars on a white page, or bars a shade apart, then keep
  their edges. The line runs just inside each bar, so it never covers the values, labels or title,
  and it narrows on a bar or a stretch thinner than three times its width, so their colours still
  show. From a command:
  `layout.update={"element":6,"barOutline":{"color":"#333333","width":1}}`, the keys not given
  keeping the outline's, and `"barOutline":null` (or a width of 0) for none; `layout.addElement`
  takes it too.
- **Treemap**: a chart's **Form** draws its bars as **Bars** (the default) or as a **Treemap**, a
  box per bar whose area is in proportion to its value, from the same grouping, statistic, limit,
  Other bar and colours. On a map of classes (soils, land cover, geology) grouped by the class
  and summing its area, with **Color by class**, the boxes show each class's colour and how much
  of the whole it takes, in a compact block beside the map. The boxes are laid out squarified
  (Bruls, Huizing and van Wijk, 2000), the largest first from the top left and an Other box last
  whatever its size, with a
  thin gap between them and the **Bar outline** inside each one. Each box has its name, wrapped at
  spaces and kept inside the outline, and its value with **Values** on, in black or white,
  whichever contrasts more with the box. A box is named from its group, or, on a chart of a bar per
  feature, from its **Label** field: without one, its boxes have no names. **As percentages**
  (with **Values** on) writes each value as its share of the whole instead, with the chart's
  **Decimals** and the layout's decimal mark: the whole is every value above zero, those past the
  limit included, so leaving bars out doesn't make the others' shares larger; a share above zero
  that would be written as 0 is written as less than the least one shown (`< 0.1%` with one
  decimal). Bars keep it for when the chart is a treemap. A box too small for its text keeps its
  colour, and a key under the boxes gives its swatch, its name and its value, down as many
  columns as fit across the chart; a name over 100 characters always goes to the key. Without
  **Color by class** every swatch has the bar colour, so the key reads best with it on. A key line
  wider than the chart is cut short with "…", and a key or a title that leaves the boxes no room
  shows the chart's placeholder: make the box larger. A bar of zero or below has no area and gets
  no box, which the chart says; an Other box is the values above zero of the bars it gathers,
  those of zero or below counted among the bars with no box with how much they leave out of its
  figure (bars draw the net sum), and a box drawn under a point across (the gaps between boxes
  taken) isn't drawn to its share: one under a pixel is drawn a pixel across, as a bar is. These
  are losses: each chart says them in one notice, with the code
  [`dropped.chart-shape`](loss-codes.md#dropped.chart-shape), which `--strict` stops on. The boxes
  add up to the whole, so a grouped treemap sums or counts: on a grouped chart **Form** offers
  Treemap only then (a chart of a bar per feature can always be one), and taking a mean, minimum
  or maximum draws the chart as bars again, saying so. A treemap always takes the largest first,
  so **Order**, the orientation, **Labels**, **Hide labels**, **Mirror**, **Maximum** and
  **Stack by** are hidden while it is one, and kept for its bars. From a command:
  `layout.addElement={"kind":"chart","layer":"solos","field":"km2","group":"grupo","form":"treemap","classes":true,"values":true,"percent":true}`,
  and `layout.update={"element":6,"form":"bars"}` for bars again.
- **Range**: a chart drawn with `"form": "range"` (#5314) draws a row per bar, running across, or
  with **Orientation** vertical a column per bar, standing up: a
  line from its value to a second one, its `field2`'s, with a circle at the first end and a
  diamond at the second, so the ends can be told apart without their colours (`endColors`, green
  and orange by default; the line takes `barColor`, light grey by default). A key under the title
  gives each end's mark and its field's name, or the names in `endNames` (`["March", "September"]`;
  `""` keeps a field's name), one too wide for the chart cut short with "…", which a warning says.
  Grouped, each field
  takes the same statistic (a sum, mean, minimum or maximum; counting is refused, as it is the same
  for both). The scale starts at the smallest value rounded down, not at zero, as a row's position
  carries its value, and ends at the largest. `min` and `max`, any two numbers, set its ends by
  hand, so two ranges given the same two share a scale; a row past either is drawn to that end,
  which a warning counts. One given alone is used only where it leaves values on the scale (a
  minimum below the largest, a maximum above the smallest), and a warning says when it isn't. With
  **Values**, each row's smaller value is written left of its end and its larger right of its end
  (in a column, under and over).
  A row with only one of its two values is left out, and a warning counts it, as it counts features
  with no number; grouped, a feature with no number in one field is left out of that field's
  statistic only, and said so. A `field2` the layer no longer has draws it as bars, saying so:
  with their stack, a title naming its one field, the bars' colour unless one is given, and the
  Format pane's rows for bars.
  **Format** shows a range only the rows it reads. A range has no Other row and doesn't read `other`, `mirror`,
  `stack`, `classes` or `barOutline`, kept for its bars, which a notice names; taking the `field2`
  of one that isn't grouped away draws it as bars again, saying so. Grouped without a second field,
  a range draws each group's least and greatest value of its field, its ends named Minimum and
  Maximum, whatever its statistic. `"order": "difference"` puts the row with the largest
  difference between its two values first; bars kept in it go largest first. In **Format**, picking
  Range in **Form** gives a chart that isn't grouped its layer's first other number as its **Second
  field**, and rows set that field, the line's colour, each end's colour and name, and the
  **Minimum** and **Maximum**. From a command:
  `layout.addElement={"kind":"chart","layer":"biomas","field":"ndvi_mar","field2":"ndvi_set","label":"nome","form":"range","values":true}`.
- **Pages still loading**: the Layout view does not wait for web tiles or cast shadows. It draws
  the page with what has arrived, with a busy mark in the view's corner while something is still
  on its way, then draws it again as the rest lands, less often the longer the page takes to
  draw, and not during a drag. In the desktop and mobile apps the page is drawn on a thread of
  its own, on a copy of the maps: the window stays usable and shows the picture drawn before
  until the new one is ready. A streamed layer's reads are waited for there, and its rows are held
  besides the map's only while a page is drawn: each new drawing reads them again. Desktop
  exports wait for all of it. A page that can't be drawn keeps the picture drawn before and says why in
  Messages, once; it is drawn again when it changes or something more lands.
- **Rulers and guides**: rulers start on along the top and left and show millimetres from the page's corner.
  Drag out of a ruler to add a guide, drag a guide to move it, and drag it back onto a ruler to
  remove it. Guides are saved with the layout but never printed or exported. **Clear Guides**
  removes them all, and **Rulers** in the Page group hides the rulers.
- **Snap** starts on: a dragged or resized element snaps to the guides, the page's edges and centre, and
  the other elements' edges and centres, and the line it snapped to is highlighted. Hold Alt to
  place an element freely, or turn **Snap** off in the Page group.
- **Export** writes PDF (every map series page by default, up to 500), or PNG or SVG of the current page.
  On desktop, **Cancel** also stops an export while it waits for legend pictures or map tiles;
  a cancelled export does not replace the destination file.
  A PDF keeps the page as vectors: text, shapes, surrounds and map frames (their features, labels
  and grids, turned with the frame) stay sharp at any zoom or print size, and linear and radial
  gradient fills are PDF gradients. What is pixels by nature is a picture in it at the export's
  `dpi`, keeping its layer's opacity and blend mode (Additive as Screen, which the export says): rasters, web tile layers, pictures, legend
  images from map services, a masked layer, and a frame that is tilted, on the globe or with view
  effects. Hatch and dot fills, shapeburst fills, and sweeping, repeating or reflected gradients
  are pictures cut to their shape. The `dpi` also sets how fine the vectors' detail is kept, as a
  PNG at that resolution would show it. A frame or page whose vectors would pass 256 MB (64 MB
  in the browser) is drawn as a picture instead, and the export says which.
  Its text is set in the fonts it is drawn in, each embedded as a subset of its glyphs, so a vector
  editor that reads embedded fonts (VectorCraft, where it was checked) opens it as text that can be
  edited; it can be searched and copied in any PDF reader. A face is set as its letters' outlines
  instead, and the export names it with why, when its licence forbids embedding or subsetting or
  allows embedding bitmaps only; when it is drawn at another weight or width than its variable font
  file's default; when its file doesn't hold it as drawn; when its file can't be subset (a damaged
  file, or a CFF2 variable font); when its subset would pass 8 MB; or when the document's
  embedded faces would pass 32 MB.
  A label's halo is a copy of its text under it, filled and stroked as wide as the halo, so it is
  text too (marked as decoration, an artifact, for readers that leave those out of what they copy).
  `"pdf": {"text": "outlines"}` on `layout.export` sets all the text, halos too, as outlines, as a
  print shop asking for outlined type wants.
  Its page has layers (PDF optional content groups), which a vector editor that reads them opens
  as layers (VectorCraft, where it was checked), and PDF readers list in their layers panel:
  one for each element, named after it, and inside a map frame's, one for each map layer and one
  for each layer's labels (`Labels: <layer>`), one for the frame's grid and one for its section lines. A map series' pages
  share them. `"pdf": {"layers": false}` on `layout.export` leaves them out. The map view's PDF
  (Publish › Print Map, or Export Map to a `.pdf`) has its map layers and labels as layers too.
  A PDF is also a GeoPDF: each map frame is georeferenced (an ISO 32000 geospatial viewport, the
  form GDAL, QGIS, Acrobat and Avenza read), with its map's coordinate system as WKT and its EPSG
  code when it has one, so a reader shows coordinates and measures in it, and GDAL or QGIS open the
  page as a georeferenced raster. It carries coordinates only: no layers and no feature
  attributes. A tilted frame, one on the globe, and one with a corner off the Earth aren't
  georeferenced, and the export says which (in a map series, on which pages when not on all: each
  page moves the frame). Where a frame is drawn over another, only the one on top carries
  coordinates there (none when it isn't georeferenced), so a reader doesn't show the
  other's through it. A viewport is a rectangle, so a shaped frame (circle, ellipse, polygon)
  drawn over another is left out, and the frame under it has no coordinates in its box. A frame in a projection with no WKT form is
  georeferenced by its corners in longitude/latitude when that puts the places on a 9 × 9 grid
  over it within 0.5 mm of where they are drawn (measured there, not proven between them), and
  left out otherwise. **Georeference PDF** in the Publish tab's
  Export group (`"georeference": false` for `layout.export`) leaves the coordinates out.
  In SVG each element is a group (an Inkscape layer) named after it: text stays text and rectangles,
  ellipses and lines stay shapes, and map frames and the other surrounds are kept as vectors as in a
  PDF (their labels as the letters' shapes, each run labelled with its text), so the page can be
  finished in a vector editor. What a PDF keeps as pictures is a picture in the SVG too, at the
  export's `dpi`, and a frame whose vectors would pass the budget is drawn as a picture, with a
  notice. A picture marker's image is written once and placed with `<use>` wherever drawn, so a
  vector editor shows each place as a clone of it. A text element uses the viewer's
  font (a named family where the viewer has it, else its serif or sans-serif), so its alignment
  and line widths can differ from PNG/PDF and can
  change when edited. A picture standing for a whole element is clipped to its box;
  `layout.export` accepts `dpi` and `"allPages": false` for just the current PDF
  page. In the ribbon's **Export** menu, pick a resolution and then **PDF**, **PNG** or **SVG**.
  On desktop the save dialog opens with the chosen format's extension. The resolution starts at
  200 dpi, with 96, 150 and 300 dpi also available. In the browser and on phones the file downloads
  in the chosen format, with a choice of 96, 150 or 300 dpi and 150 dpi at first. The
  `ui.exportLayout` command takes the same choices as `"format"` and `"dpi"`.
  A page that would pass 12,000 pixels a side, or 100 million pixels in all (25 million in the
  browser), is drawn at a lower dpi, and the export says which, with the loss code
  [`approximated.resolution`](loss-codes.md#approximated.resolution): a PNG at that dpi, a PDF's or
  SVG's pictures and the detail of its vectors. A map frame that would pass 8,192 pixels a side is
  drawn whole at a lower dpi than the rest of the page, and the export says that too.
  **Print** opens the PDF in the system viewer on desktop; **Save Layout File** and
  **Import Layout** move layouts between projects (`.rgislayout`).
- **Capture To Clipboard** copies an image of the current page at 192 dpi, with any text still being
  typed. A page that would pass 16 million pixels, or 12,000 pixels on a side, is copied at a lower
  dpi, and the notice says so; a page that would need less than 36 dpi is too large to copy, so
  export it instead.

### A layout in a window of its own

**Layout Window**, in the Publish tab's Export group, moves the open layout to a window of its own,
for a second monitor: a system window on the desktop, a window inside the app in the browser. The
main window's view shows the map again, so the map and the sheet are both in sight. It is the same
layout, not a copy: the Publish tab and the `layout.*` commands act on it, and its zoom and
selected element come along. The selected element's Format pane is in the window, beside the
sheet (drag its edge to widen it), also while Model Designer is in the main window's view; the
main window's Format pane (and `ui.pane.format`) formats a text on the map meanwhile. Text being
typed in the window's pane is saved when the layout moves, and when the system window loses the
keys (the main window or another app is clicked); typed on after that, it is saved again as one
more step to undo. Put back in the view with an element
selected, the layout opens the main window's Format pane on it (once Model Designer, if it is in
the view, is closed). Clicking another map's tab leaves the layout
open in its window; clicking the layout's tab brings the window forward. **Layout
Window** again, or closing the window, puts it back in the view, and `ui.layout.window` does either
(`{"detached": true}` or `{"detached": false}`; the other of the two without it; with no layout
open, it only puts the window back). Closing the layout
leaves the window shut, and the next layout opened goes to it until it is put back. In the window,
the system's or the one inside the app, Delete and Backspace delete the selected element, the arrow
keys nudge it, F2 renames the layout, Esc stops a drawing tool, and the shortcuts with Ctrl (⌘) work
as in the app; in the main window, Delete, Backspace, the arrows and F2 act as before, on the map,
its layers or Model Designer. Inside the app, the window stays over the view, clear of the ribbon
and the tabs. Whether the layout is in its window, and where the system window was and how large,
are kept in your settings, as the attribute table's are. The touch interface has no layout window.

## Map series

Select the main map frame, then **Publish › Map Frames › Map Series** and choose its index layer
(tracts, for example). The series follows the layer's feature order. **Previous Page** and
**Next Page** step through it; **Refresh** refits the current page after changes to the index layer.
If a layer read in place holds only part of the index, use **Load All Features** in the Layers pane
before setting up or using its series. An existing series keeps its settings when the project opens.

Use `layout.series` to set a page-name field and margin; for example, on the active layout:

```text
layout.series={"layer":"Tracts","nameField":"GEOID","margin":0.1}
```

Without `frame` (the frame's element id or its name), the command uses the layout's first map
frame, so name the frame when the series is on another one. Running `layout.series` again starts
the series over at its first page. `nameField` supplies
`{pageName}` in dynamic text; if omitted, it uses the index layer's label field, or the row number
(starting at 1) when that field is unavailable or its value is null, empty or whitespace-only.
Add a text element such as
`Tract {pageName} · {page} of {pages}`. In commands, `layout.seriesPage={"page":0}` is the
first page; the displayed `{page}` starts at 1.

The frame fits each feature's extent anew, so its scale varies by page. `margin` is a fraction
of the feature's extent on the map added on **each side**: `0.1` (the default) adds 10% of its
width on the left and right, and 10% of its height above and below, however small the feature,
and `0` fits the feature to the frame, touching two opposite sides of it; in a frame turned to a
bearing, it fits the feature's box as the frame turns it, so no corner is cut (a feature that isn't
a rectangle lined up with the map may get more room than it needs). On a map in the index layer's
own coordinate system, an index of sheets shaped and sized for the frame at a fixed scale therefore
prints at that scale with `"margin": 0`, to the projection's scale factor: a frame's scale is
measured on the ground, so it can differ from the sheets' by a few parts in ten thousand in a UTM
zone. A lone point, which has no size to take a margin of, shows 0.01° around it. Bind a
scale bar to the series frame; `{scale}` text uses the layout's first
map frame, so keep the series on that frame when using it. A feature without geometry, or none the
frame's map can place (all of it past a polar or orthographic map's horizon), leaves the frame at
the preceding view, said with
[`changed.series-frame`](loss-codes.md#changed.series-frame); an export of every page says once
how many pages did, and which. On a map in another coordinate system than the index layer's, a feature of
more than 20,000 places, or with places the map can't convert, is fitted to the box round it,
with more room round it than its margin, said with [`approximated.series-fit`](loss-codes.md#approximated.series-fit).

RustGIS 0.12 and earlier added a further 10% round the feature on top of `margin`. A series saved
by one of them keeps its number, so its pages draw about 10% tighter from the next page step,
refresh or export of every page, and those versions draw a series saved now about 10% looser. To
keep the earlier room, run `layout.series` again with a larger margin: `0.16` for the earlier
`0.1`, or `0.05` for `0`.

For a locator, add a second map frame and pan/zoom it to the whole study area. Select that
locator frame, then **Publish › Map Frames › Extent Indicator** and choose the main frame.
The locator outlines the main frame's changing extent as the series turns its pages.

**Export Layout** writes all pages to PDF by default, but only the **first 500** when there are
more, with a warning. Split longer books' index data into layers of at most 500 features.
`layout.export` with `"allPages":false` writes only the current PDF page; PNG and SVG always
write the current page. When the index layer is no longer in the series frame's map (it was
removed, say), the PDF holds only the current page, and the export says so. If the index layer
is still present but has no features, an all-pages PDF export is refused without writing a file
or offering a download. Add or restore index features, turn the series off, or use
`"allPages":false` to export the current page.

### Mark the page's own feature

Set [Symbols by Expression](cartography.md#symbols-by-expression) on the index layer. Use
`$id = @page_feature_id` to give the current feature a heavier outline and draw the rest in gray.
For an index layer called **Tracts**, the command is:

```text
layer.symbolBy={"layer":"Tracts","strokeWidth":"if($id = @page_feature_id, 3, 0.6)","stroke":"if($id = @page_feature_id, '#174a7e', '#9ca3af')","fill":"if($id = @page_feature_id, '#8bbce8', '#e5e7eb')"}
```

Use a style rather than a definition query: a definition query such as `$id = @page_feature_id`
leaves the layer empty in the map view, where the variables are null. Step through the pages to see the
style follow the index feature. The expression also works in a
locator frame that shows the index layer. Feature IDs are local to each layer, so use the ID
comparison on the index layer. Outside a series page the comparison never matches, and every
feature gets the gray style.

## Reports

**Publish › New Report** lists the selected layer's records page after page; the **Report** pane
previews it and sets it up.

- **Data**: pick the detail **Fields** (or **Autofill Fields**), **Group** records by up to four
  fields (each group gets a heading and its own statistics), add **Statistics** (count, sum,
  mean, minimum, maximum), a **Dynamic Picture** per record (a field holding a PNG/JPEG path relative to the saved
  project's folder, or base64 image data), **Attachments** (a field listing each record's files,
  separated by `;`; image files show when they're inside the project's folder), and a **Chart Frame**
  (records, or a field's sum, per category).
- **Report Section**: **Supplemental Pages** of text before or after the records, **New
  Template** and **Existing Template** (a page layout drawn as a report page), a **Related
  Report** appended after this one, and **Subreports** (each record's related records through a
  relationship, listed beneath it).
- The `page` options of `report.new`, `report.update` and `report.newTemplate` accept the
  layout page presets, including `slide-16x9` and `slide-4x3`. Without an explicit orientation,
  slide presets use Landscape and paper presets use Portrait. A named slide preset combined
  with an explicit Portrait request is refused.
- A where clause or the layer's selection limits the records; a sort field orders them within
  their groups.
- **Publish › Report**: **Export Report** writes a PDF, kept as vectors as a layout's is (or
  the first page as PNG); **Save As Report
  File** keeps the report, and **Report Template** its design without the data source, to start
  reports on other layers (**Publish › Import Report**).

## Presentations and notebooks

**Publish › New Presentation** starts a presentation with a title page; the **Presentation** pane
previews, edits and plays it.

- **Page**: a **Map** page shows the map view as it is now, a **Blank** page shows text on a
  coloured page, an **Image** page a picture with a caption, and a **Video** page a video file or
  URL with an optional poster picture.
- Each page has a title, speaker notes and a duration (for **Play**), and can move up or down.
- A **Map** page follows its map by name. While the project has no map of that name, the page is
  drawn over the active map; deleting the map (or the offline area that goes with it),
  importing a presentation that names it, or opening a project with such a page says which pages.
- **Publish › Output › Presentation › Export Presentation** writes an HTML slideshow (arrow
  keys, `N` for notes, `P` to play; videos play in place), a PDF (kept as vectors as a layout's
  is), or the first page as PNG.
  Video sources remain file paths or URLs, so keep them accessible beside the exported slideshow.
  **Save As Presentation File** in the same menu keeps it to import into other projects (`.rgispres`).

**Analyze › New Notebook** starts a notebook of text and command cells; **Add and Open** opens a
RustGIS (`.rgisnb`) or Jupyter (`.ipynb`) notebook. A command cell runs one command per line
(`id {json}` or `id={json}`, as in scripts) and shows each command's result beneath it, as
`name: value`. The number beside a cell that ran (**Commands [3]**) counts the notebook's runs, as in
Jupyter; an `.ipynb` file keeps it, and a project or `.rgisnb` file keeps only the numbers a cell
came with from Jupyter.
**Shift+Enter** runs the cell and goes on to the next, adding one after the last. A text cell shows
its Markdown (one longer than 20,000 characters shows its source): **Edit** or a double-click opens
it for writing, and Shift+Enter or a click elsewhere closes it. **Move Up** and **Move Down** rearrange the
cells, and **Clear Outputs** forgets every result (`notebook.moveCell` and `notebook.clearOutputs` in
scripts).
Notebooks save in either format. On the desktop, a run's tools, routes, simulations and queries are
worked out in the background first, as a script's are: the status bar shows **Run Cells** and **Cancel**, and a
cancelled run adds nothing. From the first command of any other kind, the rest holds the window until
it finishes. The Notebook pane opens beside the map, on half of the room right of the left
pane (at least 320 points where the window allows); drag its edge to give the notebook or the
map more room.
The cells of a RustGIS notebook contain RustGIS commands, not Python, even in an `.ipynb` file.
A Jupyter notebook in another language, such as Python, or one that names no language, opens with
its cells and outputs (text, results, errors and PNG images) but its code cells don't run here;
saving it as `.ipynb` keeps its kernel, metadata, cell ids and outputs, so it still opens and runs
in Jupyter. RustGIS marks the `.ipynb` files it saves with the `rustgis` language, so their command
cells run when opened again. A notebook holds up to 1,000 cells of up to 200,000 characters each;
a larger one is refused rather than opened in part. Notebooks opened from a file or an existing
project cannot run commands that read or write files or run other scripts.

For Python notebooks, **Analyze › Notebook › Open in JupyterLab** (desktop) starts JupyterLab with a
notebook that works on the open project: see [Open in JupyterLab](../python.md#open-in-jupyterlab).
