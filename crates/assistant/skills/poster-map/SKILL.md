---
name: poster-map
description: Make a striking, stylised map for a post, slide or wall, as an infographic or an art print. Use when asked for a "poster map", a "stylised" or "striking" map, an "infographic map" or an "art print".
---

# Poster map

Use `thematic-map` to build the layers and `print-layout` to deliver the page. Use
`search_commands` for command syntax. Give the reader one idea they can see in three
seconds.

## 1. Choose the mode

Read the brief and inspect the available layers and fields, then pick one mode and keep to
it.

- **Infographic** when the brief asks to show, compare or explain something, or asks for
  numbers. The page argues a finding: a title that states it, figures and notes inside the
  map, a chart when it compares groups.
- **Art print** when the brief asks for something beautiful, minimal, a print or a poster
  for a wall, or an atlas page. The map carries the page: a short plain or evocative title,
  at most three lines of other text plus the source line, a legend only when the map can't
  be read without one, no headline figures.
- When a brief asks for both, such as a wall poster that compares regions, make an
  infographic with the art print's restraint, unless the brief stresses a minimal print.

Either way, look for the spatial pattern worth showing, such as a cluster, a change over
time, or a difference between places, and bring in a second layer when it helps the reader
see it. Check that any comparison uses compatible areas, periods, and units. Write the title
in your own words. In an infographic, make it specific enough that a reader knows what to
look for, and use the subtitle for the measure, place, and period. Trace every figure to a
named source or a calculation from the data.

## 2. Encode the subject

- **Ground**. Choose a mood from the subject. Mid-tones drawn from it (sea green, slate,
  sand, grey-blue) often suit better than black or cream; use a hued near-black for a
  subject of night or light, and a light tone from the place or material for print. Use
  `map.basemap` with `name` `blank` and a matching `color`. Keep context quiet with thin
  boundaries and only the reference features that explain the pattern. Hide the rest with
  `layer.visibility`.
- **Colour**. Reserve an accent for the subject and a distinct second hue for a second
  variable that makes the contrast visible. For ordered values, vary lightness within a hue.
  Use a diverging ramp around a meaningful midpoint. Shade areas by a rate or density and
  use proportional symbols for counts. Show missing data as neutral grey with its own legend
  entry. Check that the faintest class reads on the ground.
- **Classed glow**. Classify a line measure with `layer.symbology` into at most six classes,
  then give each class two or three `layer.lineStrokes` using its `value` or `index`. Put a
  wide translucent halo under a narrower bright stroke and reserve a thin luminous core for
  the highest classes. Increase width and brightness with the measure. Turn on
  `layer.strokeLevels` (`on` true) and give the halos lower `level`s than the cores across
  classes so the cores stay legible at junctions.
- **Dense points**. Small bright translucent markers glow on dark ground, and `layer.blend`
  with `mode` `add` (or `screen`, softer) lightens the layer against it. The mode applies to the layer
  as a whole; `features` `add` makes overlapping markers add up, up to white, so places where many
  gather light up. When readers need how many points fall in a place, or the marks merge into a mass,
  use `layer.aggregation` and say what the bins measure.
  Hexagon and square bins shade relative to the fullest bin and print no numbers, so when
  readers need the counts, use `layer.aggregation` with `shape` `cluster` and `count` set to
  a colour, which writes each group's count, or state them in a callout. For a light ground,
  try translucent marks.
- **Texture**. Reach for `layer.fillLayers` for a texture tied to the subject, such as a
  shapeburst along coasts. Use `layer.mask` to keep an effect inside the study area.

## 3. Fill the page

1. Pick portrait for a tall subject and landscape for a wide one, within the requested
   format. Set a local projected CRS with `map.projection` where one fits the study area.
2. Build the page yourself: `layout.new` with `"template": "blank"`, the chosen `page` (or
   `width` and `height`) and always its `orientation`, which otherwise turns a tall page
   landscape. Skip `layout.publication`, whose sheet adds a reference block and a row of
   figures under the map. Set the ground colour with `layout.page` `color`, then add one
   main map frame with `layout.addFrame`. Give the frame most of the page; an art print can
   run it to the page edge.
