//! GrADS gridded binary data (#3888): a text descriptor (`.ctl`) that gives a regular
//! longitude/latitude grid, a sample type and a missing value, and names a raw file of values
//! beside it (`.bin`, `.dat`, `.grd`…).
//!
//! The format, from the GrADS documentation (the data descriptor file page, and "structure of a
//! gridded binary data file"):
//!
//! - Values run along X (west to east) fastest, then Y (south to north), then the levels of a
//!   variable, then the variables, then the times. A variable with 0 levels holds one grid.
//! - `OPTIONS yrev` stores Y north to south, and `zrev` the levels top to bottom; the `XDEF`,
//!   `YDEF` and `ZDEF` entries still describe them south to north and bottom to top.
//! - Samples are 4-byte floats, unless a variable's units field gives integers: `-1,40,1` 1-byte
//!   unsigned, `-1,40,2` 2-byte unsigned, `-1,40,2,-1` 2-byte signed, `-1,40,4` 4-byte signed.
//! - The byte order is the writing machine's unless `big_endian`, `little_endian` or
//!   `byteswapped` says otherwise. RustGIS runs on little-endian machines (x86, ARM,
//!   WebAssembly), so a file that says nothing is read little-endian, and one whose options
//!   include `big_endian` or `byteswapped` big-endian, as GrADS reads it there (`little_endian`
//!   doesn't undo them).
//! - `sequential` files are Fortran unformatted records: each horizontal grid between two 4-byte
//!   markers that give its length. `FILEHEADER`, `THEADER` (`HEADERBYTES`), `TRAILERBYTES`,
//!   `XYHEADER` and `XYTRAILER` give bytes to skip before the file, around each time and around
//!   each grid. GrADS's reader takes all but `FILEHEADER` in 4-byte words, so another length is
//!   refused. With `sequential`, GrADS puts `XYHEADER` and `XYTRAILER` inside each grid's record
//!   and writes `THEADER` as a record of its own, so these are refused there.
//!
//! What this reader leaves out is refused by its keyword: templates (`%` in `DSET`, `OPTIONS
//! template`), `PDEF`, `EDEF`, `DTYPE` (GRIB, NetCDF, HDF, station data), `UNPACK` (packed
//! values), Gaussian or uneven `XDEF`/`YDEF` levels, the transposed layouts (`-1,10`, `-1,20`,
//! `-1,30`), a layout entry or a length given twice and anything it doesn't know. The data file
//! must be named relative to the descriptor (`DSET ^name`) and lie in its folder. A data file
//! published without a `.ctl` is read with a descriptor given as text instead
//! ([`Descriptor::given`]), its `DSET` set aside.
//!
//! The descriptor names no coordinate system: the grid is read as WGS 84 longitude/latitude, and
//! said to be assumed. A grid whose longitudes all lie at or past 180° (GrADS's 0–360°) is moved
//! to −180…180°.

use super::{ColorHint, Crs, GeoTransform, Raster};
use crate::{DataError, Result};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// Largest descriptor read (1 MiB): its text is read whole, and a long `LEVELS` list is the most
/// it holds.
pub const MAX_DESCRIPTOR_BYTES: u64 = 1 << 20;
/// Most cells along one axis, or levels, times or variables.
const MAX_COUNT: usize = 1 << 20;
/// Why a descriptor can't be read from its bytes alone (an upload).
pub const NEEDS_ITS_DATA: &str = "a GrADS descriptor (.ctl) names a data file beside it, which an upload doesn't bring: add the .ctl by its path (desktop, command line and Python) or by its address";

/// What a layer's kept choice starts with (`grads:rr[level=2]`): a folder named `.ctl` can be a Zarr
/// store or an Arc/Info grid, and a Zarr store's slice is named as [`Pick::text`] is.
const KEPT: &str = "grads:";

/// Whether a layer's `subdataset` is the grid chosen of a GrADS file ([`Pick::kept`]).
pub fn is_kept_pick(subdataset: &str) -> bool {
    subdataset.starts_with(KEPT)
}

/// Whether a file name is a GrADS descriptor's (`.ctl`).
pub fn is_descriptor_name(name: &str) -> bool {
    Path::new(name).extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("ctl"))
}

fn bad(m: impl std::fmt::Display) -> DataError {
    DataError::Format(format!("GrADS descriptor: {m}"))
}

/// A name from a descriptor as an error shows it: its first 64 characters, control characters
/// escaped, as a descriptor's names have no bound short of its size.
fn name_said(name: &str) -> String {
    let more = if name.chars().nth(64).is_some() { "…" } else { "" };
    format!("{}{more}", crate::loss::shown(&name.chars().take(64).collect::<String>()))
}

/// How a sample is stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sample {
    U8,
    U16,
    I16,
    I32,
    F32,
}

impl Sample {
    fn size(self) -> usize {
        match self {
            Sample::U8 => 1,
            Sample::U16 | Sample::I16 => 2,
            Sample::I32 | Sample::F32 => 4,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Sample::U8 => "UInt8",
            Sample::U16 => "UInt16",
            Sample::I16 => "Int16",
            Sample::I32 => "Int32",
            Sample::F32 => "Float32",
        }
    }

    /// The sample at the start of `b` (`size` bytes), as a number.
    fn value(self, b: &[u8], big: bool) -> f64 {
        let two = |b: &[u8]| [b.first().copied().unwrap_or(0), b.get(1).copied().unwrap_or(0)];
        let four = |b: &[u8]| [0, 1, 2, 3].map(|i| b.get(i).copied().unwrap_or(0));
        match (self, big) {
            (Sample::U8, _) => f64::from(b.first().copied().unwrap_or(0)),
            (Sample::U16, false) => f64::from(u16::from_le_bytes(two(b))),
            (Sample::U16, true) => f64::from(u16::from_be_bytes(two(b))),
            (Sample::I16, false) => f64::from(i16::from_le_bytes(two(b))),
            (Sample::I16, true) => f64::from(i16::from_be_bytes(two(b))),
            (Sample::I32, false) => f64::from(i32::from_le_bytes(four(b))),
            (Sample::I32, true) => f64::from(i32::from_be_bytes(four(b))),
            (Sample::F32, false) => f64::from(f32::from_le_bytes(four(b))),
            (Sample::F32, true) => f64::from(f32::from_be_bytes(four(b))),
        }
    }
}

/// A regular axis: the first cell's center, the step between centers, and the count.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Axis {
    start: f64,
    step: f64,
    count: usize,
}

/// A variable and the grids it holds at each time (its levels, at least 1).
#[derive(Clone, Debug, PartialEq)]
struct Variable {
    name: String,
    grids: usize,
}

/// Which of a data file's grids is read (`"variable"` and `"index"`, #3888): what isn't given is
/// the first. Levels count from 0 in `ZDEF`'s order, whichever way they are stored, and times from
/// 0 in the file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pick {
    pub variable: Option<String>,
    pub level: Option<u64>,
    pub time: Option<u64>,
}

impl Pick {
    /// The choice as one text, as a Zarr store's slice is named (`rr[level=2,time=3]`), which a
    /// layer keeps to read the same grid again; `None` when nothing is chosen.
    pub fn text(&self) -> Option<String> {
        let name = self.variable.as_deref().unwrap_or_default();
        let at: Vec<String> =
            [("level", self.level), ("time", self.time)].into_iter().filter_map(|(k, v)| v.map(|v| format!("{k}={v}"))).collect();
        if at.is_empty() && !name.contains('[') {
            return self.variable.clone();
        }
        Some(format!("{name}[{}]", at.join(",")))
    }

    /// The choice as a layer keeps it: [`Pick::text`] after [`KEPT`], which no other kind of
    /// raster's dataset starts with.
    pub fn kept(&self) -> Option<String> {
        self.text().map(|text| format!("{KEPT}{text}"))
    }

    /// The choice a text says ([`Pick::text`]), or the one a layer keeps ([`Pick::kept`]).
    pub fn of_text(text: &str) -> Result<Pick> {
        let text = text.strip_prefix(KEPT).unwrap_or(text);
        let Some((name, at)) = text.strip_suffix(']').and_then(|t| t.rsplit_once('[')) else {
            return Ok(Pick { variable: Some(text.to_string()).filter(|t| !t.is_empty()), ..Pick::default() });
        };
        let mut pick = Pick { variable: Some(name.to_string()).filter(|t| !t.is_empty()), ..Pick::default() };
        for one in at.split(',').filter(|one| !one.is_empty()) {
            let (key, n) = one.split_once('=').unwrap_or((one, ""));
            let n = n.parse().map_err(|_| bad(format!("{} doesn't say which of its grids to read", name_said(text))))?;
            match key {
                "level" => pick.level = Some(n),
                "time" => pick.time = Some(n),
                _ => return Err(bad(format!("{} doesn't say which of its grids to read", name_said(text)))),
            }
        }
        Ok(pick)
    }
}

/// The grid a read takes ([`Descriptor::pick`]): the variable's and level's places, counted from 0,
/// and the time's, with which of the three were chosen.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Chosen {
    variable: usize,
    level: usize,
    time: u64,
    given: [bool; 3],
}

/// What a descriptor says about its data file.
#[derive(Clone, Debug, PartialEq)]
pub struct Descriptor {
    chosen: Chosen,
    /// The data file's name, in the descriptor's folder.
    pub data_file: String,
    undef: f64,
    /// `UNDEF` as the descriptor writes it, for the notices.
    undef_text: String,
    x: Axis,
    y: Axis,
    levels: usize,
    times: u64,
    vars: Vec<Variable>,
    sample: Sample,
    big_endian: bool,
    yrev: bool,
    zrev: bool,
    sequential: bool,
    file_header: u64,
    time_header: u64,
    time_trailer: u64,
    grid_header: u64,
    grid_trailer: u64,
}

fn count(keyword: &str, t: Option<&&str>) -> Result<usize> {
    let n: u64 = t.and_then(|t| t.parse().ok()).ok_or_else(|| bad(format!("{keyword} needs a count")))?;
    match usize::try_from(n) {
        Ok(n) if n > 0 && n <= MAX_COUNT => Ok(n),
        _ => Err(bad(format!("{keyword} {n}: the count must be 1 to {MAX_COUNT}"))),
    }
}

