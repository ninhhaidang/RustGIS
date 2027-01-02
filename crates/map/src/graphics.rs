//! Graphics layers: shapes, text and pictures drawn on the map, each carrying its own style.
//!
//! A graphics layer is a layer of mixed geometry whose features keep their look in attributes
//! ([`FIELDS`]), so every graphic can differ. Text graphics are drawn by the label engine (centred
//! on their point), and dynamic text expands tokens such as `{scale}` when drawn.

use rustgis_data::{Dataset, Field, FieldType, GeometryType, Value};

use crate::layout::{MAX_LETTER_SPACING, MIN_LETTER_SPACING, TextAlign};
use crate::{Marker, Rgba, Symbol};

/// The graphic kinds.
pub const SHAPES: &[&str] =
    &["point", "text", "line", "curve", "freehand", "polygon", "lasso", "rectangle", "circle", "ellipse", "picture"];

/// The attribute fields of a graphics layer: (name, type).
pub const FIELDS: &[(&str, FieldType)] = &[
    ("kind", FieldType::Text),
    ("text", FieldType::Text),
    ("fill", FieldType::Text),
    ("outline", FieldType::Text),
    ("width", FieldType::Double),
    ("size", FieldType::Double),
    ("font_size", FieldType::Double),
    ("image", FieldType::Text),
    // Last: graphics layers made before them lack them, and read them as plain text (#516, #535).
    ("bold", FieldType::Boolean),
    ("italic", FieldType::Boolean),
    ("align", FieldType::Text),
    ("letter_spacing", FieldType::Double),
];

/// Tokens dynamic text expands: (token, description).
pub const TOKENS: &[(&str, &str)] = &[
    ("{map}", "Map name"),
    ("{scale}", "Map scale"),
    ("{timeStart}", "Time window start"),
    ("{timeEnd}", "Time window end"),
    ("{timeExtent}", "Time window extent"),
    ("{date}", "Current date"),
    ("{time}", "Current time"),
    ("{crs}", "Coordinate system"),
    ("{layers}", "Number of layers"),
    ("{center}", "Map centre"),
];

/// The dynamic text tokens that read the time slider's window.
const TIME_TOKENS: &[&str] = &["{timeStart}", "{timeEnd}", "{timeExtent}"];

/// Whether `text` uses one of the time slider's dynamic text tokens.
pub fn has_time_tokens(text: &str) -> bool {
    TIME_TOKENS.iter().any(|token| text.contains(token))
}

/// An empty graphics dataset.
pub fn dataset(name: &str) -> Dataset {
    Dataset::new(name, GeometryType::None, FIELDS.iter().map(|(n, t)| Field::new(*n, *t)).collect())
}

fn text<'a>(ds: &'a Dataset, row: usize, field: &str) -> Option<&'a str> {
    match ds.field_index(field).map(|fi| ds.value(row, fi)) {
        Some(rustgis_data::ValueRef::Text(t)) => Some(t),
        _ => None,
    }
}

fn num(ds: &Dataset, row: usize, field: &str) -> Option<f64> {
    ds.field_index(field).and_then(|fi| ds.value(row, fi).as_f64()).filter(|v| v.is_finite())
}

/// The graphic kind of a row.
pub fn kind(ds: &Dataset, row: usize) -> &str {
    text(ds, row, "kind").unwrap_or("")
}

/// The text a row shows (text graphics only).
pub fn label(ds: &Dataset, row: usize) -> Option<&str> {
    if kind(ds, row) == "text" { text(ds, row, "text").filter(|t| !t.is_empty()) } else { None }
}

/// The font sizes text is drawn at, in points: a text graphic (`graphics.add`, `graphics.edit`,
/// Add Text) and a layout's text (`layout.addElement`, `layout.update`), so the same text can
/// look the same on the map and on the page (#516).
pub const FONT_SIZE: std::ops::RangeInclusive<f64> = 2.0..=400.0;

/// The font size of a text graphic, in points.
pub fn font_size(ds: &Dataset, row: usize) -> f32 {
    num(ds, row, "font_size").unwrap_or(14.0).clamp(*FONT_SIZE.start(), *FONT_SIZE.end()) as f32
}

/// Whether a text graphic is drawn bold; false where the layer has no `bold` field (graphics
/// layers made before it).
pub fn bold(ds: &Dataset, row: usize) -> bool {
    num(ds, row, "bold").is_some_and(|v| v != 0.0)
}

/// Whether a text graphic is drawn italic (#535); false where the layer has no `italic` field.
pub fn italic(ds: &Dataset, row: usize) -> bool {
    num(ds, row, "italic").is_some_and(|v| v != 0.0)
}

/// How a text graphic's lines are aligned in their block, which stays centred on its point
/// (#535): left where the layer has no `align` field or it holds something else (typed in the
/// attribute table), as text graphics have always been laid out.
pub fn align(ds: &Dataset, row: usize) -> TextAlign {
    text(ds, row, "align").and_then(TextAlign::from_name).unwrap_or_default()
}

/// A text graphic's letter spacing in points (#535), within a layout text's range; 0 where the
/// layer has no `letter_spacing` field.
pub fn letter_spacing(ds: &Dataset, row: usize) -> f32 {
    num(ds, row, "letter_spacing").unwrap_or(0.0).clamp(MIN_LETTER_SPACING, MAX_LETTER_SPACING) as f32
}

/// The colour text graphics are drawn in when their `fill` doesn't say.
pub const TEXT_COLOR: Rgba = Rgba::rgb(0x20, 0x20, 0x20);

/// The text colour of a text graphic.
pub fn text_color(ds: &Dataset, row: usize) -> Rgba {
    text(ds, row, "fill").and_then(Rgba::from_hex).unwrap_or(TEXT_COLOR)
}

