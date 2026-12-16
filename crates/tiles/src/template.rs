//! Tile addresses and Web Mercator tile math.

use rustgis_geom::{Extent, MERCATOR_R};

/// Half the Web Mercator world's width, in metres.
pub const HALF_WORLD: f64 = std::f64::consts::PI * MERCATOR_R;

/// The most tiles one source draws in a view.
pub const MAX_TILES: usize = 400;

/// A tile: zoom, column (west to east) and row (north to south, as XYZ counts them).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TileId {
    pub z: u8,
    pub x: u32,
    pub y: u32,
}

impl TileId {
    /// The side of a tile at zoom `z`, in metres.
    pub fn span(z: u8) -> f64 {
        2.0 * HALF_WORLD / f64::from(1u32 << z.min(30))
    }
    /// The tile's Web Mercator extent.
    pub fn extent(self) -> Extent {
        let s = TileId::span(self.z);
        let (x0, y1) = (-HALF_WORLD + f64::from(self.x) * s, HALF_WORLD - f64::from(self.y) * s);
        Extent::new(x0, y1 - s, x0 + s, y1)
    }
    /// The tile `levels` zooms up that contains this one.
    pub fn ancestor(self, levels: u8) -> Option<TileId> {
        (levels <= self.z).then(|| TileId { z: self.z - levels, x: self.x >> levels, y: self.y >> levels })
    }
    /// The four tiles one zoom down.
    pub fn children(self) -> [TileId; 4] {
        let (z, x, y) = (self.z.saturating_add(1), self.x.saturating_mul(2), self.y.saturating_mul(2));
        [
            TileId { z, x, y },
            TileId { z, x: x.saturating_add(1), y },
            TileId { z, x, y: y.saturating_add(1) },
            TileId { z, x: x.saturating_add(1), y: y.saturating_add(1) },
        ]
    }
    /// The Bing Maps quadkey.
    pub fn quadkey(self) -> String {
        (1..=self.z)
            .rev()
            .map(|i| {
                let m = 1u32 << (i - 1);
                let d = u8::from(self.x & m != 0) + 2 * u8::from(self.y & m != 0);
                char::from(b'0' + d)
            })
            .collect()
    }
}

/// A tile in a view: which tile to fetch, and where its copy of the world puts it (`wx`, which
/// can run past the edges of the world when the view shows the world twice).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placed {
    pub id: TileId,
    /// The column in the unwrapped world (`id.x` plus a whole number of worlds).
    pub wx: i64,
}

impl Placed {
    /// The Web Mercator extent where this copy of the tile is drawn.
    pub fn extent(&self) -> Extent {
        let s = TileId::span(self.id.z);
        let x0 = -HALF_WORLD + self.wx as f64 * s;
        let y1 = HALF_WORLD - f64::from(self.id.y) * s;
        Extent::new(x0, y1 - s, x0 + s, y1)
    }
}

/// The columns (unwrapped) and rows of the tiles at zoom `z` (at most 30) over a Web Mercator
/// extent; None for an extent that isn't a number.
fn span(e: &Extent, z: u8) -> Option<(i64, i64, i64, i64)> {
    let n = 1i64 << z;
    let s = TileId::span(z);
    if !(e.min_x.is_finite() && e.max_x.is_finite() && e.min_y.is_finite() && e.max_y.is_finite()) {
        return None;
    }
    let col = |x: f64| ((x + HALF_WORLD) / s).floor().clamp(-4.0 * n as f64, 5.0 * n as f64) as i64;
    let row = |y: f64| ((HALF_WORLD - y) / s).floor().clamp(-1.0, n as f64) as i64;
    Some((col(e.min_x), col(e.max_x), row(e.max_y).max(0), row(e.min_y).min(n - 1)))
}

/// The deepest zoom up to `z` (and down to `min_z`) whose tiles over a Web Mercator extent are
/// at most [`MAX_TILES`]: a wide extent (the globe's whole-world mosaic) takes coarser tiles
/// rather than [`covering`] leaving out those farthest from its centre (#223).
pub fn fitting_zoom(e: &Extent, z: u8, min_z: u8) -> u8 {
    let mut z = z.min(30);
    while z > min_z {
        match span(e, z) {
            Some((x0, x1, y0, y1)) if (x1 - x0 + 1).max(0).saturating_mul((y1 - y0 + 1).max(0)) > MAX_TILES as i64 => z -= 1,
            _ => break,
        }
    }
    z
}

/// The tiles at zoom `z` covering a Web Mercator extent, nearest the centre first. At most
/// [`MAX_TILES`].
pub fn covering(e: &Extent, z: u8) -> Vec<Placed> {
    let z = z.min(30);
    let n = 1i64 << z;
    let Some((x0, x1, y0, y1)) = span(e, z) else { return Vec::new() };
    let mut out = Vec::new();
    if x1 < x0 || y1 < y0 || (x1 - x0 + 1).saturating_mul(y1 - y0 + 1) > MAX_TILES as i64 * 4 {
        return out;
    }
    let (cx, cy) = ((x0 + x1) as f64 / 2.0, (y0 + y1) as f64 / 2.0);
    for wx in x0..=x1 {
        for y in y0..=y1 {
            let id = TileId { z, x: wx.rem_euclid(n) as u32, y: y as u32 };
            out.push(Placed { id, wx });
        }
    }
    out.sort_by(|a, b| {
        let d = |p: &Placed| (p.wx as f64 - cx).powi(2) + (f64::from(p.id.y) - cy).powi(2);
        d(a).total_cmp(&d(b))
    });
    out.truncate(MAX_TILES);
    out
}