fn number(keyword: &str, t: Option<&&str>) -> Result<f64> {
    t.and_then(|t| t.parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .ok_or_else(|| bad(format!("{keyword}: {} isn't a number", t.copied().unwrap_or("nothing"))))
}

/// The values of a `LEVELS` mapping: those after `LEVELS` on its line, then on the lines after it
/// that start with a number, until `n` are read. `next` is the line after it, moved past them.
fn levels(keyword: &str, n: usize, first: &[&str], lines: &[Vec<&str>], next: &mut usize) -> Result<Vec<f64>> {
    fn take(keyword: &str, n: usize, v: &mut Vec<f64>, tokens: &[&str]) -> Result<()> {
        for t in tokens {
            if v.len() == n {
                return Err(bad(format!("{keyword} gives more than its {n} levels")));
            }
            v.push(number(keyword, Some(t))?);
        }
        Ok(())
    }
    let mut v = Vec::new();
    take(keyword, n, &mut v, first)?;
    while v.len() < n {
        match lines.get(*next) {
            Some(l) if l.first().is_some_and(|t| t.parse::<f64>().is_ok()) => {
                take(keyword, n, &mut v, l)?;
                *next += 1;
            }
            _ => return Err(bad(format!("{keyword} lists {} of its {n} levels", v.len()))),
        }
    }
    Ok(v)
}

/// An `XDEF` or `YDEF` entry's axis: `LINEAR` start and step, or evenly spaced `LEVELS`.
fn axis(keyword: &str, t: &[&str], lines: &[Vec<&str>], next: &mut usize) -> Result<Axis> {
    let n = count(keyword, t.get(1))?;
    let mapping = t.get(2).map(|m| m.to_ascii_lowercase()).unwrap_or_default();
    let (start, step) = match mapping.as_str() {
        "linear" => (number(keyword, t.get(3))?, number(keyword, t.get(4))?),
        "levels" => {
            let v = levels(keyword, n, t.get(3..).unwrap_or(&[]), lines, next)?;
            let (first, last) = (v.first().copied().unwrap_or(0.0), v.last().copied().unwrap_or(0.0));
            if n < 2 {
                return Err(bad(format!("{keyword} 1 LEVELS gives no cell size: use LINEAR")));
            }
            let step = (last - first) / (n - 1) as f64;
            // A raster's cells are even: uneven levels are refused, not resampled.
            let uneven = v.iter().enumerate().any(|(i, x)| (x - (first + i as f64 * step)).abs() > step.abs() * 1e-3);
            if uneven {
                return Err(bad(format!("{keyword} LEVELS aren't evenly spaced, which a raster's cells must be")));
            }
            (first, step)
        }
        other => {
            return Err(bad(format!(
                "{keyword} {}: only LINEAR and LEVELS are read",
                if other.is_empty() { "without a mapping" } else { other }
            )));
        }
    };
    if step.is_nan() || step <= 0.0 || !(start + step * n as f64).is_finite() {
        return Err(bad(format!("{keyword}: the step must be a positive number")));
    }
    Ok(Axis { start, step, count: n })
}

/// The sample type a variable's units field gives (`-1,40,2,-1`), float for any other units.
fn sample_of(units: &str) -> Result<Sample> {
    // Numbers, as GrADS reads them (`-1.0,40,2` is `-1,40,2`); a field that isn't one is a float's.
    let codes: Vec<Option<f64>> = units.split(',').map(|c| c.trim().parse::<f64>().ok()).collect();
    if codes.first() != Some(&Some(-1.0)) {
        return Ok(Sample::F32);
    }
    let code = |i: usize| codes.get(i).copied().flatten();
    Ok(match (code(1), code(2), code(3), codes.len()) {
        (Some(40.0), Some(1.0), None, 3) => Sample::U8,
        (Some(40.0), Some(2.0), Some(-1.0), 4) => Sample::I16,
        // Any second argument but -1 leaves 2-byte integers unsigned (INPE writes `-1,40,2,1`).
        (Some(40.0), Some(2.0), Some(_), 4) | (Some(40.0), Some(2.0), None, 3) => Sample::U16,
        (Some(40.0), Some(4.0), None, 3) => Sample::I32,
        _ => {
            return Err(bad(format!(
                "the units {units} aren't read: only floats and -1,40,1, -1,40,2, -1,40,2,-1 and -1,40,4 integers are"
            )));
        }
    })
}

impl Descriptor {
    /// Reads a descriptor's bytes: keywords and numbers are ASCII, so a title in another encoding
    /// (Latin-1) needn't be read, and a UTF-8 byte-order mark, which would make the first line look
    /// like a comment, is skipped. Longer than [`MAX_DESCRIPTOR_BYTES`] is refused.
    pub fn parse_bytes(bytes: &[u8]) -> Result<Descriptor> {
        if bytes.len() as u64 > MAX_DESCRIPTOR_BYTES {
            return Err(bad(format!("it is more than the {MAX_DESCRIPTOR_BYTES} bytes read")));
        }
        Descriptor::parse(String::from_utf8_lossy(bytes).trim_start_matches('\u{feff}'))
    }

    /// The address of the data file beside the descriptor at `ctl_url`: the same folder, with the
    /// query and fragment kept (a signed address stays signed). The name is text from a file the
    /// address answered, so it is taken only as a plain file name (a letter or digit first, then letters, digits and `. _ - + ~`:
    /// [`Descriptor::parse`] already refuses a folder, a drive and `..`), never one that could
    /// change the address's query, fragment, host or encoding.
    pub fn data_file_url(&self, ctl_url: &str) -> Result<String> {
        let name = &self.data_file;
        if name.is_empty()
            || !name.starts_with(|c: char| c.is_ascii_alphanumeric())
            || !name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+' | '~'))
        {
            return Err(bad(format!(
                "its data file name {} can't be fetched by address: it must start with a letter or digit, and hold only letters, digits and . _ - + ~",
                name_said(name)
            )));
        }
        let (path, rest) = ctl_url.split_at(ctl_url.find(['?', '#']).unwrap_or(ctl_url.len()));
        let folder = path
            .split_once("://")
            .and_then(|(_, after)| after.find('/'))
            .and_then(|_| path.rfind('/'))
            .and_then(|i| path.get(..=i))
            .ok_or_else(|| bad("its address has no folder to fetch the data file from"))?;
        Ok(format!("{folder}{name}{rest}"))
    }

    /// Refuses a grid the read couldn't hold (more than `max` cells), put off the globe or with
    /// sizes that overflow, from the descriptor alone: by address, before the data file is asked for.
    pub fn check_size(&self, max: usize) -> Result<()> {
        let (w, h) = (self.x.count, self.y.count);
        if w.checked_mul(h).is_none_or(|n| n > max) {
            return Err(bad(format!("the grid is {w} × {h} cells, more than the {max} RustGIS holds in one raster")));
        }
        // A longitude/latitude grid on the globe: centers within ±90° (but for the noise of adding
        // up decimal steps, 90.00000000000001), and at most a turn around it.
        const NOISE: f64 = 1e-9;
        let (south, north_center) = (self.y.start, self.y.start + self.y.step * (h - 1) as f64);
        if south < -90.0 - NOISE || north_center > 90.0 + NOISE {
            return Err(bad(format!("YDEF puts its rows from {}° to {}°, off the globe (−90…90°)", shown(south), shown(north_center))));
        }
        let x_span = self.x.step * (w - 1) as f64;
        if !(-360.0..=360.0).contains(&self.x.start) || x_span > 360.0 {
            return Err(bad(format!(
                "XDEF puts its columns from {}° to {}°: a longitude grid starts within ±360° and spans at most 360°",
                shown(self.x.start),
                shown(self.x.start + x_span)
            )));
        }
        let too_large = || bad("its sizes overflow");
        self.grid_bytes().ok_or_else(too_large)?;
        self.grid_span().ok_or_else(too_large)?;
        self.min_data_bytes().ok_or_else(too_large)?;
        Ok(())
    }

    /// The fewest bytes a data file can have to be read: its header and one whole time, as
    /// [`read`] asks. `None` when that can't be added up in 64 bits.
    pub fn min_data_bytes(&self) -> Option<u64> {
        self.time_span()?.checked_add(self.file_header)
    }

    /// Reads a descriptor's text. Anything it can't follow is refused by its keyword.
    pub fn parse(text: &str) -> Result<Descriptor> {
        let lines: Vec<Vec<&str>> = text
            .lines()
            .map(|l| l.split_whitespace().collect::<Vec<_>>())
            // Comments and attributes (`@`), which say nothing about the layout: GrADS takes a line
            // that doesn't start with a letter or digit for one. A level may start with a sign or
            // a point.
            .filter(|t| t.first().and_then(|k| k.chars().next()).is_some_and(|c| c.is_alphanumeric() || matches!(c, '-' | '+' | '.')))
            .collect();
        let (mut dset, mut undef, mut x, mut y, mut levels_n, mut times) = (None, None, None, None, None, None);
        let mut vars: Option<Vec<Variable>> = None;
        let mut sample: Option<Sample> = None;
        let mut d = Descriptor {
            chosen: Chosen::default(),
            data_file: String::new(),
            undef: 0.0,
            undef_text: String::new(),
            x: Axis { start: 0.0, step: 1.0, count: 1 },
            y: Axis { start: 0.0, step: 1.0, count: 1 },
            levels: 1,
            times: 1,
            vars: Vec::new(),
            sample: Sample::F32,
            big_endian: false,
            yrev: false,
            zrev: false,
            sequential: false,
            file_header: 0,
            time_header: 0,
            time_trailer: 0,
            grid_header: 0,
            grid_trailer: 0,
        };
        let mut i = 0;
        let mut seen: Vec<String> = Vec::new();
        while let Some(t) = lines.get(i) {
            i += 1;
            let keyword = t.first().map(|k| k.to_ascii_uppercase()).unwrap_or_default();
            // An entry given twice would be read one way or the other: neither is guessed.
            // HEADERBYTES sets the same length as THEADER.
            let entry = if keyword == "HEADERBYTES" { "THEADER".to_string() } else { keyword.clone() };
            if ["DSET", "UNDEF", "XDEF", "YDEF", "ZDEF", "TDEF", "VARS", "FILEHEADER", "THEADER", "TRAILERBYTES", "XYHEADER", "XYTRAILER"]
                .contains(&entry.as_str())
            {
                if seen.contains(&entry) {
                    let alias = if keyword == entry { "" } else { " (HEADERBYTES is another name for it)" };
                    return Err(bad(format!("{entry} is given twice{alias}")));
                }
                seen.push(entry);
            }
            let rest = || t.get(1..).unwrap_or(&[]).join(" ");
            let bytes = |t: &[&str]| -> Result<u64> {
                t.get(1).and_then(|v| v.parse().ok()).ok_or_else(|| bad(format!("{keyword} needs a number of bytes")))
            };
            // GrADS reads these lengths in 4-byte words, dropping what is left over.
            let words = |t: &[&str]| -> Result<u64> {
                let n = bytes(t)?;
                if n % 4 != 0 {
                    return Err(bad(format!("{keyword} {n}: GrADS reads it in 4-byte words, so it must be a multiple of 4")));
                }
                Ok(n)
            };
            match keyword.as_str() {
                "DSET" => {
                    // The name ends at its first whitespace, as GrADS ends it at a space.
                    let name = t.get(1).copied().unwrap_or_default();
                    let Some(file) = name.strip_prefix('^') else {
                        return Err(bad(format!(
                            "DSET {}: only a data file named beside the descriptor (DSET ^name) is read",
                            name_said(name)
                        )));
                    };
                    if file.contains('%') {
                        return Err(bad(format!("DSET {} is a template (%), which isn't read", name_said(name))));
                    }
                    if file.is_empty()
                        || file == "."
                        || file == ".."
                        || file.contains(['/', '\\', ':'])
                        || file.chars().any(char::is_control)
                    {
                        return Err(bad(format!("DSET {}: the data file must be in the descriptor's folder", name_said(name))));
                    }
                    dset = Some(file.to_string());
                }
                "UNDEF" => {
                    undef = Some(t.get(1).and_then(|v| v.parse::<f64>().ok()).ok_or_else(|| bad("UNDEF needs a number"))?);
                    d.undef_text = t.get(1).copied().unwrap_or_default().to_string();
                }
                // Text, the calendar, wind pairs and NetCDF settings don't change the layout.
                "TITLE" | "VECTORPAIRS" | "CACHESIZE" => {}
                "OPTIONS" => {
                    for o in t.get(1..).unwrap_or(&[]) {
                        match o.to_ascii_lowercase().as_str() {
                            "yrev" => d.yrev = true,
                            "zrev" => d.zrev = true,
                            "sequential" => d.sequential = true,
                            "big_endian" | "byteswapped" => d.big_endian = true,
                            // The machine's own order: as in GrADS, it doesn't undo a swap.
                            "little_endian" => {}
                            "365_day_calendar" => {}
                            other => return Err(bad(format!("OPTIONS {other} isn't read"))),
                        }
                    }
                }
                "FILEHEADER" => d.file_header = bytes(t)?,
                "THEADER" | "HEADERBYTES" => d.time_header = words(t)?,
                "TRAILERBYTES" => d.time_trailer = words(t)?,
                "XYHEADER" => d.grid_header = words(t)?,
                "XYTRAILER" => d.grid_trailer = words(t)?,
                "XDEF" => x = Some(axis("XDEF", t, &lines, &mut i)?),
                "YDEF" => y = Some(axis("YDEF", t, &lines, &mut i)?),
                "ZDEF" => {
                    let n = count("ZDEF", t.get(1))?;
                    match t.get(2).map(|m| m.to_ascii_lowercase()).as_deref() {
                        Some("linear") => {}
                        Some("levels") => {
                            levels("ZDEF", n, t.get(3..).unwrap_or(&[]), &lines, &mut i)?;
                        }
                        _ => return Err(bad("ZDEF needs LINEAR or LEVELS")),
                    }
                    levels_n = Some(n);
                }
                // Only compared with the file's size, so not held to the axes' limit.
                "TDEF" => {
                    times = Some(t.get(1).and_then(|n| n.parse::<u64>().ok()).filter(|n| *n > 0).ok_or_else(|| bad("TDEF needs a count"))?);
                }
                "VARS" => {
                    let n = count("VARS", t.get(1))?;
                    let mut list = Vec::new();
                    loop {
                        let Some(v) = lines.get(i) else { return Err(bad("VARS has no ENDVARS")) };
                        i += 1;
                        if v.first().is_some_and(|k| k.eq_ignore_ascii_case("ENDVARS")) {
                            break;
                        }
                        if list.len() == n {
                            return Err(bad(format!("VARS {n} lists more variables before ENDVARS")));
                        }
                        let name = v.first().copied().unwrap_or_default().to_string();
                        let levs: usize = v
                            .get(1)
                            .and_then(|l| l.parse().ok())
                            .ok_or_else(|| bad(format!("the variable {name} needs its number of levels")))?;
                        let s = sample_of(v.get(2).copied().unwrap_or("99"))?;
                        if sample.is_some_and(|k| k != s) {
                            return Err(bad("its variables have different sample types, which GrADS doesn't allow"));
                        }
                        sample = Some(s);
                        list.push(Variable { name, grids: levs.max(1) });
                    }
                    if list.len() != n {
                        return Err(bad(format!("VARS {n} lists {} variables", list.len())));
                    }
                    vars = Some(list);
                }
                // UNPACK names the scale and offset attributes of packed NetCDF or HDF values: a
                // descriptor that carries one isn't read as plain binary.
                "DTYPE" | "PDEF" | "EDEF" | "CHSUB" | "INDEX" | "STNMAP" | "UNPACK" => {
                    return Err(bad(format!("{keyword} {} isn't read: only plain gridded binary data is", rest())));
                }
                other => return Err(bad(format!("{other} isn't a keyword this reader knows"))),
            }
        }
        let missing = |what: &str| bad(format!("it has no {what} entry"));
        d.data_file = dset.ok_or_else(|| missing("DSET"))?;
        d.undef = undef.ok_or_else(|| missing("UNDEF"))?;
        d.x = x.ok_or_else(|| missing("XDEF"))?;
        d.y = y.ok_or_else(|| missing("YDEF"))?;
        d.levels = levels_n.ok_or_else(|| missing("ZDEF"))?;
        d.times = times.ok_or_else(|| missing("TDEF"))?;
        d.vars = vars.ok_or_else(|| missing("VARS"))?;
        if let Some(v) = d.vars.iter().find(|v| v.grids > d.levels) {
            return Err(bad(format!("the variable {} has {} levels, more than ZDEF's {}", v.name, v.grids, d.levels)));
        }
        d.sample = sample.unwrap_or(Sample::F32);
        // GrADS puts these inside a sequential file's records (THEADER as a record of its own):
        // a layout this reader doesn't follow. FILEHEADER and TRAILERBYTES lie outside them.
        if d.sequential && [d.time_header, d.grid_header, d.grid_trailer].iter().any(|n| *n > 0) {
            return Err(bad("OPTIONS sequential with THEADER, XYHEADER or XYTRAILER isn't read"));
        }
        Ok(d)
    }

    /// Reads a descriptor given as text for the data file `data_name` (`"ctl"`, #3888): a data file
    /// published without its `.ctl`. Its `DSET` lines and `OPTIONS template` (one file a time, of
    /// which this is one) are set aside, and what was set aside is said. Longer than
    /// [`MAX_DESCRIPTOR_BYTES`] is refused.
    pub fn given(text: &str, data_name: &str) -> Result<(Descriptor, Option<String>)> {
        if text.len() as u64 > MAX_DESCRIPTOR_BYTES {
            return Err(bad(format!("it is more than the {MAX_DESCRIPTOR_BYTES} bytes read")));
        }
        // What is set aside, each kind said once: the DSET lines (counted, the first named) and
        // OPTIONS template. Lines inside VARS ... ENDVARS are variable definitions and stay as given.
        let (mut dsets, mut first, mut template, mut in_vars) = (0usize, String::new(), false, false);
        let mut kept = String::with_capacity(text.len() + 12);
        kept.push_str("DSET ^given\n");
        for line in text.trim_start_matches('\u{feff}').lines() {
            let mut words = line.split_whitespace();
            let head = words.next().map(str::to_ascii_uppercase);
            if in_vars {
                if head.as_deref() == Some("ENDVARS") {
                    in_vars = false;
                }
                kept.push_str(line);
                kept.push('\n');
                continue;
            }
            match head.as_deref() {
                Some("VARS") => {
                    in_vars = true;
                    kept.push_str(line);
                    kept.push('\n');
                }
                Some("DSET") => {
                    if dsets == 0 {
                        first = name_said(words.next().unwrap_or_default());
                    }
                    dsets += 1;
                }
                Some("OPTIONS") if line.split_whitespace().any(|o| o.eq_ignore_ascii_case("template")) => {
                    template = true;
                    kept.push_str("OPTIONS");
                    for o in words.filter(|o| !o.eq_ignore_ascii_case("template")) {
                        kept.push(' ');
                        kept.push_str(o);
                    }
                    kept.push('\n');
                }
                _ => {
                    kept.push_str(line);
                    kept.push('\n');
                }
            }
        }
        let mut d = Descriptor::parse(&kept)?;
        d.data_file = data_name.to_string();
        let dset = match dsets {
            0 => None,
            1 => Some(format!("DSET {first}")),
            n => Some(format!("{n} DSET lines (the first DSET {first})")),
        };
        let aside: Vec<String> = dset.into_iter().chain(template.then(|| "OPTIONS template".to_string())).collect();
        let note = (!aside.is_empty())
            .then(|| format!("the GrADS descriptor given (\"ctl\") is read with this data file, its {} set aside", aside.join(" and ")));
        Ok((d, note))
    }

    /// Takes the grid `pick` names in place of the first variable's first level at the first time. A
    /// variable the descriptor doesn't list, or a level the variable doesn't have, is refused; a time
    /// is checked where the times the data file holds are known, as it is read.
    pub fn pick(mut self, pick: &Pick) -> Result<Descriptor> {
        let variable = match pick.variable.as_deref() {
            None => 0,
            // GrADS takes a variable's name in any case: the same one first.
            Some(name) => self
                .vars
                .iter()
                .position(|v| v.name == name)
                .or_else(|| self.vars.iter().position(|v| v.name.eq_ignore_ascii_case(name)))
                .ok_or_else(|| bad(format!("it has no variable {}: it has {}", name_said(name), self.names())))?,
        };
        let var = self.vars.get(variable).ok_or_else(|| bad("it has no variables"))?;
        let level = match pick.level {
            None => 0,
            Some(at) => {
                usize::try_from(at).ok().filter(|at| *at < var.grids).ok_or_else(|| past("level", at, var.grids as u64, &var.name))?
            }
        };
        let given = [pick.variable.is_some(), pick.level.is_some(), pick.time.is_some()];
        self.chosen = Chosen { variable, level, time: pick.time.unwrap_or(0), given };
        Ok(self)
    }

    /// What a layer of the grid read is named, `stem` being its file's: with what was chosen, so the
    /// layers of one file's grids are told apart.
    fn grid_name(&self, stem: &str) -> String {
        let Chosen { variable, level, time, given } = self.chosen;
        let pick = Pick {
            variable: self.vars.get(variable).filter(|_| given[0]).map(|v| v.name.clone()),
            level: given[1].then_some(level as u64),
            time: given[2].then_some(time),
        };
        pick.text().map_or_else(|| stem.to_string(), |grid| format!("{stem} {grid}"))
    }

    /// The variables' names, the first 20, for a message.
    fn names(&self) -> String {
        let names: Vec<&str> = self.vars.iter().take(20).map(|v| v.name.as_str()).collect();
        format!("{}{}", names.join(", "), if self.vars.len() > 20 { ", …" } else { "" })
    }

    /// The variable read.
    fn variable(&self) -> Result<&Variable> {
        self.vars.get(self.chosen.variable).ok_or_else(|| bad("it has no variables"))
    }

    /// Where the grid read begins in the data file: its values, or a sequential file's marker
    /// before them. `None` when that can't be added up in 64 bits.
    fn grid_at(&self) -> Option<u64> {
        let Chosen { variable, level, time, .. } = self.chosen;
        let before = self.vars.iter().take(variable).try_fold(0u64, |n, v| n.checked_add(v.grids as u64))?;
        let grids = self.vars.get(variable)?.grids;
        // `zrev` stores the levels last first.
        let stored = if self.zrev { grids.checked_sub(level + 1)? } else { level };
        time.checked_mul(self.time_span()?)?
            .checked_add(before.checked_add(stored as u64)?.checked_mul(self.grid_span()?)?)?
            .checked_add(self.file_header)?
            .checked_add(self.time_header)?
            .checked_add(self.grid_header)
    }

    /// The bytes of one grid's values.
    fn grid_bytes(&self) -> Option<u64> {
        (self.x.count as u64).checked_mul(self.y.count as u64)?.checked_mul(self.sample.size() as u64)
    }

    /// The bytes of one grid with what surrounds it: its headers, trailers and record markers.
    fn grid_span(&self) -> Option<u64> {
        let markers = if self.sequential { 8 } else { 0 };
        self.grid_bytes()?.checked_add(self.grid_header)?.checked_add(self.grid_trailer)?.checked_add(markers)
    }

    /// The bytes of one time: every variable's grids, and the time's header and trailer.
    fn time_span(&self) -> Option<u64> {
        let grids = self.vars.iter().try_fold(0u64, |n, v| n.checked_add(v.grids as u64))?;
        grids.checked_mul(self.grid_span()?)?.checked_add(self.time_header)?.checked_add(self.time_trailer)
    }

    /// The grid's edges as [`read`] places them: west, south, east and north in degrees, its
    /// longitudes moved to −180…180° as the read moves them.
    pub fn edges(&self) -> [f64; 4] {
        let turn = if self.x.start >= 180.0 { 360.0 } else { 0.0 };
        let (west, south) = (self.x.start - self.x.step / 2.0 - turn, self.y.start - self.y.step / 2.0);
        [west, south, west + self.x.step * self.x.count as f64, south + self.y.step * self.y.count as f64]
    }

    /// The rows of the box `[west, south, east, north]` (degrees, in the grid's longitudes:
    /// [`Descriptor::edges`]) in the grid picked ([`Descriptor::pick`]), as [`read`]
    /// reads that grid: the box snapped outwards onto the grid's cells, and its whole rows, which are
    /// one run of octets of the data file. A box past the grid's edges is cut at them (said by
    /// [`BoxRows::cut`]); one outside the grid is refused.
    pub fn box_rows(&self, [bw, bs, be, bn]: [f64; 4]) -> Result<BoxRows> {
        const TOL: f64 = 1e-9;
        let [w, s, e, n] = self.edges();
        if !(be > w + TOL && bw < e - TOL && bn > s + TOL && bs < n - TOL) {
            return Err(bad(format!(
                "the box is outside its grid (west {}°, south {}°, east {}°, north {}°)",
                shown(w),
                shown(s),
                shown(e),
                shown(n)
            )));
        }
        let (cw, ch) = (self.x.count, self.y.count);
        // Cells the box takes any of, counted from the west and from the north.
        let from = |a: f64, step: f64, count: usize| (((a / step) + TOL).floor().max(0.0) as usize).min(count - 1);
        let to = |b: f64, step: f64, first: usize, count: usize| (((b / step) - TOL).ceil() as usize).clamp(first + 1, count) - 1;
        let c0 = from(bw.max(w) - w, self.x.step, cw);
        let c1 = to(be.min(e) - w, self.x.step, c0, cw);
        let r0 = from(n - bn.min(n), self.y.step, ch);
        let r1 = to(n - bs.max(s), self.y.step, r0, ch);
        let cut = [("west", bw < w - TOL), ("east", be > e + TOL), ("south", bs < s - TOL), ("north", bn > n + TOL)]
            .into_iter()
            .filter_map(|(side, past)| past.then_some(side))
            .collect();
        // The file's rows run north first with `yrev`, else south first.
        let (f0, f1) = if self.yrev { (r0, r1) } else { (ch - 1 - r1, ch - 1 - r0) };
        let too_large = || bad("its sizes overflow");
        // The times the data file holds aren't known here, and TDEF can count more or fewer: rows
        // past its end are refused as they are read.
        let row = (cw as u64).checked_mul(self.sample.size() as u64).ok_or_else(too_large)?;
        // A time so far on that its place can't be counted is in no file.
        let time = self.chosen.time;
        let record = self.grid_at().ok_or_else(|| if time > 0 { bad(format!("it has no time {time}")) } else { too_large() })?;
        let marker = self.sequential.then_some(record);
        let at = if self.sequential { record.checked_add(4).ok_or_else(too_large)? } else { record };
        let start = at.checked_add((f0 as u64).checked_mul(row).ok_or_else(too_large)?).ok_or_else(too_large)?;
        let end = at.checked_add((f1 as u64 + 1).checked_mul(row).ok_or_else(too_large)?).ok_or_else(too_large)?;
        Ok(BoxRows { first: start, last: end - 1, marker, rows: (r0, r1), cols: (c0, c1), cut })
    }

    /// Checks the marker a sequential record begins with, its first 4 octets, which gives the
    /// record's length: a grid's own bytes, or the record isn't this grid's.
    pub fn check_marker(&self, marker: &[u8]) -> Result<()> {
        let grid = self.grid_bytes().ok_or_else(|| bad("its sizes overflow"))?;
        let m: [u8; 4] = marker.try_into().map_err(|_| bad("its data file ends before the grid's record"))?;
        let said = if self.big_endian { u32::from_be_bytes(m) } else { u32::from_le_bytes(m) };
        if u64::from(said) != grid {
            return Err(bad(format!("a sequential record's marker gives {said} bytes, not the grid's {grid}")));
        }
        Ok(())
    }
}

/// Why the level or time `at` (`what`) isn't read: `of` has `count`.
fn past(what: &str, at: u64, count: u64, of: &str) -> DataError {
    let has = match count {
        0 => format!("no {what}s"),
        1 => format!("1 {what}, {what} 0"),
        _ => format!("{count} {what}s, 0 to {}", count - 1),
    };
    bad(format!("it has no {what} {at}: {of} has {has}"))
}

/// Reads the descriptor at `path` and the grid `pick` names from the data file beside it: the first
/// variable's first level at the first time where nothing is picked.
///
/// Memory: the grid it gives (4 bytes a cell), one row of the file and the descriptor's text
/// (at most [`MAX_DESCRIPTOR_BYTES`]); the data file is read a row at a time, never whole. It
/// counts its progress by rows and stops between rows when cancelled. With it, whether the grid is
/// the file's first, the one read when nothing is chosen.
pub fn read_file(path: &Path, pick: &Pick) -> Result<(Raster, bool)> {
    // Read up to one byte past the limit, so a file that grew since it was listed is refused too.
    let mut bytes = Vec::new();
    crate::provenance::open(path)?.take(MAX_DESCRIPTOR_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_DESCRIPTOR_BYTES {
        return Err(bad(format!("it is more than the {MAX_DESCRIPTOR_BYTES} bytes read")));
    }
    let d = Descriptor::parse_bytes(&bytes)?.pick(pick)?;
    let data = path.parent().unwrap_or(Path::new(".")).join(&d.data_file);
    let data_meta = std::fs::metadata(&data).map_err(|e| bad(format!("its data file {}: {e}", d.data_file)))?;
    if !data_meta.is_file() {
        return Err(bad(format!("its data file {} is not a regular file", d.data_file)));
    }
    let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("grads");
    let r = read(&d, &d.grid_name(name), std::io::BufReader::new(crate::provenance::open(&data)?), data_meta.len(), super::max_samples())?;
    Ok((r, (d.chosen.variable, d.chosen.level, d.chosen.time) == (0, 0, 0)))
}

/// The end of a descriptor and its data file fetched by address and held together ([`pack`]).
const PACK_MAGIC: &[u8; 8] = b"RGGRADS1";

/// The bytes [`pack`] adds past the data file and the descriptor: the descriptor's length and the mark.
pub const PACK_FRAMING: usize = 8 + PACK_MAGIC.len();

/// A descriptor and the data file it names, fetched by address, held as one file: the data file,
/// then the descriptor's bytes, then the descriptor's length (8 bytes, little-endian) and a mark.
/// The data file keeps its place at the start, so [`read_pack`] reads it where it lies, with no
/// second copy. Making room for the end can move the data file to a new allocation, so the two
/// may be held together for a moment. It carries the two through the one download of bytes a file is added from (the
/// browser's and the desktop's), and is never saved.
pub fn pack(mut data: Vec<u8>, descriptor: &[u8]) -> Result<Vec<u8>> {
    if descriptor.len() as u64 > MAX_DESCRIPTOR_BYTES {
        return Err(bad(format!("it is more than the {MAX_DESCRIPTOR_BYTES} bytes read")));
    }
    data.try_reserve_exact(descriptor.len() + PACK_FRAMING).map_err(|_| bad("its data file and it are more than memory allows"))?;
    data.extend_from_slice(descriptor);
    data.extend_from_slice(&(descriptor.len() as u64).to_le_bytes());
    data.extend_from_slice(PACK_MAGIC);
    Ok(data)
}

/// Whether `bytes` are a [`pack`].
pub fn is_pack(bytes: &[u8]) -> bool {
    bytes.ends_with(PACK_MAGIC)
}

/// Reads a [`pack`] as [`read_file`] reads a descriptor and its data file, named `name`, holding
/// at most `max` cells. The data file is read where it lies in `bytes`.
pub fn read_pack(bytes: &[u8], name: &str, pick: &Pick, max: usize) -> Result<Raster> {
    let torn = || bad("the descriptor and its data file fetched by address are damaged");
    let body = bytes.strip_suffix(PACK_MAGIC).ok_or_else(torn)?;
    let (rest, len) = body.split_last_chunk::<8>().ok_or_else(torn)?;
    let len = usize::try_from(u64::from_le_bytes(*len)).map_err(|_| torn())?;
    let at = rest.len().checked_sub(len).filter(|_| len as u64 <= MAX_DESCRIPTOR_BYTES).ok_or_else(torn)?;
    let (data, descriptor) = rest.split_at(at);
    let d = Descriptor::parse_bytes(descriptor)?.pick(pick)?;
    read(&d, &d.grid_name(name), std::io::Cursor::new(data), data.len() as u64, max)
}

/// Reads the data file `data`, fetched by address and named `name`, with the descriptor given as
/// text ([`Descriptor::given`]), as [`read_pack`] reads a pair: where it lies, holding at most `max` cells.
pub fn read_given(text: &str, data: &[u8], name: &str, pick: &Pick, max: usize) -> Result<Raster> {
    let (d, aside) = Descriptor::given(text, name)?;
    let stem = Path::new(name).file_stem().and_then(|s| s.to_str()).filter(|s| !s.is_empty()).unwrap_or("grads");
    let d = d.pick(pick)?;
    let mut r = read(&d, &d.grid_name(stem), std::io::Cursor::new(data), data.len() as u64, max)?;
    r.lost.extend(aside);
    Ok(r)
}

/// Reads the data file at `path` with the descriptor given as text ([`Descriptor::given`]), as
/// [`read_file`] reads the one a `.ctl` names: a row at a time, never whole.
pub fn read_given_file(text: &str, path: &Path, pick: &Pick) -> Result<Raster> {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let (d, aside) = Descriptor::given(text, &name)?;
    let d = d.pick(pick)?;
    let meta = std::fs::metadata(path)?;
    if !meta.is_file() {
        return Err(bad(format!("its data file {} is not a regular file", name_said(&name))));
    }
    let stem = path.file_stem().and_then(|s| s.to_str()).filter(|s| !s.is_empty()).unwrap_or("grads");
    let mut r = read(&d, &d.grid_name(stem), std::io::BufReader::new(crate::provenance::open(path)?), meta.len(), super::max_samples())?;
    r.lost.extend(aside);
    Ok(r)
}

/// The rows of a box of a grid ([`Descriptor::box_rows`]): the run of octets of the data file that
/// holds them, and the box's rows (north first) and columns, both ends included.
#[derive(Clone, Debug, PartialEq)]
pub struct BoxRows {
    /// The run's first octet in the data file.
    pub first: u64,
    /// The run's last octet in the data file.
    pub last: u64,
    /// Where the grid's record begins in a sequential file: the 4 octets of its marker, which
    /// [`Descriptor::check_marker`] checks before the run is read.
    pub marker: Option<u64>,
    rows: (usize, usize),
    cols: (usize, usize),
    /// The sides of the box past the grid's edges, where it is cut.
    pub cut: Vec<&'static str>,
}

impl BoxRows {
    /// The box's rows, and the grid's.
    pub fn rows_of(&self, d: &Descriptor) -> (usize, usize) {
        (self.rows.1 - self.rows.0 + 1, d.y.count)
    }
}

/// The cells of a box in `run`, its whole rows of `row` octets: each row's octets from `from`,
/// `width` of them, one row after another, read where they lie.
struct BoxCells<'a> {
    run: &'a [u8],
    row: usize,
    from: usize,
    width: usize,
    /// How many of the box's octets were read.
    at: usize,
}

impl Read for BoxCells<'_> {
    fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
        let (line, done) = (self.at / self.width, self.at % self.width);
        let begin = line * self.row + self.from;
        let left = self.run.get(begin + done..begin + self.width).unwrap_or_default();
        let n = left.len().min(into.len());
        into[..n].copy_from_slice(&left[..n]);
        self.at += n;
        Ok(n)
    }
}