/// The symbol a graphic draws with.
pub fn symbol(ds: &Dataset, row: usize) -> Symbol {
    let fill = text(ds, row, "fill").and_then(Rgba::from_hex).unwrap_or(Rgba::new(0x4A, 0x90, 0xD9, 90));
    let stroke = text(ds, row, "outline").and_then(Rgba::from_hex).unwrap_or(Rgba::rgb(0x1F, 0x4E, 0x8C));
    let width = num(ds, row, "width").unwrap_or(1.5).clamp(0.0, 50.0) as f32;
    let size = num(ds, row, "size").unwrap_or(10.0).clamp(0.0, 200.0) as f32;
    match kind(ds, row) {
        // Text and pictures draw themselves; their geometry stays invisible.
        "text" | "picture" => {
            Symbol { fill: Rgba::new(0, 0, 0, 0), stroke: Rgba::new(0, 0, 0, 0), stroke_width: 0.0, size: 0.0, marker: Marker::Circle }
        }
        // A line's colour is its outline.
        "line" | "curve" | "freehand" => Symbol { fill: stroke, stroke, stroke_width: width, size, marker: Marker::Circle },
        _ => Symbol { fill, stroke, stroke_width: width, size, marker: Marker::Circle },
    }
}

/// One graphic with its look, as a graphics layer keeps it in a row (see [`FIELDS`]): what an
/// import adds (`project.importQgis`). `None` and the defaults leave a field empty, which draws
/// as a graphic drawn without that setting does.
#[derive(Clone, Debug, PartialEq)]
pub struct Graphic {
    /// One of [`SHAPES`].
    pub kind: &'static str,
    pub geometry: rustgis_data::Geometry,
    /// A text graphic's text.
    pub text: Option<String>,
    /// The fill; a text's colour.
    pub fill: Option<Rgba>,
    /// The outline; a line's colour.
    pub outline: Option<Rgba>,
    /// The outline's (a line's) width, in points.
    pub width: Option<f32>,
    /// A point's size, in points.
    pub size: Option<f32>,
    /// A text's font size, in points.
    pub font_size: Option<f32>,
    pub bold: bool,
    pub italic: bool,
    pub align: Option<TextAlign>,
    pub letter_spacing: f32,
    /// A picture's PNG or JPEG, base64.
    pub image: Option<String>,
}

impl Graphic {
    /// A graphic of `kind` at `geometry`, with nothing else set.
    pub fn new(kind: &'static str, geometry: rustgis_data::Geometry) -> Self {
        Graphic {
            kind,
            geometry,
            text: None,
            fill: None,
            outline: None,
            width: None,
            size: None,
            font_size: None,
            bold: false,
            italic: false,
            align: None,
            letter_spacing: 0.0,
            image: None,
        }
    }
}

/// The longest text a graphic keeps, in characters.
pub const MAX_TEXT: usize = 2000;
/// The widest outline (line), in points.
pub const MAX_WIDTH: f64 = 50.0;
/// The largest point, in points.
pub const MAX_SIZE: f64 = 200.0;

/// Whether [`push`] cuts something of `g` to fit: a text past [`MAX_TEXT`], a font size outside
/// [`FONT_SIZE`], a width or size below 0 or past [`MAX_WIDTH`] / [`MAX_SIZE`], or letter spacing outside
/// [`MIN_LETTER_SPACING`]..=[`MAX_LETTER_SPACING`].
pub fn cut(g: &Graphic) -> bool {
    let past = |v: Option<f32>, max: f64| v.is_some_and(|v| f64::from(v) > max || v < 0.0);
    g.text.as_ref().is_some_and(|t| t.chars().nth(MAX_TEXT).is_some())
        || g.font_size.is_some_and(|f| !FONT_SIZE.contains(&f64::from(f)))
        || past(g.width, MAX_WIDTH)
        || past(g.size, MAX_SIZE)
        // Not finite (a spacing past what an f32 holds): left out, so cut too.
        || !(MIN_LETTER_SPACING..=MAX_LETTER_SPACING).contains(&f64::from(g.letter_spacing))
}

/// Adds `g` to the graphics dataset `ds` as its last row, its numbers in the ranges the
/// `graphics.*` commands keep them in; a dataset made before a field gains it where `g` sets it.
pub fn push(ds: &mut Dataset, g: Graphic) {
    let text = |v: Option<String>| v.map_or(Value::Null, Value::Text);
    let hex = |c: Option<Rgba>| c.map_or(Value::Null, |c| Value::Text(c.hex()));
    let num = |v: Option<f32>, min: f64, max: f64| {
        v.filter(|v| v.is_finite()).map_or(Value::Null, |v| Value::Float(f64::from(v).clamp(min, max)))
    };
    let mut sets = vec![
        ("kind", Value::Text(g.kind.to_string())),
        ("text", text(g.text.map(|t| t.chars().take(MAX_TEXT).collect()))),
        ("fill", hex(g.fill)),
        ("outline", hex(g.outline)),
        ("width", num(g.width, 0.0, MAX_WIDTH)),
        ("size", num(g.size, 0.0, MAX_SIZE)),
        ("font_size", num(g.font_size, *FONT_SIZE.start(), *FONT_SIZE.end())),
        ("image", text(g.image)),
    ];
    if g.bold {
        sets.push(("bold", Value::Bool(true)));
    }
    if g.italic {
        sets.push(("italic", Value::Bool(true)));
    }
    if let Some(a) = g.align {
        sets.push(("align", Value::Text(a.code().into())));
    }
    if g.letter_spacing != 0.0 && g.letter_spacing.is_finite() {
        sets.push(("letter_spacing", Value::Float(f64::from(g.letter_spacing).clamp(MIN_LETTER_SPACING, MAX_LETTER_SPACING))));
    }
    let mut attrs = vec![Value::Null; ds.fields.len()];
    for (name, v) in sets {
        if matches!(v, Value::Null) {
            continue;
        }
        let ty = FIELDS.iter().find(|(n, _)| *n == name).map_or(FieldType::Text, |(_, t)| *t);
        let fi = ds.ensure_field(name, ty);
        if attrs.len() <= fi {
            attrs.resize(fi + 1, Value::Null);
        }
        if let Some(cell) = attrs.get_mut(fi) {
            *cell = v;
        }
    }
    ds.push(Some(g.geometry), attrs);
}