/// The most a raster tile's or a single picture's detail follows a HiDPI display: twice its
/// logical pixels. A 3x phone or a 300-DPI print would ask for nine times or more the tiles, and
/// the text drawn into them would come out unreadably small.
pub const MAX_DETAIL: f32 = 2.0;

static SHARP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Turns sharp raster tiles on HiDPI displays on or off (Settings › Map Tiles; on by default):
/// raster tiles and single pictures are fetched for the display's own pixels, up to
/// [`MAX_DETAIL`], rather than for its logical ones. Their text and lines come out sharp and
/// smaller, as in a HiDPI view of the service's own map.
pub fn set_sharp(on: bool) {
    SHARP.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Whether sharp raster tiles are on ([`set_sharp`]).
pub fn sharp() -> bool {
    SHARP.load(std::sync::atomic::Ordering::Relaxed)
}

/// The device pixels a raster tile's or a single picture's pixel is fetched for at `ppp` device
/// pixels a logical one: `ppp` up to [`MAX_DETAIL`] when sharp tiles are on, else 1 (a pixel a
/// logical pixel, stretched over `ppp` device pixels). A [`with_display_scale`] scope takes
/// precedence over `ppp`; helper threads carry [`scoped_detail`] with [`with_optional_detail`].
pub fn detail(ppp: f32) -> f32 {
    scoped_detail().unwrap_or_else(|| detail_with(ppp, sharp()))
}

thread_local! {
    static DISPLAY_DETAIL: std::cell::Cell<Option<f32>> = const { std::cell::Cell::new(None) };
}

/// The captured source detail on this thread, or `None` when detail follows the drawing's
/// scale and the current sharp-tiles setting. Workers carry this value, not the display scale.
pub fn scoped_detail() -> Option<f32> {
    DISPLAY_DETAIL.with(|detail| detail.get())
}

/// Draws with tile detail chosen for the display, independently of the resolution of a preview
/// or reprojection mosaic (#3750). Captures the sharp-tiles setting once so a setting change
/// cannot mix source levels within a frame. Scoped to this thread and restored on return or
/// unwind; workers carry [`scoped_detail`] with [`with_optional_detail`]. Without a scope,
/// [`detail`] uses the drawing's scale and current setting.
/// A nonpositive or nonfinite scale temporarily uses the drawing's own scale, even inside
/// another display-scale scope.
pub fn with_display_scale<R>(ppp: f32, draw: impl FnOnce() -> R) -> R {
    let detail = (ppp.is_finite() && ppp > 0.0).then(|| detail_with(ppp, sharp()));
    with_optional_detail(detail, draw)
}

/// Enters a captured source-detail scope on this thread, including on a worker. `None` uses
/// the drawing's scale and current setting. A valid detail is clamped to [1, `MAX_DETAIL`];
/// nonfinite or nonpositive values behave as `None`. Restores the previous scope on return or unwind.
pub fn with_optional_detail<R>(detail: Option<f32>, draw: impl FnOnce() -> R) -> R {
    struct Restore(Option<f32>);
    impl Drop for Restore {
        fn drop(&mut self) {
            DISPLAY_DETAIL.with(|detail| detail.set(self.0));
        }
    }
    let detail = detail.filter(|d| d.is_finite() && *d > 0.0).map(|d| d.clamp(1.0, MAX_DETAIL));
    let _restore = Restore(DISPLAY_DETAIL.with(|held| held.replace(detail)));
    draw()
}

/// [`detail`] with the setting given.
pub fn detail_with(ppp: f32, sharp: bool) -> f32 {
    if sharp && ppp.is_finite() { ppp.clamp(1.0, MAX_DETAIL) } else { 1.0 }
}

/// The zoom level whose `tile_size`-pixel tiles best match `m_per_px` metres per pixel, rounded
/// to the sharper level a little before halfway. Never below 0 or above `max`.
pub fn zoom_for(m_per_px: f64, tile_size: u32, max: u8) -> u8 {
    let z = (2.0 * HALF_WORLD / (f64::from(tile_size.max(1)) * m_per_px)).log2();
    if !z.is_finite() {
        return 0;
    }
    (z + 0.4).floor().clamp(0.0, f64::from(max)) as u8
}

/// The MapLibre zoom (512-pixel world at zoom 0) at `m_per_px` metres per logical pixel.
pub fn style_zoom(m_per_px: f64) -> f32 {
    let z = (2.0 * HALF_WORLD / (512.0 * m_per_px)).log2();
    if z.is_finite() { z.clamp(0.0, 24.0) as f32 } else { 0.0 }
}

/// Whether a raster address has no placeholder in it (before any `#`): it names a TileJSON
/// document, not a tile template (that has `{z}`, a WMS its `{bbox-epsg-3857}`).
pub fn is_tilejson(url: &str) -> bool {
    !url.split('#').next().unwrap_or_default().contains('{')
}

/// Recognises XYZ coordinates or a quadkey in the path or query, not in the fragment.
/// The root tile has an empty quadkey, so sample the first child for those templates.
pub fn xyz_sample_zoom(template: &str) -> Option<u8> {
    let template = template.split('#').next().unwrap_or_default();
    if template.contains("{q}") || template.contains("{quadkey}") {
        Some(1)
    } else if (template.contains("{z}") || template.contains("{zoom}"))
        && template.contains("{x}")
        && (template.contains("{y}") || template.contains("{-y}"))
    {
        Some(0)
    } else {
        None
    }
}

/// A tile template whose percent-encoded braces (`%7Bz%7D` → `{z}`) were decoded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedTemplate {
    /// The address with accepted percent-encoded placeholders decoded; the rest of the address
    /// (including query parameters such as `?key=a%2Bb` and any `#fragment`) is unchanged.
    pub url: String,
    /// Distinct accepted placeholder names decoded, in order of first appearance.
    pub placeholders: Vec<&'static str>,
}