impl Seek for BoxCells<'_> {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let SeekFrom::Start(at) = to else { return Err(std::io::ErrorKind::Unsupported.into()) };
        self.at = usize::try_from(at).map_err(|_| std::io::ErrorKind::InvalidInput)?;
        Ok(at)
    }
}

/// Reads the box's cells from `run`, the octets `b.first..=b.last` of the data file, as [`read`]
/// reads the whole grid: the raster is the box's cells (its rows cut to the box's columns), with the
/// notes a read of the grid has. The times the data file holds aren't known: TDEF's are said.
/// Memory: the box's grid (4 bytes a cell, at most `max` cells, checked first) and one of its rows,
/// besides `run`, whose octets are read where they lie.
pub fn read_box(d: &Descriptor, name: &str, b: &BoxRows, run: &[u8], max: usize) -> Result<Raster> {
    let size = d.sample.size();
    let ((c0, c1), (r0, r1)) = (b.cols, b.rows);
    let row = d.x.count * size;
    if run.len() as u64 != b.last - b.first + 1 || run.len() != (r1 - r0 + 1) * row {
        return Err(bad(format!(
            "its data file holds {} octets of the {} the box's rows take (octets {} to {})",
            run.len(),
            b.last - b.first + 1,
            b.first,
            b.last
        )));
    }
    let cells = BoxCells { run, row, from: c0 * size, width: (c1 - c0 + 1) * size, at: 0 };
    let len = (cells.width * (r1 - r0 + 1)) as u64;
    // The box as a grid of its own: one variable, level and time, nothing around it. Its first
    // column within −180…180°, so the box is placed where it was asked, whatever turn the file's
    // longitudes take.
    let var = d.variable()?;
    let start = (d.x.start + c0 as f64 * d.x.step + 180.0).rem_euclid(360.0) - 180.0;
    let sub = Descriptor {
        x: Axis { start, step: d.x.step, count: c1 - c0 + 1 },
        y: Axis { start: d.y.start + (d.y.count - 1 - r1) as f64 * d.y.step, step: d.y.step, count: r1 - r0 + 1 },
        levels: 1,
        times: 1,
        vars: vec![Variable { name: var.name.clone(), grids: 1 }],
        chosen: Chosen::default(),
        zrev: false,
        sequential: false,
        file_header: 0,
        time_header: 0,
        time_trailer: 0,
        grid_header: 0,
        grid_trailer: 0,
        ..d.clone()
    };
    let mut r = read(&sub, &d.grid_name(name), cells, len, max)?;
    if let Some(note) = left_out(d, d.times, "its descriptor gives") {
        r.lost.push(note);
    }
    Ok(r)
}