/// What dynamic text tokens stand for when a map is drawn.
pub struct TokenValues {
    pub map: String,
    pub scale: f64,
    pub crs: String,
    pub layers: usize,
    pub center: rustgis_geom::Coord,
    /// The time slider's `[start, end)` window, formatted as the slider shows it.
    /// Cumulative windows have an unbounded start, written as an ellipsis.
    pub time: Option<(String, String)>,
    /// The time `{date}` and `{time}` print: the computer's clock, as seconds since 1970 read in its
    /// own time zone (see [`local_now`]).
    pub now: u64,
}

impl TokenValues {
    /// The slider labels for the current window, shared by graphics and layout text.
    pub fn window_labels(map: &crate::Map) -> Option<(String, String)> {
        // A saved format can be longer than time.set allows. Keep it intact, but
        // never multiply it by every occurrence of a token on the page.
        map.time.as_ref().filter(|s| s.format.chars().nth(crate::time::MAX_FORMAT_CHARS).is_none()).map(|slider| {
            let (start, end) = slider.window();
            let start = if start.is_finite() { slider.label(start) } else { "…".to_string() };
            (start, slider.label(end))
        })
    }

    /// The values a map's dynamic text shows at `scale`, now.
    pub fn of(map: &crate::Map, scale: f64) -> Self {
        TokenValues {
            map: map.name.clone(),
            scale,
            crs: map.projection.label(),
            layers: map.layers.iter().filter(|l| !l.graphics).count(),
            center: map.center_lonlat(),
            time: Self::window_labels(map),
            now: local_now(),
        }
    }
}

/// The computer's clock now, as seconds since 1970 read in its own time zone: what `{date}` and
/// `{time}` print (#4214), as the clock on the screen shows it. In the browser, the browser's zone.
pub fn local_now() -> u64 {
    let utc = web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    wall_clock(utc, local_offset(utc))
}

/// `utc`, seconds since 1970, as a clock `offset` seconds east of UTC reads it (UTC−03:00 is
/// −10800).
pub fn wall_clock(utc: u64, offset: i32) -> u64 {
    utc.saturating_add_signed(i64::from(offset))
}

/// The computer's offset from UTC at `utc`, in seconds east, daylight saving included. chrono's
/// lookup of a moment always answers here: on Unix a zone it can't read is UTC, and the browser
/// always gives one.
#[cfg(not(windows))]
fn local_offset(utc: u64) -> i32 {
    use chrono::{Offset, TimeZone};
    i64::try_from(utc)
        .ok()
        .and_then(|s| chrono::DateTime::from_timestamp(s, 0))
        .map_or(0, |t| chrono::Local.offset_from_utc_datetime(&t.naive_utc()).fix().local_minus_utc())
}

/// The computer's offset from UTC at `utc`, in seconds east, daylight saving included. On Windows
/// chrono's lookup of a moment panics when the system can't give the zone's rules for that year,
/// so the offset is found from its lookup of wall times, which answers "none" then: UTC's, 0
/// ([`zone_unread`] says so).
#[cfg(windows)]
fn local_offset(utc: u64) -> i32 {
    windows_offset(utc).unwrap_or(0)
}

/// The computer's offset from UTC at `utc` on Windows ([`zone_offset`]): none when the system
/// can't give the zone's rules.
#[cfg(windows)]
fn windows_offset(utc: u64) -> Option<i32> {
    use chrono::TimeZone;
    zone_offset(utc, |wall| chrono::Local.offset_from_local_datetime(wall))
}

/// Whether `{date}` and `{time}` print UTC, now, because the computer's time zone can't be read
/// (#4362), for whoever draws them to say so. On Windows, when the system can't give the zone's
/// rules. On Linux, when chrono, looking for the zone as it does, finds none to read: the zone
/// `TZ` names (a tz file, or a rule such as `EST5EDT,M3.2.0,M11.1.0`), else `/etc/localtime`,
/// else the zone the system names, in the tz database. A zone named as UTC is read, as UTC is what
/// prints. On macOS and the other Unix systems the zone the system names comes from elsewhere
/// (CoreFoundation, say), and its tz database is the system's own; in the browser, and on Android
/// and iOS, it is always the zone the system gives.
///
/// The answer is kept a second on each thread, as chrono keeps the zone it read, so a draw with
/// many such texts looks at the system once rather than at each text.
pub fn zone_unread() -> bool {
    #[cfg(any(windows, target_os = "linux"))]
    {
        thread_local! {
            static LAST: std::cell::Cell<Option<(web_time::Instant, bool)>> = const { std::cell::Cell::new(None) };
        }
        let now = web_time::Instant::now();
        if let Some((at, unread)) = LAST.with(std::cell::Cell::get)
            && now.duration_since(at) < std::time::Duration::from_secs(1)
        {
            return unread;
        }
        let unread = zone_unread_now();
        LAST.with(|l| l.set(Some((now, unread))));
        unread
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        false
    }
}

