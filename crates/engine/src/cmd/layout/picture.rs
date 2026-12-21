//! A layout picture's image and the file it is read from: the one reader both commands use, and
//! what they refuse.

use super::*;
use rustgis_map::layout::PictureClip;

/// `image` or `path` given to an element that isn't a picture.
pub(in crate::cmd::layout) const ONLY_PICTURE_FILE: &str = "only pictures take an image or a path";
/// A `path` that isn't text, or is blank.
pub(in crate::cmd::layout) const PICTURE_PATH: &str = "path is the path of a PNG or JPEG file";
/// An `image` that isn't text.
pub(in crate::cmd::layout) const PICTURE_IMAGE: &str = "image is a PNG or JPEG image in base64";
/// A `path` that is an address, which is never tried as a file nor fetched, and never repeated
/// (it could carry a login).
pub(in crate::cmd) const PICTURE_ADDRESS: &str = "a picture is read from a file on this computer, not an address";
/// A `path` given in the browser.
pub(in crate::cmd::layout) const PICTURE_PATH_IN_BROWSER: &str =
    "a picture's path can't be read in the browser, which has no file paths: give its image";
/// What a refusal calls a file that can't be read when its path has no file name it can say.
pub(in crate::cmd::layout) const PICTURE_FILE_UNNAMED: &str = "the picture's file";
/// Both `image` and `path` given.
pub(in crate::cmd::layout) const PICTURE_BOTH: &str = "give a picture an image or a path, not both";

/// `clip` given to an element that isn't a picture.
pub(in crate::cmd::layout) const ONLY_PICTURE_CLIP: &str = "only pictures take a clip";
/// A `clip` that names no shape.
pub(in crate::cmd::layout) const PICTURE_CLIP: &str = r#"clip is "rectangle", "circle", "ellipse" or "rounded""#;
/// A `radius` given to a picture whose clip isn't rounded.
pub(in crate::cmd::layout) const PICTURE_RADIUS_UNROUNDED: &str = r#"a picture's radius rounds its corners only with "clip": "rounded""#;
/// The radius, in millimetres, of a picture's corners rounded without one given.
pub(in crate::cmd::layout) const PICTURE_ROUNDED_RADIUS: f64 = 3.0;

/// A picture's `clip` and `radius` in `p` (#5200) over its own, `current`: none when neither is
/// given (absent or null). The radius is kept whatever the clip, for a clip changed back to rounded
/// to have its corners again (only a rounded clip draws it); a rounded one takes `radius` as a
/// rectangle does ([`corner_radius`]), else keeps its own, else, never rounded and with none,
/// [`PICTURE_ROUNDED_RADIUS`]. Refused: a clip that names no shape (by name, any case), a radius
/// that isn't millimetres, 0 or more, or one given in the same call as a clip that isn't rounded,
/// or to a picture whose clip isn't.
pub(in crate::cmd::layout) fn picture_clip_param(p: &Value, current: (PictureClip, f64)) -> Result<Option<(PictureClip, f64)>, String> {
    let given = match p.get("clip").filter(|v| !v.is_null()) {
        None => None,
        Some(Value::String(name)) => Some(PictureClip::from_name(&name.trim().to_ascii_lowercase()).ok_or(PICTURE_CLIP)?),
        Some(_) => return Err(PICTURE_CLIP.into()),
    };
    let radius_given = p.get("radius").is_some_and(|v| !v.is_null());
    if given.is_none() && !radius_given {
        return Ok(None);
    }
    let clip = given.unwrap_or(current.0);
    if clip != PictureClip::Rounded {
        return if radius_given { Err(PICTURE_RADIUS_UNROUNDED.into()) } else { Ok(Some((clip, current.1))) };
    }
    let kept = if current.0 == PictureClip::Rounded || current.1 > 0.0 { current.1 } else { PICTURE_ROUNDED_RADIUS };
    Ok(Some((clip, corner_radius(p, kept)?)))
}

/// A picture whose header reads but whose image can't be drawn: damaged, declaring too many
/// pixels a side, or needing more memory once decoded than the decoder may take.
pub(in crate::cmd::layout) fn picture_undrawn() -> String {
    format!(
        "the picture can't be drawn: its image is damaged, or too large (over {} pixels a side, or over {} MB once decoded)",
        rustgis_render::layout::PICTURE_MAX_DECLARED,
        rustgis_render::layout::PICTURE_MAX_DECODED_MB
    )
}

