//! A pixmap as a PNG file, held to a limit where its file has one, such as a download.

use base64::Engine;
use rustgis_data::capped::Limit;
use tiny_skia::Pixmap;

/// `pixmap`'s PNG, held to `limit`. With a limit to pass, it is written a row at a time from the
/// pixels where they are, and stopped as it passes the limit, which then says so
/// ([`Limit::passed`]). Its pixels are those of [`Pixmap::encode_png`], which writes it when there
/// is no limit but memory.
pub fn within(pixmap: &Pixmap, limit: &Limit) -> Result<Vec<u8>, String> {
    if !limit.bounded() {
        let unbounded = Limit::none();
        let (width, height) = (pixmap.width(), pixmap.height());
        let across = usize::try_from(width).map_err(|e| e.to_string())?.max(1);
        let mut rows = pixmap.pixels().chunks_exact(across);
        return unbounded
            .file(|out| {
                rustgis_data::png::write_rgba_compatible(out, width, height, |line| {
                    // The pixels are kept multiplied by their alpha; a PNG's colours aren't.
                    for (pixel, to) in rows.next().into_iter().flatten().zip(line.as_chunks_mut::<4>().0) {
                        let c = pixel.demultiply();
                        *to = [c.red(), c.green(), c.blue(), c.alpha()];
                    }
                })?;
                Ok(())
            })
            .map_err(|e| e.to_string());
    }
    let (width, height) = (pixmap.width(), pixmap.height());
    let across = usize::try_from(width).map_err(|e| e.to_string())?.max(1);
    let mut rows = pixmap.pixels().chunks_exact(across);
    limit
        .file(|out| {
            rustgis_data::png::write_rgba(out, width, height, |line| {
                // The pixels are kept multiplied by their alpha; a PNG's colours aren't.
                for (pixel, to) in rows.next().into_iter().flatten().zip(line.as_chunks_mut::<4>().0) {
                    let c = pixel.demultiply();
                    *to = [c.red(), c.green(), c.blue(), c.alpha()];
                }
            })?;
            Ok(())
        })
        .map_err(|e| e.to_string())
}

/// `pixmap`'s PNG in base64, for a document held to `limit` of which `held` bytes are made: the
/// PNG is stopped once its base64 couldn't fit what is left, and the limit then says it passed.
pub fn base64_within(pixmap: &Pixmap, limit: &Limit, held: usize) -> Result<String, String> {
    // Base64 writes each three bytes as four characters.
    let room = if limit.bounded() { Limit::new(limit.most().saturating_sub(held) / 4 * 3) } else { Limit::none() };
    let png = within(pixmap, &room);
    if room.passed() {
        limit.fits(usize::MAX).map_err(|e| e.to_string())?;
    }
    Ok(base64::engine::general_purpose::STANDARD.encode(png?))
}

#[cfg(test)]
mod tests {
    use tiny_skia::PremultipliedColorU8;

    use super::*;

    /// A picture whose rows take turns at being noise and a smooth ramp (so that each row filter
    /// is picked somewhere), its pixels opaque, seen through and wholly transparent.
    fn picture(width: u32, height: u32) -> Pixmap {
        let mut pixmap = Pixmap::new(width, height).unwrap();
        let mut state = 7u32;
        for (i, pixel) in pixmap.pixels_mut().iter_mut().enumerate() {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let (x, y) = (i % width as usize, i / width as usize);
            let [r, g, b, a] = match y % 4 {
                0 => state.to_le_bytes(),
                1 => [x as u8, (x / 3) as u8, y as u8, 255],
                2 => [(x + y) as u8, (2 * y) as u8, 9, 255],
                _ => state.to_be_bytes(),
            };
            let a = match (x + y / 4) % 3 {
                0 => 255,
                1 => a,
                _ => 0,
            };
            // Premultiplied: no channel above the alpha.
            let under = |c: u8| (u16::from(c) * u16::from(a) / 255) as u8;
            *pixel = PremultipliedColorU8::from_rgba(under(r), under(g), under(b), a).unwrap();
        }
        pixmap
    }

    fn decoded(png: &[u8]) -> (u32, u32, Vec<u8>) {
        let image = image::load_from_memory_with_format(png, image::ImageFormat::Png).unwrap();
        assert_eq!(image.color(), image::ColorType::Rgba8);
        (image.width(), image.height(), image.into_rgba8().into_raw())
    }

    /// A PNG held to a limit decodes to the pixels `encode_png`'s does, and fits a limit of its
    /// own size but not a byte less. Without a limit it is `encode_png`'s. The widths are around
    /// the 8 KiB pieces the file is written in, and one picture takes several data chunks.
    #[test]
    fn a_png_held_to_a_limit_decodes_as_encode_pngs() {
        for (width, height) in [(1, 1), (1, 9), (7, 1), (3, 5), (2047, 6), (2048, 6), (2049, 6), (300, 301)] {
            let pixmap = picture(width, height);
            let whole = pixmap.encode_png().unwrap();
            assert_eq!(within(&pixmap, &Limit::none()).unwrap(), whole, "{width}x{height}");
            let held = within(&pixmap, &Limit::new(64 << 20)).unwrap();
            assert!(decoded(&held) == decoded(&whole), "{width}x{height}: other pixels");
            assert_eq!(within(&pixmap, &Limit::new(held.len())).unwrap(), held, "{width}x{height}");
            let limit = Limit::new(held.len() - 1);
            assert!(within(&pixmap, &limit).is_err() && limit.passed(), "{width}x{height}");
        }
    }

    /// A picture's base64 is held to what its document's limit leaves.
    #[test]
    fn a_base64_png_is_held_to_what_the_document_leaves() {
        let pixmap = picture(40, 40);
        let free = base64_within(&pixmap, &Limit::new(1 << 20), 0).unwrap();
        let limit = Limit::new(100 + free.len());
        assert_eq!(base64_within(&pixmap, &limit, 100).unwrap(), free);
        assert!(!limit.passed());
        assert!(base64_within(&pixmap, &limit, 104).is_err() && limit.passed());
    }
}