/// [`zone_unread`], looked up afresh.
#[cfg(any(windows, target_os = "linux"))]
fn zone_unread_now() -> bool {
    #[cfg(windows)]
    {
        let utc = web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        windows_offset(utc).is_none()
    }
    #[cfg(target_os = "linux")]
    {
        let tz = std::env::var("TZ").ok();
        // None when the file can't be opened, as chrono then looks on; else whether it is a tz file.
        let tz_file = |path: &str| {
            let mut f = std::fs::File::open(path).ok()?;
            let mut magic = [0u8; 4];
            Some(std::io::Read::read_exact(&mut f, &mut magic).is_ok() && magic == *b"TZif")
        };
        let link = |path: &str| std::fs::read_link(path).ok()?.into_os_string().into_string().ok();
        let text = |path: &str| std::fs::read_to_string(path).ok();
        !unix_zone_read(tz.as_deref(), &tz_file, &link, &text)
    }
}

/// Where chrono looks for a zone `TZ` names by a relative path.
#[cfg(any(target_os = "linux", test))]
const ZONE_DIRECTORIES: [&str; 4] = ["/usr/share/zoneinfo", "/share/zoneinfo", "/etc/zoneinfo", "/usr/share/lib/zoneinfo"];

/// Whether chrono reads a time zone on Linux, `TZ` being `tz`: what [`zone_unread`] asks, through
/// `tz_file` (none when a path can't be opened, else whether it is a tz file), `link` (where a link points) and `text` (a file's text),
/// so a test can give them. chrono reads the zone `TZ` names (empty for UTC; `localtime` for
/// `/etc/localtime`; a path, after a `:` or not, absolute or in [`ZONE_DIRECTORIES`]; else a rule
/// such as `EST5EDT,M3.2.0,M11.1.0`), or with no `TZ` `/etc/localtime`. Of the folders, chrono
/// reads the first file it can open, a tz file or not. Failing that, the zone the
/// system names (where `/etc/localtime` links into the tz database, else `/etc/timezone`), from
/// the tz database. Failing that, UTC: read too when the zone named is UTC ([`utc_named`]).
#[cfg(any(target_os = "linux", test))]
fn unix_zone_read(
    tz: Option<&str>,
    tz_file: &dyn Fn(&str) -> Option<bool>,
    link: &dyn Fn(&str) -> Option<String>,
    text: &dyn Fn(&str) -> Option<String>,
) -> bool {
    let found = |path: &str| {
        if path.starts_with('/') {
            tz_file(path).unwrap_or(false)
        } else {
            ZONE_DIRECTORIES.iter().find_map(|d| tz_file(&format!("{d}/{path}"))).unwrap_or(false)
        }
    };
    let tz_file = |path: &str| tz_file(path).unwrap_or(false);
    let own = match tz {
        Some("") => true,
        Some("localtime") => tz_file("/etc/localtime"),
        Some(tz) => match tz.strip_prefix(':') {
            Some(path) => found(path) || utc_named(path),
            None => found(tz) || posix_rule(tz.trim_matches(|c: char| c.is_ascii_whitespace())) || utc_named(tz),
        },
        None => tz_file("/etc/localtime"),
    };
    own || {
        const LINKED: [&str; 4] = ["/usr/share/zoneinfo/", "../usr/share/zoneinfo/", "/etc/zoneinfo/", "../etc/zoneinfo/"];
        let linked = link("/etc/localtime").and_then(|l| LINKED.iter().find_map(|p| l.strip_prefix(p).map(str::to_string)));
        let named = linked.or_else(|| text("/etc/timezone").map(|t| t.trim_end().to_string()));
        // Named UTC, it prints as named only when `TZ` named no other zone.
        named.is_some_and(|n| !n.is_empty() && (tz_file(&format!("/usr/share/zoneinfo/{n}")) || (tz.is_none() && utc_named(&n))))
    }
}

/// Whether `zone` names UTC (`UTC`, `Etc/UTC`, `GMT`, `Zulu`, …): unread, it prints UTC all the
/// same, as asked.
#[cfg(any(target_os = "linux", test))]
fn utc_named(zone: &str) -> bool {
    const UTC: [&str; 10] = ["UTC", "UCT", "GMT", "GMT0", "GMT+0", "GMT-0", "Greenwich", "Universal", "Zulu", "Etc/UTC"];
    let zone = zone.trim();
    let zone = zone.strip_prefix("Etc/").filter(|z| !z.is_empty()).unwrap_or(zone);
    UTC.iter().any(|u| zone.eq_ignore_ascii_case(u))
}