impl DecodedTemplate {
    /// Short factual notice naming the layer or connection and the decoded placeholders, e.g.
    /// `'OSM': read %7Bz%7D/%7Bx%7D/%7By%7D in the address as {z}/{x}/{y}`.
    pub fn notice(&self, name: &str) -> String {
        let encoded = self.placeholders.iter().map(|p| format!("%7B{p}%7D")).collect::<Vec<_>>().join("/");
        let decoded = self.placeholders.iter().map(|p| format!("{{{p}}}")).collect::<Vec<_>>().join("/");
        format!("'{name}': read {encoded} in the address as {decoded}")
    }
}

/// Whether `token` (the text inside `{…}`) is a tile template placeholder [`expand`] accepts:
/// `(locates_tile, notice_label)`. Only templates that decode at least one tile-locating
/// placeholder (`{z}`, `{zoom}`, `{x}`, `{y}`, `{-y}`, `{q}`, `{quadkey}`, `{bbox-epsg-3857}`)
/// are rewritten; auxiliary placeholders (`{s}`, `{width}`, `{height}`, `{r}`, `{ratio}`,
/// `{switch:…}`) are then decoded alongside them.
fn accepted_placeholder(token: &str) -> Option<(bool, &'static str)> {
    match token {
        "z" => Some((true, "z")),
        "zoom" => Some((true, "zoom")),
        "x" => Some((true, "x")),
        "y" => Some((true, "y")),
        "-y" => Some((true, "-y")),
        "q" => Some((true, "q")),
        "quadkey" => Some((true, "quadkey")),
        "bbox-epsg-3857" => Some((true, "bbox-epsg-3857")),
        "s" => Some((false, "s")),
        "width" => Some((false, "width")),
        "height" => Some((false, "height")),
        "r" => Some((false, "r")),
        "ratio" => Some((false, "ratio")),
        _ => token
            .strip_prefix("switch:")
            .filter(|opts| {
                !opts.is_empty()
                    && opts.len() <= 256
                    && !opts.chars().any(|c| matches!(c, '{' | '}') || c.is_control() || c.is_whitespace())
            })
            .map(|_| (false, "switch:…")),
    }
}

/// Decodes percent-encoded tile placeholders (`%7Bz%7D` → `{z}`, case-insensitive hex) in `url`
/// when the address (before any `#fragment`) has no literal `{` and decoding yields at least one
/// tile-locating placeholder [`expand`] accepts. Only the braces and any encoded text inside an
/// accepted placeholder are decoded; the rest of the address (such as `?key=a%2Bb`) stays as
/// written.
pub fn decode_placeholders(url: &str) -> Option<DecodedTemplate> {
    let (base, fragment) = match url.find('#') {
        Some(i) => (url.get(..i).unwrap_or(url), url.get(i..).unwrap_or_default()),
        None => (url, ""),
    };
    if base.contains('{') {
        return None;
    }
    let bytes = base.as_bytes();
    let is_open = |i: usize| matches!(bytes.get(i..i + 3), Some([b'%', b'7', b'b' | b'B']));
    let is_close = |i: usize| matches!(bytes.get(i..i + 3), Some([b'%', b'7', b'd' | b'D']));
    if !bytes.windows(3).any(|w| matches!(w, [b'%', b'7', b'b' | b'B'])) {
        return None;
    }
    let mut out = String::with_capacity(url.len());
    let mut placeholders: Vec<&'static str> = Vec::new();
    let mut has_primary = false;
    let mut cursor = 0;
    while cursor < bytes.len() {
        let Some(rel) = (cursor..bytes.len().saturating_sub(2)).find(|&i| is_open(i)) else {
            out.push_str(base.get(cursor..).unwrap_or_default());
            break;
        };
        out.push_str(base.get(cursor..rel).unwrap_or_default());
        let mut scan = rel + 3;
        let mut matched = false;
        while scan + 3 <= bytes.len() {
            if is_open(scan) {
                // An unclosed `%7B` before another `%7B`: keep the first verbatim and retry at the next.
                out.push_str(base.get(rel..scan).unwrap_or_default());
                cursor = scan;
                matched = true;
                break;
            }
            if is_close(scan) {
                let raw_inner = base.get(rel + 3..scan).unwrap_or_default();
                let decoded_inner = if raw_inner.len() <= 1024 {
                    if raw_inner.contains('%') {
                        Some(rustgis_data::address::percent_decode(raw_inner))
                    } else {
                        Some(raw_inner.to_string())
                    }
                } else {
                    None
                };
                if let Some(inner) = decoded_inner
                    && let Some((primary, label)) = accepted_placeholder(&inner)
                {
                    has_primary |= primary;
                    out.push('{');
                    out.push_str(&inner);
                    out.push('}');
                    if !placeholders.contains(&label) {
                        placeholders.push(label);
                    }
                } else {
                    out.push_str(base.get(rel..scan + 3).unwrap_or_default());
                }
                cursor = scan + 3;
                matched = true;
                break;
            }
            scan += 1;
        }
        if !matched {
            out.push_str(base.get(rel..).unwrap_or_default());
            break;
        }
    }
    if !has_primary {
        return None;
    }
    out.push_str(fragment);
    Some(DecodedTemplate { url: out, placeholders })
}