/// A picture read from a file whose path isn't kept as its file.
pub(in crate::cmd::layout) fn picture_unremembered() -> String {
    format!(
        "the picture is read, but its file isn't remembered: a path with control or direction characters, over {} bytes or \
         without a file name isn't kept",
        rustgis_map::layout::MAX_PICTURE_SOURCE
    )
}

/// A picture that remembered its file given an image by `layout.update`: the file is forgotten.
pub(in crate::cmd::layout) const PICTURE_FORGOTTEN: &str = "the picture's file is no longer remembered: its image was given directly";

/// Says each of [`rustgis_render::layout::pictures_notices`] of `gaps`, the pictures an export
/// draws as a grey box, with `prefix` before it.
pub(in crate::cmd) fn say_pictures_not_drawn(s: &mut Session, gaps: &[rustgis_render::layout::PictureGap], prefix: &str) {
    for mut note in rustgis_render::layout::pictures_notices(gaps) {
        note.text = format!("{prefix}{}", note.text);
        s.say_warning(note);
    }
}

/// A picture's image as a command gives it, and the file it was read from.
pub(crate) struct GivenPicture {
    /// The image, base64, checked to draw.
    pub image: String,
    /// The path it was read from, when [`rustgis_map::layout::picture_source_kept`] keeps it.
    pub source: Option<String>,
    /// Read from a file whose path isn't kept: said once by the command.
    pub unremembered: bool,
    /// Given as an image, not read from a file: a picture that remembered its file forgets it.
    pub given_image: bool,
}

/// A command's `path`: none when absent or null, as given when it is text that isn't blank and
/// isn't an address ([`rustgis_map::layout::picture_path_is_address`]); refused otherwise, and
/// in the browser, which has no file paths, refused before anything is read
/// ([`PICTURE_PATH_IN_BROWSER`]).
pub(crate) fn picture_path_param(p: &Value) -> Result<Option<&str>, String> {
    picture_path_param_in(p, cfg!(target_arch = "wasm32"))
}

/// How a refusal of a command's `path` calls what is read: a picture's file or a north arrow's SVG.
struct PathWords {
    /// A `path` that isn't text, or is blank.
    path: &'static str,
    /// A `path` that is an address, never repeated (it could carry a login).
    address: &'static str,
    /// A `path` given in the browser.
    browser: &'static str,
}

const PICTURE_WORDS: PathWords = PathWords { path: PICTURE_PATH, address: PICTURE_ADDRESS, browser: PICTURE_PATH_IN_BROWSER };
const NORTH_WORDS: PathWords = PathWords {
    path: "path is the path of an SVG file",
    address: "a north arrow's svg is read from a file on this computer, not an address",
    browser: "a north arrow's path can't be read in the browser, which has no file paths: give its svg",
};

/// [`picture_path_param`] for a north arrow's SVG file: its refusals, said for an SVG.
pub(crate) fn north_path_param(p: &Value) -> Result<Option<&str>, String> {
    path_param(p, cfg!(target_arch = "wasm32"), &NORTH_WORDS)
}

/// [`picture_path_param`] in the browser (`web`) or elsewhere.
fn picture_path_param_in(p: &Value, web: bool) -> Result<Option<&str>, String> {
    path_param(p, web, &PICTURE_WORDS)
}

fn path_param<'a>(p: &'a Value, web: bool, words: &PathWords) -> Result<Option<&'a str>, String> {
    match p.get("path") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(path)) if path.trim().is_empty() => Err(words.path.into()),
        Some(Value::String(_)) if web => Err(words.browser.into()),
        Some(Value::String(path)) if rustgis_map::layout::picture_path_is_address(path) => Err(words.address.into()),
        Some(Value::String(path)) => Ok(Some(path)),
        Some(_) => Err(words.path.into()),
    }
}