/// How the notice counting a grid's cells equal to `UNDEF` ends: they are no data, as
/// [`read_file`] and [`read_pack`] read them, or kept as values ([`keep_undef`]).
const UNDEF_NO_DATA: &str = ", read as no data";
const UNDEF_KEPT: &str = ", kept as values";

/// Keeps the cells of `r`, a grid [`read_file`] or [`read_pack`] read, that equal its descriptor's
/// `UNDEF` as values (`"undef": false`, #3888): `r` is left with no no-data value, its bands'
/// statistics are worked out again with those cells in, and the notice counting them says they are
/// kept. The reader holds each cell's stored value, `UNDEF`'s too, so no cell is read again or
/// copied. Returns whether it took the no-data value away: not for an `UNDEF` that isn't a finite
/// number (there is none to take, and its cells are left as the read left them, as its notice
/// says), nor when no cell equals `UNDEF` (nothing is hidden, so the grid is left as read).
pub fn keep_undef(r: &mut Raster) -> bool {
    let Some(undef) = r.nodata.map(|v| v as f32).filter(|v| v.is_finite()) else { return false };
    // The cells the no-data value hides, as the statistics leave them out (compared in `f32`).
    if !r.bands.iter().any(|b| b.data.contains(&undef)) {
        return false;
    }
    r.nodata = None;
    r.undef_kept = true;
    // A GrADS grid has one band and no alpha: each band counts every finite cell now.
    for band in &mut r.bands {
        band.stats = super::BandStats::of_band(&band.data, f32::is_finite, None, 0.0, None);
    }
    let notes: Vec<crate::loss::Note> = r.lost.drain(..).collect();
    for note in notes {
        let counted = note.text.ends_with(UNDEF_NO_DATA) && note.text.contains(" UNDEF (");
        r.lost.push(if counted { note.map_text(|t| format!("{}{UNDEF_KEPT}", t.strip_suffix(UNDEF_NO_DATA).unwrap_or(&t))) } else { note });
    }
    true
}