/// TMS rows in the requested address, leaving explicit `{-y}` and the map tile in a warp
/// fragment alone (#769). Drawing and export then expand the template as XYZ.
pub(crate) fn tms_rows(url: &str) -> String {
    let mark = rustgis_data::ogc::warp::MARK;
    match url.split_once(mark) {
        Some((base, layout)) => format!("{}{mark}{layout}", base.replace("{y}", "{-y}")),
        None => url.replace("{y}", "{-y}"),
    }
}

/// Fills in a tile address template: `{z}`, `{x}`, `{y}`, `{-y}` (rows from the south), `{s}`
/// (one of `subdomains`, chosen by the tile), `{switch:a,b,c}`, `{q}`/`{quadkey}`,
/// `{bbox-epsg-3857}` (a WMS box), `{width}`/`{height}`, `{r}` (dropped) and `{ratio}` (1).
/// `tms` makes `{y}` count from the south too.
pub fn expand(template: &str, t: TileId, tile_size: u32, tms: bool, subdomains: &[String]) -> String {
    let n = 1u64 << t.z.min(30);
    let flipped = n.saturating_sub(1).saturating_sub(u64::from(t.y));
    let (y, neg_y) = if tms { (flipped, u64::from(t.y)) } else { (u64::from(t.y), flipped) };
    // A chosen host or switch value that carries a URL delimiter would move the split between the
    // authority and the rest of the address (a subdomain of `192.168.1.5/x?` reaches another host),
    // so the delimiters are percent-encoded where the value goes in.
    let pick = |opts: &[&str], authority: bool| -> String {
        if opts.is_empty() {
            return String::new();
        }
        let i = (u64::from(t.x) + u64::from(t.y)) as usize % opts.len();
        let value = opts.get(i).copied().unwrap_or_default();
        if authority { value.replace('/', "%2F").replace('?', "%3F").replace('#', "%23").replace('@', "%40") } else { value.to_string() }
    };
    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(rest.get(..open).unwrap_or_default());
        let after = rest.get(open + 1..).unwrap_or_default();
        let Some(close) = after.find('}') else {
            out.push_str(rest.get(open..).unwrap_or_default());
            rest = "";
            break;
        };
        let token = after.get(..close).unwrap_or_default();
        let authority = out.split_once("://").is_some_and(|(_, rest)| !rest.contains(['/', '?', '#']));
        let value = match token {
            "z" | "zoom" => Some(t.z.to_string()),
            "x" => Some(t.x.to_string()),
            "y" => Some(y.to_string()),
            "-y" => Some(neg_y.to_string()),
            "q" | "quadkey" => Some(t.quadkey()),
            "s" => {
                let subs: Vec<&str> =
                    if subdomains.is_empty() { vec!["a", "b", "c"] } else { subdomains.iter().map(String::as_str).collect() };
                Some(pick(&subs, authority))
            }
            "bbox-epsg-3857" => {
                let e = t.extent();
                Some(format!("{:.3},{:.3},{:.3},{:.3}", e.min_x, e.min_y, e.max_x, e.max_y))
            }
            "width" | "height" => Some(tile_size.to_string()),
            "r" => Some(String::new()),
            "ratio" => Some("1".into()),
            _ => token.strip_prefix("switch:").map(|opts| pick(&opts.split(',').map(str::trim).collect::<Vec<_>>(), authority)),
        };
        match value {
            Some(v) => out.push_str(&v),
            // Not a placeholder this knows: kept as it is.
            None => out.push_str(rest.get(open..open + close + 2).unwrap_or_default()),
        }
        rest = after.get(close + 1..).unwrap_or_default();
    }
    out.push_str(rest);
    if crate::cache::ceiling_for(template) == crate::address::Reach::Public
        && crate::cache::ceiling_for(&out) != crate::address::Reach::Public
    {
        crate::cache::restrict_to_public(&out);
    }
    out
}

