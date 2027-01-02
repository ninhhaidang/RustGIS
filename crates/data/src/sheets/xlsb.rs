//! Refuse unsupported short-cell records before the workbook reader can omit attributes.
//! Record framing follows [MS-XLSB] §2.1.4 (not the undocumented short-cell payloads):
//! <https://learn.microsoft.com/en-us/openspecs/office_file_formats/ms-xlsb/7bf1de78-9cda-4002-8411-086f79cd4b60>.

use std::collections::{HashMap, HashSet};

use crate::{DataError, Result};

/// Checks the sheet parts named by the workbook's bundle records and relationship targets.
/// ZIP names are normalized as calamine's lookup is; a worksheet's extension never determines
/// whether it is checked. Unreferenced parts, including genuine relationship XML, are not cells.
/// Existing ZIP buffers are borrowed; the index and relationship strings scale with package
/// metadata rather than cell count. Every record and XML event looks at Cancel.
pub(super) fn check(entries: &[(String, Vec<u8>)]) -> Result<()> {
    if !entries.iter().any(|(name, _)| name.eq_ignore_ascii_case("xl/workbook.bin") || name.eq_ignore_ascii_case(r"xl\workbook.bin")) {
        return Ok(());
    }
    let mut parts = HashMap::new();
    // Duplicate exact names change the unique-name ordering used by calamine's ZIP cache.
    // Refuse that ambiguity rather than check a different payload from the reader.
    let mut exact_names = HashSet::new();
    for (name, data) in entries {
        crate::progress::check()?;
        if !exact_names.insert(name.as_str()) {
            let name = crate::io::cut(name, 160);
            return Err(DataError::Unsupported(format!(
                "repeated XLSB package part {name:?}; save a copy of the workbook as XLSX and open that copy"
            )));
        }
        parts.insert(part_name(name), (name.as_str(), data.as_slice()));
    }
    let Some((_, mut workbook)) = parts.get("xl/workbook.bin").copied() else { return Ok(()) };
    // Unlike binary parts, calamine opens workbook relationships by their exact ZIP name.
    let targets = match entries.iter().rev().find(|(name, _)| name == "xl/_rels/workbook.bin.rels") {
        Some((_, data)) => relationships(data)?,
        None => HashMap::new(),
    };
    while let Some((kind, payload)) = record(&mut workbook)? {
        crate::progress::check()?;
        if kind == 144 {
            // BrtEndBundleShs: calamine stops reading sheet declarations here too.
            break;
        }
        if kind != 156 {
            // BrtBundleSh
            continue;
        }
        let length = payload.get(8..12).and_then(|b| <[u8; 4]>::try_from(b).ok()).map(u32::from_le_bytes).ok_or_else(damaged)?;
        if length == u32::MAX {
            continue;
        }
        let end = (length as usize).checked_mul(2).and_then(|n| n.checked_add(12)).ok_or_else(damaged)?;
        let id = encoding_rs::UTF_16LE.decode(payload.get(12..end).ok_or_else(damaged)?).0;
        let target = targets.get(id.as_ref()).ok_or_else(|| DataError::Format("an XLSB sheet has no workbook relationship".into()))?;
        // Only these three first path segments pass the pinned reader's sheet-type check.
        // It refuses every other target before cells are read, including leading / or ./ paths.
        if !matches!(target.split('/').next(), Some("worksheets" | "chartsheets" | "dialogsheets")) {
            continue;
        }
        let path = part_name(&format!("xl/{target}"));
        let (name, data) = parts.get(&path).ok_or_else(|| DataError::Format("an XLSB sheet part is missing".into()))?;
        let shown = crate::io::cut(name, 160);
        check_sheet(data).map_err(|e| match e {
            DataError::Cancelled => e,
            DataError::Unsupported(reason) => DataError::Unsupported(format!("spreadsheet part {shown:?}: {reason}")),
            _ => DataError::Format(format!("spreadsheet part {shown:?}: {e}")),
        })?;
    }
    Ok(())
}

/// The same ZIP path key used by the workbook reader, retaining neither payloads nor file copies.
fn part_name(name: &str) -> String {
    name.replace('\\', "/").to_ascii_lowercase()
}