/// Whether `r`, a grid [`read_file`] or [`read_pack`] read, had its cells equal to `UNDEF` kept as
/// values by [`keep_undef`]: what a read of a layer again tells it to keep its choice, or not.
pub fn undef_kept_in(r: &Raster) -> bool {
    r.undef_kept
}

/// A degree value for a notice, without the noise of its binary sum (359.95000000000005).
fn shown(v: f64) -> f64 {
    (v * 1e9).round() / 1e9
}

/// What else the file holds past the grid read, where none was chosen ([`Descriptor::pick`]): its
/// variables, levels and `held` times, as `whose` says them.
fn left_out(d: &Descriptor, held: u64, whose: &str) -> Option<crate::loss::Note> {
    let var = d.variable().ok()?;
    let Chosen { level, time, given: [variable_given, level_given, time_given], .. } = d.chosen;
    let mut held_too = Vec::new();
    if d.vars.len() > 1 && !variable_given {
        held_too.push(format!("{} variables ({})", d.vars.len(), d.names()));
    }
    if var.grids > 1 && !level_given {
        held_too.push(format!("{} levels of {}", var.grids, var.name));
    }
    if held > 1 && !time_given {
        held_too.push(format!("{held} times"));
    }
    (!held_too.is_empty()).then(|| {
        let level = if level == 0 { "first level".to_string() } else { format!("level {level}") };
        let time = if time == 0 { "the first time".to_string() } else { format!("time {time}") };
        crate::loss::Note::loss(
            crate::loss::LossCode::DroppedFeature,
            format!("only {}'s {level} at {time} is read: {whose} {}", var.name, held_too.join(", ")),
        )
    })
}

