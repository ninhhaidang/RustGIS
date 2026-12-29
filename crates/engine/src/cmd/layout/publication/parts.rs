//! The parts of a publication a call can leave out or set up (#3094): `"none"`, or an object of
//! the options its element takes elsewhere.

use super::*;
use rustgis_data::raster::Crs;
use rustgis_data::raster::wkt::utm_of_code;
use rustgis_map::layout::PT_PER_MM;

/// A north arrow's: when it is drawn, and its look as `layout.update` takes it.
const NORTH_ARROW_KEYS: &[&str] = &["show", "style", "fill", "outline"];

/// The options object `v` given as `key`, without its `null`s, which leave the default; a key
/// not in `keys` is refused.
fn options(key: &str, v: &Value, keys: &[&str]) -> Result<Option<Value>, String> {
    let Some(given) = v.as_object() else { return Ok(None) };
    if let Some(other) = given.keys().find(|k| !keys.contains(&k.as_str())) {
        return Err(format!("{key} takes no \"{other}\" (it reads {})", keys.join(", ")));
    }
    let given: serde_json::Map<String, Value> = given.iter().filter(|(_, v)| !v.is_null()).map(|(k, v)| (k.clone(), v.clone())).collect();
    Ok(Some(Value::Object(given)))
}

/// The part `key` of `p`, `default` unless given: `None` for `"none"`, else `default` with what
/// `set` reads from its options.
fn part<T>(p: &Value, key: &str, keys: &[&str], default: T, set: impl FnOnce(&Value, T) -> Result<T, String>) -> Result<Option<T>, String> {
    let Some(v) = p.get(key).filter(|v| !v.is_null()) else { return Ok(Some(default)) };
    if v.as_str().is_some_and(|t| t.trim() == "none") {
        return Ok(None);
    }
    match options(key, v, keys)? {
        Some(o) => set(&o, default).map(Some),
        None => Err(format!("{key} is \"none\" or an object with any of {}", keys.join(", "))),
    }
}

/// The map frame's grid: `default` with the `"grid"` options over it, or none. A graticule given
/// no step keeps the default's, which the reference text says.
pub(super) fn publication_grid(p: &Value, default: Grid) -> Result<Option<Grid>, String> {
    let step = default.step;
    part(p, "grid", GRID_OPTION_KEYS, default, |o, base| {
        let mut grid = grid_params(o, base)?;
        // The keys only the other kind of grid reads: a graticule draws degrees, a measured grid
        // its system's units.
        let (kind, unread): (&str, &[&str]) = match grid.kind {
            GridKind::Graticule => ("a graticule", &["crs", "short", "mgrs"]),
            GridKind::Measured => ("a measured grid", &["format", "hemisphere"]),
        };
        if let Some(key) = unread.iter().find(|key| o.get(**key).is_some()) {
            return Err(format!("grid takes no \"{key}\" for {kind}"));
        }
        if grid.kind == GridKind::Graticule && grid.step <= 0.0 {
            grid.step = step;
        }
        Ok(grid)
    })
}

/// What a publication's reference says of its measured grid (#4530).
#[derive(Clone, PartialEq)]
pub(super) struct MeasuredSaid {
    /// What the line calls it, with its system when that isn't the map's.
    pub(super) name: String,
    /// What `{grid}` reads: its step, and its step across when one is given.
    pub(super) step: String,
}

/// A measured grid as a frame draws it.
pub(super) struct MeasuredDrawn {
    crs: Crs,
    /// Text that names its system and reads back as it: the answer's `"crs"`.
    code: String,
    /// It is the map's own system, taken from the map.
    own: bool,
    pub(super) step: f64,
    /// The step between northings, when the grid is given one of its own.
    step_y: Option<f64>,
}

/// What the measured grid `g` draws on a frame `fw` × `fh` mm of `map`, centred on `center` at
/// `scale`: the steps the renderer picks or widens to. `None` for a graticule, or where no grid is
/// drawn.
pub(super) fn measured_drawn(map: &Map, g: Option<&Grid>, center: Coord, scale: f64, (fw, fh): (f64, f64)) -> Option<MeasuredDrawn> {
    let g = g.filter(|g| g.kind == GridKind::Measured)?;
    let camera = rustgis_map::layout::frame_camera(map, center, scale, 0.0, 0.0);
    let view = crate::render::View { width: fw * PT_PER_MM, height: fh * PT_PER_MM, pixels_per_point: 1.0, camera, sky: false };
    let (crs, step, step_y) = crate::render::layout::measured_drawn(map, &view, g)?;
    // The map's own system is held as its definition: named by the map's code.
    let own = g.crs.is_none() && crs.epsg() == 0;
    let code = if own {
        map.projection.code()
    } else if let Some(d) = crs.custom_def() {
        // Catalog ESRI systems keep their identifier (preserving their catalog WKT on re-parse),
        // custom systems whose PROJ string diverges from their WKT keep the WKT, and plain PROJ
        // definitions keep their PROJ string.
        if d.label.starts_with("ESRI:") && Crs::parse(&d.label).ok() == Some(crs) {
            d.label.clone()
        } else if d.wkt_needed() {
            d.wkt.clone().unwrap_or_else(|| d.proj4.clone())
        } else {
            d.proj4.clone()
        }
    } else {
        crs.code()
    };
    let step_y = g.step_y.filter(|_| !g.mgrs).map(|_| step_y);
    Some(MeasuredDrawn { crs, code, own, step, step_y })
}

