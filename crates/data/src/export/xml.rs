use std::io::{BufWriter, Read, Seek, Write};
use std::path::Path;

use crate::interop::{finish_gpx, finish_kml, start_gpx, start_kml, write_gpx_rows, write_kml_rows};
use crate::io::{Row, TextLosses, XmlLosses, gpx_leaves_out, link_target, name_field, write_atomic_with};
use crate::{DataError, Dataset, Feature, Result};

use super::Feed;

/// Writes XML as chunks arrive and counts losses over all the rows in output coordinates.
pub(super) fn write(ds: &Dataset, path: &Path, ext: &str, feed: &mut Feed<'_>) -> Result<(usize, crate::loss::Notes)> {
    let name = name_field(ds);
    let mut left_out = 0;
    let mut xml = XmlLosses::new(&ds.fields, ext == "gpx");
    let mut text = TextLosses::default();
    let mut count = |chunk: &[Feature]| -> Result<()> {
        left_out += chunk.iter().filter(|f| if ext == "gpx" { gpx_leaves_out(f.geometry.as_ref()) } else { f.geometry.is_none() }).count();
        xml.count(chunk.iter().map(Feature::as_row), |_| true)?;
        text += TextLosses::of(chunk.iter().map(Feature::as_row), &ds.fields, ds.geometry_type, ext, name);
        Ok(())
    };
    let destination = link_target(path)?;
    let folder = destination.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    if ext == "gpx" {
        write_atomic_with(&destination, |out| {
            // Waypoints must precede all tracks, including when the chunks interleave them.
            // Spool tracks to disk so both kinds come from a single read of the source.
            let mut tracks = BufWriter::new(tempfile::tempfile_in(folder)?);
            start_gpx(out)?;
            feed(&mut |chunk| {
                count(chunk)?;
                write_gpx_rows(ds, chunk.iter().map(Feature::as_row).map(Row::held), name, false, out)?;
                write_gpx_rows(ds, chunk.iter().map(Feature::as_row).map(Row::held), name, true, &mut tracks)
            })?;
            tracks.rewind()?;
            let mut file = tracks.into_inner().map_err(|err| err.into_error())?;
            let mut block = [0; 64 << 10];
            loop {
                crate::progress::check()?;
                let n = file.read(&mut block)?;
                if n == 0 {
                    break;
                }
                out.write_all(block.get(..n).unwrap_or_default())?;
            }
            finish_gpx(out)
        })?;
    } else {
        let mut kml = |out: &mut BufWriter<std::fs::File>| -> Result<()> {
            start_kml(ds, out)?;
            let mut named = false;
            feed(&mut |chunk| {
                count(chunk)?;
                write_kml_rows(ds, chunk.iter().map(Feature::as_row).map(Row::held), name, &mut named, out)
            })?;
            finish_kml(ds, named, out)
        };
        if ext == "kmz" {
            // ZIP chooses between stored and compressed data by size. The staged document
            // lets the ZIP writer make that choice without holding it whole.
            let mut doc = BufWriter::new(tempfile::tempfile_in(folder)?);
            kml(&mut doc)?;
            doc.rewind()?;
            let file = doc.into_inner().map_err(|err| err.into_error())?;
            write_atomic_with(&destination, |out| crate::zip::write_file("doc.kml", file, out))?;
        } else {
            write_atomic_with::<_, DataError>(&destination, kml)?;
        }
    }
    let target = path.to_string_lossy();
    let mut notes: crate::loss::Notes =
        if ext == "gpx" { xml.gpx_notes(&ds.fields, name, &target) } else { xml.kml_notes(&ds.fields, name, &target) }.into();
    notes.extend(text.notes(&ds.fields, &target));
    Ok((left_out, notes))
}
