//! A layout picture's file: which path it keeps, and what of it it shows.

use super::*;

/// The most bytes of a picture's file path kept: a longer one is dropped, never cut (a cut path
/// names another file).
pub const MAX_PICTURE_SOURCE: usize = 4096;

/// Whether a picture keeps `path` as its file: when it names a file ([`picture_file_name`]; a path
/// ending in a folder doesn't), isn't an address ([`picture_path_is_address`]; one could carry a
/// login), holds no character [`rustgis_data::io::dbf_notice_char`] flattens in a notice (a control
/// character, U+2028 or U+2029, which break a line, or U+061C, U+200E, U+200F, U+202A–U+202E or
/// U+2066–U+2069, which turn the direction of text), and is at most [`MAX_PICTURE_SOURCE`] bytes.
/// Zero-width characters (U+200B–U+200D) and U+FEFF are kept: they are part of real file names,
/// and none of them breaks a line or reorders text. A kept path is kept exactly as given, neither
/// trimmed nor resolved. A name holding a colon (`a:b.png`) is kept.
pub fn picture_source_kept(path: &str) -> bool {
    path.len() <= MAX_PICTURE_SOURCE
        && picture_file_name(path).is_some()
        && !picture_path_is_address(path)
        && path.chars().all(|c| rustgis_data::io::dbf_notice_char(c) == c)
}

/// Whether `path` reads as an address, not a file. It does when it holds `://` anywhere, or when,
/// after leading blanks, it begins with a scheme of two or more characters (a letter, then letters,
/// digits, `+`, `-` or `.`), a colon and a `/` or `\` (`s3:/bucket/a.png`), or its first part
/// (all before the first `/` or `\`, a drive's letter and colon set aside) holds both an `@` and
/// a colon: a login and a host (`user:pw@host`, `user:pw@host:/a.png`, `git@host:logos/a.png`,
/// `mailto:a@b`), which could carry a password.
///
/// These stay files: a drive (`C:\a.png`, `C:me@corp.png`; one letter is never a scheme), a share
/// (`\\server\share\a.png`), a name with a colon and no separator after it (`a:b.png`), and a
/// name with an `@` and no colon in the first part (`logo@2x.png`, `me@corp/a.png`).
/// `data:image/png;base64,…` is left as a path: no rule tells it from a file name holding a colon,
/// and it doesn't open as a file unless it is one. The cost: a relative path whose first folder
/// ends in a colon, or whose first part holds both an `@` and a colon, reads as an address; give
/// it as `./…` (`./folder:/a.png`, `./ab:c@2x.png`).
pub fn picture_path_is_address(path: &str) -> bool {
    if path.contains("://") {
        return true;
    }
    let path = path.trim_start();
    let first = path.split(['/', '\\']).next().unwrap_or_default();
    // A drive's letter and colon aren't a login's.
    let drive = first.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) && first.as_bytes().get(1) == Some(&b':');
    let login = if drive { first.get(2..).unwrap_or_default() } else { first };
    if login.contains('@') && login.contains(':') {
        return true;
    }
    let Some((scheme, rest)) = path.split_once(':') else { return false };
    let mut chars = scheme.chars();
    scheme.len() >= 2
        && chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        && rest.starts_with(['/', '\\'])
}

/// The name a picture shows of its file `source`: its last part after `/` or `\`, trimmed; none
/// when that is blank, `.` or `..` (the path ends in a folder). The folders are never shown.
pub fn picture_file_name(source: &str) -> Option<&str> {
    source.rsplit(['/', '\\']).next().map(str::trim).filter(|n| !matches!(*n, "" | "." | ".."))
}

/// A picture's file as a file holds it: text as it is (whether it is kept is for `Layout::clamp`),
/// null as none, anything else (a number, a flag, a list, an object) as a blank, which
/// [`picture_source_kept`] never keeps.
pub(crate) fn de_picture_source<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let v: Option<serde_json::Value> = Deserialize::deserialize(d)?;
    Ok(match v {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(s)) => Some(s),
        Some(_) => Some(String::new()),
    })
}