impl MeasuredDrawn {
    /// What the reference says of it, in `language`.
    pub(super) fn said(&self, map: &Map, g: &Grid, language: SheetLanguage, comma: bool) -> MeasuredSaid {
        let epsg = if self.crs.epsg() > 0 {
            self.crs.epsg()
        } else if self.own {
            map.own_system().map_or(0, Crs::epsg)
        } else {
            0
        };
        let utm = utm_of_code(u32::from(epsg)).is_some()
            || self.crs.custom_def().is_some_and(|d| d.proj4.split_whitespace().any(|t| t == "+proj=utm"));
        let mut name = match (g.mgrs, utm) {
            (true, _) => language.mgrs_grid,
            (false, true) => language.utm_grid,
            (false, false) => language.grid,
        }
        .to_string();
        // The line's datum is the map's, so a grid in another system names its own, whether it was
        // given or picked for the frame (a UTM zone on a Web Mercator map, MGRS's WGS 84 zone). By its
        // label: a typed definition is too long for a sheet.
        if !self.own && map.own_system() != Some(self.crs) && self.code != map.projection.code() {
            name = format!("{name} ({})", self.crs.label());
        }
        let unit = self.crs.metres_per_unit();
        let length = |v: f64| length_text(v, unit, language.units, comma);
        let step = self.step_y.map_or_else(|| length(self.step), |y| format!("{} × {}", length(self.step), length(y)));
        MeasuredSaid { name, step }
    }

    /// The answer's `"grid"`.
    pub(super) fn answer(&self) -> Value {
        let mut answer = serde_json::Map::new();
        answer.insert("type".into(), json!(GridKind::Measured.code()));
        answer.insert("crs".into(), json!(self.code));
        answer.insert("step".into(), json!(self.step));
        if let Some(y) = self.step_y {
            answer.insert("stepY".into(), json!(y));
        }
        Value::Object(answer)
    }
}

/// A measured grid's step as the reference prints it: `500 m`, `2,5 km` or `5000 ft`.
fn length_text(v: f64, metres_per_unit: f64, units: &str, comma: bool) -> String {
    let number = |v: f64| {
        let text = ((v * 1000.0).round() / 1000.0).to_string();
        if comma { text.replace('.', ",") } else { text }
    };
    if (metres_per_unit - 1.0).abs() < 1e-9 {
        if v >= 1000.0 { format!("{} km", number(v / 1000.0)) } else { format!("{} m", number(v)) }
    } else if (metres_per_unit - 0.3048).abs() < 1e-5 {
        // (Feet, international or US survey.)
        format!("{} ft", number(v))
    } else {
        format!("{} {units}", number(v))
    }
}

/// The scale bar, its text `text_pt` points unless `"scaleBar"` says otherwise, or none. Its
/// frame is set once there is one.
pub(super) fn publication_scale_bar(p: &Value, text_pt: f64) -> Result<Option<ElementKind>, String> {
    let mut default = ElementKind::scale_bar(0);
    if let ElementKind::ScaleBar { text_size, .. } = &mut default {
        *text_size = text_pt;
    }
    // Its options as `layout.update` takes them.
    let keys: Vec<&str> = SCALE_BAR_LOOK_KEYS.iter().chain(&SCALE_BAR_KEYS).copied().collect();
    part(p, "scaleBar", &keys, default, |o, base| Ok(restyle(&base, o)?.unwrap_or(base)))
}

/// When a publication draws its north arrow, and the arrow: `Some(true)` always ("always"),
/// `Some(false)` never ("none"), `None` left to the extent ("auto", the default: none at a
/// continental span, #1379). An object gives its look, with "show" for when. Its frame is set once
/// there is one.
pub(super) fn publication_north_arrow(p: &Value) -> Result<(Option<bool>, ElementKind), String> {
    let refused = || format!("northArrow is \"auto\", \"always\" or \"none\", or an object with any of {}", NORTH_ARROW_KEYS.join(", "));
    let arrow = ElementKind::north_arrow(0);
    let Some(v) = p.get("northArrow").filter(|v| !v.is_null()) else { return Ok((None, arrow)) };
    if let Some(o) = options("northArrow", v, NORTH_ARROW_KEYS)? {
        let show = match o.get("show").map(|v| v.as_str().map(str::trim)) {
            None | Some(Some("auto")) => None,
            Some(Some("always")) => Some(true),
            Some(_) => return Err("northArrow's show is \"auto\" or \"always\"; \"northArrow\": \"none\" leaves it out".into()),
        };
        let arrow = restyle(&arrow, &o)?.unwrap_or(arrow);
        return Ok((show, arrow));
    }
    match v.as_str().map(str::trim) {
        Some("auto") => Ok((None, arrow)),
        Some("always") => Ok((Some(true), arrow)),
        Some("none") => Ok((Some(false), arrow)),
        _ => Err(refused()),
    }
}