/// Resolves `href` against the document at `base` (for addresses inside a style or TileJSON).
/// An invalid bound base stays refused by request validation rather than resolving anonymously.
pub fn join(base: &str, href: &str) -> String {
    let (plain_base, anonymous_base) = crate::s3::split_anonymous(base);
    let (plain_href, anonymous_href) = crate::s3::split_anonymous(href);
    if anonymous_base || anonymous_href {
        if crate::s3::split_anonymous(plain_base).1 {
            return base.to_string();
        }
        if crate::s3::split_anonymous(plain_href).1 {
            return href.to_string();
        }
        // An anonymous child narrows authority, including when its parent chose an account.
        let base = crate::logins::inner(rustgis_data::s3_address::inner(plain_base));
        return crate::s3::anonymous(&join(base, plain_href));
    }
    // Only the supplying document's base carries authority. A link may name a resource,
    // but neither a service-login nor an S3 selector in it can choose an account.
    let href = match rustgis_data::login_address::parse(href) {
        Ok(Some(bound)) => bound.url,
        Err(_) => return href.to_string(),
        Ok(None) => href,
    };
    let href = match rustgis_data::s3_address::parse(href) {
        Ok(Some(bound)) => bound.url,
        Err(_) => return href.to_string(),
        Ok(None) => href,
    };
    match rustgis_data::s3_address::parse(base) {
        Ok(Some(bound)) => {
            let joined = join(bound.url, href);
            return crate::address::inherit(base, &joined).unwrap_or_else(|_| {
                // As for bound service logins, keep the actual derived address even when
                // it exceeds the parser's limit. Request validation then refuses it; never
                // substitute the parent document or drop the selected account.
                format!("{}{}:{}:{}:{joined}", rustgis_data::s3_address::PREFIX, bound.binding, bound.endpoint.len(), bound.endpoint)
            });
        }
        Err(_) => return base.to_string(),
        Ok(None) => {}
    }
    match rustgis_data::login_address::parse(base) {
        Ok(Some(bound)) => return crate::logins::inherit(base, &join(bound.url, href)),
        Err(_) => return base.to_string(),
        Ok(None) => {}
    }
    // URL-like text in the query or fragment is data, not an absolute reference.
    let (href_path, tail) = match href.find(['?', '#']) {
        Some(i) => (href.get(..i).unwrap_or(href), href.get(i..).unwrap_or("")),
        None => (href, ""),
    };
    if href_path.contains("://") {
        return href.to_string();
    }
    let Some((scheme, rest)) = base.split_once("://") else { return href.to_string() };
    let host_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let host = rest.get(..host_end).unwrap_or(rest);
    if let Some(path) = href.strip_prefix("//") {
        return format!("{scheme}://{path}");
    }
    if href.starts_with('/') {
        return format!("{scheme}://{host}{}{tail}", remove_dots(href_path));
    }
    let path = rest.get(host_end..).unwrap_or("").split(['?', '#']).next().unwrap_or("");
    if href_path.is_empty() {
        // RFC 3986 §5.2.2: an empty reference path keeps the document, and keeps its
        // query only when the reference supplies none. A base fragment is never inherited.
        let query = if href.starts_with('?') {
            ""
        } else {
            rest.split('#').next().and_then(|r| r.find('?').and_then(|i| r.get(i..))).unwrap_or("")
        };
        return format!("{scheme}://{host}{path}{query}{tail}");
    }
    let dir = path.rfind('/').map_or("/", |i| path.get(..=i).unwrap_or("/"));
    format!("{scheme}://{host}{}{tail}", remove_dots(&format!("{dir}{href_path}")))
}