/// Whether a save leaves a picture's file out: none, or one [`picture_source_kept`] doesn't keep.
pub(crate) fn picture_source_unkept(s: &Option<String>) -> bool {
    !s.as_deref().is_some_and(picture_source_kept)
}

/// The shape a layout picture's image is cut to (#5200).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PictureClip {
    /// Its box, the whole image fitted inside it, centred: as pictures always drew.
    #[default]
    Rectangle,
    /// The largest circle centred in its box, covered by the image.
    Circle,
    /// The ellipse filling its box, covered by the image.
    Ellipse,
    /// Its box with its corners rounded by the picture's `radius`, covered by the image.
    Rounded,
}

impl PictureClip {
    /// Every shape, in the order the Format pane lists them.
    pub const ALL: [PictureClip; 4] = [PictureClip::Rectangle, PictureClip::Circle, PictureClip::Ellipse, PictureClip::Rounded];

    /// Its name in a command and a saved layout.
    pub fn name(self) -> &'static str {
        match self {
            PictureClip::Rectangle => "rectangle",
            PictureClip::Circle => "circle",
            PictureClip::Ellipse => "ellipse",
            PictureClip::Rounded => "rounded",
        }
    }

    /// The shape called `name` ([`PictureClip::name`]), none for another.
    pub fn from_name(name: &str) -> Option<PictureClip> {
        PictureClip::ALL.into_iter().find(|c| c.name() == name)
    }

    /// How the Format pane calls it.
    pub fn label(self) -> &'static str {
        match self {
            PictureClip::Rectangle => "Rectangle",
            PictureClip::Circle => "Circle",
            PictureClip::Ellipse => "Ellipse",
            PictureClip::Rounded => "Rounded rectangle",
        }
    }

    /// Whether this shape, in the box (`x`, `y`, `w`, `h`) with corners of `radius` when rounded
    /// (at most half the shorter side), holds the point (`px`, `py`), as the page cuts a picture
    /// to it: the largest circle centred in the box, the ellipse filling it, the rounded box, or
    /// the whole box for a rectangle. All in one unit, such as millimetres.
    pub fn holds(self, (x, y, w, h): (f64, f64, f64, f64), radius: f64, (px, py): (f64, f64)) -> bool {
        let (dx, dy) = (px - x - w / 2.0, py - y - h / 2.0);
        let in_box = dx.abs() <= w / 2.0 && dy.abs() <= h / 2.0;
        match self {
            PictureClip::Rectangle => in_box,
            PictureClip::Circle => dx.hypot(dy) <= w.min(h) / 2.0,
            PictureClip::Ellipse => (dx / w).hypot(dy / h) <= 0.5,
            PictureClip::Rounded => {
                // Square corners at 0, less or NaN.
                let r = if radius > 0.0 { radius.min(w.min(h) / 2.0) } else { 0.0 };
                // How far past the nearest corner's rounding centre, along each axis (0 in the
                // box's middle part).
                let (cx, cy) = ((dx.abs() - (w / 2.0 - r)).max(0.0), (dy.abs() - (h / 2.0 - r)).max(0.0));
                in_box && cx.hypot(cy) <= r
            }
        }
    }
}

impl ElementKind {
    /// A picture of `image` (base64 PNG or JPEG) read from `source`, drawn in its whole box.
    pub fn picture(image: String, source: Option<String>) -> ElementKind {
        ElementKind::Picture { image, source, clip: PictureClip::Rectangle, radius: 0.0 }
    }

    /// A picture's clip and the radius of its rounded corners in millimetres (read with a rounded
    /// clip); none for anything else.
    pub fn picture_clip(&self) -> Option<(PictureClip, f64)> {
        match self {
            ElementKind::Picture { clip, radius, .. } => Some((*clip, *radius)),
            _ => None,
        }
    }