/// A legend's: its title, its columns and the layers it leaves out.
const LEGEND_KEYS: &[&str] = &["title", "columns", "exclude"];

/// What `"legend"` sets of a publication's legend; the default has no title, takes the columns the
/// placement picks and leaves out no layer but the context ones.
#[derive(Default)]
pub(super) struct PublicationLegend {
    pub(super) title: String,
    pub(super) columns: Option<usize>,
    /// The layers asked to be left out, as `map` spells them.
    pub(super) exclude: Vec<String>,
}

/// The legend of a publication of `map`, as `"legend"` sets it up, or none.
pub(super) fn publication_legend(p: &Value, map: &Map) -> Result<Option<PublicationLegend>, String> {
    part(p, "legend", LEGEND_KEYS, PublicationLegend::default(), |o, base| {
        let title = match o.get("title") {
            None => base.title,
            Some(v) => crate::cmd::within("title", "a legend's title", v.as_str().ok_or("title is text")?, 200)?,
        };
        // A blank title is none, rather than an empty line over the rows.
        let title = if title.trim().is_empty() { String::new() } else { title };
        let exclude = o.get("exclude").map(|v| excluded_layers(map, v)).transpose()?.unwrap_or_default();
        Ok(PublicationLegend { title, columns: legend_columns_param(o)?, exclude })
    })
}

impl PublicationLegend {
    /// The layers the legend leaves out: those asked, and the `context` ones, none of them among
    /// those asked. The asked ones go first, as a loaded project cuts a list past
    /// `MAX_LEGEND_EXCLUDED` at its end.
    pub(super) fn left_out(&self, context: &[String]) -> Vec<String> {
        [&self.exclude, context].concat()
    }

    /// The legend's size in each number of columns the placement tries, in mm, its text `text_pt`
    /// points, at the renderer's scale denominator `scale`, with its title when it has rows. A
    /// legend asked for some columns has that size in every one, so the placement has no other to
    /// pick. `None` when a listed layer's complete source can't be read.
    pub(super) fn sizes(
        &self,
        map: &mut Map,
        scale: f64,
        context: &[String],
        text_pt: f64,
    ) -> Option<[(f64, f64); PUBLICATION_LEGEND_COLUMNS]> {
        let sizes = self.rows_sizes(map, scale, context, text_pt)?;
        if self.title.is_empty() {
            return Some(sizes);
        }
        let title_w = crate::render::layout::legend_title_width_mm(&self.title, text_pt);
        let title_h = crate::render::layout::legend_title_mm(text_pt);
        Some(sizes.map(|(w, h)| if h > 0.0 { (w.max(title_w), h + title_h) } else { (w, h) }))
    }

    /// [`PublicationLegend::sizes`] of the rows alone, without the title.
    pub(super) fn rows_sizes(
        &self,
        map: &mut Map,
        scale: f64,
        context: &[String],
        text_pt: f64,
    ) -> Option<[(f64, f64); PUBLICATION_LEGEND_COLUMNS]> {
        use crate::render::layout::{LegendAsked, legend_size_asked_mm, legend_sizes_in_columns_mm};
        let exclude = self.left_out(context);
        let labels = Default::default();
        let sizes = match self.columns {
            None => legend_sizes_in_columns_mm(map, scale, false, false, (false, text_pt), (&exclude, &labels))?,
            Some(columns) => {
                let asked = LegendAsked {
                    all_classes: false,
                    hide_other: false,
                    show_no_data: false,
                    layer_names: true,
                    text_size: text_pt,
                    exclude: &exclude,
                    layer_order: &[],
                    column_breaks: &[],
                    one_row: false,
                    labels: &labels,
                    class_labels: &rustgis_map::layout::ClassLabels::NONE,
                    hidden_classes: &rustgis_map::layout::HiddenClasses::NONE,
                    headings: &[],
                    class_details: None,
                    patches: &rustgis_map::layout::LegendPatches::NONE,
                    show_counts: false,
                    sizes: Default::default(),
                    patch: (rustgis_map::layout::LEGEND_PATCH_WIDTH_PT, rustgis_map::layout::LEGEND_PATCH_HEIGHT_PT),
                    scaling: Default::default(),
                    font: Default::default(),
                    styles: Default::default(),
                    wrap: None,
                    ground: None,
                };
                [legend_size_asked_mm(map, scale, &asked, columns)?; PUBLICATION_LEGEND_COLUMNS]
            }
        };
        Some(sizes)
    }
}