/// Whether chrono reads `tz` as a POSIX `TZ` rule: a zone's name (3 to 7 letters, or letters,
/// digits, `+` and `-` in `<…>`) and its offset (hours 0 to 23); then, for a zone with summer time,
/// its name, an offset or none, and the days it starts and ends (`Jn`, `n` or `Mm.w.d`, each with
/// a `/time` or none), and nothing after: `EST5`, `<-03>3`, `CET-1CEST,M3.5.0,M10.5.0/3`. chrono
/// turns away a summer time without its days (`EST5EDT`).
#[cfg(any(target_os = "linux", test))]
fn posix_rule(tz: &str) -> bool {
    fn take<'a>(rest: &mut &'a [u8], f: impl Fn(&u8) -> bool) -> &'a [u8] {
        let (taken, after) = rest.split_at(rest.iter().take_while(|b| f(b)).count());
        *rest = after;
        taken
    }
    fn int(rest: &mut &[u8]) -> Option<u32> {
        std::str::from_utf8(take(rest, u8::is_ascii_digit)).ok()?.parse().ok()
    }
    fn tag(rest: &mut &[u8], t: u8) -> bool {
        let found = rest.first() == Some(&t);
        if found {
            *rest = &rest[1..];
        }
        found
    }
    // A zone's name: 3 to 7 letters, or as many letters, digits, `+` and `-` in `<…>`.
    fn name(rest: &mut &[u8]) -> bool {
        if tag(rest, b'<') {
            let n = take(rest, |b| *b != b'>');
            tag(rest, b'>') && (3..=7).contains(&n.len()) && n.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'+' || *b == b'-')
        } else {
            (3..=7).contains(&take(rest, u8::is_ascii_alphabetic).len())
        }
    }
    // An offset (signed) or a day's time: hours up to `max`, then :minutes and :seconds or none.
    fn hhmmss(rest: &mut &[u8], signed: bool, max: u32) -> bool {
        if signed && !tag(rest, b'+') {
            tag(rest, b'-');
        }
        let mut ok = int(rest).is_some_and(|h| h <= max);
        for _ in 0..2 {
            if !tag(rest, b':') {
                break;
            }
            ok &= int(rest).is_some_and(|m| m <= 59);
        }
        ok
    }
    // The day summer time starts or ends: `Mm.w.d`, `Jn` or `n`, then a `/time` or none.
    fn day(rest: &mut &[u8]) -> bool {
        let date = if tag(rest, b'M') {
            let m = int(rest);
            let w = if tag(rest, b'.') { int(rest) } else { None };
            let d = if tag(rest, b'.') { int(rest) } else { None };
            m.is_some_and(|m| (1..=12).contains(&m)) && w.is_some_and(|w| (1..=5).contains(&w)) && d.is_some_and(|d| d <= 6)
        } else if tag(rest, b'J') {
            int(rest).is_some_and(|j| (1..=365).contains(&j))
        } else {
            int(rest).is_some_and(|j| j <= 365)
        };
        date && (!tag(rest, b'/') || hhmmss(rest, false, 24))
    }
    let r = &mut tz.as_bytes();
    if !(name(r) && hhmmss(r, true, 23)) {
        return false;
    }
    if r.is_empty() {
        return true;
    }
    if !name(r) || (r.first().is_some_and(|b| *b != b',') && !hhmmss(r, true, 23)) {
        return false;
    }
    tag(r, b',') && day(r) && tag(r, b',') && day(r) && r.is_empty()
}

/// The offset of a zone at `utc` (seconds since 1970), in seconds east, from `zone`, its lookup
/// of a wall time: the offset `o` whose wall times `utc + o` and a second later the zone reads
/// back with `o`. The second later is for the moment of a change: chrono counts both edges of
/// the skipped or repeated wall times as either side's, so both offsets read back there, and only
/// the new one a second later. The offsets tried are the zone's at the wall times `utc` and a day
/// either side, so both sides of a change are among them. A zone that answers none of them (its
/// rules can't be read) gives none.
#[cfg(any(windows, test))]
fn zone_offset(utc: u64, zone: impl Fn(&chrono::NaiveDateTime) -> chrono::MappedLocalTime<chrono::FixedOffset>) -> Option<i32> {
    use chrono::LocalResult::{Ambiguous, Single};
    let offsets = |wall: Option<chrono::NaiveDateTime>| match wall.map(|w| zone(&w)) {
        Some(Single(o)) => vec![o.local_minus_utc()],
        Some(Ambiguous(a, b)) => vec![a.local_minus_utc(), b.local_minus_utc()],
        _ => Vec::new(),
    };
    i64::try_from(utc).ok().and_then(|s| chrono::DateTime::from_timestamp(s, 0)).and_then(|t| {
        let (t, day) = (t.naive_utc(), chrono::TimeDelta::days(1));
        let reads_back = |o: i32| {
            [0, 1].into_iter().all(|s| {
                let wall = t.checked_add_signed(chrono::TimeDelta::seconds(i64::from(o) + s));
                offsets(wall).contains(&o)
            })
        };
        [Some(t), t.checked_sub_signed(day), t.checked_add_signed(day)].into_iter().flat_map(&offsets).find(|&o| reads_back(o))
    })
}

/// Expands dynamic text tokens.
pub fn expand(text: &str, v: &TokenValues) -> String {
    if !text.contains('{') {
        return text.to_string();
    }
    let (date, time) = civil(v.now);
    // One pass, so a value containing a token (a map named "{date}") is left as it is.
    let mut out = String::with_capacity(text.len() + 16);
    let mut rest = text;
    while let Some(i) = rest.find('{') {
        out.push_str(rest.get(..i).unwrap_or(""));
        let tail = rest.get(i..).unwrap_or("");
        let token = tail.find('}').and_then(|j| tail.get(..=j)).unwrap_or("");
        let value = match token {
            "{map}" => Some(v.map.clone()),
            "{scale}" => Some(scale_ratio(v.scale)),
            "{timeStart}" => v.time.as_ref().map(|(start, _)| start.clone()),
            "{timeEnd}" => v.time.as_ref().map(|(_, end)| end.clone()),
            "{timeExtent}" => v.time.as_ref().map(|(start, end)| format!("{start} – {end}")),
            "{date}" => Some(date.clone()),
            "{time}" => Some(time.clone()),
            "{crs}" => Some(v.crs.clone()),
            "{layers}" => Some(v.layers.to_string()),
            "{center}" => Some(rustgis_geom::format_lonlat(v.center)),
            _ => None,
        };
        match value {
            Some(val) => {
                out.push_str(&val);
                rest = tail.get(token.len()..).unwrap_or("");
            }
            None => {
                out.push('{');
                rest = tail.get(1..).unwrap_or("");
            }
        }
    }
    out.push_str(rest);
    out
}