/// [`read_file`] from the data file's reader `source` of `len` bytes, holding at most `max` cells.
fn read(d: &Descriptor, name: &str, mut source: impl Read + Seek, len: u64, max: usize) -> Result<Raster> {
    d.check_size(max)?;
    let (w, h) = (d.x.count, d.y.count);
    let x_span = d.x.step * (w - 1) as f64;
    let too_large = || bad("its sizes overflow");
    let time = d.time_span().ok_or_else(too_large)?;
    // Times are whole blocks after the file's header; what is left past the last isn't read.
    let body = len.saturating_sub(d.file_header);
    let held = body / time;
    let rest = body % time;
    if held == 0 {
        return Err(bad(format!(
            "its data file is {len} bytes, fewer than the {} one time of its variables takes",
            time.saturating_add(d.file_header)
        )));
    }
    if d.chosen.time >= held {
        return Err(past("time", d.chosen.time, held, "its data file"));
    }
    source.seek(SeekFrom::Start(d.grid_at().ok_or_else(too_large)?))?;
    if d.sequential {
        let mut m = [0u8; 4];
        source.read_exact(&mut m)?;
        d.check_marker(&m)?;
    }
    let mut data = super::filled(w, h, 0f32)?;
    let row_bytes = w * d.sample.size();
    let mut line = vec![0u8; row_bytes];
    let undef32 = d.undef as f32;
    let (mut undefs, mut rounded) = (0u64, 0u64);
    crate::progress::begin(h);
    for i in 0..h {
        crate::progress::step(1)?;
        source.read_exact(&mut line)?;
        // Raster rows run north to south; the file's run south to north unless `yrev`.
        let row = if d.yrev { i } else { h - 1 - i };
        let cells = data.get_mut(row * w..(row + 1) * w).ok_or_else(too_large)?;
        for (cell, raw) in cells.iter_mut().zip(line.chunks_exact(d.sample.size())) {
            let v = d.sample.value(raw, d.big_endian);
            let v32 = v as f32;
            // A float is compared with UNDEF as the file can hold it (in `f32`); an integer exactly,
            // so one that rounds onto UNDEF is counted as rounded, as the other readers count it.
            let is_undef = match d.sample {
                Sample::F32 => v32 == undef32 || (d.undef.is_nan() && v32.is_nan()),
                _ => v == d.undef,
            };
            if is_undef {
                undefs += 1;
            } else if !v.is_nan() && (f64::from(v32) != v || v32 == undef32) {
                rounded += 1;
            }
            *cell = v32;
        }
    }
    // The western edge, moved to −180…180° when every center lies at or past 180°.
    let turn = if d.x.start >= 180.0 { 360.0 } else { 0.0 };
    let west = d.x.start - d.x.step / 2.0 - turn;
    let (first_center, east_center) = (d.x.start - turn, d.x.start + x_span - turn);
    let mut lost = crate::loss::Notes::default();
    if east_center > 180.0 {
        lost.push(format!("its longitudes run from {}° to {}°, past 180°, and are kept as given", shown(first_center), shown(east_center)));
    }
    let north = d.y.start + d.y.step * (h as f64 - 0.5);
    let gt = GeoTransform { origin_x: west, origin_y: north, pixel_width: d.x.step, pixel_height: -d.y.step };
    let nodata = Some(d.undef).filter(|u| u.is_finite());
    let mut r = Raster::new(name, w as u32, h as u32, vec![data], gt, Crs::LonLat, nodata, ColorHint::Gray, d.sample.name())?;
    r.crs_assumed = true;
    r.lost.push(crate::loss::Note::loss(
        crate::loss::LossCode::AssumedCrs,
        "a GrADS descriptor doesn't say its coordinate system, so its grid is read as WGS 84 longitude/latitude",
    ));
    r.lost.extend(lost);
    let times = |n: u64| if n == 1 { "1 time".to_string() } else { format!("{n} times") };
    if held != d.times {
        let past = if rest > 0 { format!(", and {rest} bytes past them, which aren't read") } else { String::new() };
        let text = format!("TDEF gives {}, but the data file holds {}{past}", times(d.times), times(held));
        r.lost.push(crate::loss::Note::loss(crate::loss::LossCode::DroppedFeature, text));
    } else if rest > 0 {
        let text = format!("the data file has {rest} bytes past its last whole time, which aren't read");
        r.lost.push(crate::loss::Note::loss(crate::loss::LossCode::DroppedFeature, text));
    }
    if let Some(note) = left_out(d, held, "the file holds") {
        r.lost.push(note);
    }
    match undefs {
        0 => {}
        1 => r.lost.push(format!("1 of its {} cells is UNDEF ({}){UNDEF_NO_DATA}", w * h, d.undef_text)),
        n => r.lost.push(format!("{n} of its {} cells are UNDEF ({}){UNDEF_NO_DATA}", w * h, d.undef_text)),
    }
    if rounded > 0 {
        r.rounded = vec![rounded];
    }
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn read_bytes(ctl: &str, data: &[u8]) -> Result<Raster> {
        read(&Descriptor::parse(ctl)?, "t", Cursor::new(data), data.len() as u64, 1 << 20)
    }

    fn texts(r: &Raster) -> Vec<String> {
        r.lost.iter().map(|n| n.text.clone()).collect()
    }

    /// The Hidroestimador's descriptor (INPE), on a 4 × 3 grid.
    const RAIN: &str = "DSET ^S11166352_202612060120.bin\nOPTIONS yrev\nUNDEF  0\nTITLE  Instantaneous rainfall\n\
        XDEF 4 LINEAR  278.00  0.5\nYDEF 3 LINEAR  -44.95  0.25\nZDEF   01 LEVELS 1\nTDEF   31 LINEAR 23:59Z06Dec2026 1dy\n\
        VARS 1\nrr    0 -1,40,2,1 Instantaneous rainfall(x10)\nENDVARS\n";

    #[test]
    fn reads_unsigned_little_endian_integers_north_first() {
        // Stored north to south (`yrev`), 2-byte unsigned little-endian; 0 is UNDEF.
        let cells: [u16; 12] = [0, 603, 0, 1, 2, 0, 0, 65535, 0, 0, 7, 0];
        let data: Vec<u8> = cells.iter().flat_map(|v| v.to_le_bytes()).collect();
        let r = read_bytes(RAIN, &data).unwrap();
        assert_eq!((r.width, r.height, r.data_type.as_str(), r.nodata, r.crs), (4, 3, "UInt16", Some(0.0), Crs::LonLat));
        assert_eq!(r.value(0, 1, 0), Some(603.0));
        assert_eq!(r.value(0, 3, 1), Some(65535.0), "unsigned, not -1");
        assert_eq!(r.value(0, 2, 2), Some(7.0));
        assert_eq!(r.value(0, 0, 0), None, "UNDEF is no data");
        // 278° is 82° W: the western edge is half a cell before it; the north edge half a cell past
        // the last row's center.
        let t = r.transform;
        assert!((t.origin_x - (278.0 - 360.0 - 0.25)).abs() < 1e-9, "{t:?}");
        assert!((t.origin_y - (-44.95 + 0.5 + 0.125)).abs() < 1e-9, "{t:?}");
        assert!((t.pixel_width - 0.5).abs() < 1e-12 && (t.pixel_height + 0.25).abs() < 1e-12);
        assert!(r.crs_assumed);
        assert_eq!(r.lost.first().and_then(|n| n.loss), Some(crate::loss::LossCode::AssumedCrs));
        assert_eq!(r.lost.get(1).and_then(|n| n.loss), Some(crate::loss::LossCode::DroppedFeature), "the TDEF note");
        assert_eq!(
            texts(&r)[1..],
            ["TDEF gives 31 times, but the data file holds 1 time", "7 of its 12 cells are UNDEF (0), read as no data"]
        );
    }

    /// A descriptor given as text for a data file published without one (#3888): read as its own
    /// `.ctl` reads it, its `DSET` (a template here, which a `.ctl` can't use) and `OPTIONS template`
    /// set aside and said; one with no `DSET` at all says nothing more.
    #[test]
    fn a_descriptor_given_as_text_reads_a_data_file_as_its_own_ctl_does() {
        let cells: [u16; 12] = [0, 603, 0, 1, 2, 0, 0, 9, 0, 0, 7, 0];
        let data: Vec<u8> = cells.iter().flat_map(|v| v.to_le_bytes()).collect();
        let own = read(&Descriptor::parse(RAIN).unwrap(), "S1", Cursor::new(&data), data.len() as u64, 1 << 20).unwrap();
        let templated = RAIN.replace("DSET ^S11166352_202612060120.bin\nOPTIONS yrev", "dset ^S%y4%m2%d2.bin\nOPTIONS template yrev");
        assert!(Descriptor::parse(&templated).is_err(), "a .ctl can't use it");
        let given = read_given(&templated, &data, "S1.bin", &Pick::default(), 1 << 20).unwrap();
        assert_eq!((given.width, given.height, given.nodata, given.transform), (own.width, own.height, own.nodata, own.transform));
        let bits = |r: &Raster| r.bands[0].data.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
        assert_eq!(bits(&given), bits(&own));
        assert_eq!(given.name, "S1");
        assert_eq!(
            texts(&given)[3..],
            ["the GrADS descriptor given (\"ctl\") is read with this data file, its DSET ^S%y4%m2%d2.bin and OPTIONS template set aside"]
        );
        // Each kind is said once, however often it is given.
        let twice = format!("DSET ^a.bin\nOPTIONS template\n{templated}");
        assert_eq!(
            texts(&read_given(&twice, &data, "S1.bin", &Pick::default(), 1 << 20).unwrap())[3..],
            [
                "the GrADS descriptor given (\"ctl\") is read with this data file, its 2 DSET lines (the first DSET ^a.bin) and OPTIONS template set aside"
            ]
        );
        let bare = RAIN.replace("DSET ^S11166352_202612060120.bin\n", "");
        assert_eq!(texts(&read_given(&bare, &data, "S1.bin", &Pick::default(), 1 << 20).unwrap()), texts(&own));
        // A variable inside VARS named `dset` or `options` is preserved, not treated as a directive.
        let dset_var = RAIN.replace("rr    0 -1,40,2,1", "dset  0 -1,40,2,1");
        let with_dset_var = read_given(&dset_var, &data, "S1.bin", &Pick::default(), 1 << 20).unwrap();
        assert_eq!(bits(&with_dset_var), bits(&own));
        let long = format!("{RAIN}{}", "*".repeat(1 << 20));
        let e = read_given(&long, &data, "S1.bin", &Pick::default(), 1 << 20).unwrap_err().to_string();
        assert!(e.ends_with("GrADS descriptor: it is more than the 1048576 bytes read"), "{e}");
    }

    /// `"undef": false` (#3888): the cells equal to UNDEF keep their value, the grid has no no-data
    /// value, the count says they are kept, and the other notices are left as they were.
    #[test]
    fn undef_cells_are_kept_as_values_when_asked() {
        let cells: [u16; 12] = [0, 603, 0, 1, 2, 0, 0, 9, 0, 0, 7, 0];
        let data: Vec<u8> = cells.iter().flat_map(|v| v.to_le_bytes()).collect();
        let mut r = read_bytes(RAIN, &data).unwrap();
        let s = &r.bands[0].stats;
        assert_eq!((s.count, s.min, s.max, s.no_value), (5, 1.0, 603.0, 7), "UNDEF left out as read");
        assert!(keep_undef(&mut r));
        assert_eq!((r.nodata, r.value(0, 0, 0), r.value(0, 1, 0)), (None, Some(0.0), Some(603.0)));
        // The statistics count the cells kept: the stretch, colour bar and raster statistics see them.
        let s = &r.bands[0].stats;
        assert_eq!((s.count, s.min, s.max, s.no_value), (12, 0.0, 603.0, 0));
        assert_eq!(
            texts(&r)[1..],
            ["TDEF gives 31 times, but the data file holds 1 time", "7 of its 12 cells are UNDEF (0), kept as values"]
        );
        assert_eq!(r.lost.get(2).and_then(|n| n.loss), None, "nothing is lost");
        assert!(undef_kept_in(&r));
        // A grid with no UNDEF cell has nothing to keep: it is left as read, its no-data value too.
        let mut clean = read_bytes(RAIN, &[1u8, 0].repeat(12)).unwrap();
        assert!(!keep_undef(&mut clean));
        assert_eq!(clean.nodata, Some(0.0));
        assert!(!undef_kept_in(&clean));
        assert!(!texts(&clean).iter().any(|t| t.contains("UNDEF")), "{:?}", clean.lost);
        // A NaN UNDEF gives no no-data value: its cells stay what the read made them, as said.
        let nan = "DSET ^f.bin\nUNDEF NaN\nXDEF 1 LINEAR 0 1\nYDEF 1 LINEAR 0 1\nZDEF 1 LINEAR 1 1\nTDEF 1 LINEAR 00Z01JAN2000 1hr\n\
            VARS 1\nv 0 99 v\nENDVARS\n";
        let mut r = read_bytes(nan, &f32::NAN.to_le_bytes()).unwrap();
        assert!(!keep_undef(&mut r), "nothing taken");
        assert!(!undef_kept_in(&r));
        assert!(texts(&r).iter().any(|t| t == "1 of its 1 cells is UNDEF (NaN), read as no data"), "{:?}", r.lost);
        // An Int32 cell that rounds onto UNDEF in f32 is masked as no data without an UNDEF notice:
        // keep_undef still takes the no-data value away and undef_kept_in records that it did.
        let int32 = "DSET ^f.bin\nUNDEF 16777216\nXDEF 1 LINEAR 0 1\nYDEF 1 LINEAR 0 1\nZDEF 1 LINEAR 1 1\nTDEF 1 LINEAR 00Z01JAN2000 1hr\n\
            VARS 1\nv 0 -1,40,4 v\nENDVARS\n";
        let mut r = read_bytes(int32, &16_777_217i32.to_le_bytes()).unwrap();
        assert_eq!((r.nodata, r.bands[0].stats.count, r.bands[0].stats.no_value), (Some(16_777_216.0), 0, 1));
        assert!(!texts(&r).iter().any(|t| t.contains("UNDEF")), "{:?}", r.lost);
        assert!(keep_undef(&mut r));
        assert_eq!((r.nodata, r.bands[0].stats.count, r.bands[0].stats.no_value), (None, 1, 0));
        assert!(undef_kept_in(&r));
        // An UNDEF that overflows f32 to infinity cannot keep a finite value, even if a cell is inf.
        let inf = "DSET ^f.bin\nUNDEF 1e39\nXDEF 1 LINEAR 0 1\nYDEF 1 LINEAR 0 1\nZDEF 1 LINEAR 1 1\nTDEF 1 LINEAR 00Z01JAN2000 1hr\n\
            VARS 1\nv 0 99 v\nENDVARS\n";
        let mut r = read_bytes(inf, &f32::INFINITY.to_le_bytes()).unwrap();
        assert!(!keep_undef(&mut r));
        assert_eq!(r.nodata, Some(1e39), "its no-data value is left as read");
        assert!(!undef_kept_in(&r));
    }

    #[test]
    fn reads_a_sequential_big_endian_file_of_two_variables_and_three_times() {
        // a: 2 levels stored top to bottom (`zrev`); b: one. South first (no `yrev`). 2 × 2 cells.
        let ctl = "* a comment\nDSET ^x.dat\nUNDEF -9.99e8\nOPTIONS sequential big_endian zrev\nXDEF 2 LEVELS 10 11\n\
            YDEF 2 LINEAR 0 1\nZDEF 2 LEVELS 1000\n 500\nTDEF 3 LINEAR 00Z01JAN2000 1hr\nVARS 2\na 2 99 first\nb 0 99 second\nENDVARS\n";
        let mut data = Vec::new();
        for t in 0..3 {
            for (var, levels) in [(1, 2), (2, 1)] {
                for z in 0..levels {
                    data.extend_from_slice(&16u32.to_be_bytes());
                    for cell in 0..4 {
                        let v = if (t, var, z, cell) == (0, 1, 1, 3) { -9.99e8 } else { (t * 1000 + var * 100 + z * 10 + cell) as f32 };
                        data.extend_from_slice(&v.to_be_bytes());
                    }
                    data.extend_from_slice(&16u32.to_be_bytes());
                }
            }
        }
        let r = read_bytes(ctl, &data).unwrap();
        assert_eq!((r.width, r.height, r.data_type.as_str()), (2, 2, "Float32"));
        // The bottom level is stored last; its south row comes first in the file.
        assert_eq!([r.value(0, 0, 1), r.value(0, 1, 1), r.value(0, 0, 0), r.value(0, 1, 0)], [Some(110.0), Some(111.0), Some(112.0), None]);
        assert!((r.transform.origin_x - 9.5).abs() < 1e-9 && (r.transform.origin_y - 1.5).abs() < 1e-9);
        assert_eq!(
            texts(&r)[1..],
            [
                "only a's first level at the first time is read: the file holds 2 variables (a, b), 2 levels of a, 3 times",
                "1 of its 4 cells is UNDEF (-9.99e8), read as no data",
            ]
        );
        assert_eq!(r.lost.get(1).and_then(|n| n.loss), Some(crate::loss::LossCode::DroppedFeature));
        // A file header and time trailers lie outside the records, and are read with them.
        let framed = ctl.replace("OPTIONS", "FILEHEADER 5\nTRAILERBYTES 4\nOPTIONS");
        let mut with = vec![1; 5];
        for t in data.chunks(72) {
            with.extend_from_slice(t);
            with.extend([2; 4]);
        }
        let r = read_bytes(&framed, &with).unwrap();
        assert_eq!(r.value(0, 1, 1), Some(111.0));
        assert!(!texts(&r).iter().any(|t| t.contains("bytes past")), "{:?}", r.lost);
        // A marker that isn't the grid's size is refused.
        let mut wrong = data.clone();
        // The bottom level's leading marker, its last (big-endian) byte.
        wrong[24 + 3] = 15;
        let e = read_bytes(ctl, &wrong).unwrap_err().to_string();
        assert!(e.ends_with("a sequential record's marker gives 15 bytes, not the grid's 16"), "{e}");
    }

    #[test]
    fn the_grid_picked_is_read_whole_and_by_box() {
        // a: 3 levels; b: one; c: 2 levels; 4 times of 2 × 2 cells, each valued by its place.
        let head = "DSET ^x.dat\nUNDEF -1\nXDEF 2 LINEAR 10 1\nYDEF 2 LINEAR 0 1\nZDEF 3 LEVELS 1000 850 500\n\
            TDEF 4 LINEAR 00Z01JAN2000 1hr\nVARS 3\na 3 99 x\nb 0 99 x\nC 2 99 x\nENDVARS\n";
        for options in ["", "OPTIONS zrev\n", "OPTIONS sequential zrev yrev\n", "FILEHEADER 3\nTHEADER 4\nXYHEADER 8\n"] {
            let ctl = format!("{options}{head}");
            let d = Descriptor::parse(&ctl).unwrap();
            let mut data = vec![9u8; d.file_header as usize];
            for t in 0..4 {
                data.extend(vec![9u8; d.time_header as usize]);
                for (var, levels) in [(1, 3), (2, 1), (3, 2)] {
                    for stored in 0..levels {
                        let z = if d.zrev { levels - 1 - stored } else { stored };
                        let marker = if d.sequential { 16u32.to_le_bytes().to_vec() } else { Vec::new() };
                        data.extend(&marker);
                        data.extend(vec![9u8; d.grid_header as usize]);
                        for row in 0..2 {
                            for col in 0..2 {
                                let south = if d.yrev { 1 - row } else { row };
                                data.extend(((t * 1000 + var * 100 + z * 10 + south * 2 + col) as f32).to_le_bytes());
                            }
                        }
                        data.extend(&marker);
                    }
                }
            }
            for (variable, level, time, base) in [
                (None, None, None, 100.0),
                (None, Some(2), None, 120.0),
                (Some("b"), None, Some(1), 1200.0),
                (Some("b"), Some(0), Some(0), 200.0),
                (Some("c"), Some(1), Some(3), 3310.0),
                (Some("C"), None, Some(2), 2300.0),
            ] {
                let pick = Pick { variable: variable.map(str::to_string), level, time };
                assert_eq!(pick.text().map_or(Ok(Pick::default()), |t| Pick::of_text(&t)).unwrap(), pick);
                let picked = d.clone().pick(&pick).unwrap();
                let r = read(&picked, "x", std::io::Cursor::new(&data), data.len() as u64, 1 << 20).unwrap();
                // North first: the south row's first cell is the grid's base value.
                assert_eq!([r.value(0, 0, 1), r.value(0, 1, 0)], [Some(base), Some(base + 3.0)], "{options}{pick:?}");
                // The box of the north-east cell alone, from its octets.
                let b = picked.box_rows([10.6, 0.6, 11.4, 1.4]).unwrap();
                let part = read_box(&picked, "x", &b, &data[b.first as usize..=b.last as usize], 1 << 20).unwrap();
                assert_eq!((part.width, part.height, part.value(0, 0, 0)), (1, 1, Some(base + 3.0)), "{options}{pick:?}");
                if let Some(at) = b.marker {
                    picked.check_marker(&data[at as usize..at as usize + 4]).unwrap();
                }
                // Only what wasn't chosen is said left out.
                let said = |r: &Raster| texts(r).into_iter().find(|t| t.contains(" is read: "));
                assert_eq!(
                    said(&r).is_none(),
                    variable.is_some() && time.is_some() && (level.is_some() || variable == Some("b")),
                    "{pick:?}"
                );
                if pick.text().as_deref() == Some("[level=2]") {
                    assert_eq!(
                        said(&r).as_deref(),
                        Some("only a's level 2 at the first time is read: the file holds 3 variables (a, b, C), 4 times")
                    );
                }
            }
            let refused = |variable: Option<&str>, level, time| {
                let pick = Pick { variable: variable.map(str::to_string), level, time };
                let read = d.clone().pick(&pick).and_then(|d| read(&d, "x", std::io::Cursor::new(&data), data.len() as u64, 1 << 20));
                read.unwrap_err().to_string()
            };
            assert!(refused(Some("rr"), None, None).ends_with("it has no variable rr: it has a, b, C"));
            assert!(refused(None, Some(3), None).ends_with("it has no level 3: a has 3 levels, 0 to 2"));
            assert!(refused(Some("b"), Some(1), None).ends_with("it has no level 1: b has 1 level, level 0"));
            assert!(refused(None, None, Some(4)).ends_with("it has no time 4: its data file has 4 times, 0 to 3"));
            let far = d.clone().pick(&Pick { time: Some(u64::MAX), ..Pick::default() }).unwrap();
            assert!(far.box_rows([10.0, 0.0, 11.0, 1.0]).is_err());
        }
    }

    #[test]
    fn a_picks_text_says_it_again() {
        let pick =
            |variable: &str, level, time| Pick { variable: Some(variable).filter(|v| !v.is_empty()).map(str::to_string), level, time };
        for (pick, text) in [
            (pick("rr", None, None), "rr"),
            (pick("rr", Some(2), Some(3)), "rr[level=2,time=3]"),
            (pick("", None, Some(3)), "[time=3]"),
            (pick("a[1]", None, None), "a[1][]"),
        ] {
            assert_eq!(pick.text().as_deref(), Some(text));
            assert_eq!(Pick::of_text(text).unwrap(), pick);
            let kept = pick.kept().unwrap();
            assert!(is_kept_pick(&kept) && !is_kept_pick(text));
            assert_eq!(Pick::of_text(&kept).unwrap(), pick);
        }
        assert_eq!((Pick::default().text(), Pick::default().kept()), (None, None));
        for text in ["rr[level=x]", "rr[member=1]", "rr[2]"] {
            assert!(Pick::of_text(text).is_err(), "{text}");
        }
    }

    #[test]
    fn headers_trailers_byte_orders_and_rounding() {
        // A 3-byte file header; 4-byte time and grid headers and trailers; signed 2-byte integers,
        // byte-swapped (big-endian on the little-endian machines RustGIS runs on).
        let ctl = "DSET ^d.bin\n# a comment\nUNDEF -1\nOPTIONS byteswapped\nFILEHEADER 3\nTHEADER 4\nTRAILERBYTES 4\n\
            XYHEADER 4\nXYTRAILER 4\nXDEF 2 LINEAR 175 10\nYDEF 1 LINEAR 5 1\nZDEF 1 LINEAR 1 1\nTDEF 1 LINEAR 1jan2000 1dy\n\
            VARS 1\nv 0 -1,40,2,-1 x\nENDVARS\n";
        let grid = |values: &[u8]| -> Vec<u8> { [&[9u8; 3 + 4 + 4][..], values, &[9u8; 4 + 4]].concat() };
        let r = read_bytes(ctl, &grid(&[(-300i16).to_be_bytes(), 4i16.to_be_bytes()].concat())).unwrap();
        assert_eq!((r.value(0, 0, 0), r.value(0, 1, 0), r.data_type.as_str()), (Some(-300.0), Some(4.0), "Int16"));
        // Longitudes that start before 180° and run past it are kept, and said.
        assert!((r.transform.origin_x - 170.0).abs() < 1e-9);
        assert_eq!(texts(&r)[1..], ["its longitudes run from 175° to 185°, past 180°, and are kept as given"]);
        // Little-endian 4-byte integers at 5°: a clean file says only the assumed system; one past
        // 2^24 is counted as rounded; bytes past the last time are said.
        let ctl4 = ctl
            .replace("-1,40,2,-1", "-1,40,4")
            .replace("XDEF 2 LINEAR 175 10", "XDEF 1 LINEAR 5 1")
            .replace("byteswapped", "little_endian");
        let r = read_bytes(&ctl4, &grid(&7i32.to_le_bytes())).unwrap();
        assert_eq!((r.value(0, 0, 0), r.lost.len(), r.rounded.clone()), (Some(7.0), 1, vec![]), "{:?}", r.lost);
        let mut data = grid(&16_777_217i32.to_le_bytes());
        data.extend([0, 0]);
        let r = read_bytes(&ctl4, &data).unwrap();
        assert_eq!((r.rounded.clone(), r.data_type.as_str()), (vec![1], "Int32"));
        assert_eq!(texts(&r)[1..], ["the data file has 2 bytes past its last whole time, which aren't read"]);
        assert_eq!(r.lost.get(1).and_then(|n| n.loss), Some(crate::loss::LossCode::DroppedFeature));
        // A Float32 NaN is no data already, not a value changed by rounding.
        let r = read_bytes(&ctl4.replace("-1,40,4", "99"), &grid(&f32::NAN.to_le_bytes())).unwrap();
        assert_eq!((r.rounded.clone(), r.value(0, 0, 0), r.lost.len()), (vec![], None, 1), "{:?}", r.lost);
        // `little_endian` doesn't undo `byteswapped`, in either order, as in GrADS on these machines.
        let data = grid(&[(-300i16).to_be_bytes(), 4i16.to_be_bytes()].concat());
        for options in ["byteswapped little_endian", "little_endian byteswapped"] {
            let r = read_bytes(&ctl.replace("byteswapped", options), &data).unwrap();
            assert_eq!(r.value(0, 0, 0), Some(-300.0), "{options}");
        }
        // An integer that rounds onto UNDEF in `f32` is counted as rounded, as the other readers count it, and
        // reads as no data, as it does there; UNDEF itself is counted as UNDEF.
        let undef = ctl4.replace("UNDEF -1", "UNDEF 16777216");
        let r = read_bytes(&undef, &grid(&16_777_217i32.to_le_bytes())).unwrap();
        assert_eq!((r.rounded.clone(), r.value(0, 0, 0), texts(&r).len()), (vec![1], None, 1), "{:?}", r.lost);
        let r = read_bytes(&undef, &grid(&16_777_216i32.to_le_bytes())).unwrap();
        assert_eq!(
            (r.rounded.clone(), texts(&r)[1..].to_vec()),
            (vec![], vec!["1 of its 1 cells is UNDEF (16777216), read as no data".to_string()])
        );
    }

    #[test]
    fn a_cancelled_read_stops() {
        let data: Vec<u8> = (1..=12u16).flat_map(|v| v.to_le_bytes()).collect();
        let _stop = crate::progress::also_stop_when(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)));
        assert!(matches!(read_bytes(RAIN, &data), Err(DataError::Cancelled)));
    }

    #[test]
    fn hostile_or_unread_descriptors_are_refused() {
        let base = RAIN.to_string();
        let cases: [(String, &str); 21] = [
            (base.replace("^S11166352_202612060120.bin", "^../up.bin"), "must be in the descriptor's folder"),
            (base.replace("^S11166352_202612060120.bin", "^C:x.bin"), "must be in the descriptor's folder"),
            (base.replace("^S11166352_202612060120.bin", "/etc/passwd"), "only a data file named beside the descriptor"),
            (base.replace("^S11166352_202612060120.bin", "^rain_%y4.bin"), "is a template"),
            (base.replace("ENDVARS\n", ""), "VARS has no ENDVARS"),
            (base.replace("XDEF 4", "XDEF 99999999999"), "XDEF 99999999999: the count must be 1 to"),
            (base.replace("XDEF 4", "XDEF 0"), "XDEF 0: the count must be 1 to"),
            (base.replace("LINEAR  278.00  0.5", "LEVELS 1 2 4 5"), "XDEF LEVELS aren't evenly spaced"),
            (base.replace("LINEAR  278.00  0.5", "GAUSR40 1"), "XDEF gausr40: only LINEAR and LEVELS are read"),
            (base.replace("0.25", "-0.25"), "YDEF: the step must be a positive number"),
            (format!("PDEF 10 10 lcc\n{base}"), "PDEF 10 10 lcc isn't read"),
            (base.replace("-1,40,2,1", "-1,20"), "the units -1,20 aren't read"),
            (base.replace("yrev", "template"), "OPTIONS template isn't read"),
            (format!("{base}FOO 1\n"), "FOO isn't a keyword this reader knows"),
            (format!("{base}DSET ^other.bin\n"), "DSET is given twice"),
            (format!("THEADER 2\n{base}"), "THEADER 2: GrADS reads it in 4-byte words, so it must be a multiple of 4"),
            (base.replace("yrev", "sequential\nXYHEADER 4"), "OPTIONS sequential with THEADER, XYHEADER or XYTRAILER isn't read"),
            // Packed NetCDF or HDF values, which aren't plain binary.
            (format!("{base}UNPACK scale_factor add_offset\n"), "UNPACK scale_factor add_offset isn't read"),
            // A length given twice would move every offset after it one way or the other.
            (format!("FILEHEADER 3\nFILEHEADER 5\n{base}"), "FILEHEADER is given twice"),
            (format!("THEADER 4\nHEADERBYTES 8\n{base}"), "THEADER is given twice (HEADERBYTES is another name for it)"),
            (format!("{base}XYTRAILER 4\nXYTRAILER 8\n"), "XYTRAILER is given twice"),
        ];
        for (ctl, want) in cases {
            let e = Descriptor::parse(&ctl).unwrap_err().to_string();
            assert!(e.contains(want), "{want}: {e}");
        }
        // DSET's name ends at its first whitespace, as GrADS ends it at a space: what follows is no part of it.
        let noted = base.replace("^S11166352_202612060120.bin", "^x.dat   from  INPE");
        assert_eq!(Descriptor::parse(&noted).unwrap().data_file, "x.dat");
        // Levels may run over the next lines; a list cut short is refused.
        let more = base.replace("LINEAR  278.00  0.5", "LEVELS 1 2\n 3\n4");
        assert_eq!(Descriptor::parse(&more).unwrap().x, Axis { start: 1.0, step: 1.0, count: 4 });
        let e = Descriptor::parse(&base.replace("LINEAR  278.00  0.5", "LEVELS 1 2\nYDEF")).unwrap_err().to_string();
        assert!(e.contains("XDEF lists 2 of its 4 levels"), "{e}");
        // A grid larger than the limit, or a file shorter than one time, is refused unread.
        let big = base.replace("XDEF 4", "XDEF 1000000").replace("YDEF 3", "YDEF 1000000");
        let e = read_bytes(&big, &[]).unwrap_err().to_string();
        assert!(e.contains("1000000 × 1000000 cells, more than the 1048576"), "{e}");
        // Off the globe: rows past a pole, columns past a turn.
        let e = read_bytes(&base.replace("-44.95  0.25", "89.9 1"), &[0; 24]).unwrap_err().to_string();
        assert!(e.ends_with("YDEF puts its rows from 89.9° to 91.9°, off the globe (−90…90°)"), "{e}");
        let e = read_bytes(&base.replace("278.00  0.5", "0 180"), &[0; 24]).unwrap_err().to_string();
        assert!(e.ends_with("XDEF puts its columns from 0° to 540°: a longitude grid starts within ±360° and spans at most 360°"), "{e}");
        // Numeric unit codes, as GrADS reads them.
        assert_eq!(Descriptor::parse(&base.replace("-1,40,2,1", "-1.0,40,2,-1.0")).unwrap().sample, Sample::I16);
        let e = read_bytes(RAIN, &[0; 23]).unwrap_err().to_string();
        assert!(e.ends_with("its data file is 23 bytes, fewer than the 24 one time of its variables takes"), "{e}");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn reads_by_path_and_refuses_bytes_alone() {
        let dir = std::env::temp_dir().join(format!("rustgis-grads-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ctl = dir.join("rain.ctl");
        // A title in Latin-1, as some centres write them, doesn't stop the read.
        std::fs::write(&ctl, [RAIN.as_bytes(), b"TITLE Precipita\xe7\xe3o\n"].concat()).unwrap();
        let data: Vec<u8> = (1..=12u16).flat_map(|v| v.to_le_bytes()).collect();
        // The data file is missing, then there.
        let e = super::super::read_path(&ctl).unwrap_err().to_string();
        assert!(e.contains("its data file S11166352_202612060120.bin"), "{e}");
        std::fs::write(dir.join("S11166352_202612060120.bin"), &data).unwrap();
        let r = super::super::read_path(&ctl).unwrap();
        assert_eq!((r.name.as_str(), r.value(0, 0, 0), r.source.clone()), ("rain", Some(1.0), Some(ctl.display().to_string())));
        assert!(!texts(&r).iter().any(|t| t.contains("UNDEF")), "{:?}", r.lost);
        // A byte-order mark, as some Windows editors write one, doesn't hide the first line.
        let marked = dir.join("marked.ctl");
        std::fs::write(&marked, ["\u{feff}".as_bytes(), RAIN.as_bytes()].concat()).unwrap();
        assert_eq!(super::super::read_path(&marked).map(|r| r.value(0, 0, 0)).map_err(|e| e.to_string()), Ok(Some(1.0)));
        let e = super::super::read_bytes("rain.ctl", RAIN.as_bytes()).unwrap_err().to_string();
        assert!(e.contains(NEEDS_ITS_DATA), "{e}");
        let said = super::super::elevation_ignores("rain.CTL", Some("rr"), Some("EPSG:4326"));
        assert_eq!(
            said.as_deref(),
            Some(
                "the \"layer\" and \"crs\" given are ignored: a GrADS descriptor's grid is chosen with \"variable\" and \"index\", and a GrADS grid is read as WGS 84 longitude/latitude"
            )
        );
        assert_eq!(super::super::elevation_ignores("rain.ctl", Some(" "), None), None);
        // A descriptor past the limit is refused unparsed.
        let long = dir.join("long.ctl");
        std::fs::write(&long, format!("{RAIN}{}", "*".repeat(MAX_DESCRIPTOR_BYTES as usize))).unwrap();
        let e = super::super::read_path(&long).unwrap_err().to_string();
        assert!(e.ends_with("GrADS descriptor: it is more than the 1048576 bytes read"), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The data file's address beside the descriptor's: its folder, the query and fragment kept,
    /// and no name that could change where the request goes.
    #[test]
    fn the_data_file_is_fetched_beside_the_descriptor() {
        let d = Descriptor::parse(RAIN).unwrap();
        let url = |u: &str| d.data_file_url(u).map_err(|e| e.to_string());
        let named = Descriptor::parse(&RAIN.replace("S11166352_202612060120.bin", "rain_1.bin")).unwrap();
        assert_eq!(named.data_file_url("https://x.org/a/r.ctl").as_deref().ok(), Some("https://x.org/a/rain_1.bin"));
        assert_eq!(
            url("https://ftp.example.br/goes/S11166352_202612060120.ctl?token=1#x").as_deref(),
            Ok("https://ftp.example.br/goes/S11166352_202612060120.bin?token=1#x")
        );
        assert_eq!(url("http://127.0.0.1:80/a.ctl").as_deref(), Ok("http://127.0.0.1:80/S11166352_202612060120.bin"));
        // No folder to look in: a name with no host path, or one that isn't an address.
        for bad_address in ["https://ftp.example.br", "rain.ctl", ""] {
            let e = url(bad_address).unwrap_err();
            assert!(e.ends_with("its address has no folder to fetch the data file from"), "{bad_address}: {e}");
        }
        // A name from the file that would reach past its folder, host, query or encoding.
        for name in
            ["a?x=1.bin", "a#b.bin", "é.bin", "a@b.bin", ".hidden.bin", "^_rain.bin", "_rain.bin", "-rain.bin", "~rain.bin", "+rain.bin"]
        {
            let d = Descriptor::parse(&RAIN.replace("S11166352_202612060120.bin", name)).unwrap();
            let e = d.data_file_url("https://x.org/a.ctl").unwrap_err().to_string();
            assert!(e.contains(&format!("its data file name {name} can't be fetched by address")), "{name}: {e}");
        }
        // A long name is shown cut to its first 64 characters.
        let long = format!("a?{}.bin", "x".repeat(5000));
        let d = Descriptor::parse(&RAIN.replace("S11166352_202612060120.bin", &long)).unwrap();
        let e = d.data_file_url("https://x.org/a.ctl").unwrap_err().to_string();
        assert!(e.contains(&format!("its data file name {}… can't be fetched by address", &long[..64])), "{}", e.len());
    }

    /// A grid the read couldn't hold is refused from the descriptor alone, before any data is asked for.
    #[test]
    fn the_grid_is_checked_before_the_data_file_is_asked_for() {
        let big = Descriptor::parse(&RAIN.replace("XDEF 4 LINEAR  278.00  0.5", "XDEF 1048576 LINEAR 0 0.0001")).unwrap();
        let e = big.check_size(1 << 20).unwrap_err().to_string();
        assert!(e.ends_with("the grid is 1048576 × 3 cells, more than the 1048576 RustGIS holds in one raster"), "{e}");
        assert!(Descriptor::parse(RAIN).unwrap().check_size(1 << 20).is_ok());
        assert!(Descriptor::parse(RAIN).unwrap().check_size(11).is_err());
        // The data file's least size (its header and one time) is known from the descriptor too,
        // and one that can't be added up is refused, so it is never asked for.
        let rain = Descriptor::parse(RAIN).unwrap();
        assert_eq!(rain.min_data_bytes(), Some(24));
        let headed = Descriptor::parse(&format!("FILEHEADER 100\n{RAIN}")).unwrap();
        assert_eq!((headed.min_data_bytes(), headed.check_size(1 << 20).is_ok()), (Some(124), true));
        let huge = Descriptor::parse(&format!("FILEHEADER {}\n{RAIN}", u64::MAX)).unwrap();
        assert_eq!(huge.min_data_bytes(), None);
        assert!(huge.check_size(1 << 20).unwrap_err().to_string().contains("its sizes overflow"));
        let off = Descriptor::parse(&RAIN.replace("-44.95", "-95")).unwrap();
        assert!(off.check_size(1 << 20).unwrap_err().to_string().contains("off the globe"));
    }

    /// A descriptor and its data file packed as one file read as the two files are; anything else, or
    /// a damaged pack, is refused without a panic.
    #[test]
    fn a_descriptor_and_its_data_file_pack_and_read_as_one() {
        let data: Vec<u8> = (1..=12u16).flat_map(|v| v.to_le_bytes()).collect();
        let packed = pack(data.clone(), RAIN.as_bytes()).unwrap();
        assert!(is_pack(&packed) && !is_pack(&data) && !is_pack(RAIN.as_bytes()) && !is_pack(b""));
        let r = read_pack(&packed, "rain", &Pick::default(), 1 << 20).unwrap();
        let by_hand = read_bytes(RAIN, &data).unwrap();
        assert_eq!((r.name.as_str(), r.bands[0].data.clone(), texts(&r)), ("rain", by_hand.bands[0].data.clone(), texts(&by_hand)));
        assert_eq!(r.value(0, 0, 0), Some(1.0));
        // Not a pack, a length longer than what is there, one past the limit, and a cut-off pack.
        let torn = |bytes: &[u8]| read_pack(bytes, "x", &Pick::default(), 1 << 20).unwrap_err().to_string();
        const DAMAGED: &str = "GrADS descriptor: the descriptor and its data file fetched by address are damaged";
        assert_eq!(torn(&data), DAMAGED);
        assert_eq!(torn(PACK_MAGIC), DAMAGED);
        let mut long = vec![0u8; 4];
        long.extend_from_slice(&1000u64.to_le_bytes());
        long.extend_from_slice(PACK_MAGIC);
        assert_eq!(torn(&long), DAMAGED);
        let mut huge = vec![0u8; 4];
        huge.extend_from_slice(&u64::MAX.to_le_bytes());
        huge.extend_from_slice(PACK_MAGIC);
        assert_eq!(torn(&huge), DAMAGED);
        assert!(torn(packed.get(..packed.len() - 9).unwrap_or_default()) == DAMAGED);
        // A descriptor past the limit isn't packed, and a pack's data file shorter than a time is said.
        assert!(pack(Vec::new(), &vec![b'*'; MAX_DESCRIPTOR_BYTES as usize + 1]).is_err());
        let short = pack(vec![1, 2, 3], RAIN.as_bytes()).unwrap();
        assert!(torn(&short).contains("fewer than the"), "{}", torn(&short));
    }

    /// A box whose northern rows end at 90° is read though adding up the steps from its own south
    /// gives 90.00000000000001; a grid off the globe is still refused.
    #[test]
    fn a_box_up_to_the_pole_is_read() {
        let ctl = |y: &str| {
            format!(
                "DSET ^p.bin\nOPTIONS little_endian\nUNDEF -9\nXDEF 4 LINEAR 10 0.1\nYDEF {y}\nZDEF 1 LEVELS 1\n\
                 TDEF 1 LINEAR 00Z01Jan2026 1dy\nVARS 1\nv 0 99 cells\nENDVARS\n"
            )
        };
        let d = Descriptor::parse(&ctl("1801 LINEAR -90 0.1")).unwrap();
        let b = d.box_rows([10.0, -89.85, 10.1, 90.0]).unwrap();
        let run = vec![0u8; (b.last - b.first + 1) as usize];
        let r = read_box(&d, "p", &b, &run, 1 << 20).unwrap();
        assert_eq!((r.width, r.height), (2, 1799));
        assert!(Descriptor::parse(&ctl("1802 LINEAR -90 0.1")).unwrap().check_size(1 << 20).is_err());
    }

    /// A box is held to the most cells before its grid is made, counting the box's, not the whole
    /// grid's; its octets are read where they lie, whatever the buffer.
    #[test]
    fn a_box_is_held_to_the_most_cells() {
        let ctl = "DSET ^p.bin\nUNDEF 255\nXDEF 6 LINEAR 10.5 1\nYDEF 5 LINEAR 20.5 1\nZDEF 1 LEVELS 1\n\
            TDEF 1 LINEAR 00Z01Jan2026 1dy\nVARS 1\nv 0 -1,40,1 cells\nENDVARS\n";
        let d = Descriptor::parse(ctl).unwrap();
        let b = d.box_rows([12.0, 21.0, 14.0, 24.0]).unwrap();
        let run: Vec<u8> = (b.first..=b.last).map(|i| i as u8).collect();
        assert_eq!(read_box(&d, "p", &b, &run, 6).unwrap().bands[0].data, [20.0, 21.0, 14.0, 15.0, 8.0, 9.0]);
        assert!(read_box(&d, "p", &b, &run, 5).unwrap_err().to_string().contains("more than the 5"));
        let mut cells = BoxCells { run: &run, row: 6, from: 2, width: 2, at: 0 };
        let (mut three, mut rest) = ([0u8; 3], Vec::new());
        cells.read_exact(&mut three).unwrap();
        cells.read_to_end(&mut rest).unwrap();
        assert_eq!((three, rest.as_slice()), ([8, 9, 14], [15, 20, 21].as_slice()));
    }

    /// The marker of a sequential record is where a box's plan puts it, and one that doesn't give the
    /// grid's length is refused.
    #[test]
    fn a_box_of_a_sequential_file_checks_its_marker() {
        let ctl = "DSET ^p.bin\nOPTIONS sequential big_endian zrev\nFILEHEADER 3\nUNDEF -9\nXDEF 2 LINEAR 10 1\n\
            YDEF 2 LINEAR 20 1\nZDEF 2 LEVELS 1000 500\nTDEF 1 LINEAR 00Z01Jan2026 1dy\nVARS 1\nv 2 99 cells\nENDVARS\n";
        let d = Descriptor::parse(ctl).unwrap();
        // The second level: past the header and the first record (16 octets and its two markers).
        let b = d.box_rows([9.6, 19.6, 10.4, 20.4]).unwrap();
        assert_eq!((b.marker, b.first, b.last), (Some(27), 31, 38));
        d.check_marker(&16u32.to_be_bytes()).unwrap();
        assert!(d.check_marker(&12u32.to_be_bytes()).unwrap_err().to_string().contains("marker gives 12 bytes, not the grid's 16"));
        assert!(d.check_marker(&[0, 0]).is_err());
    }
}