/// A path with its `.` and `..` segments resolved (never above the root).
fn remove_dots(path: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    let segments: Vec<&str> = path.split('/').collect();
    let last = segments.len().saturating_sub(1);
    for (i, seg) in segments.iter().enumerate() {
        match *seg {
            "." => {}
            ".." => {
                // The root's empty segment stays.
                if out.len() > 1 {
                    out.pop();
                }
            }
            s => out.push(s),
        }
        // A path ending in `.` or `..` names a directory.
        if i == last && matches!(*seg, "." | "..") {
            out.push("");
        }
    }
    out.join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A raster address with no placeholder names a TileJSON document; a template, a WMS and
    /// a box address don't, and a `{` only in the fragment doesn't make one a template.
    #[test]
    fn an_address_without_placeholders_is_a_tilejson() {
        for tilejson in ["https://x/tilejson.json?assets=a%7Cb&n=1", "https://x/t.json#{z}", "https://x/mosaic"] {
            assert!(is_tilejson(tilejson), "{tilejson}");
        }
        for template in [
            "https://x/{z}/{x}/{y}.png",
            "https://x/wms?BBOX={bbox-epsg-3857}&WIDTH=256&HEIGHT=256",
            "https://x/{q}.jpg#crs=3857",
            "https://{s}.x/a.png",
        ] {
            assert!(!is_tilejson(template), "{template}");
        }
    }

    /// Empty-path references keep the document path and inherit only an absent query.
    #[test]
    fn empty_path_links_keep_the_bound_document_path() {
        let url = "https://s3.example/dir/style.json?old=1#old";
        for base in [
            url.to_string(),
            rustgis_data::s3_address::bind("0123456789abcdef", "https://s3.example", url).unwrap(),
            rustgis_data::login_address::bind("0123456789abcdef", "https://s3.example", url).unwrap(),
            crate::s3::anonymous(url),
        ] {
            for (href, expected) in [
                ("?f=json", "https://s3.example/dir/style.json?f=json"),
                ("?next=https://other.example/tiles", "https://s3.example/dir/style.json?next=https://other.example/tiles"),
                ("#https://other.example/tiles", "https://s3.example/dir/style.json?old=1#https://other.example/tiles"),
                ("#new", "https://s3.example/dir/style.json?old=1#new"),
                ("", "https://s3.example/dir/style.json?old=1"),
                ("?", "https://s3.example/dir/style.json?"),
                ("#", "https://s3.example/dir/style.json?old=1#"),
            ] {
                let joined = join(&base, href);
                let expected = if let Some(bound) = rustgis_data::s3_address::parse(&base).unwrap() {
                    rustgis_data::s3_address::bind(bound.binding, bound.endpoint, expected).unwrap()
                } else if let Some(bound) = rustgis_data::login_address::parse(&base).unwrap() {
                    rustgis_data::login_address::bind(bound.binding, bound.origin, expected).unwrap()
                } else if crate::s3::split_anonymous(&base).1 {
                    crate::s3::anonymous(expected)
                } else {
                    expected.to_string()
                };
                assert_eq!(joined, expected, "reference {href:?} keeps the document's authority wrapper");
            }
        }
    }

    #[test]
    fn derived_links_keep_only_the_document_binding() {
        let base = rustgis_data::login_address::bind("0123456789abcdef", "https://a.test", "https://a.test/style.json").unwrap();
        for href in ["tiles/{z}/{x}/{y}.pbf", "/sprite", "https://A.test:443/info"] {
            let next = join(&base, href);
            assert_eq!(rustgis_data::login_address::parse(&next).unwrap().unwrap().binding, "0123456789abcdef");
        }
        for href in ["http://a.test/tile", "https://a.test:444/tile", "https://other.test/tile"] {
            assert_eq!(join(&base, href), href);
        }
        let supplied = rustgis_data::login_address::bind("fedcba9876543210", "https://a.test", "https://a.test/tile").unwrap();
        assert_eq!(join("https://a.test/style.json", &supplied), "https://a.test/tile");
        assert_eq!(rustgis_data::login_address::parse(&join(&base, &supplied)).unwrap().unwrap().binding, "0123456789abcdef");
        assert_eq!(join("rustgis-login:broken", "/tile"), "rustgis-login:broken");
    }

    /// A document may name a resource, but cannot choose another saved S3 account for it.
    #[test]
    fn document_s3_selectors_do_not_choose_an_account() {
        let endpoint = "https://s3-links.example";
        let base = rustgis_data::s3_address::bind("0123456789abcdef", endpoint, &format!("{endpoint}/bucket/style.json")).unwrap();
        for url in [format!("{endpoint}/bucket/tile"), "https://other.example/tile".into()] {
            let supplied = rustgis_data::s3_address::bind("fedcba9876543210", endpoint, &url).unwrap();
            assert_eq!(join("https://public.example/style.json", &supplied), url, "the supplied selector is removed");
            let joined = join(&base, &supplied);
            let selected = rustgis_data::s3_address::parse(&joined).unwrap();
            if url.starts_with(endpoint) {
                assert_eq!(selected.unwrap().binding, "0123456789abcdef", "only the document's own account is inherited");
            } else {
                assert!(selected.is_none(), "a different server has no inherited account");
            }
        }
        for malformed in ["rustgis-s3:broken", "rustgis-login:broken"] {
            let joined = join(&base, malformed);
            assert_eq!(joined, malformed, "malformed selectors remain refused, not relative paths");
            assert!(crate::address::check(&joined, None).is_err());
        }
    }

    #[test]
    fn joins_relative_addresses() {
        let base = "https://x.org/a/b/styles/root.json";
        assert_eq!(join(base, "../../"), "https://x.org/a/");
        assert_eq!(join(base, "../sprites/sprite"), "https://x.org/a/b/sprites/sprite");
        assert_eq!(join(base, "./tile/{z}/{y}/{x}.pbf?f=1"), "https://x.org/a/b/styles/tile/{z}/{y}/{x}.pbf?f=1");
        assert_eq!(join(base, "../../../../../x"), "https://x.org/x", "never above the root");
        assert_eq!(join(base, "/root/./y"), "https://x.org/root/y");
        assert_eq!(
            join("https://x.org/a/VectorTileServer/?f=json", "tile/{z}/{y}/{x}.pbf"),
            "https://x.org/a/VectorTileServer/tile/{z}/{y}/{x}.pbf"
        );
    }

    #[test]
    fn expands_templates() {
        let t = TileId { z: 3, x: 5, y: 2 };
        assert_eq!(expand("https://tile.example.com/{z}/{x}/{y}.png", t, 256, false, &[]), "https://tile.example.com/3/5/2.png");
        assert_eq!(expand("https://x/{z}/{x}/{-y}.png", t, 256, false, &[]), "https://x/3/5/5.png");
        assert_eq!(expand("https://x/{z}/{x}/{y}.png", t, 256, true, &[]), "https://x/3/5/5.png");
        assert_eq!(expand("https://{s}.x/{z}", t, 256, false, &[]), "https://b.x/3");
        assert_eq!(expand("https://{s}.x/{z}", t, 256, false, &["1".into(), "2".into(), "3".into(), "4".into()]), "https://4.x/3");
        assert_eq!(expand("https://{switch:mt0,mt1}.x/{z}", t, 256, false, &[]), "https://mt1.x/3");
        assert_eq!(expand("https://x/{q}?k={api_key}&{", t, 256, false, &[]), "https://x/121?k={api_key}&{");
        assert_eq!(TileId { z: 3, x: 3, y: 5 }.quadkey(), "213");
        let wms = expand("https://x/wms?BBOX={bbox-epsg-3857}&WIDTH={width}", TileId { z: 0, x: 0, y: 0 }, 256, false, &[]);
        assert_eq!(wms, "https://x/wms?BBOX=-20037508.343,-20037508.343,20037508.343,20037508.343&WIDTH=256");
        assert_eq!(expand("https://x/{z}/{x}/{y}{r}.png", t, 256, false, &[]), "https://x/3/5/2.png");
    }

    /// A subdomain value with a delimiter stays in the host it was given for (#2055).
    #[test]
    fn a_subdomain_value_cannot_move_the_host_split() {
        let t = TileId { z: 3, x: 5, y: 2 };
        let hostile = ["192.168.1.5/x?".to_string()];
        assert_eq!(
            expand("https://{s}.tiles.example/{z}/{x}/{y}.png", t, 256, false, &hostile),
            "https://192.168.1.5%2Fx%3F.tiles.example/3/5/2.png"
        );
        assert_eq!(expand("https://{switch:x,a@b}.x/{z}", t, 256, false, &[]), "https://a%40b.x/3", "a switch value is encoded too");
    }

    #[test]
    fn wide_extents_take_coarser_tiles() {
        let world = Extent::new(-HALF_WORLD, -HALF_WORLD, HALF_WORLD, HALF_WORLD);
        // 16 × 16 tiles fit; 32 × 32 don't.
        assert_eq!(fitting_zoom(&world, 8, 0), 4);
        assert!(covering(&world, fitting_zoom(&world, 8, 0)).len() <= MAX_TILES);
        // Not below the source's least zoom, and a small extent keeps its zoom.
        assert_eq!(fitting_zoom(&world, 8, 6), 6);
        assert_eq!(fitting_zoom(&Extent::new(0.0, 0.0, 1e5, 1e5), 12, 0), 12);
        assert_eq!(fitting_zoom(&Extent::new(f64::NAN, 0.0, 1.0, 1.0), 12, 0), 12);
    }

    #[test]
    fn covers_views() {
        let all = covering(&Extent::new(-HALF_WORLD, -HALF_WORLD, HALF_WORLD - 1.0, HALF_WORLD), 1);
        assert_eq!(all.len(), 4);
        // Past the antimeridian, the tiles wrap.
        let wrapped = covering(&Extent::new(HALF_WORLD + 1.0, 1.0, HALF_WORLD + 2.0, 2.0), 1);
        assert_eq!(wrapped.len(), 1);
        assert_eq!((wrapped[0].id.x, wrapped[0].wx), (0, 2));
        assert!(covering(&Extent::new(f64::NAN, 0.0, 1.0, 1.0), 3).is_empty());
        assert!(covering(&Extent::new(-HALF_WORLD, -HALF_WORLD, HALF_WORLD, HALF_WORLD), 30).is_empty());
        assert!(covering(&Extent::new(0.0, 0.0, 1e6, 1e6), 12).len() <= MAX_TILES);
    }

    #[test]
    fn zooms() {
        assert_eq!(zoom_for(156_543.03, 256, 22), 0);
        assert_eq!(zoom_for(156_543.03 / 1024.0, 256, 22), 10);
        assert_eq!(zoom_for(156_543.03 / 1024.0, 512, 22), 9);
        assert_eq!(zoom_for(0.001, 256, 19), 19);
        assert_eq!(zoom_for(f64::NAN, 256, 19), 0);
        // On a 2x display a sharp view takes the next zoom; a 3x one no further (#2390).
        let logical = 156_543.03 / 1024.0;
        assert_eq!(zoom_for(logical / f64::from(detail_with(2.0, true)), 256, 22), 11);
        assert_eq!(zoom_for(logical / f64::from(detail_with(3.0, true)), 256, 22), 11);
        assert_eq!(zoom_for(logical / f64::from(detail_with(2.0, false)), 256, 22), 10);
        assert_eq!(detail_with(0.5, true), 1.0, "never coarser than a logical pixel");
        assert_eq!(detail_with(f32::NAN, true), 1.0);
        assert!((style_zoom(78_271.517) - 0.0).abs() < 1e-3);
        let e = TileId { z: 1, x: 1, y: 0 }.extent();
        assert!((e.min_x - 0.0).abs() < 1e-6 && (e.max_y - HALF_WORLD).abs() < 1e-6);
    }

    #[test]
    fn joins() {
        assert_eq!(join("https://a.com/styles/x/style.json?k=1", "tiles.json"), "https://a.com/styles/x/tiles.json");
        assert_eq!(join("https://a.com/styles/x", "/planet"), "https://a.com/planet");
        assert_eq!(join("https://a.com/x", "//b.com/y"), "https://b.com/y");
        assert_eq!(join("https://a.com/x", "https://c.com/z"), "https://c.com/z");
        assert_eq!(join("https://a.com/x", "tiles.json?next=https://b.com"), "https://a.com/tiles.json?next=https://b.com");
        assert_eq!(join("https://a.com/x", "/tiles.json#https://b.com"), "https://a.com/tiles.json#https://b.com");
        assert_eq!(join("https://tiles.example?token=x", "/tile/0"), "https://tiles.example/tile/0");
        assert_eq!(join("https://tiles.example#view", "tile/0"), "https://tiles.example/tile/0");
    }

    #[test]
    fn direct_anonymous_sources_keep_one_marker() {
        let anonymous = crate::s3::anonymous("https://tiles.example/{z}/{x}/{y}");
        assert_eq!(join(&anonymous, &anonymous), anonymous);
        assert_eq!(join("https://tiles.example/style.json", &anonymous), anonymous);
        assert_eq!(join(&anonymous, "tile/0"), crate::s3::anonymous("https://tiles.example/{z}/{x}/tile/0"));
        let malformed_child = crate::s3::anonymous(&anonymous);
        let joined = join(&crate::s3::anonymous("https://tiles.example/style.json"), &malformed_child);
        assert!(crate::address::check(&joined, None).is_err(), "a malformed child was replaced with {joined}");
        assert_eq!(joined, malformed_child);
        let malformed_base = crate::s3::anonymous(&crate::s3::anonymous("https://tiles.example/style.json"));
        assert!(crate::address::check(&join(&malformed_base, "tile/0"), None).is_err());
    }
    #[test]
    fn switches_in_paths_and_queries_keep_delimiters() {
        let t = TileId { z: 0, x: 0, y: 0 };
        assert_eq!(
            expand("https://tiles.example/{switch:a/b,c}/{z}?q={switch:x/y,z}", t, 256, false, &[]),
            "https://tiles.example/a/b/0?q=x/y"
        );
        assert_eq!(expand("https://{switch:a/b,c}.example/{z}", t, 256, false, &[]), "https://a%2Fb.example/0");
    }

    #[test]
    fn decodes_percent_encoded_placeholders_only() {
        let d = decode_placeholders("https://tile.openstreetmap.org/%7Bz%7D/%7Bx%7D/%7By%7D.png").unwrap();
        assert_eq!(d.url, "https://tile.openstreetmap.org/{z}/{x}/{y}.png");
        assert_eq!(d.placeholders, ["z", "x", "y"]);
        assert_eq!(d.notice("OSM"), "'OSM': read %7Bz%7D/%7Bx%7D/%7By%7D in the address as {z}/{x}/{y}");

        // Lowercase and mixed-case hex, auxiliary placeholders, and encoded inner punctuation.
        let d =
            decode_placeholders("https://%7bs%7d.tiles.example/%7Bz%7d/%7bx%7D/%7B%2Dy%7D.png?key=a%2Bb&tag=%7Bfoo%7D#%7Bz%7D").unwrap();
        assert_eq!(d.url, "https://{s}.tiles.example/{z}/{x}/{-y}.png?key=a%2Bb&tag=%7Bfoo%7D#%7Bz%7D");
        assert_eq!(d.placeholders, ["s", "z", "x", "-y"]);

        // WMS bbox and quadkey templates decode too.
        let wms = decode_placeholders("https://wms.example/wms?BBOX=%7Bbbox-epsg-3857%7D&WIDTH=%7Bwidth%7D&HEIGHT=%7Bheight%7D").unwrap();
        assert_eq!(wms.url, "https://wms.example/wms?BBOX={bbox-epsg-3857}&WIDTH={width}&HEIGHT={height}");
        let quad = decode_placeholders("https://aerial.example/%7Bq%7D.jpg").unwrap();
        assert_eq!(quad.url, "https://aerial.example/{q}.jpg");

        // Mixed literal `{` + `%7B`, clean templates, unknown placeholders, fragment-only, and auxiliary-only stay unchanged.
        for unchanged in [
            "https://tile.openstreetmap.org/{z}/{x}/{y}.png",
            "https://tile.openstreetmap.org/{z}/%7Bx%7D/%7By%7D.png",
            "https://tiles.example/tilejson.json?x=%7Bfoo%7D",
            "https://tiles.example/tilejson.json?x=%7Bs%7D",
            "https://tiles.example/tilejson.json#%7Bz%7D",
            "https://tiles.example/plain.png",
            "https://tiles.example/%7B",
        ] {
            assert_eq!(decode_placeholders(unchanged), None, "{unchanged}");
        }
    }
}
