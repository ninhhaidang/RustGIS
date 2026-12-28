//! Reads jobs by census block from the Census Bureau's LEHD Origin–Destination Employment
//! Statistics (LODES 8): a state's workplace counts (`tn_wac_S000_JT00_2022.csv`) and its geography
//! crosswalk (`tn_xwalk.csv`), which places each block
//! (<https://lehd.ces.census.gov/data/lodes/LODES8/LODESTechDoc8.1.pdf>).

use std::collections::HashMap;

use crate::{DataError, Result, progress};
use rustgis_geom::Coord;

/// A census block with jobs in it.
#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    /// Its 15-digit code: state, county, tract, block group (its first 12) and block.
    pub code: String,
    /// Its internal point.
    pub place: Coord,
    pub jobs: f64,
}

/// The blocks of an area, and what was left out.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Jobs {
    pub blocks: Vec<Block>,
    /// Blocks with jobs that the crosswalk doesn't place, and rows that can't be read.
    pub unplaced: u64,
    pub unread: u64,
}

/// The columns of a table, by name.
fn columns<const N: usize>(rows: &mut csv::Reader<&[u8]>, names: [&str; N], what: &str) -> Result<[usize; N]> {
    let header = rows.headers().map_err(|e| DataError::Format(format!("the {what} can't be read: {e}")))?;
    let mut out = [0; N];
    for (slot, name) in out.iter_mut().zip(names) {
        *slot = header
            .iter()
            .position(|h| h.trim_start_matches('\u{feff}').eq_ignore_ascii_case(name))
            .ok_or_else(|| DataError::Format(format!("the {what} has no '{name}' column")))?;
    }
    Ok(out)
}

/// The jobs (column `C000`, all of them) at the blocks whose code starts with one of `areas`
/// (`47157` is Shelby County, Tennessee); every block when there are none.
pub fn read(workplaces: &[u8], crosswalk: &[u8], areas: &[&str]) -> Result<Jobs> {
    let wanted = |code: &str| areas.is_empty() || areas.iter().any(|a| code.starts_with(a));
    let is_block = |code: &str| code.len() == 15 && code.bytes().all(|b| b.is_ascii_digit());
    let mut out = Jobs::default();
    let mut jobs: HashMap<String, f64> = HashMap::new();
    let mut rows = csv::ReaderBuilder::new().flexible(true).from_reader(workplaces);
    let [code, count] = columns(&mut rows, ["w_geocode", "C000"], "LODES workplace file")?;
    for (i, row) in rows.records().enumerate() {
        if i.is_multiple_of(4096) {
            progress::check()?;
        }
        let read = row.ok().and_then(|r| {
            let n = r.get(count)?.trim().parse::<f64>().ok().filter(|n| n.is_finite() && *n >= 0.0)?;
            Some((r.get(code).filter(|c| is_block(c))?.to_string(), n))
        });
        match read {
            Some((code, n)) if wanted(&code) => *jobs.entry(code).or_default() += n,
            Some(_) => {}
            None => out.unread += 1,
        }
    }
    let mut rows = csv::ReaderBuilder::new().flexible(true).from_reader(crosswalk);
    let [code, lat, lon] = columns(&mut rows, ["tabblk2020", "blklatdd", "blklondd"], "LODES crosswalk")?;
    for (i, row) in rows.records().enumerate() {
        if i.is_multiple_of(4096) {
            progress::check()?;
        }
        let Ok(row) = row else {
            out.unread += 1;
            continue;
        };
        let Some((code, n)) = row.get(code).and_then(|c| jobs.remove_entry(c)) else { continue };
        let number = |i: usize| row.get(i).and_then(|v| v.trim().parse::<f64>().ok());
        match number(lon).zip(number(lat)).map(|(x, y)| Coord::new(x, y)) {
            Some(place) if place.is_finite() && place.x.abs() <= 180.0 && place.y.abs() <= 90.0 => {
                out.blocks.push(Block { code, place, jobs: n });
            }
            _ => out.unplaced += 1,
        }
    }
    out.unplaced += jobs.len() as u64;
    out.blocks.sort_by(|a, b| a.code.cmp(&b.code));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jobs_are_placed_by_the_crosswalk() {
        let wac = b"w_geocode,C000,CA01\n471570001001000,12,3\n471570001001001,5,1\n470010001001001,7,1\n471570001001009,2,2\nbad,3,3\n";
        let walk =
            b"tabblk2020,st,blklatdd,blklondd\n471570001001000,47,35.1,-90.0\n471570001001001,47,x,-90.0\n470010001001001,47,36.0,-84.0\n";
        let j = read(wac, walk, &["47157"]).unwrap();
        assert_eq!(j.blocks, [Block { code: "471570001001000".into(), place: Coord::new(-90.0, 35.1), jobs: 12.0 }]);
        assert_eq!((j.unplaced, j.unread), (2, 1));
        assert_eq!(read(wac, walk, &[]).unwrap().blocks.len(), 2);
        assert!(read(b"a,b\n1,2\n", walk, &[]).unwrap_err().to_string().contains("w_geocode"));
    }
}
