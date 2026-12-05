//! The Layout view's page: drawn, with what is said of it worked out alongside, so whoever draws
//! it only has to show it and say it (#3253).

use rustgis_map::Map;
use rustgis_map::layout::Layout;
use rustgis_render::ShadowsSaid;
use rustgis_render::layout::{PageInfo, TextLoss};

/// A page drawn for the Layout view.
pub struct ViewPage {
    pub pixmap: tiny_skia::Pixmap,
    /// A frame was drawn short of tiles or reads still on their way.
    pub frames: bool,
    /// A legend was drawn short of pictures still on their way.
    pub legends: bool,
    /// What its frames said of their cast shadows and of what else they approximated.
    pub shadows: ShadowsSaid,
    /// The texts cut off on it, with their lines left out of their box.
    pub text_losses: Vec<TextLoss>,
    /// What is said of those texts; none when no text is cut off.
    pub text_note: Option<String>,
    /// The section lines its frames don't draw.
    pub section_note: Option<String>,
    /// The pictures drawn as a grey box, when asked for.
    pub pictures: Option<Vec<String>>,
    /// The profiles it doesn't draw, or draws from fewer samples than cells or with gaps.
    pub profiles: Vec<String>,
}

/// A page that couldn't be drawn: why, and its texts, which are looked at all the same.
pub struct ViewFailed {
    pub error: String,
    pub text_losses: Vec<TextLoss>,
    pub text_note: Option<String>,
}

/// Draws `layout`'s current page at `dpi` without waiting for tiles
/// ([`rustgis_render::layout::render_preview`]), and works out what to say of it. With `pictures`,
/// the pictures it draws as a grey box too, which can decode them.
pub fn draw_view_page(layout: &Layout, maps: &mut [Map], dpi: f64, info: &PageInfo, pictures: bool) -> Result<ViewPage, ViewFailed> {
    let (drawn, shadows) = rustgis_render::shadows_said(|| rustgis_render::layout::render_preview(layout, maps, dpi, info));
    // After drawing, which reads what a text's figures count in layers read in place.
    let text_losses = rustgis_render::layout::text_losses(layout, maps, dpi, info);
    let clipped: Vec<_> = text_losses.iter().map(|l| (l.id, l.name.clone())).collect();
    let text_note = rustgis_render::layout::clipped_text_notice(layout, &clipped);
    let (pixmap, pending) = match drawn {
        Ok(drawn) => drawn,
        Err(error) => return Err(ViewFailed { error, text_losses, text_note }),
    };
    let gaps = rustgis_render::layout::sections_not_drawn(layout, maps);
    let section_note = rustgis_render::layout::sections_notice(&gaps.into_iter().map(|g| (g, 1)).collect(), 1);
    let pictures = pictures.then(|| rustgis_render::layout::pictures_notices(&rustgis_render::layout::pictures_not_drawn(layout)));
    // From what the drawing read, not read again.
    let profiles = rustgis_render::layout::profiles_notice(&pending.profiles.into_iter().map(|n| (n, 1)).collect(), 1);
    Ok(ViewPage {
        pixmap,
        frames: pending.frames || shadows.to_come(),
        legends: pending.legends,
        shadows,
        text_losses,
        text_note,
        section_note,
        pictures,
        profiles,
    })
}