/// A scale denominator as a ratio: `1:12,345`, or `2:1` and `2.5:1` once the map is larger than
/// life.
pub fn scale_ratio(scale: f64) -> String {
    // `max` reads NaN as 0: no scale is 1:0, as `thousands` shows nothing below it.
    if scale.is_nan() || scale <= 0.0 || scale >= 1.0 {
        return format!("1:{}", thousands(scale.max(0.0)));
    }
    let times = 1.0 / scale;
    let times = if times < 10.0 { format!("{times:.1}") } else { thousands(times) };
    format!("{}:1", times.strip_suffix(".0").unwrap_or(&times))
}

/// `v` rounded, its thousands apart with commas (`6,300,000`).
pub fn thousands(v: f64) -> String {
    commas(&format!("{:.0}", v.clamp(0.0, 1e15)))
}

/// A count with its thousands apart with commas (`22,447`).
pub fn count(n: usize) -> String {
    commas(&n.to_string())
}

/// `digits`, a whole number written out, with its thousands apart with commas (`6300000` to
/// `6,300,000`).
pub fn commas(digits: &str) -> String {
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// The date of `secs` since 1970 day first, `04/12/2026`, as a layout with
/// [`day_first_date`](crate::layout::Layout::day_first_date) prints `{date}` (#3740).
pub fn day_first_date(secs: u64) -> String {
    let (y, m, d) = rustgis_data::date::civil_from_days((secs / 86_400) as i64);
    format!("{d:02}/{m:02}/{y:04}")
}

/// (YYYY-MM-DD, HH:MM) of `secs` since 1970, as a clock reads them: in UTC for a moment (the
/// history's), on the computer's clock for [`local_now`].
pub fn civil(secs: u64) -> (String, String) {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (y, m, d) = rustgis_data::date::civil_from_days(days);
    (format!("{y:04}-{m:02}-{d:02}"), format!("{:02}:{:02}", rem / 3600, rem % 3600 / 60))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_expand() {
        let v = TokenValues {
            map: "World".into(),
            scale: 25_000_000.0,
            crs: "Web Mercator".into(),
            layers: 4,
            center: rustgis_geom::Coord::new(0.0, 0.0),
            time: None,
            now: 1_760_140_800, // 2025-10-11 00:00 UTC
        };
        assert_eq!(expand("{map} at {scale}", &v), "World at 1:25,000,000");
        assert_eq!(expand("{date} {time} · {layers}", &v), "2025-10-11 00:00 · 4");
        assert_eq!(day_first_date(v.now), "11/10/2025");
        assert_eq!(expand("plain", &v), "plain");
        let named = TokenValues { map: "{date}".into(), ..v };
        assert_eq!(expand("{map} {nope} {", &named), "{date} {nope} {");
    }

    #[test]
    fn time_tokens_follow_the_slider_window_and_format() {
        let start = rustgis_data::time::parse_text("2008-07-01").unwrap();
        let end = rustgis_data::time::parse_text("2008-07-03").unwrap();
        let mut map = crate::Map::new("World");
        let mut slider = crate::time::TimeSlider::spanning(start, end);
        slider.unit = rustgis_data::time::Unit::Day;
        slider.format = "MMMM DD, YYYY".into();
        map.time = Some(slider);

        let values = TokenValues::of(&map, 1.0);
        assert_eq!(
            expand("{timeStart} | {timeEnd} | {timeExtent}", &values),
            "July 01, 2008 | July 02, 2008 | July 01, 2008 – July 02, 2008"
        );

        if let Some(slider) = map.time.as_mut() {
            slider.cumulative = true;
        }
        assert_eq!(expand("{timeStart} – {timeEnd}", &TokenValues::of(&map, 1.0)), "… – July 02, 2008");

        if let Some(slider) = map.time.as_mut() {
            slider.cumulative = false;
            slider.dates = vec![start, end];
            slider.current = (start + end) / 2.0;
        }
        assert_eq!(expand("{timeExtent}", &TokenValues::of(&map, 1.0)), "July 01, 2008 – July 03, 2008");

        map.time = None;
        assert_eq!(expand("{timeStart} | {timeEnd} | {timeExtent}", &TokenValues::of(&map, 1.0)), "{timeStart} | {timeEnd} | {timeExtent}");
    }

    #[test]
    fn the_date_and_time_are_read_on_the_computers_clock() {
        // #4214: a moment as clocks away from UTC read it, a day apart around midnight.
        let at = |utc: u64, offset: i32| {
            let v = TokenValues {
                map: String::new(),
                scale: 1.0,
                crs: String::new(),
                layers: 0,
                center: rustgis_geom::Coord::new(0.0, 0.0),
                time: None,
                now: wall_clock(utc, offset),
            };
            (expand("{date} {time}", &v), day_first_date(v.now))
        };
        // Hours and minutes: of an instant (`big_h`, `big_m`) and of an offset (`h`, `m`).
        let (big_h, big_m): (u64, u64) = (3600, 60);
        let (h, m): (i32, i32) = (3600, 60);
        let morning = 1_796_860_800 + 13 * big_h + 36 * big_m; // 2026-12-10 13:36 UTC
        assert_eq!(at(morning, 0).0, "2026-12-10 13:36");
        assert_eq!(at(morning, -3 * h).0, "2026-12-10 10:36");
        // Tokyo's morning is still the day before in UTC; UTC−03:00's late evening is the day after.
        let tokyo = 1_796_860_800 - 4 * big_h + 30 * big_m; // 2026-12-09 20:30 UTC
        assert_eq!(at(tokyo, 9 * h), ("2026-12-10 05:30".to_string(), "10/12/2026".to_string()));
        let late = 1_796_860_800 + 25 * big_h; // 2026-12-11 01:00 UTC
        assert_eq!(at(late, -3 * h), ("2026-12-10 22:00".to_string(), "10/12/2026".to_string()));
        assert_eq!(at(late, 5 * h + 45 * m).0, "2026-12-11 06:45");
        // Past either end, the clock stops there.
        assert_eq!(wall_clock(60, -3 * h), 0);
        assert_eq!(wall_clock(u64::MAX - 60, 9 * h), u64::MAX);
        // The map's own values read the computer's clock: between the clock read before and after.
        use chrono::TimeZone;
        let clock = || {
            let utc = web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).unwrap().as_secs();
            let at = chrono::Local.timestamp_opt(i64::try_from(utc).unwrap(), 0).single().unwrap();
            assert_eq!(local_offset(utc), at.offset().local_minus_utc(), "the offset at {utc}");
            wall_clock(utc, local_offset(utc))
        };
        let before = clock();
        let now = TokenValues::of(&crate::Map::new("m"), 1.0).now;
        let after = clock();
        assert!((before..=after).contains(&now), "{now}, the clock {before} to {after}");
    }

    #[test]
    fn a_zones_offset_is_found_from_its_wall_times() {
        // #4334's review: on Windows chrono's lookup of a moment panics when the zone's rules can't
        // be read, so the offset is found from its lookup of wall times. A zone `base` seconds
        // east, then each `(moment, offset)` change, read as chrono reads one on Windows
        // (`lookup_with_dst_transitions`): both edges of a change's skipped or repeated wall times
        // count as either side's.
        use chrono::{FixedOffset, MappedLocalTime, NaiveDate, NaiveDateTime};
        let zone = |base: i32, changes: Vec<(i64, i32)>| {
            move |wall: &NaiveDateTime| {
                let (w, fix) = (wall.and_utc().timestamp(), |o| FixedOffset::east_opt(o).unwrap());
                let mut before = base;
                for &(change, after) in &changes {
                    let earliest = change + i64::from(before.min(after));
                    let latest = change + i64::from(before.max(after));
                    if w < earliest {
                        return MappedLocalTime::Single(fix(before));
                    }
                    if w <= latest {
                        return match () {
                            _ if after < before => MappedLocalTime::Ambiguous(fix(before), fix(after)),
                            _ if w == earliest => MappedLocalTime::Single(fix(before)),
                            _ if w == latest => MappedLocalTime::Single(fix(after)),
                            _ => MappedLocalTime::None,
                        };
                    }
                    before = after;
                }
                MappedLocalTime::Single(fix(before))
            }
        };
        let utc = |m: u32, d: u32, h: u32, min: u32| {
            let t = NaiveDate::from_ymd_opt(2026, m, d).and_then(|d| d.and_hms_opt(h, min, 0)).unwrap();
            u64::try_from(t.and_utc().timestamp()).unwrap()
        };
        let (h, m): (i32, i32) = (3600, 60);
        // New York: −5 h, −4 h from 2026-03-08 07:00 UTC (2 am becomes 3 am), −5 h again from
        // 2026-11-01 06:00 UTC (2 am becomes 1 am, which comes twice).
        let changes = vec![(utc(3, 8, 7, 0) as i64, -4 * h), (utc(11, 1, 6, 0) as i64, -5 * h)];
        let new_york = zone(-5 * h, changes);
        assert_eq!(zone_offset(utc(3, 8, 7, 0) - 1, &new_york), Some(-5 * h));
        assert_eq!(zone_offset(utc(3, 8, 7, 0), &new_york), Some(-4 * h));
        assert_eq!(zone_offset(utc(7, 1, 12, 0), &new_york), Some(-4 * h));
        // 1:30 am twice: first in daylight time, then an hour later in standard time.
        assert_eq!(zone_offset(utc(11, 1, 5, 30), &new_york), Some(-4 * h));
        assert_eq!(zone_offset(utc(11, 1, 6, 30), &new_york), Some(-5 * h));
        // 02:30 UTC read as a wall time falls in the hour New York skips: found a day either side.
        assert_eq!(zone_offset(utc(3, 8, 2, 30), &new_york), Some(-5 * h));
        // Berlin, east of UTC: +1 h, +2 h from 2026-03-29 01:00 UTC, +1 h again from 2026-10-25
        // 01:00 UTC. At the second of each change both offsets read back; the new one is right.
        let changes = vec![(utc(3, 29, 1, 0) as i64, 2 * h), (utc(10, 25, 1, 0) as i64, h)];
        let berlin = zone(h, changes);
        assert_eq!(zone_offset(utc(3, 29, 1, 0) - 1, &berlin), Some(h));
        assert_eq!(zone_offset(utc(3, 29, 1, 0), &berlin), Some(2 * h));
        assert_eq!(zone_offset(utc(10, 25, 1, 0) - 1, &berlin), Some(2 * h));
        assert_eq!(zone_offset(utc(10, 25, 1, 0), &berlin), Some(h));
        // A zone east of UTC, by hours and minutes.
        let kathmandu = zone(5 * h + 45 * m, Vec::new());
        assert_eq!(zone_offset(utc(12, 10, 13, 36), &kathmandu), Some(5 * h + 45 * m));
        // A zone that can't be read: none, with no panic (UTC is drawn, and said: #4362).
        assert_eq!(zone_offset(utc(12, 10, 13, 36), |_: &NaiveDateTime| MappedLocalTime::None), None);
    }

    #[test]
    fn a_unix_zone_is_read_where_chrono_reads_it_and_unread_where_it_falls_back_to_utc() {
        // #4362: on Unix chrono answers UTC for a zone it can't read, and says nothing. A machine
        // whose tz files are `files`, `/etc/localtime` linking to `link`, `/etc/timezone` holding
        // `named`.
        let read = |tz: Option<&str>, files: &[&str], link: Option<&str>, named: Option<&str>| {
            // A file named with a leading `!` opens but isn't a tz file.
            let tz_file = |path: &str| {
                files.iter().find_map(|f| match f.strip_prefix('!') {
                    Some(bad) => (bad == path).then_some(false),
                    None => (*f == path).then_some(true),
                })
            };
            let link = |path: &str| (path == "/etc/localtime").then(|| link.map(str::to_string)).flatten();
            let text = |path: &str| (path == "/etc/timezone").then(|| named.map(str::to_string)).flatten();
            unix_zone_read(tz, &tz_file, &link, &text)
        };
        let berlin = "/usr/share/zoneinfo/Europe/Berlin";
        // No TZ: /etc/localtime, else the zone it links to or /etc/timezone names.
        assert!(read(None, &["/etc/localtime"], None, None));
        assert!(read(None, &[berlin], Some("/usr/share/zoneinfo/Europe/Berlin"), None));
        assert!(read(None, &[berlin], Some("../usr/share/zoneinfo/Europe/Berlin"), None));
        assert!(read(None, &[berlin], None, Some("Europe/Berlin\n")));
        // A container with no zone at all, and one naming a zone the tz database hasn't.
        assert!(!read(None, &[], None, None));
        assert!(!read(None, &[], None, Some("Europe/Berlin")));
        assert!(!read(None, &[], Some("/somewhere/else/Berlin"), None));
        // TZ: empty (UTC asked), a zone by name in any of chrono's folders, a path, a rule.
        assert!(read(Some(""), &[], None, None));
        assert!(read(Some("Europe/Berlin"), &[berlin], None, None));
        assert!(read(Some(":Europe/Berlin"), &["/etc/zoneinfo/Europe/Berlin"], None, None));
        assert!(read(Some("/opt/tz/Berlin"), &["/opt/tz/Berlin"], None, None));
        // chrono reads the first of its folders' files it can open: one that isn't a tz file
        // there hides a good one further on.
        assert!(!read(Some("Custom"), &["!/usr/share/zoneinfo/Custom", "/etc/zoneinfo/Custom"], None, None));
        assert!(read(Some("Custom"), &["/etc/zoneinfo/Custom"], None, None));
        assert!(!read(Some("/opt/tz/Berlin"), &["!/opt/tz/Berlin"], None, None));
        for rule in ["UTC0", "EST5", "<-03>3", "<+0530>-5:30", "CET-1CEST,M3.5.0,M10.5.0/3", "EST5EDT4,J60/2,300", " JST-9 "] {
            assert!(read(Some(rule), &[], None, None), "{rule}");
        }
        // `localtime` is /etc/localtime; a zone named as UTC prints UTC, read or not.
        assert!(read(Some("localtime"), &["/etc/localtime"], None, None));
        assert!(!read(Some("localtime"), &[], None, None));
        for utc in ["UTC", "Etc/UTC", ":UTC", "GMT", "Zulu", "etc/utc"] {
            assert!(read(Some(utc), &[], None, None), "{utc}");
        }
        assert!(read(None, &[], None, Some("Etc/UTC\n")));
        assert!(read(None, &[], Some("/usr/share/zoneinfo/Etc/UTC"), None));
        // A zone `TZ` names unread, and the system's named UTC but unread too: UTC, though
        // another zone was asked.
        assert!(!read(Some("Europe/Atlantis"), &[], Some("/usr/share/zoneinfo/Etc/UTC"), None));
        assert!(!read(Some("Europe/Atlantis"), &[], None, Some("Etc/UTC\n")));
        // TZ naming a zone with no tz file: chrono falls back to the system's, else UTC.
        assert!(!read(Some("Europe/Atlantis"), &[], None, None));
        assert!(!read(Some(":Europe/Berlin"), &[], None, None));
        assert!(read(Some("Europe/Atlantis"), &["/etc/localtime", berlin], Some("/usr/share/zoneinfo/Europe/Berlin"), None));
        // Not rules chrono reads: a name too short or too long, no offset, an unclosed name, an
        // hour past 23, summer time without the days it starts and ends, a day out of range,
        // something after.
        for not in [
            "ES5",
            "EST",
            "<-03",
            "5EST",
            "ABCDEFGH5",
            "EST24",
            "EST5EDT",
            "PST8PDT7",
            "CET-1CEST,M3.5.0",
            "CET-1CEST,M13.5.0,M10.5.0",
            "CET-1CEST,M3.6.0,M10.5.0",
            "CET-1CEST,J0,300",
            "CET-1CEST,M3.5.0,M10.5.0/25",
            "EST5 x",
            "Etc/UTCX",
        ] {
            assert!(!read(Some(not), &[], None, None), "{not}");
        }
    }

    #[test]
    fn scales_larger_than_life_read_as_ratios() {
        assert_eq!(scale_ratio(20.0), "1:20");
        assert_eq!(scale_ratio(1.4), "1:1");
        // Just under 1:1 (a scale set to 1, back from metres per pixel), still 1:1.
        assert_eq!(scale_ratio(0.999_999), "1:1");
        assert_eq!(scale_ratio(0.7), "1.4:1");
        assert_eq!(scale_ratio(0.5), "2:1");
        assert_eq!(scale_ratio(0.04), "25:1");
        assert_eq!(scale_ratio(0.0005), "2,000:1");
        for nothing in [0.0, -3.0, f64::NAN, f64::NEG_INFINITY] {
            assert_eq!(scale_ratio(nothing), "1:0", "{nothing}");
        }
        assert_eq!(scale_ratio(f64::INFINITY), "1:1,000,000,000,000,000");
    }
}