/// What a refusal calls the picture file at `path`: its name, never its folders or a login
/// ([`rustgis_map::layout::picture_file_name`]), or [`PICTURE_FILE_UNNAMED`] when it has none, or
/// one with a control or direction character, which would break or reorder the refusal.
pub(in crate::cmd) fn picture_named(path: &str) -> &str {
    rustgis_map::layout::picture_file_name(path)
        .filter(|name| name.chars().all(|c| rustgis_data::io::dbf_notice_char(c) == c))
        .unwrap_or(PICTURE_FILE_UNNAMED)
}

/// Whether a command gives a picture an `image` or a `path` (present and not null).
pub(crate) fn gives_picture(p: &Value) -> bool {
    ["image", "path"].iter().any(|k| p.get(*k).is_some_and(|v| !v.is_null()))
}

/// The picture a command's `image` or `path` gives, none when it gives neither; refused when both
/// are given, either is of the wrong kind, the file can't be read or isn't a PNG or JPEG of at most
/// 16 MiB, or the image can't be drawn. A file that can't be read is named in the refusal by its
/// name ([`rustgis_map::layout::picture_file_name`]), never by the path given, which could hold
/// folders or a login; a path without a name, or with a name holding a control or direction
/// character, says [`PICTURE_FILE_UNNAMED`].
///
/// Runs on the command's thread (the UI thread in the app): bounded work, not work that grows with
/// a layer. The file is read whole, as `layout.addElement` always read it, at most 16 MiB
/// (`graphics::MAX_PICTURE`). The image is then decoded once, here, because whether it draws
/// decides whether the command is taken: one that can't be drawn is refused, the layout left as it
/// was, rather than added or kept as a grey box. The decoder doesn't start on an image declaring
/// over [`rustgis_render::layout::PICTURE_MAX_DECLARED`] pixels a side and allocates at most
/// [`rustgis_render::layout::PICTURE_MAX_DECODED_MB`] MiB. The decoded copy stays in the cache of
/// decoded pictures of the thread that decoded it ([`rustgis_render::layout::picture_draws`]): the
/// Layout view draws on the same thread and finds it there; an export the app writes on another
/// thread decodes it again, once, on that thread.
pub(in crate::cmd::layout) fn picture_given(p: &Value) -> Result<Option<GivenPicture>, String> {
    let given = |k: &str| p.get(k).filter(|v| !v.is_null());
    if given("image").is_some() && given("path").is_some() {
        return Err(PICTURE_BOTH.into());
    }
    let picture = match (given("image"), picture_path_param(p)?) {
        (Some(Value::String(image)), _) => GivenPicture {
            image: crate::cmd::graphics::checked_picture(image.trim().to_string())?,
            source: None,
            unremembered: false,
            given_image: true,
        },
        (Some(_), _) => return Err(PICTURE_IMAGE.into()),
        (None, Some(path)) => {
            let image = crate::cmd::graphics::picture_file(path, picture_named(path))?;
            let kept = rustgis_map::layout::picture_source_kept(path);
            GivenPicture { image, source: kept.then(|| path.to_string()), unremembered: !kept, given_image: false }
        }
        (None, None) => return Ok(None),
    };
    if !rustgis_render::layout::picture_draws(&picture.image) {
        return Err(picture_undrawn());
    }
    Ok(Some(picture))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// In the browser a path is refused before anything is read, saying why and what to give
    /// instead; elsewhere it is taken as given. Blank, null and the wrong kind answer as anywhere.
    #[test]
    fn a_path_is_refused_in_the_browser_before_it_is_read() {
        let browser = "a picture's path can't be read in the browser, which has no file paths: give its image";
        for path in ["logo.png", "/no/such/folder/logo.png", "https://example.invalid/logo.png"] {
            let p = serde_json::json!({"path": path});
            assert_eq!(picture_path_param_in(&p, true), Err(browser.to_string()), "{path}");
        }
        assert_eq!(picture_path_param_in(&serde_json::json!({"path": "logo.png"}), false), Ok(Some("logo.png")));
        for web in [true, false] {
            assert_eq!(picture_path_param_in(&serde_json::json!({"path": null}), web), Ok(None));
            assert_eq!(picture_path_param_in(&serde_json::json!({}), web), Ok(None));
            for blank in [serde_json::json!("  "), serde_json::json!(5)] {
                assert_eq!(picture_path_param_in(&serde_json::json!({"path": blank}), web), Err(PICTURE_PATH.to_string()));
            }
        }
    }
}