3. Use the returned frame ID in `layout.update`. Set `center` on the subject and `scale` so
   the subject nearly reaches the frame along its limiting dimension. Start from the
   denominator N = ground span in metres ÷ usable frame span in metres (frame millimetres ÷
   1000), so a 50 km span on a 200 mm frame gives 250000. Measure the span on the ground in
   a local projected CRS; from degrees, convert first (a degree of latitude is about 111 km,
   a degree of longitude 111 km × cos latitude), and don't take Web Mercator units as ground
   metres away from the equator. Preview and refine. A smaller scale denominator zooms in.
   Nudge the centre to keep important edges and outliers visible without leaving broad
   unused bands.
4. Put what the page adds in the quiet corners the geography leaves inside the frame, not in
   a row under the map; a chart alone may take a slim band under the frame. In an
   infographic that is a compact legend and, where the finding calls for them, one or two
   verified figures with their unit or denominator and a callout beside a feature that shows
   the finding, with a short leader where it helps. In an art print it is the title, up to
   three lines of text, and a legend only if needed. On a dark ground give a legend no white
   box. Use a scale bar or north arrow where it aids reading.
5. End with one small source line. Fold into it, in a few words, any choice that changes how
   the map reads, such as a filter, class breaks or an aggregation. Leave out a
   projection-and-datum block.

## 4. Set the type

- **Title and body**. Add text with `layout.addElement`. A large title set with `bold` false
  reads lighter than a bold one. Use `sans` for an infographic; for an art print or an atlas
  page a `serif` title often suits the subject better. Give the body a regular face at a
  smaller size, and use size and spacing to establish rank. For a specific family, check
  `labels.fonts` on the rendering surface, and give the text element a `fallback` of `sans`
  or `serif` to match. Preview where the poster will be exported. Web uses Ubuntu Light for
  default sans, and native uses an installed default when available. Use modest
  `letterSpacing` and `case` set to `upper` for a short kicker only if it helps orient the
  reader.
- **Map labels**. Give each kind a consistent treatment. Set water names in italic blue and
  curve line names along clear stretches. Put area names inside their shapes and point names
  beside their marks, on the correct side of a river or boundary. Move collisions first and
  give essential labels a narrow halo in the ground colour.

## 5. Chart the comparison (infographic)

- **Layer figures**. When the finding compares a few groups or places, show it as a chart
  rather than a list of numbers: `layout.addElement` with `kind` set to `chart`, in a quiet
  corner of the frame or a slim band under it. Keep it to a few meaningful bars. Use `group`
  and `statistic` for category totals or comparisons. A chart counts the rows of the layer's
  `layer.definitionQuery`, not the frame's extent, display filters or time window, and only
  the loaded part of a streamed layer (run `layer.loadAll` first). When its figures must
  match the map, put the map's conditions in the definition query, or use verified figures.
  Colour the bars as the map does with `classes` true, or set `barColor` to the accent, with
  light ink (`color`) on dark pages. See the chart section of the layout guide for styling.
- **Figures outside layers**. For a few verified nonnegative values, draw `rectangle` bars,
  each with `fill` in the bar colour and `width` 0 (a bare rectangle is hollow and
  outlined), and `text` labels. Pick a common zero baseline and a positive scale maximum at
  least as large as the largest value. Set bar length to available length × value ÷ scale
  maximum. For columns, set `h` to that length and `y` to baseline minus `h`. Label values
  and units, placing a zero label at the baseline. Draw no rectangle for a zero value: a
  rectangle needs `w` and `h` above zero (`width` is its outline and may stay 0). Reuse the map's accent on the bar that
  supports the title.

## 6. Look, fix, look again

Use `view_map` with `layout` for the whole page and `region` for small type. Check that the
pattern the title names is visible in the map, the subject fills its frame, no chart, legend
or note covers the data, and the legend, labels, and values read at delivery size. Fix
problems and look again before delivering. Then export as `print-layout` describes.