/// Resolves workbook relationship IDs with the existing streaming XML reader. No namespace
/// tree or recursion is built; target strings are decoded without interpreting them as URLs.
fn relationships(data: &[u8]) -> Result<HashMap<String, String>> {
    use quick_xml::{escape::unescape, events::Event};
    let mut reader = quick_xml::Reader::from_reader(data);
    let mut targets = HashMap::new();
    loop {
        crate::progress::check()?;
        let event = reader.read_event().map_err(|e| DataError::Format(format!("XLSB workbook relationships: {e}")))?;
        match event {
            // By local name, as calamine matches it from 0.41 (`ns0:Relationship` too): one it reads
            // and this doesn't would point it at a sheet that wasn't checked.
            Event::Start(element) | Event::Empty(element) if element.local_name().as_ref() == "Relationship" => {
                let mut id = None;
                let mut target = None;
                for attribute in element.attributes() {
                    let attribute = attribute.map_err(|e| DataError::Format(format!("XLSB workbook relationships: {e}")))?;
                    if attribute.key.as_ref() == "Id" {
                        // calamine compares the raw ID with the workbook's UTF-16 key.
                        id = Some(attribute.value.into_owned());
                    } else if attribute.key.as_ref() == "Target" {
                        target = Some(
                            unescape(&attribute.value)
                                .map_err(|e| DataError::Format(format!("XLSB workbook relationships: {e}")))?
                                .into_owned(),
                        );
                    }
                }
                if let (Some(id), Some(target)) = (id, target) {
                    targets.insert(id, target);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(targets)
}

/// Borrows one bounded record payload and advances to the next boundary without scanning inside it.
fn record<'a>(data: &mut &'a [u8]) -> Result<Option<(usize, &'a [u8])>> {
    if data.is_empty() {
        return Ok(None);
    }
    let kind = number(data, 2)?;
    let size = number(data, 4)?;
    let bytes = *data;
    let payload = bytes.get(..size).ok_or_else(damaged)?;
    *data = bytes.get(size..).ok_or_else(damaged)?;
    Ok(Some((kind, payload)))
}

/// Reads the bounded base-128 type or size field. The final byte contributes only its low seven
/// bits; the size field's fourth-byte high bit is ignored (MS-XLSB 2.1.4), not a fifth-byte marker.
fn number(data: &mut &[u8], most: usize) -> Result<usize> {
    let mut value = 0;
    for i in 0..most {
        let (&byte, rest) = data.split_first().ok_or_else(damaged)?;
        *data = rest;
        value |= usize::from(byte & 0x7f) << (i * 7);
        if byte & 0x80 == 0 || i + 1 == most {
            return Ok(value);
        }
    }
    Err(damaged())
}

fn damaged() -> DataError {
    DataError::Format("an XLSB record is cut short or has an invalid length".into())
}

/// Only record boundaries are interpreted; bytes resembling a record inside cell data are ignored.
fn check_sheet(mut data: &[u8]) -> Result<()> {
    let (mut dimensions, mut in_data) = (false, false);
    let mut skip_until = None;
    while let Some((kind, _)) = record(&mut data)? {
        crate::progress::check()?;
        // Match XlsbCellsReader's search: dimensions first, then data after view/AC/column
        // blocks. Markers skipped in either search cannot terminate the later cell stream.
        if !dimensions {
            dimensions = kind == 0x94;
        } else if !in_data {
            if let Some(end) = skip_until {
                if kind == end {
                    skip_until = None;
                }
            } else if kind == 0x91 {
                in_data = true;
            } else {
                skip_until = match kind {
                    0x85 => Some(0x86),
                    0x25 => Some(0x26),
                    0x186 => Some(0x187),
                    _ => None,
                };
            }
        } else if kind == 0x92 {
            return Ok(());
        }
        // calamine skips a BrtCellRString (MS-XLSB 2.4.31, a cell holding an inline string with
        // formatting runs) without yielding its value, so the cell would vanish unsaid.
        if in_data && kind == 0x3e {
            return Err(DataError::Unsupported(
                "unsupported XLSB rich-text cell records; no data was imported. Save the workbook as XLSX and open that copy".into(),
            ));
        }
        // calamine 0.38 skips these short-cell encodings without yielding their values.
        // Refuse this unsupported layout even when the workbook itself is valid.
        if (0x0c..=0x12).contains(&kind) {
            return Err(DataError::Unsupported(
                "unsupported XLSB short-cell records; no data was imported. Save the workbook as XLSX and open that copy".into(),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Record framing, rather than one byte spelling, decides which worksheet data is refused.
    #[test]
    fn worksheet_headers_do_not_bypass_short_cell_checks() {
        for short in [false, true] {
            let original: &[u8] = if short {
                include_bytes!("../../../engine/testdata/reading-losses/book-short.xlsb")
            } else {
                include_bytes!("../../../engine/testdata/reading-losses/book-clean.xlsb")
            };
            for prefix in [[0x81, 0x01], [0x81, 0x81], [0x93, 0x01]] {
                let mut entries = crate::zip::read(original).unwrap();
                let sheet = &mut entries.iter_mut().find(|(name, _)| name == "xl/worksheets/sheet1.bin").unwrap().1;
                sheet.get_mut(..2).unwrap().copy_from_slice(&prefix);
                let bytes = crate::zip::write(&entries).unwrap();
                let result = crate::sheets::read(&bytes, "a", None, &Default::default());
                if short {
                    assert!(result.unwrap_err().to_string().contains("unsupported XLSB short-cell records"), "{prefix:?}");
                } else {
                    let (ds, report) = result.unwrap();
                    assert_eq!(ds.fields.len(), 2);
                    assert_eq!(ds.features[0].attrs, [crate::Value::Int(7), crate::Value::Null]);
                    assert!(report.messages.is_empty());
                }
            }
        }
    }

    /// Unrelated binary parts are not worksheets; renamed supported sheets still get checked.
    #[test]
    fn worksheet_guard_matches_the_readers_supported_paths() {
        for short in [false, true] {
            let original: &[u8] = if short {
                include_bytes!("../../../engine/testdata/reading-losses/book-short.xlsb")
            } else {
                include_bytes!("../../../engine/testdata/reading-losses/book-clean.xlsb")
            };
            for (folder, leaf) in [
                ("worksheets", "renamed.bin"),
                ("worksheets/nested", "renamed.bin"),
                ("worksheets/_rels", "renamed.bin.rels"),
                ("chartsheets", "renamed.bin"),
                ("dialogsheets", "renamed.bin"),
                ("elsewhere", "renamed.bin"),
            ] {
                let mut entries = crate::zip::read(original).unwrap();
                let target = format!("{folder}/{leaf}");
                let sheet = entries.iter_mut().find(|(name, _)| name == "xl/worksheets/sheet1.bin").unwrap();
                sheet.0 = format!("xl/{target}");
                let rels = &mut entries.iter_mut().find(|(name, _)| name == "xl/_rels/workbook.bin.rels").unwrap().1;
                *rels = String::from_utf8(rels.clone()).unwrap().replace("worksheets/sheet1.bin", &target).into_bytes();
                let types = &mut entries.iter_mut().find(|(name, _)| name == "[Content_Types].xml").unwrap().1;
                *types = String::from_utf8(types.clone())
                    .unwrap()
                    .replace("/xl/worksheets/sheet1.bin", &format!("/xl/{target}"))
                    .replace(
                        "</Types>",
                        "<Override PartName=\"/xl/embeddings/object1.bin\" ContentType=\"application/octet-stream\"/></Types>",
                    )
                    .into_bytes();
                // An opaque unused part can have these bytes without being an XLSB record stream.
                entries.push(("xl/embeddings/object1.bin".into(), vec![0x81, 0x01, 0x80]));
                entries.push(("xl/worksheets/unused.bin".into(), vec![0x81, 0x01, 0x80]));
                entries.push((
                    format!("xl/{folder}/_rels/renamed.bin.rels"),
                    br#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.com/" TargetMode="External"/></Relationships>"#.to_vec(),
                ));
                let bytes = crate::zip::write(&entries).unwrap();
                let result = crate::sheets::read(&bytes, "a", None, &Default::default());
                if folder == "elsewhere" {
                    // calamine 0.38 refuses this path before reading cells; no attributes can slip by.
                    let error = result.unwrap_err().to_string();
                    assert!(error.contains("Cannot detect file format"), "{error}");
                    let direct = calamine::open_workbook_from_rs::<calamine::Xlsb<_>, _>(std::io::Cursor::new(bytes.as_slice()));
                    let error = direct.err().unwrap().to_string();
                    assert!(error.contains("BoundSheet8:dt"), "{error}");
                } else if short {
                    assert!(result.unwrap_err().to_string().contains("unsupported XLSB short-cell records"));
                } else {
                    let (ds, report) = result.unwrap();
                    assert_eq!(
                        ds.fields,
                        [crate::Field::new("id", crate::FieldType::Integer), crate::Field::new("note", crate::FieldType::Text)]
                    );
                    assert_eq!(ds.features.len(), 1);
                    assert_eq!(ds.features[0].attrs, [crate::Value::Int(7), crate::Value::Null]);
                    assert_eq!(ds.features[0].geometry, Some(crate::Geometry::Point(rustgis_geom::Coord::new(1.0, 2.0))));
                    assert!(report.messages.is_empty());
                }
            }
        }
    }

    /// Ordinary case aliases follow the reader; repeated exact names must not reorder that lookup.
    #[test]
    fn binary_aliases_and_duplicate_names_cannot_bypass_preflight() {
        let clean = crate::zip::read(include_bytes!("../../../engine/testdata/reading-losses/book-clean.xlsb")).unwrap();
        let short = crate::zip::read(include_bytes!("../../../engine/testdata/reading-losses/book-short.xlsb")).unwrap();
        let clean_sheet = &clean.iter().find(|(name, _)| name == "xl/worksheets/sheet1.bin").unwrap().1;
        let short_sheet = &short.iter().find(|(name, _)| name == "xl/worksheets/sheet1.bin").unwrap().1;
        for (alias_short, duplicate) in [(false, false), (true, false), (true, true)] {
            let mut entries = short.clone();
            entries.push(("XL/Worksheets/Sheet1.bin".into(), if alias_short { short_sheet.clone() } else { clean_sheet.clone() }));
            if duplicate {
                entries.push(("xl/worksheets/sheet1.bin".into(), clean_sheet.clone()));
            }
            let bytes = crate::zip::write(&entries).unwrap();
            let result = crate::sheets::read(&bytes, "a", None, &Default::default());
            if duplicate {
                assert!(result.unwrap_err().to_string().contains("repeated XLSB package part"));
            } else if alias_short {
                assert!(result.unwrap_err().to_string().contains("unsupported XLSB short-cell records"));
            } else {
                let (ds, report) = result.unwrap();
                assert_eq!(ds.features[0].attrs, [crate::Value::Int(7), crate::Value::Null]);
                assert!(report.messages.is_empty());
            }
        }
    }

    /// Case aliases of relationship parts cannot redirect preflight from the reader's exact part.
    #[test]
    fn relationship_part_lookup_matches_the_reader() {
        let clean = crate::zip::read(include_bytes!("../../../engine/testdata/reading-losses/book-clean.xlsb")).unwrap();
        let clean_sheet = &clean.iter().find(|(name, _)| name == "xl/worksheets/sheet1.bin").unwrap().1;
        for short in [false, true] {
            let original: &[u8] = if short {
                include_bytes!("../../../engine/testdata/reading-losses/book-short.xlsb")
            } else {
                include_bytes!("../../../engine/testdata/reading-losses/book-clean.xlsb")
            };
            for variant_last in [false, true] {
                let mut entries = crate::zip::read(original).unwrap();
                let rels = &entries.iter().find(|(name, _)| name == "xl/_rels/workbook.bin.rels").unwrap().1;
                let variant = (
                    "XL/_RELS/WORKBOOK.BIN.RELS".into(),
                    String::from_utf8(rels.clone()).unwrap().replace("sheet1.bin", "other.bin").into_bytes(),
                );
                if variant_last {
                    entries.push(variant);
                } else {
                    entries.insert(0, variant);
                }
                entries.push(("xl/worksheets/other.bin".into(), clean_sheet.clone()));
                let bytes = crate::zip::write(&entries).unwrap();
                let result = crate::sheets::read(&bytes, "a", None, &Default::default());
                if short {
                    assert!(result.unwrap_err().to_string().contains("unsupported XLSB short-cell records"));
                } else {
                    let (ds, report) = result.unwrap();
                    assert_eq!(ds.features[0].attrs, [crate::Value::Int(7), crate::Value::Null]);
                    assert!(report.messages.is_empty());
                }
            }
        }
    }

    /// Escaped relationship IDs remain distinct, as they do in the workbook reader's raw lookup.
    #[test]
    fn relationship_ids_match_the_readers_raw_keys() {
        let clean = crate::zip::read(include_bytes!("../../../engine/testdata/reading-losses/book-clean.xlsb")).unwrap();
        let clean_sheet = &clean.iter().find(|(name, _)| name == "xl/worksheets/sheet1.bin").unwrap().1;
        for short in [false, true] {
            let original: &[u8] = if short {
                include_bytes!("../../../engine/testdata/reading-losses/book-short.xlsb")
            } else {
                include_bytes!("../../../engine/testdata/reading-losses/book-clean.xlsb")
            };
            let mut entries = crate::zip::read(original).unwrap();
            let rels = &mut entries.iter_mut().find(|(name, _)| name == "xl/_rels/workbook.bin.rels").unwrap().1;
            *rels = String::from_utf8(rels.clone())
                .unwrap()
                .replace("</Relationships>", r#"<Relationship Id="rId&#49;" Target="worksheets/other.bin"/></Relationships>"#)
                .into_bytes();
            entries.push(("xl/worksheets/other.bin".into(), clean_sheet.clone()));
            let bytes = crate::zip::write(&entries).unwrap();
            let result = crate::sheets::read(&bytes, "a", None, &Default::default());
            if short {
                assert!(result.unwrap_err().to_string().contains("unsupported XLSB short-cell records"));
            } else {
                let (ds, report) = result.unwrap();
                assert_eq!(ds.features[0].attrs, [crate::Value::Int(7), crate::Value::Null]);
                assert!(report.messages.is_empty());
            }
        }
    }

    /// Relationship elements with a namespace prefix are followed as the reader follows them, so one
    /// can't send it to a sheet that wasn't checked.
    #[test]
    fn prefixed_relationships_match_the_reader() {
        let clean = crate::zip::read(include_bytes!("../../../engine/testdata/reading-losses/book-clean.xlsb")).unwrap();
        let short = crate::zip::read(include_bytes!("../../../engine/testdata/reading-losses/book-short.xlsb")).unwrap();
        let short_sheet = &short.iter().find(|(name, _)| name == "xl/worksheets/sheet1.bin").unwrap().1;
        let read_with = |edit: &dyn Fn(String) -> String| {
            let mut entries = clean.clone();
            let rels = &mut entries.iter_mut().find(|(name, _)| name == "xl/_rels/workbook.bin.rels").unwrap().1;
            *rels = edit(String::from_utf8(rels.clone()).unwrap()).into_bytes();
            entries.push(("xl/worksheets/other.bin".into(), short_sheet.clone()));
            crate::sheets::read(&crate::zip::write(&entries).unwrap(), "a", None, &Default::default())
        };
        let (ds, report) =
            read_with(&|rels| rels.replace("<Relationship ", "<ns0:Relationship ").replace("</Relationship>", "</ns0:Relationship>"))
                .unwrap();
        assert_eq!(ds.features[0].attrs, [crate::Value::Int(7), crate::Value::Null]);
        assert!(report.messages.is_empty());
        let redirected = read_with(&|rels| {
            rels.replace("</Relationships>", r#"<ns0:Relationship Id="rId1" Target="worksheets/other.bin"/></Relationships>"#)
        });
        assert!(redirected.unwrap_err().to_string().contains("unsupported XLSB short-cell records"));
    }

    /// A defined name's formula nested as deep as its record allows is an error, not a stack
    /// overflow (which no panic catch stops): calamine before 0.41 recursed once a level.
    #[test]
    fn a_deeply_nested_name_formula_is_refused() {
        let mut entries = crate::zip::read(include_bytes!("../../../engine/testdata/reading-losses/book-clean.xlsb")).unwrap();
        let workbook = &mut entries.iter_mut().find(|(name, _)| name == "xl/workbook.bin").unwrap().1;
        // 21,000 PtgMemFunc tokens, each holding the rest, around the integer 1.
        let levels = 21_000usize;
        let mut formula = Vec::new();
        for inner in (0..levels).rev() {
            formula.push(0x29);
            formula.extend(((inner * 3 + 3) as u16).to_le_bytes());
        }
        formula.extend([0x1e, 1, 0]);
        // BrtName: flags, the name "N" (its length, then UTF-16), the formula's length, the formula.
        let mut name = vec![0; 9];
        name.extend([1, 0, 0, 0, b'N', 0]);
        name.extend((formula.len() as u32).to_le_bytes());
        name.extend(formula);
        let size = name.len();
        let mut record = vec![0x27, (size & 0x7f) as u8 | 0x80, ((size >> 7) & 0x7f) as u8 | 0x80, (size >> 14) as u8];
        record.extend(name);
        // Right after BrtEndBundleShs, where the names are read.
        let at = workbook.windows(3).position(|b| b == [0x90, 0x01, 0]).unwrap() + 3;
        workbook.splice(at..at, record);
        let bytes = crate::zip::write(&entries).unwrap();
        let error = crate::sheets::read(&bytes, "a", None, &Default::default()).unwrap_err().to_string();
        assert!(error.contains("spreadsheet"), "{error}");
        let direct = calamine::open_workbook_from_rs::<calamine::Xlsb<_>, _>(std::io::Cursor::new(bytes.as_slice()));
        let error = direct.err().unwrap().to_string();
        assert!(error.contains("nesting"), "{error}");
    }

    /// Markers before dimensions or inside skipped metadata cannot hide cells the reader consumes.
    #[test]
    fn early_end_marker_does_not_bypass_short_cell_checks() {
        for short in [false, true] {
            let original: &[u8] = if short {
                include_bytes!("../../../engine/testdata/reading-losses/book-short.xlsb")
            } else {
                include_bytes!("../../../engine/testdata/reading-losses/book-clean.xlsb")
            };
            for (before_dimensions, prefix) in [
                (true, &[0x92, 0x01, 0][..]),
                (true, &[0x91, 0x01, 0, 0x92, 0x01, 0][..]),
                (false, &[0x85, 0x01, 0, 0x91, 0x01, 0, 0x92, 0x01, 0, 0x86, 0x01, 0][..]),
                (false, &[0x25, 0, 0x91, 0x01, 0, 0x92, 0x01, 0, 0x26, 0][..]),
                (false, &[0x86, 0x03, 0, 0x91, 0x01, 0, 0x92, 0x01, 0, 0x87, 0x03, 0][..]),
            ] {
                let mut entries = crate::zip::read(original).unwrap();
                let sheet = &mut entries.iter_mut().find(|(name, _)| name == "xl/worksheets/sheet1.bin").unwrap().1;
                let at = if before_dimensions { 0 } else { sheet.windows(3).position(|b| b == [0x91, 0x01, 0]).unwrap() };
                sheet.splice(at..at, prefix.iter().copied());
                let bytes = crate::zip::write(&entries).unwrap();
                let result = crate::sheets::read(&bytes, "a", None, &Default::default());
                if short {
                    assert!(result.unwrap_err().to_string().contains("unsupported XLSB short-cell records"));
                } else {
                    let (ds, report) = result.unwrap();
                    assert_eq!(ds.fields.len(), 2);
                    assert_eq!(ds.features[0].attrs, [crate::Value::Int(7), crate::Value::Null]);
                    assert!(report.messages.is_empty());
                }
            }
        }
    }

    /// MS-XLSB 2.1.4 ignores the last size byte's high bit; both encodings retain the workbook.
    #[test]
    fn four_byte_record_sizes_ignore_the_last_high_bit() {
        let clean = include_bytes!("../../../engine/testdata/reading-losses/book-clean.xlsb");
        for last in [0, 0x80] {
            let mut entries = crate::zip::read(clean).unwrap();
            let sheet = &mut entries.iter_mut().find(|(name, _)| name == "xl/worksheets/sheet1.bin").unwrap().1;
            let at = sheet.windows(3).position(|b| b == [0x91, 0x01, 0]).unwrap();
            sheet.splice(at + 2..at + 3, [0x80, 0x80, 0x80, last]);
            let bytes = crate::zip::write(&entries).unwrap();
            let (ds, report) = crate::sheets::read(&bytes, "a", None, &Default::default()).unwrap();
            assert_eq!(ds.fields, [crate::Field::new("id", crate::FieldType::Integer), crate::Field::new("note", crate::FieldType::Text)]);
            assert_eq!(ds.features.len(), 1);
            assert_eq!(ds.features[0].attrs, [crate::Value::Int(7), crate::Value::Null]);
            assert_eq!(ds.features[0].geometry, Some(crate::Geometry::Point(rustgis_geom::Coord::new(1.0, 2.0))));
            assert!(report.messages.is_empty());
        }
    }

    /// Unsupported short-cell IDs are refused at record boundaries, never by matching payload bytes.
    #[test]
    fn framing_does_not_scan_payloads_and_refuses_truncated_headers() {
        for kind in 0x0c..=0x12 {
            assert!(check_sheet(&[kind, 0]).unwrap_err().to_string().contains("short-cell"));
            check_sheet(&[6, 2, kind, 0]).unwrap();
        }
        check_sheet(&[0x94, 0x01, 0, 0x91, 0x01, 0, 0x92, 0x01, 0, 6, 0xff]).unwrap();
        for bytes in [&[0x81][..], &[0x81, 0x80], &[6, 0x80], &[6, 2, 0], &[6, 0xff, 0xff, 0xff, 0xff]] {
            assert!(check_sheet(bytes).unwrap_err().to_string().contains("cut short"));
        }
    }

    /// The clean fixture's sheet with one more record, a cell in column C (`note`) of row 2, put
    /// after the last cell and before the end of the sheet's data (`BrtEndSheetData`).
    fn with_note_cell(cell: &[u8]) -> Vec<u8> {
        let mut entries = crate::zip::read(include_bytes!("../../../engine/testdata/reading-losses/book-clean.xlsb")).unwrap();
        let sheet = &mut entries.iter_mut().find(|(name, _)| name == "xl/worksheets/sheet1.bin").unwrap().1;
        // Walk the record boundaries, as `check_sheet` does: the same bytes inside a payload don't count.
        let (mut rest, mut end) = (sheet.as_slice(), None);
        while let Some((kind, _)) = record(&mut rest).unwrap() {
            if kind == 0x92 {
                // `rest` now starts after the record: its header is the three bytes before.
                end = Some(sheet.len() - rest.len() - 3);
                break;
            }
        }
        let end = end.unwrap();
        assert_eq!(sheet[end..end + 3], [0x92, 0x01, 0x00]);
        sheet.splice(end..end, cell.iter().copied());
        crate::zip::write(&entries).unwrap()
    }

    /// A cached formula error (BrtFmlaError, #N/A) reads as empty and says so, as an error cell does.
    #[test]
    fn a_cached_formula_error_is_counted() {
        // type 0x0b, 11 bytes: column 2, style 0, error code 0x2a (#N/A), flags.
        let bytes = with_note_cell(&[0x0b, 0x0b, 2, 0, 0, 0, 0, 0, 0, 0, 0x2a, 0, 0]);
        let (ds, report) = crate::sheets::read(&bytes, "a", None, &Default::default()).unwrap();
        assert_eq!(ds.features[0].attrs, [crate::Value::Int(7), crate::Value::Null]);
        assert_eq!(report.messages.texts().collect::<Vec<_>>(), ["1 spreadsheet error cell was read as empty, in 'note'"]);
        assert_eq!(report.messages[0].loss, Some(crate::loss::LossCode::DroppedValue));
    }

    /// An inline rich-text cell (BrtCellRString) is refused rather than dropped without a word.
    #[test]
    fn an_inline_rich_text_cell_is_refused() {
        // type 0x3e, 21 bytes: column 2, style 0, flags 0, "hi" (2 UTF-16 units), no runs.
        let record = [0x3e, 0x15, 2, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, b'h', 0, b'i', 0, 0, 0, 0, 0];
        let error = crate::sheets::read(&with_note_cell(&record), "a", None, &Default::default()).unwrap_err().to_string();
        assert!(error.contains("unsupported XLSB rich-text cell records"), "{error}");
    }
}