    /// A picture's file, when it has one [`picture_source_kept`] keeps; none for anything else.
    pub fn picture_source(&self) -> Option<&str> {
        match self {
            ElementKind::Picture { source, .. } => source.as_deref().filter(|s| picture_source_kept(s)),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A picture saved before keeps its bytes; one with a file writes it after its image and reads
    /// it back.
    #[test]
    fn pictures_without_a_file_save_as_before() {
        for plain in [r#"{"Picture":{"image":""}}"#, r#"{"Picture":{"image":"iVBORw0KGgo="}}"#] {
            let k: ElementKind = serde_json::from_str(plain).unwrap();
            assert_eq!(serde_json::to_string(&k).unwrap(), plain);
            assert_eq!(k.picture_source(), None);
        }
        let with = r#"{"Picture":{"image":"","source":"/data/logos/north.png"}}"#;
        let k: ElementKind = serde_json::from_str(with).unwrap();
        assert_eq!(k.picture_source(), Some("/data/logos/north.png"));
        assert_eq!(serde_json::to_string(&k).unwrap(), with);
    }

    /// A picture's clip (#5200) is saved by its name after its file, and its radius after it, and
    /// read back; a rectangle and a radius of 0 are left out. A clip this version doesn't know, or
    /// that isn't a name, is refused, not read as another shape.
    #[test]
    fn a_pictures_clip_saves_by_name_and_an_unknown_one_is_refused() {
        for (clip, saved) in [
            (PictureClip::Circle, r#"{"Picture":{"image":"","clip":"circle"}}"#),
            (PictureClip::Ellipse, r#"{"Picture":{"image":"","clip":"ellipse"}}"#),
            (PictureClip::Rectangle, r#"{"Picture":{"image":""}}"#),
        ] {
            let k = ElementKind::Picture { image: String::new(), source: None, clip, radius: 0.0 };
            assert_eq!(serde_json::to_string(&k).unwrap(), saved);
            assert_eq!(serde_json::from_str::<ElementKind>(saved).unwrap(), k);
            assert_eq!(PictureClip::from_name(clip.name()), Some(clip));
        }
        let rounded = r#"{"Picture":{"image":"","source":"/a/b.png","clip":"rounded","radius":4.5}}"#;
        let k: ElementKind = serde_json::from_str(rounded).unwrap();
        assert_eq!(k.picture_clip(), Some((PictureClip::Rounded, 4.5)));
        assert_eq!(serde_json::to_string(&k).unwrap(), rounded);
        for unknown in [r#""star""#, r#""Circle""#, "1", "true", "null", "{}"] {
            let text = format!(r#"{{"Picture":{{"image":"","clip":{unknown}}}}}"#);
            assert!(serde_json::from_str::<ElementKind>(&text).is_err(), "{text}");
        }
        assert_eq!(PictureClip::from_name("star"), None);
        assert_eq!(ElementKind::picture(String::new(), None).picture_clip(), Some((PictureClip::Rectangle, 0.0)));
    }

    /// The paths a picture keeps as its file: each with a file name; a POSIX name with a colon and
    /// a zero-width character or byte-order mark are kept; a blank, an address, a folder, a control
    /// or direction character, or more than MAX_PICTURE_SOURCE bytes isn't.
    #[test]
    fn a_pictures_file_is_kept_only_when_it_is_a_plain_path() {
        let kept = [
            "/data/logos/north.png",
            r"\\server\share\logo.jpg",
            "logo.png",
            "a:b.png",
            " spaced .png",
            "logo@2x.png",
            "\u{fc}.png",
            "a\u{200D}b.png",
            "a\u{200C}b.png",
            "a\u{200B}b.png",
            "\u{FEFF}logo.png",
        ];
        for path in kept.into_iter().chain(NAMED.iter().map(|(path, _)| *path)) {
            assert!(picture_source_kept(path), "{path:?}");
        }
        let long = format!("/{}", "d".repeat(MAX_PICTURE_SOURCE));
        let not = [
            "https://user:secret@example.invalid/logo.png",
            "file:///data/x.png",
            "a\u{7}b.png",
            "a\nb.png",
            "x\u{202E}gnp.png",
            "a\u{061C}b.png",
            "a\u{200E}b.png",
            "a\u{200F}b.png",
            "logo\u{2028}b.png",
            "logo\u{2029}b.png",
            "a\u{2066}b.png",
            long.as_str(),
        ];
        for path in not.into_iter().chain(UNNAMED).chain(ADDRESSES) {
            assert!(!picture_source_kept(path), "{path:?}");
        }
        assert!(picture_source_kept(&format!("/{}", "d".repeat(MAX_PICTURE_SOURCE - 1))));
    }

    /// Paths, and the name a picture shows of each.
    const NAMED: [(&str, &str); 9] = [
        ("/data/logos/north.png", "north.png"),
        (r"C:\maps\inset.png", "inset.png"),
        (r"\\server\share\logo.jpg", "logo.jpg"),
        ("logo.png", "logo.png"),
        ("  /x/ name.png ", "name.png"),
        ("a:b.png", "a:b.png"),
        ("C:inset.png", "C:inset.png"),
        ("a.png:stream", "a.png:stream"),
        ("...", "..."),
    ];
    /// Paths that end in a folder or in nothing: no name is shown, and none is kept.
    const UNNAMED: [&str; 10] = ["/home/someone/", r"C:\maps\", "dir/", "///", "", "   ", "/data/logos/..", "x/.", "/x/ ", ".."];

    /// The name a picture shows of its file: the last part, never the folders, and none when the
    /// last part is blank, `.` or `..`.
    #[test]
    fn picture_file_names_hide_their_folders() {
        for (source, name) in NAMED {
            assert_eq!(picture_file_name(source), Some(name), "{source:?}");
        }
        for source in UNNAMED {
            assert_eq!(picture_file_name(source), None, "{source:?}");
        }
    }

    /// Paths that read as an address.
    const ADDRESSES: [&str; 20] = [
        "https://user:pw@host/a.png",
        "file:///data/x.png",
        "/vsicurl/https://host/a.png",
        r"https:\\user:pw@host\x.png",
        r"https:\user:pw@host\x",
        "https:/user:pw@host/x.png",
        "file:/data/x.png",
        " s3:/bucket/a.png",
        "ab:/c.png",
        "user:pw@host:/a.png",
        "user@host:/a.png",
        "user:pw@host:a.png",
        "user@host:a.png",
        "git@example.invalid:logos/a.png",
        " user:pw@host:/a.png",
        r"user:pw@host:\a.png",
        "user:pw@host",
        "user:pw@host/x.png",
        "mailto:a@b",
        "ab:c@2x.png",
    ];

    /// An address is `://` anywhere, a scheme of two or more characters, a colon and a separator,
    /// or an `@` and a colon together in the first part (a login and a host); a drive, a share,
    /// a name with a colon or an `@` alone, and the form no rule can tell from a file name, are
    /// paths.
    #[test]
    fn an_address_is_told_from_a_path() {
        for path in ADDRESSES {
            assert!(picture_path_is_address(path), "{path:?}");
        }
        for path in [
            r"C:\a.png",
            "C:/a.png",
            r"c:\\maps\\a.png",
            r"\\server\share\a.png",
            "//server/share/a.png",
            r"\\?\C:\a.png",
            "/data/a:b/c.png",
            "logos/x:y/a.png",
            "a:b.png",
            "ab:c.png",
            "logo@2x.png",
            "./folder:/a.png",
            "data:image/png;base64,AAAA",
            "logos/me@host:/a.png",
            "/data/user@host:/a.png",
            r"C:\maps\me@corp\a.png",
            "C:/me@corp:x/a.png",
            r"\\server\share\me@corp:x\a.png",
            "./user@host:/a.png",
            "me@corp/a.png",
            "C:me@corp.png",
            "a:b@2x.png",
            "./ab:c@2x.png",
            "",
        ] {
            assert!(!picture_path_is_address(path), "{path:?}");
        }
    }

    /// A hand-edited file's source of the wrong kind, blank, an address, too long or with control
    /// characters loads as none, counted once per element; the others are kept or none and not
    /// counted; nothing dropped is written back.
    #[test]
    fn a_pictures_file_is_saved_when_kept_and_read_into_range() {
        let long = format!("/{}", "d".repeat(5000));
        let sources = [
            Some(json!("/data/logos/north.png")),                     // 1: kept
            Some(json!(5)),                                           // 2: the wrong kind, dropped and counted
            Some(json!(["a.png"])),                                   // 3: the wrong kind, dropped and counted
            Some(json!("")),                                          // 4: blank, dropped and counted
            Some(json!("https://user:secret@example.invalid/a.png")), // 5: an address
            Some(json!(long)),                                        // 6: too long, dropped and counted
            Some(json!("a\u{7}b.png")),                               // 7: a control character, dropped and counted
            Some(serde_json::Value::Null),                            // 8: none, not counted
            None,                                                     // 9: absent, none, not counted
            Some(json!("user:secret@example.invalid:/logo.png")),     // 10: an address
        ];
        let elements: Vec<_> = sources
            .iter()
            .enumerate()
            .map(|(i, source)| {
                let mut picture = json!({"image": ""});
                if let Some(s) = source {
                    picture.as_object_mut().unwrap().insert("source".into(), s.clone());
                }
                json!({"id": i + 1, "name": "p", "x": 0, "y": 0, "w": 50, "h": 50, "kind": {"Picture": picture}})
            })
            .collect();
        let mut l: Layout = serde_json::from_value(json!({"name": "x", "width": 297, "height": 210, "elements": elements})).unwrap();
        let repairs = l.clamp();
        let source = |id| match &l.element(id).unwrap().kind {
            ElementKind::Picture { source, .. } => source.clone(),
            k => panic!("{k:?}"),
        };
        assert_eq!(source(1).as_deref(), Some("/data/logos/north.png"));
        for id in 2..=10 {
            assert_eq!(source(id), None, "{id}");
        }
        assert_eq!((repairs.elements_adjusted, repairs.elements_cut), (7, 0));
        let saved = serde_json::to_string(&l).unwrap();
        assert!(saved.matches("\"source\"").count() == 1 && !saved.contains("secret"), "{saved}");
        // An unclamped junk source writes nothing.
        let junk: ElementKind = serde_json::from_str(r#"{"Picture":{"image":"","source":7}}"#).unwrap();
        assert_eq!(serde_json::to_string(&junk).unwrap(), r#"{"Picture":{"image":""}}"#);
        assert_eq!(junk.picture_source(), None);
    }

    /// Each shape holds the points the page cuts a picture to, in a 40 × 20 box at (10, 10): the
    /// box's corner only for a rectangle, the circle's 10 mm round the middle, the ellipse's ends,
    /// and a rounded box's corner past its rounding left out; NaN corners are square.
    #[test]
    fn a_pictures_shape_holds_what_it_cuts_to() {
        let b = (10.0, 10.0, 40.0, 20.0);
        let corner = (10.5, 10.5);
        assert!(PictureClip::Rectangle.holds(b, 0.0, corner));
        for clip in [PictureClip::Circle, PictureClip::Ellipse, PictureClip::Rounded] {
            assert!(!clip.holds(b, 4.0, corner), "{clip:?}");
            assert!(clip.holds(b, 4.0, (30.0, 20.0)), "{clip:?}");
        }
        assert!(!PictureClip::Circle.holds(b, 0.0, (12.0, 20.0)));
        assert!(PictureClip::Ellipse.holds(b, 0.0, (10.5, 20.0)));
        assert!(PictureClip::Rounded.holds(b, 4.0, (12.0, 12.0)));
        assert!(PictureClip::Rounded.holds(b, f64::NAN, corner));
        assert!(!PictureClip::Rectangle.holds(b, 0.0, (9.0, 20.0)));
    }
}
