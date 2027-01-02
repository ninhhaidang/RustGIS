use super::{
    FRAMES_REDRAW_S, PageWait, RULER, first_ink, handle_at, landing, page_rect, redraw_due, redraw_pause, resized, rotate_handle, snap_to,
    to_screen, turned,
};
use crate::RustGisApp;
use egui::{Event, Key, Modifiers, PointerButton, Pos2, Rect, vec2};
use rustgis_engine::map::Rgba;
use rustgis_engine::map::layout::{Background, ElementKind, FrameShape, INK, Layout, PictureClip};
use serde_json::json;
use std::{cell::Cell, rc::Rc};

/// A page or preview says each kind of approximation once, as the map view does, though its
/// count changes as the page is drawn again (#2657).
#[test]
fn frame_approximations_are_said_once_a_kind() {
    let mut app = RustGisApp::with_sample();
    let mark = app.session.notice_mark();
    let said = |n: u32| rustgis_engine::render::ShadowsSaid {
        notices: vec![format!("Roads: {n} dashed line(s) drawn solid").into()],
        keys: vec!["approximated\0Roads\0dashes".to_string()],
        ..Default::default()
    };
    super::say_frame_shadows(&mut app, &said(5));
    super::say_frame_shadows(&mut app, &said(7));
    let n = app.session.notices_since(mark).iter().filter(|n| n.text.starts_with("Roads: ")).count();
    assert_eq!(n, 1);
}

/// A table at (10, 10, 40, 40) mm, centred on (30, 30), on a page of `paper`: the element whose
/// ink starts, over whatever `under` adds before it and under whatever `over` adds after it.
fn inked(paper: Rgba, background: Option<Rgba>, under: impl FnOnce(&mut Layout), over: impl FnOnce(&mut Layout)) -> Rgba {
    let mut layout = Layout::new("Ink", 297.0, 210.0);
    layout.paper = Some(paper);
    under(&mut layout);
    let id = layout.add(
        "Table",
        (10.0, 10.0, 40.0, 40.0),
        ElementKind::Table {
            frame: 1,
            layer: "Cities".into(),
            rows: 3,
            color: None,
            fields: Vec::new(),
            text_size: 8.0,
            header: true,
            sort: None,
            descending: false,
            selected_only: false,
            in_frame_only: false,
        },
    );
    layout.element_mut(id).unwrap().background = background.map(Background::filled);
    over(&mut layout);
    first_ink(&layout, layout.element(id).unwrap())
}

const PAGE: Rgba = Rgba::rgb(0xFF, 0xFF, 0xFF);
const NAVY: Rgba = Rgba::rgb(0x0B, 0x1B, 0x2B);
const DARK: Rgba = Rgba::rgb(0x1E, 0x29, 0x3B);
const CLEAR: Rgba = Rgba::new(0, 0, 0, 0);

fn rectangle(fill: Rgba) -> ElementKind {
    ElementKind::Rectangle { fill, outline: INK, width: 0.0, radius: 0.0, dash: None }
}

fn nothing(_: &mut Layout) {}

/// A rectangle of `fill` covering the whole table.
fn covering(fill: Rgba) -> impl FnOnce(&mut Layout) {
    move |l| {
        l.add("Box", (0.0, 0.0, 100.0, 100.0), rectangle(fill));
    }
}

/// Ink starts white only over a dark background, so turning it on never hides the text (#2257).
#[test]
fn ink_starts_readable_on_its_background() {
    let on = |fill| inked(PAGE, Some(fill), nothing, nothing);
    assert_eq!(inked(PAGE, None, nothing, nothing), INK);
    assert_eq!(on(PAGE), INK);
    assert_eq!(on(DARK), PAGE);
    // A dark fill seen through mostly: the page shows, so it reads as light.
    assert_eq!(on(Rgba::new(0x1E, 0x29, 0x3B, 0x20)), INK);
    assert_eq!(on(Rgba::new(0x1E, 0x29, 0x3B, 0xE0)), PAGE);
    // On a dark page (#2855): white with no background, or over a fill the page shows through;
    // dark grey over a light fill.
    assert_eq!(inked(NAVY, None, nothing, nothing), PAGE);
    assert_eq!(inked(NAVY, Some(Rgba::new(0xFF, 0xFF, 0xFF, 0x20)), nothing, nothing), PAGE);
    assert_eq!(inked(NAVY, Some(PAGE), nothing, nothing), INK);
}

/// The fills shown under an element, in drawing order, decide its starting ink (#2953).
#[test]
fn ink_starts_readable_over_the_elements_under_it() {
    assert_eq!(inked(NAVY, None, covering(PAGE), nothing), INK, "a white box on a dark page");
    assert_eq!(inked(PAGE, None, covering(DARK), nothing), PAGE, "a dark box on a white page");
    assert_eq!(inked(PAGE, Some(PAGE), covering(DARK), nothing), INK, "its own background is over the box");
    assert_eq!(inked(PAGE, None, covering(Rgba::new(0x1E, 0x29, 0x3B, 0x20)), nothing), INK, "the page shows through");
    let two = |l: &mut Layout| {
        covering(DARK)(l);
        covering(PAGE)(l);
    };
    assert_eq!(inked(PAGE, None, two, nothing), INK, "the later box is over the earlier one");
    assert_eq!(inked(PAGE, None, nothing, covering(DARK)), INK, "a box drawn over it isn't under its text");
    let hidden = |l: &mut Layout| {
        covering(DARK)(l);
        l.elements[0].visible = false;
    };
    assert_eq!(inked(PAGE, None, hidden, nothing), INK, "a hidden box shows nothing");
    let aside = |l: &mut Layout| {
        l.add("Box", (0.0, 0.0, 25.0, 25.0), rectangle(DARK));
    };
    assert_eq!(inked(PAGE, None, aside, nothing), INK, "a box short of the centre");
}

/// An ellipse covers only its own shape, and a background reaches as far as its padding and
/// turns with its text (#2953).
#[test]
fn ink_reads_each_shape_as_drawn() {
    let ellipse = |rect| {
        move |l: &mut Layout| {
            l.add("Ellipse", rect, ElementKind::Ellipse { fill: DARK, outline: INK, width: 0.0, dash: None });
        }
    };
    assert_eq!(inked(PAGE, None, ellipse((0.0, 0.0, 60.0, 60.0)), nothing), PAGE, "the centre is inside");
    // The centre (30, 30) is in this ellipse's box, near its corner, outside the ellipse.
    assert_eq!(inked(PAGE, None, ellipse((28.0, 28.0, 60.0, 60.0)), nothing), INK, "only in its box");
    let padded = |padding| {
        move |l: &mut Layout| {
            let id = l.add("Box", (0.0, 0.0, 25.0, 60.0), rectangle(CLEAR));
            l.element_mut(id).unwrap().background = Some(Background { padding, ..Background::filled(DARK) });
        }
    };
    assert_eq!(inked(PAGE, None, padded(10.0), nothing), PAGE, "reached by the padding");
    assert_eq!(inked(PAGE, None, padded(0.0), nothing), INK);
    // 10 by 60 mm centred on (50, 30): turned a quarter, 60 by 10, over (30, 30).
    let turned = |turn: f64| {
        move |l: &mut Layout| {
            let mut kind = ElementKind::text("N", 8.0, INK, false);
            if let ElementKind::Text { rotation, .. } = &mut kind {
                *rotation = turn;
            }
            let id = l.add("Text", (45.0, 0.0, 10.0, 60.0), kind);
            l.element_mut(id).unwrap().background = Some(Background::filled(DARK));
        }
    };
    assert_eq!(inked(PAGE, None, turned(90.0), nothing), PAGE, "turned over the centre");
    assert_eq!(inked(PAGE, None, turned(0.0), nothing), INK);
}

/// A picture cut to a shape (#5200) hides what lies under it only inside its shape, with its image
/// or its placeholder: the element's centre (30, 30) near the corner of the box is outside it.
#[test]
fn ink_reads_a_cut_picture_by_its_shape() {
    let picture = |rect, clip: PictureClip, image: &'static str| {
        move |l: &mut Layout| {
            let mut kind = ElementKind::picture(image.into(), None);
            if let ElementKind::Picture { clip: c, radius, .. } = &mut kind {
                (*c, *radius) = (clip, 20.0);
            }
            l.add("Picture", rect, kind);
        }
    };
    let wide = "iVBORw0KGgoAAAANSUhEUgAAAAQAAAABCAIAAAB2XpiaAAAAC0lEQVR4nGP4jwQATb8L9davaZUAAAAASUVORK5CYII=";
    let corner = (28.0, 28.0, 60.0, 60.0);
    let over_dark = |rect, clip, image| {
        let under = move |l: &mut Layout| {
            covering(DARK)(l);
            picture(rect, clip, image)(l);
        };
        inked(PAGE, None, under, nothing)
    };
    assert_eq!(over_dark(corner, PictureClip::Rectangle, ""), INK, "hidden by the uncut placeholder");
    for clip in [PictureClip::Circle, PictureClip::Ellipse, PictureClip::Rounded] {
        for image in ["", wide] {
            assert_eq!(over_dark(corner, clip, image), PAGE, "outside the {clip:?} {image:?}");
        }
        // The 4 × 1 image, fitted, would leave (30, 30) bare in a 100 mm box; cut, it covers it.
        assert_eq!(over_dark((0.0, 0.0, 100.0, 100.0), clip, wide), INK, "inside the {clip:?}");
    }
    assert_eq!(over_dark((0.0, 0.0, 100.0, 100.0), PictureClip::Rectangle, wide), PAGE, "beside the fitted image");
}

/// A turned cut picture (#5200) is read as it is drawn, turned about its centre: an ellipse 80 by
/// 20 mm centred 16 mm below the table's centre, turned a quarter, covers that centre.
#[test]
fn ink_reads_a_turned_cut_picture_as_drawn() {
    let under = |rotation: f64| {
        move |l: &mut Layout| {
            covering(DARK)(l);
            let mut kind = ElementKind::picture(String::new(), None);
            if let ElementKind::Picture { clip, .. } = &mut kind {
                *clip = PictureClip::Ellipse;
            }
            let id = l.add("Picture", (-10.0, 36.0, 80.0, 20.0), kind);
            if let Some(e) = l.elements.iter_mut().find(|e| e.id == id) {
                e.set_rotation(rotation);
            }
        }
    };
    assert_eq!(inked(PAGE, None, under(0.0), nothing), PAGE, "beside the unturned ellipse, over the dark");
    assert_eq!(inked(PAGE, None, under(90.0), nothing), INK, "inside the turned ellipse");
}

/// A cut picture's background (#5200) is read along its shape, grown by its padding: a dark one
/// 3 mm round a picture at (32, 32) has the element's centre (30, 30) in its box, not its shape.
#[test]
fn ink_reads_a_cut_pictures_background_by_its_shape() {
    let picture = |clip: PictureClip, background: Option<Background>| {
        move |l: &mut Layout| {
            let mut kind = ElementKind::picture(String::new(), None);
            if let ElementKind::Picture { clip: c, radius, .. } = &mut kind {
                (*c, *radius) = (clip, 20.0);
            }
            let id = l.add("Picture", (32.0, 32.0, 40.0, 40.0), kind);
            l.element_mut(id).unwrap().background = background;
        }
    };
    let ring = Some(Background { padding: 3.0, ..Background::filled(DARK) });
    let on = |clip| inked(PAGE, None, picture(clip, ring), nothing);
    assert_eq!(on(PictureClip::Rectangle), PAGE, "on the uncut picture's background");
    for clip in [PictureClip::Circle, PictureClip::Ellipse, PictureClip::Rounded] {
        assert_eq!(on(clip), INK, "outside the {clip:?}'s background");
    }
}

/// A map or a picture under an element has no one fill to read, and hides whatever lies under it
/// where it covers: the page decides, as before.
#[test]
fn ink_reads_no_map_or_picture() {
    let picture = |rect| {
        move |l: &mut Layout| {
            l.add("Picture", rect, ElementKind::picture(String::new(), None));
        }
    };
    let map = |rect, shape: FrameShape| {
        move |l: &mut Layout| {
            let mut kind: ElementKind =
                serde_json::from_value(json!({"MapFrame": {"map": "Map", "center": {"x": 0.0, "y": 0.0}, "scale": 1000000.0}})).unwrap();
            if let ElementKind::MapFrame { shape: s, .. } = &mut kind {
                *s = shape;
            }
            l.add("Map", rect, kind);
        }
    };
    let full = (0.0, 0.0, 100.0, 100.0);
    assert_eq!(inked(PAGE, None, picture(full), nothing), INK);
    assert_eq!(inked(NAVY, None, picture(full), nothing), PAGE);
    assert_eq!(inked(NAVY, None, map(full, FrameShape::Rectangle), nothing), PAGE);
    // Whether a dark box under `over` still counts.
    let boxed = |over: Box<dyn FnOnce(&mut Layout)>| {
        let under = |l: &mut Layout| {
            covering(DARK)(l);
            over(l);
        };
        inked(PAGE, None, under, nothing)
    };
    assert_eq!(boxed(Box::new(picture(full))), INK, "hidden by a picture");
    assert_eq!(boxed(Box::new(map(full, FrameShape::Rectangle))), INK, "hidden by a map");
    assert_eq!(boxed(Box::new(picture((60.0, 60.0, 20.0, 20.0)))), PAGE, "a picture elsewhere");
    // An image 4 by 1 pixels, drawn fitted and centred in its box: over (30, 30) in a box 60 mm
    // tall, and leaving it bare in one 100 mm tall.
    let image = |h: f64, data: &'static str| {
        move |l: &mut Layout| {
            l.add("Picture", (0.0, 0.0, 100.0, h), ElementKind::picture(data.into(), None));
        }
    };
    let wide = "iVBORw0KGgoAAAANSUhEUgAAAAQAAAABCAIAAAB2XpiaAAAAC0lEQVR4nGP4jwQATb8L9davaZUAAAAASUVORK5CYII=";
    assert_eq!(boxed(Box::new(image(60.0, wide))), INK, "hidden by the image");
    assert_eq!(boxed(Box::new(image(100.0, wide))), PAGE, "beside the image, in its box");
    // The same size declared over data that doesn't decode: its placeholder covers the box.
    let broken = "iVBORw0KGgoAAAANSUhEUgAAAAQAAAABCAIAAAB2XpiaAAAACElEQVRub3QgemxpYlVpEfcAAAAASUVORK5CYII=";
    assert_eq!(boxed(Box::new(image(100.0, broken))), INK, "hidden by a placeholder");
    // The centre (30, 30) is in this box, near its corner: outside its circle and its ellipse.
    let corner = (28.0, 28.0, 60.0, 60.0);
    assert_eq!(boxed(Box::new(map(corner, FrameShape::Circle))), PAGE, "outside the circle");
    assert_eq!(boxed(Box::new(map(corner, FrameShape::Ellipse))), PAGE, "outside the ellipse");
    assert_eq!(boxed(Box::new(map(full, FrameShape::Circle))), INK, "inside the circle");
    assert_eq!(boxed(Box::new(map(full, FrameShape::Ellipse))), INK, "inside the ellipse");
    // A circle is round in a wide box too: 100 by 40 mm about (52, 30), its circle spans x 32 to 72.
    assert_eq!(boxed(Box::new(map((2.0, 10.0, 100.0, 40.0), FrameShape::Circle))), PAGE, "beside the circle");
    let triangle = |side: f64| FrameShape::Polygon(vec![(0.0, 0.0), (side, 0.0), (0.0, side)]);
    assert_eq!(boxed(Box::new(map(full, triangle(1.0)))), INK, "inside the polygon");
    assert_eq!(boxed(Box::new(map(full, triangle(0.4)))), PAGE, "outside the polygon");
    let reversed = FrameShape::Polygon(vec![(0.0, 0.0), (0.0, 1.0), (1.0, 0.0)]);
    assert_eq!(boxed(Box::new(map(full, reversed))), INK, "inside a polygon wound the other way");
    // A shape from a layer's polygons (#3457) is only placed as the frame is drawn: its box counts.
    let shaped = FrameShape::Layer { layer: "Area".into(), filter: None, buffer: 0.0, selected_only: false };
    assert_eq!(boxed(Box::new(map(corner, shaped))), INK, "a frame shaped by a layer, by its box");
    let hidden = |l: &mut Layout| {
        map(full, FrameShape::Rectangle)(l);
        l.elements.last_mut().unwrap().visible = false;
    };
    assert_eq!(boxed(Box::new(hidden)), PAGE, "a hidden map hides nothing");
    let over_map = |l: &mut Layout| {
        map(full, FrameShape::Rectangle)(l);
        covering(DARK)(l);
    };
    assert_eq!(inked(PAGE, None, over_map, nothing), PAGE, "a box over a map counts");
}

/// A page drawn while its frames' tiles were on their way is drawn again as
/// they land, at most every `FRAMES_REDRAW_S`, without asking about legends.
#[test]
fn a_page_missing_tiles_is_drawn_again_as_they_land() {
    let w = PageWait { landed: (7, 3), frames: true, drawn: Some(10.0), pause: FRAMES_REDRAW_S };
    let legends = || panic!("the frames' wait doesn't ask about legends");
    assert!(redraw_due(w, (8, 3), 10.0 + FRAMES_REDRAW_S, legends), "a tile landed, long enough since the last drawing");
    assert!(!redraw_due(w, (8, 3), 10.0 + FRAMES_REDRAW_S / 2.0, legends), "a tile landed, but too soon after the last drawing");
    assert!(!redraw_due(w, (7, 3), 60.0, legends), "nothing landed");
}

/// A streamed layer's read, or a source opened by its address, lands outside the tile cache:
/// a frame drawn short of it is drawn again too (#1534).
#[test]
fn a_page_missing_a_streamed_read_is_drawn_again_as_it_lands() {
    let w = PageWait { landed: (7, 3), frames: true, drawn: Some(10.0), pause: FRAMES_REDRAW_S };
    assert!(redraw_due(w, (7, 4), 10.0 + FRAMES_REDRAW_S, || false), "a read landed");
    assert!(!redraw_due(w, (7, 4), 10.0 + FRAMES_REDRAW_S / 2.0, || false), "a read landed, but too soon");
}

/// A page waiting only for legend pictures is drawn again once they have all landed, not on
/// every fetch: the map's own tiles land too (#1177).
#[test]
fn a_page_missing_legend_pictures_is_drawn_again_once_they_land() {
    let w = PageWait { landed: (7, 3), frames: false, drawn: Some(10.0), pause: FRAMES_REDRAW_S };
    assert!(redraw_due(w, (8, 3), 10.0, || false), "the pictures landed");
    assert!(!redraw_due(w, (8, 3), 60.0, || true), "a fetch landed, but a picture is still on its way");
    assert!(!redraw_due(w, (7, 3), 60.0, || false), "nothing landed");
}

/// A web tile layer's fetch, as the test's fetcher gets it: the address and where its answer goes.
type Asked = (String, rustgis_engine::render::rustgis_tiles::cache::Done);

/// The layout view on a new layout whose frame draws the web tile layer "Walls" from `host`, with
/// the fetches it makes held until the test answers them.
fn showing_tiles(host: &str) -> (egui_kittest::Harness<'static, RustGisApp>, std::sync::mpsc::Receiver<Asked>) {
    use rustgis_engine::map::{TileKind, TileLayer};
    let (tx, rx) = std::sync::mpsc::channel();
    rustgis_engine::render::rustgis_tiles::cache::set_fetcher(move |url, done| {
        let _ = tx.send((url, done));
    });
    let mut app = RustGisApp::with_sample();
    app.session.map_mut().tiles.push(TileLayer::new("Walls", TileKind::Raster, format!("https://{host}/{{z}}/{{x}}/{{y}}.png")));
    app.run("layout.new", json!({"name": "Tiles"})).unwrap();
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1000.0, 760.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            super::show(app, ui);
        },
        app,
    );
    h.run_steps(3);
    (h, rx)
}

/// Answers each fetch with `answer` until the page is drawn with nothing left on its way.
fn answer_until_settled(
    h: &mut egui_kittest::Harness<'static, RustGisApp>,
    rx: &std::sync::mpsc::Receiver<Asked>,
    answer: impl Fn() -> Result<Vec<u8>, String>,
) {
    for _ in 0..200 {
        for (_, done) in rx.try_iter() {
            done(answer());
        }
        h.run_steps(3);
        if h.state().layout.page_wait.is_none() {
            return;
        }
    }
    panic!("the page never settled");
}

/// The busy marks shown, by their role and name.
pub(super) fn busy_marks(h: &egui_kittest::Harness<'static, RustGisApp>) -> usize {
    use egui_kittest::kittest::Queryable;
    h.query_all_by_role_and_label(egui::accesskit::Role::ProgressIndicator, "Page still loading").count()
}

fn a_tile() -> Vec<u8> {
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(256, 256, image::Rgba([220, 20, 20, 255])).write_to(&mut png, image::ImageFormat::Png).unwrap();
    png.into_inner()
}

/// The desktop's page doesn't hold the window for tiles still on their way: it is drawn with what
/// has come, and again as the others land (#3253).
#[test]
fn the_desktop_page_is_drawn_before_its_tiles_and_again_as_they_land() {
    let _turn = crate::fetching::turn();
    let (mut h, rx) = showing_tiles("layout-tiles.test");
    let wait = h.state().layout.page_wait.expect("drawn without waiting for the tiles");
    assert!(wait.frames, "a frame was drawn short");
    assert!(h.state().layout.texture.is_some(), "what there is of the page is shown");
    assert_eq!(busy_marks(&h), 1, "the page says something is still on its way");
    h.run_steps(3);
    let delay = h.output().viewport_output[&egui::ViewportId::ROOT].repaint_delay;
    assert!(delay >= std::time::Duration::from_millis(200), "the busy mark waits for the page's timer, not each frame: {delay:?}");
    let png = a_tile();
    answer_until_settled(&mut h, &rx, || Ok(png.clone()));
    assert_eq!(busy_marks(&h), 0, "a whole page says nothing");
}

/// A page whose tiles fail settles, and says so once however often it was drawn (#3253).
#[test]
fn a_page_whose_tiles_fail_settles_and_says_so_once() {
    let _turn = crate::fetching::turn();
    let (mut h, rx) = showing_tiles("layout-tiles-fail.test");
    assert!(h.state().layout.page_wait.is_some_and(|w| w.frames));
    answer_until_settled(&mut h, &rx, || Err("refused".to_string()));
    h.state_mut().layout.redraw();
    h.run_steps(3);
    let said: Vec<_> = h.state().session.notices.iter().filter(|n| n.text.contains("Walls")).map(|n| n.text.clone()).collect();
    assert_eq!(said.len(), 1, "{said:?}");
}

/// A page that takes long to draw waits longer before what lands draws it again, so the window
/// stays free most of the time while tiles stream in (#3253).
#[test]
fn a_slow_page_waits_longer_before_it_is_drawn_again() {
    let ms = std::time::Duration::from_millis;
    assert_eq!(redraw_pause(ms(10)), FRAMES_REDRAW_S, "a quick page keeps the shortest pause");
    assert_eq!(redraw_pause(ms(1000)), 4.0);
    let w = PageWait { landed: (7, 3), frames: true, drawn: Some(10.0), pause: 4.0 };
    assert!(!redraw_due(w, (8, 3), 13.0, || false), "a tile landed, but too soon after a slow drawing");
    assert!(redraw_due(w, (8, 3), 14.0, || false), "its pause is over");
    let just = PageWait { drawn: None, ..w };
    assert!(!redraw_due(just, (8, 3), 60.0, || false), "the pause hasn't started before a frame after the drawing");
}

/// What lands while the pointer drags on the page doesn't redraw it under the drag; it is drawn
/// once the drag is over (#3253).
#[test]
fn tiles_landing_during_a_drag_redraw_the_page_after_it() {
    let _turn = crate::fetching::turn();
    let (mut h, rx) = showing_tiles("layout-tiles-drag.test");
    let at = Pos2::new(400.0, 400.0);
    h.drag_at(at);
    h.step();
    h.hover_at(at + vec2(40.0, 0.0));
    h.step();
    assert!(h.state().layout.drag.is_some(), "a drag is under way");
    let drawn = h.state().layout.page_wait.expect("tiles are still on their way").drawn;
    let png = a_tile();
    for (_, done) in rx.try_iter() {
        done(Ok(png.clone()));
    }
    h.run_steps(8);
    assert_eq!(h.state().layout.page_wait.map(|w| w.drawn), Some(drawn), "not redrawn under the drag");
    h.drop_at(at + vec2(40.0, 0.0));
    h.step();
    answer_until_settled(&mut h, &rx, || Ok(png.clone()));
}

#[test]
fn the_desktop_page_waits_for_its_legend_not_unrelated_fetches() {
    use rustgis_engine::map::{TileKind, TileLayer, layout::ElementKind};
    use rustgis_engine::render::rustgis_tiles::cache::{self, Want};
    let _turn = crate::fetching::turn();
    let (tx, rx) = std::sync::mpsc::channel();
    cache::set_fetcher(move |url, done| {
        tx.send((url, done)).unwrap();
    });
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(24, 24, image::Rgba([220, 20, 20, 255])).write_to(&mut png, image::ImageFormat::Png).unwrap();
    let png = png.into_inner();
    let url = "https://layout-wait.test/legend.png";
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Pending legend"})).unwrap();
    let li = app.session.active_layout.unwrap();
    for e in &mut app.session.project.layouts[li].elements {
        match &mut e.kind {
            ElementKind::MapFrame { .. } => e.visible = false,
            ElementKind::Legend { all_classes, .. } => *all_classes = true,
            _ => {}
        }
    }
    let mut tile = TileLayer::new("Walls", TileKind::Raster, "https://layout-wait.test/{z}/{x}/{y}.png");
    tile.legends = vec![rustgis_engine::data::ogc::Legend { url: url.into(), ..Default::default() }];
    app.session.map_mut().tiles.push(tile);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1000.0, 760.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            super::show(app, ui);
        },
        app,
    );
    h.run_steps(3);
    let (asked, legend) = rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
    assert_eq!(asked, url);
    let wait = h.state().layout.page_wait.expect("the desktop keeps the incomplete page pending");
    assert!(!wait.frames, "legend-only loading must not use progressive frame redraws");
    let _ = cache::get("https://layout-wait.test/unrelated.png", Want::Image);
    let (_, unrelated) = rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
    unrelated(Ok(png.clone()));
    h.step();
    assert_eq!(h.state().layout.page_wait.unwrap().drawn, wait.drawn, "an unrelated fetch does not redraw the page");
    legend(Ok(png));
    h.step();
    assert!(h.state().layout.page_wait.is_none(), "the legend's completion redraws and settles the page");
    h.step();
    assert!(h.state().layout.page_wait.is_none(), "the completed page stays settled");
}

#[test]
fn turns_snap_to_level_upright_and_diagonal() {
    assert_eq!(turned(0.0, 90.0, 0.0, false), -90.0, "a quarter turn clockwise");
    assert_eq!(turned(10.0, 0.0, 33.0, false), 45.0, "43° snaps to 45°");
    assert!((turned(10.0, 0.0, 20.0, false) - 30.0).abs() < 1e-9, "30° is left alone");
    assert_eq!(turned(0.0, 0.0, 20.0, true), 15.0, "Shift: 15° steps");
    assert!((turned(170.0, 0.0, 30.0, false) + 160.0).abs() < 1e-9, "200° is -160°");
}

/// A text turned 90° shows its handles on its turned box (#1763): its right-hand handle sits
/// at the bottom, and dragging it down lengthens the text, its top staying put.
#[test]
fn a_turned_text_resizes_by_its_turned_handles() {
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Turn", "template": "blank"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let p = json!({"layout": li, "kind": "text", "text": "Fonte: IBGE", "rotation": 90, "x": 60, "y": 100, "w": 80, "h": 10});
    let id = app.run("layout.addElement", p).unwrap()["element"].as_u64().unwrap() as u32;
    app.layout.selected = Some(id);
    let area = Rc::new(Cell::new(Rect::NOTHING));
    let shown = area.clone();
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1000.0, 760.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            shown.set(ui.available_rect_before_wrap());
            super::show(app, ui);
        },
        app,
    );
    h.run_steps(3);
    let layout = h.state().session.project.layouts[li].clone();
    let (page, s) = page_rect(&h.state().layout, area.get(), &layout);
    // The box's right-hand end, 40 mm right of its centre (100, 105), turned to 40 mm below it.
    let from = to_screen(page, s, (100.0, 145.0));
    assert_eq!(handle_at(h.state(), &layout, page, s, from), Some((id, 3)), "the right-hand handle, turned");
    let to = to_screen(page, s, (100.0, 165.0));
    let button = |pos: Pos2, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    h.event(Event::PointerMoved(from));
    h.step();
    h.event(button(from, true));
    h.step();
    for i in 1..=6 {
        h.event(Event::PointerMoved(from + (to - from) * i as f32 / 6.0));
        h.step();
    }
    h.event(button(to, false));
    h.step();
    let e = h.state().session.project.layouts[li].element(id).unwrap();
    assert!((e.w - 100.0).abs() < 1.0 && (e.h - 10.0).abs() < 1e-9, "20 mm longer: {} × {}", e.w, e.h);
    let (bx, by, bw, bh) = e.bounds();
    assert!((by - 65.0).abs() < 1e-6 && (bx - 95.0).abs() < 1e-6, "its top and side stay: {bx}, {by}");
    assert!((bh - e.w).abs() < 1e-6 && (bw - 10.0).abs() < 1e-6);
}

/// Navigating map frames, a selected text on a map frame keeps its handles, where they stick
/// out over the map too: dragging one resizes the text and leaves the map be. Another
/// element's handle over the frame still pans the map (#1763).
#[test]
fn a_text_on_a_map_frame_keeps_its_handles_while_navigating() {
    use rustgis_engine::map::layout::ElementKind;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Nav"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let frame = app.session.project.layouts[li].first_frame().unwrap();
    let f = app.session.project.layouts[li].element(frame).unwrap().clone();
    let (x, y) = (f.x + 10.0, f.y + 10.0);
    let p = json!({"layout": li, "kind": "text", "text": "Fonte: IBGE", "x": x, "y": y, "w": 40, "h": 8});
    let text = app.run("layout.addElement", p).unwrap()["element"].as_u64().unwrap() as u32;
    let p = json!({"layout": li, "kind": "rectangle", "x": x, "y": y + 20.0, "w": 40, "h": 20, "fill": "#00000000"});
    let rect = app.run("layout.addElement", p).unwrap()["element"].as_u64().unwrap() as u32;
    app.layout.navigate = true;
    app.layout.selected = Some(text);
    let area = Rc::new(Cell::new(Rect::NOTHING));
    let shown = area.clone();
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1000.0, 760.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            shown.set(ui.available_rect_before_wrap());
            super::show(app, ui);
        },
        app,
    );
    h.run_steps(3);
    let layout = h.state().session.project.layouts[li].clone();
    let center = |l: &rustgis_engine::map::layout::Layout| match &l.element(frame).unwrap().kind {
        ElementKind::MapFrame { center, .. } => *center,
        k => panic!("{k:?}"),
    };
    let before = center(&layout);
    let (page, s) = page_rect(&h.state().layout, area.get(), &layout);
    // Just right of the text's right-hand handle: off the text, over the map.
    let from = to_screen(page, s, (x + 40.0, y + 4.0)) + vec2(3.0, 0.0);
    assert_eq!(layout.hit(x + 40.0 + f64::from(3.0 / s), y + 4.0), Some(frame), "the point is on the map frame");
    assert_eq!(handle_at(h.state(), &layout, page, s, from), Some((text, 3)), "the text's handle comes first");
    let to = to_screen(page, s, (x + 60.0, y + 4.0)) + vec2(3.0, 0.0);
    let button = |pos: Pos2, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    h.event(Event::PointerMoved(from));
    h.step();
    h.event(button(from, true));
    h.step();
    for i in 1..=6 {
        h.event(Event::PointerMoved(from + (to - from) * i as f32 / 6.0));
        h.step();
    }
    h.event(button(to, false));
    h.run_steps(2);
    let after = h.state().session.project.layouts[li].clone();
    let e = after.element(text).unwrap();
    assert!((e.w - 60.0).abs() < 1.0 && (e.x - x).abs() < 1e-9, "20 mm wider: {} at {}", e.w, e.x);
    assert_eq!(center(&after), before, "the map stayed put");
    // A rectangle's handle there is the map's, as before.
    h.state_mut().layout.selected = Some(rect);
    let by = to_screen(page, s, (x + 40.0, y + 30.0)) + vec2(3.0, 0.0);
    assert_eq!(handle_at(h.state(), &after, page, s, by), None, "the rectangle's handle gives way to panning");
}

/// Dragging an arrow's round handle from above its centre round to its right turns it a
/// quarter turn clockwise, about its centre, keeping its length.
#[test]
fn an_arrow_turns_by_its_rotation_handle() {
    use rustgis_engine::map::layout::{ElementKind, line_angle, line_length};
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Turn", "template": "blank"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let id = app.run("layout.addElement", json!({"layout": li, "kind": "arrow", "angle": 0, "length": 60})).unwrap()["element"]
        .as_u64()
        .unwrap() as u32;
    app.layout.selected = Some(id);
    let area = Rc::new(Cell::new(Rect::NOTHING));
    let shown = area.clone();
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1000.0, 760.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            shown.set(ui.available_rect_before_wrap());
            super::show(app, ui);
        },
        app,
    );
    h.run_steps(3);
    let layout = h.state().session.project.layouts[li].clone();
    let (page, s) = page_rect(&h.state().layout, area.get(), &layout);
    let (_, knob, c) = rotate_handle(h.state(), &layout, page, s).unwrap();
    let to = c + vec2((knob - c).length(), 0.0);
    let button = |pos: Pos2, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    h.event(Event::PointerMoved(knob));
    h.step();
    h.event(button(knob, true));
    h.step();
    for i in 1..=6 {
        h.event(Event::PointerMoved(knob + (to - knob) * i as f32 / 6.0));
        h.step();
    }
    h.event(button(to, false));
    h.step();
    let app = h.state();
    let e = app.session.project.layouts[li].element(id).unwrap();
    let ElementKind::Line { dir, head, .. } = e.kind else { panic!("not a line") };
    let r = (e.x, e.y, e.w, e.h);
    assert!((line_angle(r, dir, head) + 90.0).abs() < 1e-9, "points down: {}°", line_angle(r, dir, head));
    assert!((line_length(r, dir) - 60.0).abs() < 1e-6);
    let old = layout.element(id).unwrap();
    assert!(((e.x + e.w / 2.0) - (old.x + old.w / 2.0)).abs() < 1e-9 && ((e.y + e.h / 2.0) - (old.y + old.h / 2.0)).abs() < 1e-9);
    assert_eq!(app.layout.selected, Some(id), "still selected");
}

/// While a map frame is panned, its map is drawn past the frame's sides and slid with the
/// pointer, so what comes into view is map rather than the page beside the frame; the drawing
/// is let go when the pan ends, which moves the frame's map as before.
#[test]
fn a_panned_frame_shows_map_beyond_its_edges() {
    use rustgis_engine::map::layout::ElementKind;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Pan"})).unwrap();
    app.layout.navigate = true;
    let li = app.session.active_layout.unwrap();
    let area = Rc::new(Cell::new(Rect::NOTHING));
    let shown = area.clone();
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1000.0, 760.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            shown.set(ui.available_rect_before_wrap());
            super::show(app, ui);
        },
        app,
    );
    h.run_steps(3);
    let layout = h.state().session.project.layouts[li].clone();
    let id = layout.first_frame().unwrap();
    let center = |l: &rustgis_engine::map::layout::Layout| match &l.element(id).unwrap().kind {
        ElementKind::MapFrame { center, .. } => *center,
        k => panic!("{k:?}"),
    };
    let before = center(&layout);
    let e = layout.element(id).unwrap();
    let (page, s) = page_rect(&h.state().layout, area.get(), &layout);
    let from = to_screen(page, s, (e.x + e.w / 2.0, e.y + e.h / 2.0));
    let to = from + vec2(120.0, 0.0);
    let button = |pos: Pos2, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    h.event(Event::PointerMoved(from));
    h.step();
    h.event(button(from, true));
    h.step();
    for i in 1..=4 {
        h.event(Event::PointerMoved(from + (to - from) * i as f32 / 4.0));
        h.step();
    }
    // Mid-pan: the frame's map with its overscan is drawn, three frames wide and high.
    let (pid, map) = h.state().layout.pan_preview.clone().expect("a preview while panning");
    assert_eq!(pid, id);
    let size = map.expect("the frame's map was drawn").resolution();
    let frame_px = (e.w as f32 * s * h.ctx.pixels_per_point(), e.h as f32 * s * h.ctx.pixels_per_point());
    assert!(
        (size[0] as f32 - 3.0 * frame_px.0).abs() < 3.0 && (size[1] as f32 - 3.0 * frame_px.1).abs() < 3.0,
        "{size:?} for a frame of {frame_px:?} px"
    );
    h.event(button(to, false));
    h.step();
    assert!(h.state().layout.pan_preview.is_none(), "let go after the pan");
    assert_ne!(center(&h.state().session.project.layouts[li]), before, "the pan moved the frame's map");
}

/// Dragging a section line of the selected frame (#2863) moves its place across it in one undo
/// step, and the frame stays; dropped off the frame, or in a frame that is locked, isn't
/// selected or is being panned, the line stays.
#[test]
fn a_selected_frames_section_line_is_dragged() {
    use egui::CursorIcon;
    use rustgis_engine::map::layout::ElementKind;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Sections"})).unwrap();
    app.layout.no_snap = true;
    let li = app.session.active_layout.unwrap();
    let frame = app.session.project.layouts[li].first_frame().unwrap();
    app.run("layout.update", json!({"element": frame, "center": [10, 50], "scale": 1e7})).unwrap();
    for (name, direction) in [("A", "horizontal"), ("B", "vertical")] {
        let add = json!({"kind": "section", "frame": frame, "name": name, "direction": direction, "at": [10, 50]});
        app.run("layout.addElement", add).unwrap();
    }
    app.layout.selected = Some(frame);
    let area = Rc::new(Cell::new(Rect::NOTHING));
    let shown = area.clone();
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1000.0, 760.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            shown.set(ui.available_rect_before_wrap());
            super::show(app, ui);
        },
        app,
    );
    h.run_steps(3);
    let held = |app: &RustGisApp| {
        let e = app.session.project.layouts[li].element(frame).unwrap().clone();
        let ElementKind::MapFrame { sections, .. } = &e.kind else { panic!("a map frame") };
        let at = |i: usize| sections[i].line.at();
        (at(0), at(1), (e.x, e.y))
    };
    let button = |pos: Pos2, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    // From a share of the frame's width and height, by screen points: the cursor before and during.
    let drag = |h: &mut egui_kittest::Harness<RustGisApp>, (u, v): (f64, f64), by: egui::Vec2| {
        let layout = h.state().session.project.layouts[li].clone();
        let e = layout.element(frame).unwrap();
        let (page, s) = page_rect(&h.state().layout, area.get(), &layout);
        let from = to_screen(page, s, (e.x + e.w * u, e.y + e.h * v));
        h.event(Event::PointerMoved(from));
        h.step();
        let over = h.output().platform_output.cursor_icon;
        h.event(button(from, true));
        h.step();
        for i in 1..=3 {
            h.event(Event::PointerMoved(from + by * i as f32 / 3.0));
            h.step();
        }
        let dragged = h.output().platform_output.cursor_icon;
        h.event(button(from + by, false));
        h.step();
        h.run_steps(2);
        (over, dragged)
    };
    let before = held(h.state());
    assert_eq!(drag(&mut h, (0.25, 0.5), vec2(5.0, 40.0)), (CursorIcon::ResizeVertical, CursorIcon::ResizeVertical));
    let after = held(h.state());
    assert!(after.0.y < before.0.y - 0.1 && (after.0.x - before.0.x).abs() < 1e-6, "{before:?} → {after:?}");
    assert_eq!((after.1, after.2), (before.1, before.2), "only that line");
    // One undo step, the other line across the other way.
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(held(h.state()), before);
    h.run_steps(2);
    assert_eq!(drag(&mut h, (0.5, 0.25), vec2(-40.0, 5.0)).0, CursorIcon::ResizeHorizontal);
    let after = held(h.state());
    assert!(after.1.x < before.1.x - 0.1 && (after.1.y - before.1.y).abs() < 1e-6, "{before:?} → {after:?}");
    assert_eq!((after.0, after.2), (before.0, before.2));
    // Dropped off the frame, it stays.
    let layout = h.state().session.project.layouts[li].clone();
    let half = layout.element(frame).unwrap().h as f32 * page_rect(&h.state().layout, area.get(), &layout).1 / 2.0;
    assert_eq!(drag(&mut h, (0.25, 0.5), vec2(0.0, -half - 5.0)).1, CursorIcon::NotAllowed);
    assert_eq!(held(h.state()), after);
    // A line removed by a command while it is dragged: the drop moves no other line in its place.
    let layout = h.state().session.project.layouts[li].clone();
    let e = layout.element(frame).unwrap();
    let (page, s) = page_rect(&h.state().layout, area.get(), &layout);
    let from = to_screen(page, s, (e.x + e.w * 0.25, e.y + e.h * 0.5));
    h.event(Event::PointerMoved(from));
    h.step();
    h.event(button(from, true));
    h.step();
    h.event(Event::PointerMoved(from + vec2(20.0, 20.0)));
    h.step();
    h.state_mut().run("layout.update", json!({"element": frame, "section": {"name": "A", "remove": true}})).unwrap();
    h.event(Event::PointerMoved(from + vec2(20.0, 40.0)));
    h.step();
    h.event(button(from + vec2(20.0, 40.0), false));
    h.step();
    h.run_steps(2);
    let e = h.state().session.project.layouts[li].element(frame).unwrap().clone();
    let ElementKind::MapFrame { sections, .. } = &e.kind else { panic!("a map frame") };
    assert!(sections.len() == 1 && sections[0].name == "B" && sections[0].line.at() == after.1, "{sections:?}");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(held(h.state()), after);
    h.run_steps(2);
    // Replaced meanwhile by another line of the same direction at the same place, at the same
    // index: the drop doesn't move that one either.
    let layout = h.state().session.project.layouts[li].clone();
    let e = layout.element(frame).unwrap();
    let (page, s) = page_rect(&h.state().layout, area.get(), &layout);
    let from = to_screen(page, s, (e.x + e.w * 0.25, e.y + e.h * 0.5));
    h.event(Event::PointerMoved(from));
    h.step();
    h.event(button(from, true));
    h.step();
    h.event(Event::PointerMoved(from + vec2(20.0, 20.0)));
    h.step();
    h.state_mut().run("layout.update", json!({"element": frame, "section": {"name": "B", "remove": true}})).unwrap();
    h.state_mut().run("layout.update", json!({"element": frame, "section": {"name": "A", "remove": true}})).unwrap();
    let add = json!({"kind": "section", "frame": frame, "name": "Z", "direction": "horizontal", "at": [after.0.x, after.0.y]});
    h.state_mut().run("layout.addElement", add).unwrap();
    h.event(Event::PointerMoved(from + vec2(20.0, 40.0)));
    h.step();
    h.event(button(from + vec2(20.0, 40.0), false));
    h.step();
    h.run_steps(2);
    let e = h.state().session.project.layouts[li].element(frame).unwrap().clone();
    let ElementKind::MapFrame { sections, .. } = &e.kind else { panic!("a map frame") };
    assert!(sections.len() == 1 && sections[0].name == "Z" && sections[0].line.at() == after.0, "{sections:?}");
    for _ in 0..3 {
        h.state_mut().run("edit.undo", json!({})).unwrap();
    }
    assert_eq!(held(h.state()), after);
    h.run_steps(2);
    // Dropped beside the frame, at a height inside it: off the frame, it stays.
    let layout = h.state().session.project.layouts[li].clone();
    let quarter = layout.element(frame).unwrap().w as f32 * page_rect(&h.state().layout, area.get(), &layout).1 / 4.0;
    assert_eq!(drag(&mut h, (0.75, 0.5), vec2(quarter + 10.0, 10.0)).1, CursorIcon::NotAllowed);
    assert_eq!(held(h.state()), after);
    // An ellipse's frame: dropped in a corner of its box, outside the ellipse, it stays too.
    let shaped = |h: &mut egui_kittest::Harness<RustGisApp>, to: rustgis_engine::map::layout::FrameShape| {
        let e = h.state_mut().session.project.layouts[li].elements.iter_mut().find(|e| e.id == frame).unwrap();
        let ElementKind::MapFrame { shape, .. } = &mut e.kind else { panic!("a map frame") };
        *shape = to;
        h.state_mut().session.revision += 1;
    };
    shaped(&mut h, rustgis_engine::map::layout::FrameShape::Ellipse);
    h.run_steps(2);
    let layout = h.state().session.project.layouts[li].clone();
    let e = layout.element(frame).unwrap();
    let s = page_rect(&h.state().layout, area.get(), &layout).1;
    let corner = vec2(-0.2 * e.w as f32 * s, -0.4 * e.h as f32 * s);
    assert_eq!(drag(&mut h, (0.25, 0.5), corner).1, CursorIcon::NotAllowed);
    assert_eq!(held(h.state()), after);
    shaped(&mut h, rustgis_engine::map::layout::FrameShape::Rectangle);
    h.run_steps(2);
    // Map frames being navigated, a drag on the line pans the frame's map.
    h.state_mut().layout.navigate = true;
    drag(&mut h, (0.25, 0.5), vec2(0.0, 30.0));
    assert_eq!(held(h.state()), after);
    h.state_mut().layout.navigate = false;
    h.state_mut().run("edit.undo", json!({})).unwrap();
    // Locked, nothing moves; not selected, the drag moves the frame.
    h.state_mut().run("layout.update", json!({"element": frame, "locked": true})).unwrap();
    drag(&mut h, (0.25, 0.5), vec2(0.0, 30.0));
    assert_eq!(held(h.state()), after);
    h.state_mut().run("layout.update", json!({"element": frame, "locked": false})).unwrap();
    h.state_mut().layout.selected = None;
    drag(&mut h, (0.25, 0.5), vec2(0.0, 30.0));
    let last = held(h.state());
    assert!((last.0, last.1) == (after.0, after.1) && last.2.1 > after.2.1 + 1.0, "{after:?} → {last:?}");
}

/// Pressing a corner handle and dragging away fast resizes the element, though by the time
/// egui starts the drag the pointer is already off the handle; it used to move the element.
#[test]
fn a_fast_drag_from_a_corner_handle_resizes() {
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Resize"})).unwrap();
    app.layout.no_snap = true;
    let li = app.session.active_layout.unwrap();
    let title = app.session.project.layouts[li].elements.iter().find(|e| e.name == "Title").unwrap().clone();
    app.layout.selected = Some(title.id);
    let area = Rc::new(Cell::new(Rect::NOTHING));
    let shown = area.clone();
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1000.0, 760.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            shown.set(ui.available_rect_before_wrap());
            super::show(app, ui);
        },
        app,
    );
    h.run_steps(3);
    let layout = h.state().session.project.layouts[li].clone();
    let (page, s) = page_rect(&h.state().layout, area.get(), &layout);
    // A little inside the bottom-right handle, not on its centre: no bull's-eye needed.
    let corner = to_screen(page, s, (title.x + title.w, title.y + title.h)) + vec2(-4.0, -3.0);
    let to = corner + vec2(60.0, 30.0);
    let button = |pos: Pos2, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    h.event(Event::PointerMoved(corner));
    h.step();
    h.event(button(corner, true));
    h.step();
    // Three big steps: the first already leaves the handle behind.
    for i in 1..=3 {
        h.event(Event::PointerMoved(corner + (to - corner) * i as f32 / 3.0));
        h.step();
    }
    h.event(button(to, false));
    h.step();
    let app = h.state();
    let (_, s) = app.layout.drag_page.unwrap();
    let e = app.session.project.layouts[li].element(title.id).unwrap();
    assert!(
        (e.x - title.x).abs() < 0.01 && (e.y - title.y).abs() < 0.01,
        "the top-left stays: {:?} → {:?}",
        (title.x, title.y),
        (e.x, e.y)
    );
    let (dw, dh) = ((e.w - title.w) * s as f64, (e.h - title.h) * s as f64);
    assert!((59.0..=61.0).contains(&dw) && (29.0..=31.0).contains(&dh), "grew by {dw} × {dh} points, not 60 × 30");
}

/// A click that starts on the selected element's handle keeps the selection, though the
/// pointer moved off the handle (and off the element) before the release.
#[test]
fn a_click_started_on_a_handle_keeps_the_selection() {
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Click"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let title = app.session.project.layouts[li].elements.iter().find(|e| e.name == "Title").unwrap().clone();
    app.layout.selected = Some(title.id);
    let area = Rc::new(Cell::new(Rect::NOTHING));
    let shown = area.clone();
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1000.0, 760.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            shown.set(ui.available_rect_before_wrap());
            super::show(app, ui);
        },
        app,
    );
    h.run_steps(3);
    let layout = h.state().session.project.layouts[li].clone();
    let (page, s) = page_rect(&h.state().layout, area.get(), &layout);
    // Pressed at the edge of the bottom-right handle's reach, released a few points further
    // out: still a click, but on nothing.
    let corner = to_screen(page, s, (title.x + title.w, title.y + title.h));
    let (from, to) = (corner + vec2(8.0, 8.0), corner + vec2(12.0, 12.0));
    let button = |pos: Pos2, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    h.event(Event::PointerMoved(from));
    h.step();
    h.event(button(from, true));
    h.step();
    h.event(Event::PointerMoved(to));
    h.step();
    h.event(button(to, false));
    h.run_steps(2);
    let (x, y) = super::to_mm(page, s, to);
    assert!(layout.hit(x, y).is_none(), "the release is off every element");
    assert_eq!(h.state().layout.selected, Some(title.id));
}

/// Dragging an element redraws the page with it where it was dropped (#325).
#[test]
fn dropped_element_is_drawn_where_it_lands() {
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Drag"})).unwrap();
    // The drop itself, not snapping (tested below).
    app.layout.no_snap = true;
    let area = Rc::new(Cell::new(Rect::NOTHING));
    let shown = area.clone();
    // Fonts take effect on the frame after they are installed.
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1000.0, 760.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            shown.set(ui.available_rect_before_wrap());
            super::show(app, ui);
        },
        app,
    );
    h.run_steps(3);
    let li = h.state().session.active_layout.unwrap();
    let layout = h.state().session.project.layouts[li].clone();
    let title = layout.elements.iter().find(|e| e.name == "Title").unwrap().clone();
    let (page, s) = page_rect(&h.state().layout, area.get(), &layout);
    let from = to_screen(page, s, (title.x + title.w / 2.0, title.y + title.h / 2.0));
    let to = from + vec2(0.0, 120.0);
    let button = |pos: Pos2, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    h.event(Event::PointerMoved(from));
    h.step();
    h.event(button(from, true));
    h.step();
    for i in 1..=6 {
        h.event(Event::PointerMoved(from + (to - from) * i as f32 / 6.0));
        h.step();
    }
    let before = h.state().session.revision;
    h.event(button(to, false));
    h.step();
    let app = h.state();
    assert!(app.session.revision > before, "the drop should update the layout");
    let moved = app.session.project.layouts[li].element(title.id).unwrap();
    // A vertical drag moves it straight down by the pointer's motion, although the
    // properties opened beside the page and re-fitted it mid-drag.
    let (_, s) = app.layout.drag_page.unwrap();
    assert!((moved.x - title.x).abs() < 0.01, "x moved from {} to {}", title.x, moved.x);
    // The drag runs from where the button went down, so the element moved with the pointer.
    let dy = (moved.y - title.y) * s as f64;
    assert!((119.0..=120.5).contains(&dy), "y moved {dy} points");
    // The page was drawn, and keyed, from the layout as it is after the drop.
    let (i, rev, drawn) = app.layout.shown.as_ref().unwrap();
    assert_eq!((*i, *rev), (li, app.session.revision));
    assert_eq!(drawn.element(title.id).map(|e| e.y), Some(moved.y));
    assert_eq!(app.layout.key.map(|k| k.0), Some(app.session.revision));
}

/// Dragging the map in a turned frame moves it the way the pointer goes, as in the map view.
#[test]
fn panning_a_turned_frame_follows_the_pointer() {
    use rustgis_engine::map::layout::ElementKind;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Turned"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let id = app.session.project.layouts[li].first_frame().unwrap();
    // East at the top: the page's right is south, its left north.
    app.run("layout.update", json!({"layout": li, "element": id, "bearing": 90, "center": [10.0, 20.0]})).unwrap();
    let layout = app.session.project.layouts[li].clone();
    super::pan_frame(&mut app, &layout, li, id, 10.0, 0.0);
    let Some(ElementKind::MapFrame { center, .. }) = app.session.project.layouts[li].element(id).map(|e| e.kind.clone()) else {
        panic!("not a map frame")
    };
    // Dragged right, the map brings in what lay to the left: the centre moves north.
    assert!(center.y > 20.5 && (center.x - 10.0).abs() < 0.01, "{center:?}");
}

/// Zooming a map frame about a point keeps the map under that point where it was.
#[test]
fn zooming_a_frame_keeps_the_map_under_the_pointer() {
    use rustgis_engine::map::layout::{ElementKind, PT_PER_MM, frame_camera};
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Zoom"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let layout = app.session.project.layouts[li].clone();
    let frame = layout.elements.iter().find(|e| matches!(e.kind, ElementKind::MapFrame { .. })).unwrap().clone();
    // A point a quarter of the way into the frame.
    let anchor = (frame.x + frame.w / 4.0, frame.y + frame.h / 4.0);
    // The map point (map units) at the anchor, the frame's scale, and map units per point.
    let map_at = |app: &RustGisApp| {
        let e = app.session.project.layouts[li].element(frame.id).unwrap().clone();
        let ElementKind::MapFrame { map, center, scale, .. } = &e.kind else { panic!("not a map frame") };
        let m = app.session.project.maps.iter().find(|m| m.name.eq_ignore_ascii_case(map)).unwrap();
        let cam = frame_camera(m, *center, *scale, 0.0, 0.0);
        let x = cam.center.x + (anchor.0 - (e.x + e.w / 2.0)) * PT_PER_MM * cam.res;
        let y = cam.center.y - (anchor.1 - (e.y + e.h / 2.0)) * PT_PER_MM * cam.res;
        (x, y, *scale, cam.res)
    };
    let before = map_at(&app);
    let undo = app.session.undo_depth();
    super::zoom_frame(&mut app, &layout, li, frame.id, 0.5, anchor);
    let after = map_at(&app);
    assert!((after.2 - before.2 * 0.5).abs() < 1e-6 * before.2, "the scale halves: {} → {}", before.2, after.2);
    assert!((after.0 - before.0).hypot(after.1 - before.1) < after.3, "the anchor's map point moved: {before:?} → {after:?}");
    assert_eq!(app.session.undo_depth(), undo + 1, "one undo step");
}

/// A turned frame coarser than the map view's limit zooms about the pointer too (#3362).
#[test]
fn zooming_a_turned_world_frame_keeps_the_map_under_the_pointer() {
    use rustgis_engine::map::layout::{ElementKind, PT_PER_MM, frame_camera};
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Zoom"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let id = app.session.project.layouts[li].first_frame().unwrap();
    app.run("layout.update", json!({"layout": li, "element": id, "scale": 1.2e9, "bearing": 180, "center": [0.0, 0.0]})).unwrap();
    let layout = app.session.project.layouts[li].clone();
    let e = layout.element(id).unwrap().clone();
    // Beside the centre: half a turn keeps it on the equator, where the resolution for a scale
    // stays the same.
    let anchor = (e.x + e.w * 0.55, e.y + e.h / 2.0);
    // The map point under the anchor, and map units per point.
    let map_at = |app: &RustGisApp| {
        let e = app.session.project.layouts[li].element(id).unwrap().clone();
        let ElementKind::MapFrame { map, center, scale, bearing, .. } = &e.kind else { panic!("not a map frame") };
        let m = app.session.project.maps.iter().find(|m| m.name.eq_ignore_ascii_case(map)).unwrap();
        let cam = frame_camera(m, *center, *scale, *bearing, 0.0);
        let (w, h) = (e.w * PT_PER_MM, e.h * PT_PER_MM);
        (cam.to_map((anchor.0 - e.x) * PT_PER_MM, (anchor.1 - e.y) * PT_PER_MM, w, h), cam.res)
    };
    let before = map_at(&app);
    super::zoom_frame(&mut app, &layout, li, id, 0.8, anchor);
    let after = map_at(&app);
    assert!((after.1 / before.1 - 0.8).abs() < 0.02, "the resolution follows: {before:?} → {after:?}");
    assert!((after.0.x - before.0.x).hypot(after.0.y - before.0.y) < after.1, "the anchor moved: {before:?} → {after:?}");
}

/// A frame's resolution changes with its new latitude, including when turned or tilted (#3402).
#[test]
fn zooming_a_turned_or_tilted_frame_keeps_the_anchor_after_latitude_changes() {
    use rustgis_engine::map::layout::{ElementKind, PT_PER_MM, frame_camera};
    for (bearing, pitch, scale, center, fraction, factor) in [
        (90.0, 0.0, 6e8, [0.0, 0.0], (0.55, 0.5), 0.5),
        (0.0, 30.0, 6e8, [0.0, 0.0], (0.5, 0.55), 0.5),
        (35.0, 40.0, 1e8, [10.0, 40.0], (0.55, 0.55), 1.25),
        (0.0, 0.0, 6e8, [0.0, 0.0], (0.55, 0.55), 0.5),
    ] {
        let mut app = RustGisApp::with_sample();
        app.run("layout.new", json!({"name":"Zoom"})).unwrap();
        let li = app.session.active_layout.unwrap();
        let id = app.session.project.layouts[li].first_frame().unwrap();
        app.run("layout.update", json!({"layout":li,"element":id,"scale":scale,"center":center,"bearing":bearing,"pitch":pitch})).unwrap();
        let layout = app.session.project.layouts[li].clone();
        let e = layout.element(id).unwrap();
        let (w, h) = (e.w * PT_PER_MM, e.h * PT_PER_MM);
        let (sx, sy) = (w * fraction.0, h * fraction.1);
        let camera = |app: &RustGisApp| {
            let ElementKind::MapFrame { map, center, scale, bearing, pitch, .. } =
                &app.session.project.layouts[li].element(id).unwrap().kind
            else {
                panic!("not a map frame")
            };
            let m = app.session.project.maps.iter().find(|m| m.name.eq_ignore_ascii_case(map)).unwrap();
            frame_camera(m, *center, *scale, *bearing, *pitch)
        };
        let before = camera(&app);
        let anchor = before.try_to_map(sx, sy, w, h).unwrap();
        let undo = app.session.undo_depth();
        let mark = app.session.notice_mark();
        super::zoom_frame(&mut app, &layout, li, id, factor, (e.x + sx / PT_PER_MM, e.y + sy / PT_PER_MM));
        let after = camera(&app);
        let (x, y) = after.to_screen(anchor, w, h);
        let drift = (x - sx).hypot(y - sy);
        assert!(drift < 0.01, "bearing {bearing}, pitch {pitch}: anchor drifted {drift} points");
        let ElementKind::MapFrame { scale: saved, .. } = app.session.project.layouts[li].element(id).unwrap().kind else {
            panic!("not a frame")
        };
        assert_eq!(saved, scale * factor);
        assert_eq!((after.bearing, after.pitch), (bearing, pitch));
        assert_eq!(app.session.undo_depth(), undo + 1);
        assert!(app.session.notices_since(mark).iter().all(|n| !n.error));
        app.run("edit.undo", json!({})).unwrap();
        assert_eq!(camera(&app), before);
        app.run("edit.redo", json!({})).unwrap();
        assert_eq!(camera(&app), after);
    }
}

#[test]
fn zooming_a_tilted_frame_over_sky_keeps_its_centre() {
    use rustgis_engine::map::layout::{ElementKind, PT_PER_MM, frame_camera};
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name":"Sky"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let id = app.session.project.layouts[li].first_frame().unwrap();
    app.run("layout.update", json!({"element":id,"center":[10.0,20.0],"scale":1e8,"bearing":30,"pitch":75})).unwrap();
    let layout = app.session.project.layouts[li].clone();
    let e = layout.element(id).unwrap();
    let cam = frame_camera(app.session.map(), rustgis_engine::geom::Coord::new(10.0, 20.0), 1e8, 30.0, 75.0);
    assert!(cam.try_to_map(e.w * PT_PER_MM / 2.0, 0.0, e.w * PT_PER_MM, e.h * PT_PER_MM).is_none());
    let undo = app.session.undo_depth();
    let mark = app.session.notice_mark();
    super::zoom_frame(&mut app, &layout, li, id, 0.5, (e.x + e.w / 2.0, e.y));
    let ElementKind::MapFrame { center, scale, .. } = app.session.project.layouts[li].element(id).unwrap().kind else {
        panic!("not a frame")
    };
    assert!((center.x - 10.0).hypot(center.y - 20.0) < 1e-9);
    assert_eq!(scale, 5e7);
    assert_eq!(app.session.undo_depth(), undo + 1);
    assert!(app.session.notices_since(mark).iter().all(|n| !n.error));
}

/// Zoomed about a far corner of a frame many worlds wide, the centre stops at the map's edge, as
/// the map view's does, rather than at a meridian turns away (#3362).
#[test]
fn zooming_a_very_coarse_turned_frame_keeps_its_centre_on_the_map() {
    use rustgis_engine::map::layout::ElementKind;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Zoom"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let id = app.session.project.layouts[li].first_frame().unwrap();
    app.run("layout.update", json!({"layout": li, "element": id, "scale": 1e10, "bearing": 30, "center": [0.0, 0.0]})).unwrap();
    let layout = app.session.project.layouts[li].clone();
    let e = layout.element(id).unwrap().clone();
    super::zoom_frame(&mut app, &layout, li, id, 0.5, (e.x + e.w, e.y + e.h));
    let Some(ElementKind::MapFrame { center, scale, .. }) = app.session.project.layouts[li].element(id).map(|e| e.kind.clone()) else {
        panic!("not a map frame")
    };
    assert_eq!(scale, 5e9);
    assert!(center.x.abs() <= 270.001 && center.y.abs() <= 85.06, "{center:?}");
}

/// A wheel zoom still waiting is applied, not lost, when another frame is zoomed; one waiting
/// for a frame of another layout is dropped, never applied to the open layout.
#[test]
fn waiting_frame_zooms_are_applied_or_dropped_never_misapplied() {
    use rustgis_engine::map::layout::ElementKind;
    let scale_of = |app: &RustGisApp, li: usize, id: u32| match app.session.project.layouts[li].element(id).map(|e| &e.kind) {
        Some(ElementKind::MapFrame { scale, .. }) => *scale,
        k => panic!("not a map frame: {k:?}"),
    };
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Two"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let name = app.session.project.layouts[li].name.clone();
    let a = app.session.project.layouts[li].first_frame().unwrap();
    let b =
        app.run("layout.addFrame", json!({"layout": li, "x": 20, "y": 20, "w": 60, "h": 40})).unwrap()["element"].as_u64().unwrap() as u32;
    app.layout.navigate = true;
    let (sa, sb) = (scale_of(&app, li, a), scale_of(&app, li, b));
    // Frame A's zoom waits: its wheel turned "later than ever", so it can't settle by itself.
    app.layout.frame_zoom = Some((name.clone(), a, 0.5, (100.0, 100.0), f64::MAX));
    let area = Rc::new(Cell::new(Rect::NOTHING));
    let shown = area.clone();
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1000.0, 760.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            shown.set(ui.available_rect_before_wrap());
            super::show(app, ui);
        },
        app,
    );
    h.run_steps(2);
    let layout = h.state().session.project.layouts[li].clone();
    let (page, s) = page_rect(&h.state().layout, area.get(), &layout);
    // Zoom in over frame B.
    h.event(Event::PointerMoved(to_screen(page, s, (50.0, 40.0))));
    h.step();
    h.event(Event::Zoom(1.25));
    h.step();
    assert!((scale_of(h.state(), li, a) - sa * 0.5).abs() < 1e-6 * sa, "A's waiting zoom was applied");
    assert_eq!(h.state().layout.frame_zoom.as_ref().map(|z| z.1), Some(b), "B's zoom waits for the wheel to stop");
    h.run_steps(3);
    assert!(h.state().layout.frame_zoom.is_none());
    assert!(scale_of(h.state(), li, b) < sb, "B zoomed in once the wheel stopped");

    // A zoom left waiting by another layout is dropped without touching this one.
    h.state_mut().layout.frame_zoom = Some(("Another layout".into(), a, 0.5, (100.0, 100.0), 0.0));
    let rev = h.state().session.revision;
    h.run_steps(2);
    assert!(h.state().layout.frame_zoom.is_none());
    assert_eq!(h.state().session.revision, rev, "nothing was applied");
}

/// Arrow keys nudge the selected element 1 mm, 10 mm with Shift; a run of them, held or
/// tapped, is one step to undo; a locked element stays put.
#[test]
fn arrow_keys_nudge_the_selected_element_and_undo_as_one() {
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Nudge"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let title = app.session.project.layouts[li].elements.iter().find(|e| e.name == "Title").unwrap().clone();
    app.layout.selected = Some(title.id);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1000.0, 760.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            let ctx = ui.ctx().clone();
            crate::chrome::shortcuts(app, &ctx);
            super::show(app, ui);
        },
        app,
    );
    h.run_steps(3);
    let key = |key, modifiers, repeat| Event::Key { key, physical_key: None, pressed: true, repeat, modifiers };
    let at = |h: &egui_kittest::Harness<'_, RustGisApp>| {
        let e = h.state().session.project.layouts[li].element(title.id).unwrap();
        (e.x - title.x, e.y - title.y)
    };
    let depth = h.state().session.undo_depth();
    h.event(key(Key::ArrowRight, Modifiers::NONE, false));
    h.step();
    assert_eq!(at(&h), (1.0, 0.0), "→ nudges 1 mm");
    h.event(key(Key::ArrowDown, Modifiers::SHIFT, false));
    h.step();
    assert_eq!(at(&h), (1.0, 10.0), "Shift-↓ nudges 10 mm");
    // A held key repeats, several times in a frame.
    for _ in 0..3 {
        h.event(key(Key::ArrowLeft, Modifiers::NONE, true));
    }
    h.step();
    assert_eq!(at(&h), (-2.0, 10.0));
    assert_eq!(h.state().session.undo_depth(), depth + 1, "one step to undo, not five");
    h.state_mut().run("edit.undo", serde_json::Value::Null).unwrap();
    assert_eq!(at(&h), (0.0, 0.0), "one undo puts it back");

    // A locked element stays put.
    h.state_mut().run("layout.update", json!({"layout": li, "element": title.id, "locked": true})).unwrap();
    h.event(key(Key::ArrowUp, Modifiers::NONE, false));
    h.step();
    assert_eq!(at(&h), (0.0, 0.0));
}

/// A rectangle's outline is dashed from the Format pane's Dash list, the Symbology pane's
/// presets scaled by its width, and made solid again (#1763).
#[test]
fn the_format_pane_dashes_an_outline() {
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::map::layout::ElementKind;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Dashes", "template": "blank"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let p = json!({"layout": li, "kind": "rectangle", "x": 20, "y": 20, "w": 60, "h": 40, "width": 2});
    let id = app.run("layout.addElement", p).unwrap()["element"].as_u64().unwrap() as u32;
    app.layout.selected = Some(id);
    let mut h = egui_kittest::Harness::builder().with_size(vec2(420.0, 900.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            let layout = app.session.project.layouts[li].clone();
            egui::ScrollArea::vertical().show(ui, |ui| super::properties(app, ui, &layout, li));
        },
        app,
    );
    h.run_steps(2);
    let dash = |h: &egui_kittest::Harness<'_, RustGisApp>| match &h.state().session.project.layouts[li].element(id).unwrap().kind {
        ElementKind::Rectangle { dash, .. } => dash.map(|d| d.steps().to_vec()),
        k => panic!("{k:?}"),
    };
    h.get_by_label("Dash").click();
    h.run_steps(2);
    h.get_by_label("Dashed").click();
    h.run_steps(2);
    assert_eq!(dash(&h), Some(vec![8.0, 4.0]), "Dashed, [4, 2] at a 2-point width");
    h.get_by_label("Dash").click();
    h.run_steps(2);
    h.get_by_label("Solid").click();
    h.run_steps(2);
    assert_eq!(dash(&h), None);
}

/// The Format pane's Shadow box gives a rectangle the default shadow in one undo step, shows its
/// options while it is on, and takes it away; a text's box is greyed until it has a background
/// (#3458).
#[test]
fn the_format_pane_gives_a_shadow() {
    use egui::accesskit::{Role, Toggled};
    use egui_kittest::kittest::{NodeT, Queryable};
    use rustgis_engine::map::layout::Shadow;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Shadows", "template": "blank"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let add = |app: &mut RustGisApp, kind: &str| {
        let p = json!({"layout": li, "kind": kind, "x": 20, "y": 20, "w": 60, "h": 40});
        app.run("layout.addElement", p).unwrap()["element"].as_u64().unwrap() as u32
    };
    let rect = add(&mut app, "rectangle");
    let text = add(&mut app, "text");
    app.layout.selected = Some(rect);
    let mut h = egui_kittest::Harness::builder().with_size(vec2(420.0, 1400.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            let layout = app.session.project.layouts[li].clone();
            egui::ScrollArea::vertical().show(ui, |ui| super::properties(app, ui, &layout, li));
        },
        app,
    );
    h.run_steps(2);
    let shadow = |h: &egui_kittest::Harness<'_, RustGisApp>, id: u32| h.state().session.project.layouts[li].element(id).unwrap().shadow;
    assert!(h.query_all_by_label("Softness").next().is_none(), "no options while it is off");
    let depth = h.state().session.undo_depth();
    h.get_by_role_and_label(Role::CheckBox, "Shadow").click();
    h.run_steps(3);
    assert_eq!(shadow(&h, rect), Some(Shadow::default()));
    assert_eq!(h.state().session.undo_depth(), depth + 1, "one undo step");
    assert_eq!(h.get_by_role_and_label(Role::CheckBox, "Shadow").accesskit_node().toggled(), Some(Toggled::True));
    for label in ["Offset across", "Offset down", "Softness", "Opacity", "Color"] {
        assert!(h.query_all_by_label(label).next().is_some(), "{label} shown");
    }
    h.get_by_role_and_label(Role::CheckBox, "Shadow").click();
    h.run_steps(3);
    assert_eq!(shadow(&h, rect), None);
    assert_eq!(h.state().session.undo_depth(), depth + 2);
    // A text without a background can't cast one: its box is greyed.
    h.state_mut().layout.selected = Some(text);
    h.run_steps(3);
    assert!(h.get_by_role_and_label(Role::CheckBox, "Shadow").accesskit_node().is_disabled());
    h.state_mut().run("layout.update", json!({"layout": li, "element": text, "background": {}})).unwrap();
    h.run_steps(3);
    assert!(!h.get_by_role_and_label(Role::CheckBox, "Shadow").accesskit_node().is_disabled());
    h.get_by_role_and_label(Role::CheckBox, "Shadow").click();
    h.run_steps(3);
    assert_eq!(shadow(&h, text), Some(Shadow::default()));
}

/// The Format pane's Shadow colour button starts from the raw RGB even when the colour is fully
/// transparent, and a picked RGB keeps the alpha the shadow already had, beside its separate
/// Opacity field (#5276).
#[test]
fn a_shadow_colour_pick_keeps_its_alpha_and_starts_from_its_raw_rgb() {
    use egui::accesskit::{Action, ActionData, ActionRequest, Role};
    use egui_kittest::kittest::{NodeT, Queryable};
    use rustgis_engine::map::Rgba;
    for alpha in [0u8, 0x80] {
        let mut app = RustGisApp::with_sample();
        app.run("layout.new", json!({"name": "Shadow colour", "template": "blank"})).unwrap();
        let li = app.session.active_layout.unwrap();
        let before = Rgba::new(0x33, 0x66, 0x99, alpha);
        let rect = app
            .run(
                "layout.addElement",
                json!({"layout": li, "kind": "rectangle", "x": 20, "y": 20, "w": 60, "h": 40, "shadow": {"color": before.hex()}}),
            )
            .unwrap()["element"]
            .as_u64()
            .unwrap() as u32;
        app.run("ui.pane.format", json!({})).unwrap();
        app.layout.selected = Some(rect);
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                with_format(app, ui);
            },
            app,
        );
        h.run_steps(3);
        let shadow_color =
            |h: &egui_kittest::Harness<'_, RustGisApp>| h.state().session.project.layouts[li].element(rect).unwrap().shadow.unwrap().color;
        assert_eq!(shadow_color(&h), before, "showing the control keeps the colour");
        let undo = h.state().session.undo_depth();
        let pane_numbers = h.query_all_by_role(Role::SpinButton).count();
        let wells: Vec<_> = h.query_all_by_role(Role::ColorWell).collect();
        assert_eq!(wells.len(), 3, "fill, outline and shadow");
        assert_eq!(wells[2].value().as_deref(), Some("#336699ff"), "the shadow's swatch starts from its raw RGB");
        wells[2].click();
        h.run_steps(3);
        assert_eq!(shadow_color(&h), before, "opening the picker picks nothing");
        assert_eq!(h.state().session.undo_depth(), undo);
        assert_eq!(h.query_all_by_role(Role::SpinButton).count(), pane_numbers + 3, "RGB, with no opacity field");
        let (node, tree) = h.query_all_by_role(Role::SpinButton).nth(pane_numbers).unwrap().accesskit_node().locate();
        h.event(egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::SetValue,
            target_tree: tree,
            target_node: node,
            data: Some(ActionData::NumericValue(210.0)),
        }));
        h.run_steps(3);
        assert_eq!(shadow_color(&h), Rgba::new(210, 0x66, 0x99, alpha), "the picked RGB, the other channels and alpha {alpha} kept");
        assert_eq!(h.state().session.undo_depth(), undo + 1, "one undo step");
        h.state_mut().run("edit.undo", json!(null)).unwrap();
        assert_eq!(shadow_color(&h), before);
    }
}

/// The selected element's Bring to Front and Send to Back buttons move it in the drawing
/// order; a step it can't take is greyed.
#[test]
fn the_arrange_buttons_move_an_element_up_and_down() {
    use egui_kittest::kittest::{NodeT, Queryable};
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Arrange"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let frame = app.session.project.layouts[li].first_frame().unwrap();
    let mut h = egui_kittest::Harness::builder().with_size(vec2(600.0, 200.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            let layout = app.session.project.layouts[li].clone();
            super::element_actions(app, ui, &layout, li, frame);
        },
        app,
    );
    h.run_steps(2);
    let at = |h: &egui_kittest::Harness<'_, RustGisApp>| h.state().session.project.layouts[li].draw_order(frame).unwrap();
    let n = at(&h).1;
    h.get_by_label("Bring to Front").click();
    h.run_steps(2);
    assert_eq!(at(&h), (n - 1, n));
    // On top, it can't go further up.
    assert!(h.get_by_label("Bring Forward").accesskit_node().is_disabled());
    h.get_by_label("Send Backward").click();
    h.run_steps(2);
    assert_eq!(at(&h).0, n - 2);
    h.get_by_label("Send to Back").click();
    h.run_steps(2);
    assert_eq!(at(&h).0, 0);
    assert!(h.get_by_label("Send to Back").accesskit_node().is_disabled());
}

/// Ctrl+D (Cmd+D) duplicates the selected element and selects the copy; Backspace, the Mac's
/// delete key, deletes it.
#[test]
fn keys_duplicate_and_delete_the_selected_element() {
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Keys"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let title = app.session.project.layouts[li].elements.iter().find(|e| e.name == "Title").unwrap().clone();
    app.layout.selected = Some(title.id);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1000.0, 760.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            let ctx = ui.ctx().clone();
            crate::chrome::shortcuts(app, &ctx);
            super::show(app, ui);
        },
        app,
    );
    h.run_steps(3);
    let key = |key, modifiers| Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    let n = h.state().session.project.layouts[li].elements.len();

    h.event(key(Key::D, Modifiers::COMMAND));
    h.step();
    let app = h.state();
    let layout = &app.session.project.layouts[li];
    assert_eq!(layout.elements.len(), n + 1, "Ctrl+D added a copy");
    let copy = layout.element(app.layout.selected.unwrap()).unwrap();
    assert_ne!(copy.id, title.id, "the copy is selected");
    assert_eq!((copy.name.as_str(), copy.x, copy.y, copy.w), ("Title 2", title.x + 5.0, title.y + 5.0, title.w));
    let copy = copy.id;

    h.event(key(Key::Backspace, Modifiers::NONE));
    h.step();
    let app = h.state();
    let layout = &app.session.project.layouts[li];
    assert_eq!(layout.elements.len(), n, "Backspace deleted the copy");
    assert!(layout.element(copy).is_none() && layout.element(title.id).is_some());
    assert_eq!(app.layout.selected, None);
}

/// A right-click on the selected element's handle, where it sticks out over another element,
/// keeps the selection and opens the menu of the element the handle belongs to, as a click
/// there keeps it, also when the pointer moves off the handle before the release.
#[test]
fn right_clicking_a_handle_keeps_the_selection() {
    use egui_kittest::kittest::Queryable;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Handles"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let start = app.session.project.layouts[li].clone();
    let title = start.elements.iter().find(|e| e.name == "Title").unwrap().id;
    let frame = start.first_frame().unwrap();
    let top = start.element(frame).unwrap().y;
    let h_mm = start.element(title).unwrap().h;
    // The title's lower edge on the frame's upper one, so its lower handles stick out over the map.
    app.run("layout.update", json!({"layout": li, "element": title, "y": top - h_mm})).unwrap();
    app.layout.selected = Some(title);
    let layout = app.session.project.layouts[li].clone();
    let area = Rc::new(Cell::new(Rect::NOTHING));
    let shown = area.clone();
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1000.0, 760.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            shown.set(ui.available_rect_before_wrap());
            super::show(app, ui);
        },
        app,
    );
    h.run_steps(3);
    let (page, s) = page_rect(&h.state().layout, area.get(), &layout);
    let e = layout.element(title).unwrap();
    // Just below the lower middle handle: on the map frame, off the title, within the handle's reach.
    let at = to_screen(page, s, (e.x + e.w / 2.0, e.y + e.h)) + vec2(0.0, 4.0);
    let (x, y) = super::to_mm(page, s, at);
    assert_eq!(layout.hit(x, y), Some(frame), "the point is on the map frame");
    assert!(handle_at(h.state(), &layout, page, s, at).is_some(), "and on the title's handle");
    let secondary =
        |pos: Pos2, pressed| Event::PointerButton { pos, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE };
    h.event(Event::PointerMoved(at));
    h.step();
    h.event(secondary(at, true));
    h.step();
    h.event(secondary(at, false));
    h.run_steps(3);
    assert_eq!(h.state().layout.selected, Some(title), "the title stays selected");
    assert!(h.query_by_label_contains("Duplicate").is_some(), "its menu opens");
    assert!(h.query_by_label("Zoom Frame").is_none(), "the title's menu, not the frame's");

    // Pressed on the handle, released a little off it (still a click): where it was pressed
    // decides, as for a click.
    h.event(Event::Key { key: Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(2);
    let handle = to_screen(page, s, (e.x + e.w / 2.0, e.y + e.h));
    let (press, release) = (handle + vec2(0.0, 10.0), handle + vec2(0.0, 15.0));
    assert!(handle_at(h.state(), &layout, page, s, press).is_some(), "pressed on the handle");
    assert!(handle_at(h.state(), &layout, page, s, release).is_none(), "released off it");
    let (x, y) = super::to_mm(page, s, release);
    assert_eq!(layout.hit(x, y), Some(frame), "on the map frame");
    h.event(Event::PointerMoved(press));
    h.step();
    h.event(secondary(press, true));
    h.step();
    h.event(Event::PointerMoved(release));
    h.step();
    h.event(secondary(release, false));
    h.run_steps(3);
    assert_eq!(h.state().layout.selected, Some(title), "the title stays selected after the drift");
}

/// Right-clicking an element selects it and opens its menu: Send Backward moves it down the
/// drawing order in one Undo step, a locked element's Delete row is greyed, and a right-click
/// on empty page opens no menu.
#[test]
fn right_clicking_an_element_opens_its_menu() {
    use egui_kittest::kittest::{NodeT, Queryable};
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Menu"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let layout = app.session.project.layouts[li].clone();
    let title = layout.elements.iter().find(|e| e.name == "Title").unwrap().clone();
    let frame = layout.first_frame().unwrap();
    app.layout.selected = Some(frame);
    let area = Rc::new(Cell::new(Rect::NOTHING));
    let shown = area.clone();
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1000.0, 760.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            shown.set(ui.available_rect_before_wrap());
            super::show(app, ui);
        },
        app,
    );
    h.run_steps(3);
    let (page, s) = page_rect(&h.state().layout, area.get(), &layout);
    let (cx, cy) = (title.x + title.w / 2.0, title.y + title.h / 2.0);
    assert_eq!(layout.hit(cx, cy), Some(title.id), "the point is on the title");
    let at = to_screen(page, s, (cx, cy));
    let secondary =
        |pos: Pos2, pressed| Event::PointerButton { pos, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE };
    let order = |h: &egui_kittest::Harness<'_, RustGisApp>| h.state().session.project.layouts[li].draw_order(title.id).unwrap().0;
    let right_click = |h: &mut egui_kittest::Harness<'_, RustGisApp>, pos: Pos2| {
        h.event(Event::PointerMoved(pos));
        h.step();
        h.event(secondary(pos, true));
        h.step();
        h.event(secondary(pos, false));
        h.run_steps(3);
    };

    right_click(&mut h, at);
    assert_eq!(h.state().layout.selected, Some(title.id), "the right-click selected the title");
    let before = order(&h);
    assert!(before > 0, "the title has an element under it to go behind");
    for row in ["Duplicate", "Delete Element", "Bring to Front", "Bring Forward", "Send Backward", "Send to Back"] {
        assert!(h.query_by_label_contains(row).is_some(), "{row} is in the menu");
    }
    assert!(h.query_by_label("Zoom Frame").is_none(), "Zoom Frame is for a map frame");
    assert!(!h.get_by_label_contains("Delete Element").accesskit_node().is_disabled());
    h.get_by_label("Send Backward").click();
    h.step();
    // The page is drawn, in the frame the row changed the layout, from the layout as it is
    // now: a snapshot taken before would be keyed to the new revision but show the old order.
    assert_eq!(
        h.state().layout.shown.as_ref().map(|(_, rev, _)| *rev),
        Some(h.state().session.revision),
        "the page drawn after the menu's change is the changed layout"
    );
    h.run_steps(2);
    assert_eq!(order(&h), before - 1, "Send Backward moved it one step down");
    assert!(h.query_by_label("Send Backward").is_none(), "choosing a row closes the menu");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(order(&h), before, "one Undo restores the order");

    // A locked element can be copied but not deleted.
    h.state_mut().run("layout.update", json!({"layout": li, "element": title.id, "locked": true})).unwrap();
    h.run_steps(2);
    right_click(&mut h, at);
    assert!(h.get_by_label_contains("Delete Element").accesskit_node().is_disabled(), "a locked element isn't deleted");
    assert!(!h.get_by_label_contains("Duplicate").accesskit_node().is_disabled());
    assert!(h.get_by_label("Send Backward").accesskit_node().is_disabled(), "nor moved in the order");

    // On empty page, the selection is cleared and no menu opens.
    let bare = to_screen(page, s, (layout.width - 1.0, layout.height - 1.0));
    assert_eq!(layout.hit(layout.width - 1.0, layout.height - 1.0), None, "the corner is empty page");
    right_click(&mut h, bare);
    assert_eq!(h.state().layout.selected, None);
    assert!(h.query_by_label_contains("Duplicate").is_none(), "no menu on empty page");
}

/// A locked element is selected, but a drag from inside it or from where its corner handle
/// would be doesn't move or resize it, and Delete keeps it and says why (#536).
#[test]
fn a_locked_element_stays_put() {
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Locked"})).unwrap();
    app.layout.no_snap = true;
    let li = app.session.active_layout.unwrap();
    let title = app.session.project.layouts[li].elements.iter().find(|e| e.name == "Title").unwrap().clone();
    app.run("layout.update", json!({"layout": li, "element": title.id, "locked": true})).unwrap();
    let title = app.session.project.layouts[li].element(title.id).unwrap().clone();
    app.layout.selected = Some(title.id);
    let area = Rc::new(Cell::new(Rect::NOTHING));
    let shown = area.clone();
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1000.0, 760.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            shown.set(ui.available_rect_before_wrap());
            let ctx = ui.ctx().clone();
            crate::chrome::shortcuts(app, &ctx);
            super::show(app, ui);
        },
        app,
    );
    h.run_steps(3);
    let layout = h.state().session.project.layouts[li].clone();
    let (page, s) = page_rect(&h.state().layout, area.get(), &layout);
    let button = |pos: Pos2, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    let middle = to_screen(page, s, (title.x + title.w / 2.0, title.y + title.h / 2.0));
    let corner = to_screen(page, s, (title.x + title.w, title.y + title.h)) + vec2(-4.0, -3.0);
    for from in [middle, corner] {
        h.event(Event::PointerMoved(from));
        h.step();
        h.event(button(from, true));
        h.step();
        for i in 1..=3 {
            h.event(Event::PointerMoved(from + vec2(20.0, 15.0) * i as f32));
            h.step();
        }
        h.event(button(from + vec2(60.0, 45.0), false));
        h.step();
        let app = h.state();
        assert_eq!(app.session.project.layouts[li].element(title.id), Some(&title), "dragged from {from:?}");
        assert_eq!(app.layout.selected, Some(title.id), "it stays selected");
    }
    let key = Event::Key { key: Key::Backspace, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
    h.event(key);
    h.step();
    let app = h.state();
    assert!(app.session.project.layouts[li].element(title.id).is_some(), "Backspace kept it");
    assert_eq!(app.layout.selected, Some(title.id));
    assert!(app.session.notices.iter().any(|n| n.text.contains(super::locked_delete())), "it says why");
}

/// A text element's properties set italic, alignment and letter spacing (#213, point c).
#[test]
fn a_text_element_takes_italic_alignment_and_spacing() {
    use egui_kittest::kittest::{NodeT, Queryable};
    use rustgis_engine::map::layout::{ElementKind, TextAlign};
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Type"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let title = app.session.project.layouts[li].elements.iter().find(|e| e.name == "Title").unwrap().id;
    app.layout.selected = Some(title);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(3);
    use egui::accesskit::{Action, ActionData, ActionRequest, Role};
    assert!(h.query_by_label("Alignment").is_some());
    // Ticking Italic, and setting the spacing as assistive technology does, store them.
    h.get_by_role_and_label(Role::CheckBox, "Italic").click();
    h.run_steps(2);
    let (node, tree) = h.get_by_role_and_label(Role::SpinButton, "Letter spacing").accesskit_node().locate();
    h.event(egui::Event::AccessKitActionRequest(ActionRequest {
        action: Action::SetValue,
        target_tree: tree,
        target_node: node,
        data: Some(ActionData::NumericValue(3.5)),
    }));
    h.run_steps(3);
    let kind = &h.state().session.project.layouts[li].element(title).unwrap().kind;
    assert!(
        matches!(kind, ElementKind::Text { italic: true, align: TextAlign::Left, letter_spacing, .. } if *letter_spacing == 3.5),
        "{kind:?}"
    );
    // The family (#517): Serif picked from the Font list is stored.
    h.get_by_role_and_label(Role::ComboBox, "Font").click();
    h.run_steps(2);
    h.get_by_label("Serif").click();
    h.run_steps(3);
    let kind = &h.state().session.project.layouts[li].element(title).unwrap().kind;
    assert!(matches!(kind, ElementKind::Text { font: rustgis_engine::map::layout::FontFamily::Serif, .. }), "{kind:?}");
    // Said where no serif is installed, and only there.
    let said = h.query_by_label_contains("No serif font is installed").is_some();
    assert_eq!(said, !rustgis_engine::render::fonts::serif_available());
}

/// A north arrow's Font in the Format pane (#3467): Serif picked from the list is stored as one
/// undoable step.
#[test]
fn a_north_arrows_font_is_picked_in_the_format_pane() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::map::layout::{ElementKind, FontFamily};
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Compass"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let arrow = app.session.project.layouts[li].elements.iter().find(|e| e.name == "North Arrow").unwrap().id;
    app.layout.selected = Some(arrow);
    let family = move |app: &RustGisApp| match &app.session.project.layouts[li].element(arrow).unwrap().kind {
        ElementKind::NorthArrow { font, .. } => *font,
        other => panic!("{other:?}"),
    };
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(3);
    assert_eq!(family(h.state()), FontFamily::Sans);
    h.get_by_role_and_label(Role::ComboBox, "Font").click();
    h.run_steps(2);
    h.get_by_label("Serif").click();
    h.run_steps(3);
    assert_eq!(family(h.state()), FontFamily::Serif);
    // Said where no serif is installed, and only there.
    let said = h.query_by_label_contains("No serif font is installed").is_some();
    assert_eq!(said, !rustgis_engine::render::fonts::serif_available());
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(family(h.state()), FontFamily::Sans, "one step undoes it");
}

/// A scale bar's Font in the Format pane (#3468): Serif picked from the list is stored as one
/// undoable step.
#[test]
fn a_scale_bars_font_is_picked_in_the_format_pane() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::map::layout::{ElementKind, FontFamily};
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Scale"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let bar = app.session.project.layouts[li].elements.iter().find(|e| e.name == "Scale Bar").unwrap().id;
    app.layout.selected = Some(bar);
    let family = move |app: &RustGisApp| match &app.session.project.layouts[li].element(bar).unwrap().kind {
        ElementKind::ScaleBar { font, .. } => *font,
        other => panic!("{other:?}"),
    };
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(3);
    assert_eq!(family(h.state()), FontFamily::Sans);
    h.get_by_role_and_label(Role::ComboBox, "Font").click();
    h.run_steps(2);
    h.get_by_label("Serif").click();
    h.run_steps(3);
    assert_eq!(family(h.state()), FontFamily::Serif);
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(family(h.state()), FontFamily::Sans, "one step undoes it");
}

/// A family this computer hasn't doesn't widen a scale bar's Format pane (#3468): its long name
/// is cut in the list and its note wraps in the column the pane already has.
#[test]
fn a_scale_bars_missing_font_does_not_widen_the_format_pane() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Scale"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let bar = app.session.project.layouts[li].elements.iter().find(|e| e.name == "Scale Bar").unwrap().id;
    app.layout.selected = Some(bar);
    // The families indexed, so a name is shown as not installed from the first frame.
    rustgis_engine::render::families::installed();
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(320.0, 1100.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(4);
    // The right edge of the pane's column of fields, as the unit label's field fills it.
    let column = h.get_by_role_and_label(Role::TextInput, "Unit label").rect().right();
    let change = json!({"element": bar, "font": "A Family Nobody Has Installed 3468", "fallback": "serif"});
    h.state_mut().run("layout.update", change).unwrap();
    h.run_steps(4);
    for rect in [
        h.get_by_role_and_label(Role::ComboBox, "Font").rect(),
        h.get_by_label_contains("This font isn't installed here").rect(),
        h.get_by_role_and_label(Role::TextInput, "Unit label").rect(),
    ] {
        assert!(rect.right() <= column + 0.5, "{rect:?} past {column}");
    }
}

/// A text element's "Wrap to the box" (#2346): off as it is added, on when ticked, as one
/// undoable step, and off again.
#[test]
fn a_text_element_wraps_to_its_box_when_ticked() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::map::layout::ElementKind;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Notes"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let title = app.session.project.layouts[li].elements.iter().find(|e| e.name == "Title").unwrap().id;
    app.layout.selected = Some(title);
    let wraps =
        |app: &RustGisApp| matches!(app.session.project.layouts[li].element(title).unwrap().kind, ElementKind::Text { wrap: true, .. });
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(3);
    assert!(!wraps(h.state()));
    h.get_by_role_and_label(Role::CheckBox, "Wrap to the box").click();
    h.run_steps(3);
    assert!(wraps(h.state()));
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert!(!wraps(h.state()), "one step undoes it");
    h.run_steps(3);
    h.get_by_role_and_label(Role::CheckBox, "Wrap to the box").click();
    h.run_steps(3);
    assert!(wraps(h.state()));
    h.get_by_role_and_label(Role::CheckBox, "Wrap to the box").click();
    h.run_steps(3);
    assert!(!wraps(h.state()));
}

/// A text element's Vertical alignment, Line spacing and Case in the Format pane: shown at their
/// defaults on opening, each change one undo step, the same value picked again none, a spacing
/// past the widest set at the widest.
#[test]
fn a_texts_block_alignment_line_spacing_and_case_are_one_undo_step_each() {
    use egui::accesskit::{Action, ActionData, ActionRequest, Role};
    use egui_kittest::kittest::{NodeT, Queryable};
    use rustgis_engine::map::layout::{ElementKind, TextCase, TextVAlign};
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Notes"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let title = app.session.project.layouts[li].elements.iter().find(|e| e.name == "Title").unwrap().id;
    app.layout.selected = Some(title);
    let block = |app: &RustGisApp| match &app.session.project.layouts[li].element(title).unwrap().kind {
        ElementKind::Text { valign, line_spacing, case, .. } => (*valign, *line_spacing, *case),
        other => panic!("{other:?}"),
    };
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    let depth = h.state().session.undo_depth();
    h.run_steps(3);
    // Opening the pane sends nothing, and shows a plain text's defaults.
    assert_eq!(h.state().session.undo_depth(), depth, "opening the pane changed nothing");
    assert_eq!(block(h.state()), (TextVAlign::Top, 1.0, TextCase::None));
    assert_eq!(h.get_by_role_and_label(Role::ComboBox, "Vertical alignment").value().as_deref(), Some("Top"));
    assert_eq!(h.get_by_role_and_label(Role::ComboBox, "Case").value().as_deref(), Some("As typed"));
    assert_eq!(h.get_by_role_and_label(Role::SpinButton, "Line spacing").accesskit_node().numeric_value(), Some(1.0));
    let pick = |h: &mut egui_kittest::Harness<'_, RustGisApp>, list: &str, item: &str| {
        h.get_by_role_and_label(Role::ComboBox, list).click();
        h.run_steps(2);
        h.get_by_label(item).click();
        h.run_steps(3);
    };
    pick(&mut h, "Vertical alignment", "Middle");
    assert_eq!(block(h.state()).0, TextVAlign::Middle);
    assert_eq!(h.state().session.undo_depth(), depth + 1, "one step");
    pick(&mut h, "Vertical alignment", "Middle");
    assert_eq!(h.state().session.undo_depth(), depth + 1, "the same item again is no step");
    pick(&mut h, "Case", "Lower case");
    assert_eq!(block(h.state()).2, TextCase::Lower);
    assert_eq!(h.state().session.undo_depth(), depth + 2);
    // The spacing set as assistive technology does.
    let set_spacing = |h: &mut egui_kittest::Harness<'_, RustGisApp>, v: f64| {
        let (node, tree) = h.get_by_role_and_label(Role::SpinButton, "Line spacing").accesskit_node().locate();
        h.event(egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::SetValue,
            target_tree: tree,
            target_node: node,
            data: Some(ActionData::NumericValue(v)),
        }));
        h.run_steps(3);
    };
    set_spacing(&mut h, 1.5);
    assert_eq!(block(h.state()), (TextVAlign::Middle, 1.5, TextCase::Lower));
    assert_eq!(h.state().session.undo_depth(), depth + 3);
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(block(h.state()), (TextVAlign::Middle, 1.0, TextCase::Lower), "one step undoes the spacing alone");
    // Past the widest: set at the widest, in one step.
    h.run_steps(3);
    let before = h.state().session.undo_depth();
    set_spacing(&mut h, 5.0);
    assert_eq!(block(h.state()), (TextVAlign::Middle, 3.0, TextCase::Lower));
    assert_eq!(h.state().session.undo_depth(), before + 1, "one step");
}

/// The Format pane tells lines below a text's box from lines past the 200 a text draws, and
/// says both when it loses both, as the command's notice does (#2346).
#[test]
fn the_format_pane_tells_the_box_from_the_200_line_limit() {
    use crate::layoutview::lines_left_out_label;
    use rustgis_engine::render::layout::TextLoss;
    let loss = |left_out, below_box, past_limit| TextLoss {
        flow: None,
        id: 1,
        name: "Note".into(),
        left_out,
        at_least: false,
        below_box,
        past_limit,
        off_page: false,
        unit_label: None,
    };
    assert_eq!(lines_left_out_label(&loss(0, false, false)), None);
    assert_eq!(lines_left_out_label(&loss(3, true, false)).as_deref(), Some("3 lines don't fit the box"));
    assert_eq!(lines_left_out_label(&loss(50, false, true)).as_deref(), Some("50 lines aren't drawn: a text draws 200 at most"));
    assert_eq!(lines_left_out_label(&loss(200, true, true)).as_deref(), Some("200 lines don't fit the box or the 200 a text draws"));
}

/// The Format pane says how many lines of the text selected don't fit its box, as the page
/// drawn counts them, and says nothing once they fit (#2346).
#[test]
fn the_format_pane_says_the_lines_left_out_of_a_text() {
    use egui_kittest::kittest::Queryable;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Notes", "template": "blank"})).unwrap();
    let out = app.run("layout.addElement", json!({"kind": "text", "text": "one\ntwo\nthree", "x": 10, "y": 10, "w": 60, "h": 2})).unwrap();
    let id = out["element"].as_u64().unwrap() as u32;
    app.run("ui.pane.format", json!({})).unwrap();
    app.layout.selected = Some(id);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(3);
    assert!(h.query_by_label("2 lines don't fit the box").is_some());
    h.state_mut().run("layout.update", json!({"element": id, "h": 40})).unwrap();
    h.run_steps(3);
    assert!(h.query_by_label("2 lines don't fit the box").is_none(), "they fit");
}

/// A table's header is turned off and its text size typed in the Format pane through
/// layout.update, each one undo step (#3409).
#[test]
fn a_table_takes_its_header_and_text_size_in_the_format_pane() {
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::map::layout::ElementKind;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Listed", "template": "map"})).unwrap();
    let table = app.run("layout.addElement", json!({"kind": "table", "layer": "Countries"})).unwrap()["element"].as_u64().unwrap() as u32;
    let li = app.session.active_layout.unwrap();
    app.layout.selected = Some(table);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(3);
    let headed = |h: &egui_kittest::Harness<'_, RustGisApp>| match &h.state().session.project.layouts[li].element(table).unwrap().kind {
        ElementKind::Table { header, .. } => *header,
        _ => panic!("a table"),
    };
    for label in ["Rows", "Text size", "Header"] {
        assert!(h.query_by_label(label).is_some(), "{label}");
    }
    h.get_by_role_and_label(egui::accesskit::Role::CheckBox, "Header").click();
    h.run_steps(3);
    assert!(!headed(&h));
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.run_steps(2);
    assert!(headed(&h), "one step");
    let size = |h: &egui_kittest::Harness<'_, RustGisApp>| match &h.state().session.project.layouts[li].element(table).unwrap().kind {
        ElementKind::Table { text_size, .. } => *text_size,
        _ => panic!("a table"),
    };
    let undo = h.state().session.undo_depth();
    h.get_by_role_and_label(egui::accesskit::Role::SpinButton, "Text size").focus();
    h.run();
    h.event(egui::Event::Text("14".into()));
    h.run();
    h.key_press(egui::Key::Enter);
    h.run();
    assert_eq!(size(&h), 14.0);
    assert_eq!(h.state().session.undo_depth(), undo + 1, "one step");
}

/// A bivariate key's title, order and shares are set in the Format pane through layout.update,
/// each one undo step, and text left in a box is saved by a click on the page (#5197).
#[test]
fn a_bivariate_key_is_set_in_the_format_pane() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::map::layout::ElementKind;
    let mut app = RustGisApp::with_sample();
    let two = "case when pop_est < 5000000 then 'Low' else 'High' end || '|' || case when name < 'K' then '1' else '2' end";
    app.run("layer.symbology", json!({"layer": "Countries", "type": "unique", "expression": two})).unwrap();
    app.run("layout.new", json!({"name": "Keyed", "template": "map"})).unwrap();
    let id = app.run("layout.addElement", json!({"kind": "bivariate"})).unwrap()["element"].as_u64().unwrap() as u32;
    let li = app.session.active_layout.unwrap();
    app.layout.selected = Some(id);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(3);
    let key = |h: &egui_kittest::Harness<'_, RustGisApp>| match &h.state().session.project.layouts[li].element(id).unwrap().kind {
        ElementKind::Bivariate(key) => key.clone(),
        k => panic!("{k:?}"),
    };
    let undo = h.state().session.undo_depth();
    h.get_by_role_and_label(Role::CheckBox, "Shares").click_accesskit();
    h.run_steps(3);
    assert!(key(&h).shares);
    let mut type_in = |label: &str, text: &str, enter: bool| {
        h.get_by_role_and_label(Role::TextInput, label).focus();
        h.run_steps(2);
        h.event(egui::Event::Key {
            key: egui::Key::A,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        });
        h.event(egui::Event::Text(text.into()));
        h.run_steps(2);
        if enter {
            h.key_press(egui::Key::Enter);
        } else {
            super::commit_drafts(h.state_mut());
        }
        h.run_steps(3);
        key(&h)
    };
    assert_eq!(type_in("X title", "Population", true).x_title, "Population");
    // The box shows the order drawn, "High, Low" as the layer lists them.
    assert_eq!(type_in("X classes", "Low, High", true).x_classes, ["Low", "High"]);
    assert_eq!(type_in("Y classes", "2, 1", false).y_classes, ["2", "1"]);
    // Emptied, the usual order again.
    assert!(type_in("X classes", " ", true).x_classes.is_empty());
    assert_eq!(h.state().session.undo_depth(), undo + 5, "one step each");
    // Emptied again, or typed as it is drawn, the box still shows the order drawn; also when the
    // window, on losing the keys, sends what is being typed.
    for (text, entered) in [(" ", true), ("High,Low", true), (" ", false), ("High,Low", false)] {
        h.get_by_role_and_label(Role::TextInput, "X classes").focus();
        h.run_steps(2);
        let all =
            egui::Event::Key { key: egui::Key::A, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::COMMAND };
        h.event(all);
        h.event(egui::Event::Text(text.into()));
        h.run_steps(2);
        if entered {
            h.key_press(egui::Key::Enter);
        } else {
            super::commit_drafts(h.state_mut());
        }
        h.run_steps(3);
        let shown = h.get_by_role_and_label(Role::TextInput, "X classes").value();
        assert_eq!(shown.as_deref(), Some("High, Low"), "after '{text}', entered: {entered}");
    }
}

/// A colorbar's text size is typed and its decimals picked in the Format pane through
/// layout.update, each one undo step (#3437).
#[test]
fn a_colorbar_takes_its_text_size_and_decimals_in_the_format_pane() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::map::layout::ElementKind;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Keyed", "template": "map"})).unwrap();
    let bar = app.run("layout.addElement", json!({"kind": "colorbar"})).unwrap()["element"].as_u64().unwrap() as u32;
    let li = app.session.active_layout.unwrap();
    app.layout.selected = Some(bar);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(3);
    let set = |h: &egui_kittest::Harness<'_, RustGisApp>| match &h.state().session.project.layouts[li].element(bar).unwrap().kind {
        ElementKind::Colorbar { text_size, decimals, .. } => (*text_size, *decimals),
        _ => panic!("a colorbar"),
    };
    let undo = h.state().session.undo_depth();
    h.get_by_role_and_label(Role::SpinButton, "Text size").focus();
    h.run();
    h.event(egui::Event::Text("14".into()));
    h.run();
    h.key_press(egui::Key::Enter);
    h.run();
    assert_eq!(set(&h), (14.0, None));
    assert_eq!(h.state().session.undo_depth(), undo + 1, "one step");
    h.get_by_role_and_label(Role::ComboBox, "Decimals").click_accesskit();
    h.run_steps(3);
    h.get_by_role_and_label(Role::Button, "2").click_accesskit();
    h.run_steps(3);
    assert_eq!(set(&h), (14.0, Some(2)));
    assert_eq!(h.state().session.undo_depth(), undo + 2, "one step");
}

/// A scale bar's halo (#3633) is set in the Format pane, its colour and width shown once on.
#[test]
fn a_scale_bar_takes_a_halo_in_the_format_pane() {
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::map::layout::{ElementKind, TextHalo};
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Bar", "template": "map"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let bar = app.session.project.layouts[li].elements.iter().find(|e| matches!(e.kind, ElementKind::ScaleBar { .. })).unwrap().id;
    app.layout.selected = Some(bar);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(3);
    let halo = |h: &egui_kittest::Harness<'_, RustGisApp>| match &h.state().session.project.layouts[li].element(bar).unwrap().kind {
        ElementKind::ScaleBar { halo, .. } => *halo,
        _ => panic!("a scale bar"),
    };
    assert!(h.query_by_label("Halo width").is_none());
    h.get_by_label("Halo").click();
    h.run_steps(3);
    assert_eq!(halo(&h), TextHalo { on: true, ..TextHalo::default() });
    assert!(h.query_by_label("Halo width").is_some());
    h.get_by_label("Automatic");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(halo(&h), TextHalo::default());
}

/// A north arrow's halo (#3645) is set in the Format pane, its colour and width shown once on.
#[test]
fn a_north_arrow_takes_a_halo_in_the_format_pane() {
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::map::layout::{ElementKind, TextHalo};
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Arrow", "template": "map"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let arrow = app.session.project.layouts[li].elements.iter().find(|e| matches!(e.kind, ElementKind::NorthArrow { .. })).unwrap().id;
    app.layout.selected = Some(arrow);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(3);
    let halo = |h: &egui_kittest::Harness<'_, RustGisApp>| match &h.state().session.project.layouts[li].element(arrow).unwrap().kind {
        ElementKind::NorthArrow { halo, .. } => *halo,
        _ => panic!("a north arrow"),
    };
    assert!(h.query_by_label("Halo width").is_none());
    h.get_by_label("Halo").click();
    h.run_steps(3);
    assert_eq!(halo(&h), TextHalo { on: true, ..TextHalo::default() });
    assert!(h.query_by_label("Halo width").is_some());
    h.get_by_label("Automatic");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(halo(&h), TextHalo::default());
}

/// A north arrow's SVG (#4391) is chosen and removed in the Format pane, one undo step each, and
/// while it is drawn the rows it doesn't use (Style, Font, halo) are dimmed, Fill and Outline not.
#[test]
fn a_north_arrows_svg_is_chosen_and_removed_in_the_format_pane() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::{NodeT, Queryable};
    use rustgis_engine::map::layout::ElementKind;
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| dir.path().join(name).display().to_string();
    let (arrow_file, note) = (at("north.svg"), at("note.svg"));
    let text = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><path d="M5 0L10 10H0Z"/></svg>"#;
    std::fs::write(&arrow_file, text).unwrap();
    std::fs::write(&note, "a note, not an SVG").unwrap();
    crate::dialogs::PICKED.with(|p| *p.borrow_mut() = None);
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Arrow", "template": "map"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let id = app.session.project.layouts[li].elements.iter().find(|e| matches!(e.kind, ElementKind::NorthArrow { .. })).unwrap().id;
    app.run("layout.update", json!({"layout": li, "element": id, "halo": true})).unwrap();
    app.layout.selected = Some(id);
    let svg = |h: &egui_kittest::Harness<'_, RustGisApp>| match &h.state().session.project.layouts[li].element(id).unwrap().kind {
        ElementKind::NorthArrow { svg, .. } => svg.as_deref().map(String::from),
        kind => panic!("{kind:?}"),
    };
    // Whether the rows the SVG doesn't use are dimmed, all alike.
    let dimmed = |h: &egui_kittest::Harness<'_, RustGisApp>| {
        let rows = [(Role::ComboBox, "Style"), (Role::ComboBox, "Font"), (Role::CheckBox, "Halo"), (Role::SpinButton, "Halo width")];
        let off = rows.map(|(role, label)| h.get_by_role_and_label(role, label).accesskit_node().is_disabled());
        assert!(off.iter().all(|d| *d == off[0]), "{off:?}");
        let colours: Vec<bool> = h.query_all_by_role(Role::ColorWell).map(|n| n.accesskit_node().is_disabled()).collect();
        assert_eq!(colours, [false, false], "Fill and Outline stay usable");
        off[0]
    };
    let mut h = format_harness(app);
    let depth = h.state().session.undo_depth();
    h.run_steps(3);
    assert_eq!(h.state().session.undo_depth(), depth, "opening the pane changed nothing");
    assert!(h.query_by_label("Remove").is_none() && h.query_by_label("Custom").is_none());
    h.get_by_label("None");
    assert!(!dimmed(&h));
    choose_file(&mut h, None);
    assert_eq!(h.state().session.undo_depth(), depth, "a cancelled dialog sends nothing");
    let mark = h.state().session.notice_mark();
    choose_file(&mut h, Some(&note));
    assert_eq!((svg(&h), h.state().session.undo_depth()), (None, depth), "a file that isn't an SVG changes nothing");
    assert!(h.state().session.notices_since(mark).iter().any(|n| n.error && n.text.contains("north arrow's image")), "it says why");
    choose_file(&mut h, Some(&arrow_file));
    assert_eq!((svg(&h).as_deref(), h.state().session.undo_depth()), (Some(text), depth + 1));
    h.get_by_label("Custom");
    assert!(dimmed(&h));
    h.get_by_label("Remove").click();
    h.run_steps(3);
    assert_eq!((svg(&h), h.state().session.undo_depth()), (None, depth + 2));
    assert!(h.query_by_label("Custom").is_none() && !dimmed(&h));
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.run_steps(3);
    assert!(svg(&h).is_some() && dimmed(&h), "the rows follow undo");
}

/// A saved SVG that can't be drawn leaves the built-in arrow (#4391): its rows stay usable and
/// Remove takes the SVG away.
#[test]
fn a_north_arrows_undrawable_svg_keeps_its_rows_and_can_be_removed() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::{NodeT, Queryable};
    use rustgis_engine::map::layout::{ElementKind, Layout};
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Arrow", "template": "map"})).unwrap();
    let mut broken: Layout = app.session.project.layouts[app.session.active_layout.unwrap()].clone();
    broken.name = "Broken".to_string();
    for e in &mut broken.elements {
        if let ElementKind::NorthArrow { svg, .. } = &mut e.kind {
            *svg = Some("not an svg".into());
        }
    }
    app.run("layout.import", json!({"text": serde_json::to_string(&broken).unwrap()})).unwrap();
    let li = app.session.project.layouts.iter().position(|l| l.name == "Broken").unwrap();
    app.session.active_layout = Some(li);
    let id = app.session.project.layouts[li].elements.iter().find(|e| matches!(e.kind, ElementKind::NorthArrow { .. })).unwrap().id;
    app.layout.selected = Some(id);
    let mut h = format_harness(app);
    h.run_steps(3);
    h.get_by_label("Custom");
    assert!(!h.get_by_role_and_label(Role::ComboBox, "Style").accesskit_node().is_disabled());
    assert!(!h.get_by_role_and_label(Role::ComboBox, "Font").accesskit_node().is_disabled());
    h.get_by_label("Remove").click();
    h.run_steps(3);
    let kind = &h.state().session.project.layouts[li].element(id).unwrap().kind;
    assert!(matches!(kind, ElementKind::NorthArrow { svg: None, .. }), "{kind:?}");
}

/// A legend's halo (#3722) is set in the Format pane through layout.update.
#[test]
fn a_legend_takes_a_halo_in_the_format_pane() {
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::map::layout::{ElementKind, TextHalo};
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Key", "template": "map"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let legend = app.session.project.layouts[li].elements.iter().find(|e| matches!(e.kind, ElementKind::Legend { .. })).unwrap().id;
    app.layout.selected = Some(legend);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 1600.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(3);
    let halo = |h: &egui_kittest::Harness<'_, RustGisApp>| match &h.state().session.project.layouts[li].element(legend).unwrap().kind {
        ElementKind::Legend { halo, .. } => *halo,
        _ => panic!("a legend"),
    };
    assert!(h.query_by_label("Halo width").is_none());
    h.get_by_label("Halo").click();
    h.run_steps(3);
    assert_eq!(halo(&h), TextHalo { on: true, ..TextHalo::default() });
    assert!(h.query_by_label("Halo width").is_some());
    h.get_by_label("Automatic");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(halo(&h), TextHalo::default());
}

/// A text's halo (#3690) is set in the Format pane, its colour and width shown once on.
#[test]
fn a_text_takes_a_halo_in_the_format_pane() {
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::map::layout::{ElementKind, TextHalo};
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Text", "template": "map"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let text = app.session.project.layouts[li].elements.iter().find(|e| matches!(e.kind, ElementKind::Text { .. })).unwrap().id;
    app.layout.selected = Some(text);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(3);
    let halo = |h: &egui_kittest::Harness<'_, RustGisApp>| match &h.state().session.project.layouts[li].element(text).unwrap().kind {
        ElementKind::Text { halo, .. } => *halo,
        _ => panic!("a text"),
    };
    assert!(h.query_by_label("Halo width").is_none());
    h.get_by_label("Halo").click();
    h.run_steps(3);
    assert_eq!(halo(&h), TextHalo { on: true, ..TextHalo::default() });
    assert!(h.query_by_label("Halo width").is_some());
    h.get_by_label("Automatic");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(halo(&h), TextHalo::default());
}

/// Raising an explicit transparent halo's opacity keeps the RGB stored behind its zero alpha
/// (#5337), and the picker remains one undo step as other colour pickers are.
#[test]
fn a_zero_alpha_halo_picker_keeps_its_stored_rgb() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::map::layout::TextHalo;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Transparent halo", "template": "map"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let text = app.session.project.layouts[li].elements.iter().find(|e| matches!(e.kind, ElementKind::Text { .. })).unwrap().id;
    let before = Rgba::new(0x33, 0x66, 0x99, 0);
    app.run("layout.update", json!({"layout": li, "element": text, "halo": true, "haloColor": before.hex()})).unwrap();
    app.run("ui.pane.format", json!({})).unwrap();
    app.layout.selected = Some(text);
    let mut h = format_harness(app);
    h.run_steps(3);
    let halo = |h: &egui_kittest::Harness<'_, RustGisApp>| match &h.state().session.project.layouts[li].element(text).unwrap().kind {
        ElementKind::Text { halo, .. } => *halo,
        kind => panic!("{kind:?}"),
    };
    assert_eq!(halo(&h), TextHalo { on: true, color: Some(before), ..TextHalo::default() });
    let undo = h.state().session.undo_depth();
    h.query_all_by_role(Role::ColorWell).find(|well| well.value().as_deref() == Some("#33669900")).unwrap().click();
    h.run_steps(3);
    assert_eq!(halo(&h).color, Some(before), "opening the picker changes nothing");
    h.query_all_by_role(Role::SpinButton).find(|field| field.value().is_some_and(|value| value.starts_with("A "))).unwrap().focus();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.event(egui::Event::Text("0.5".into()));
    h.run();
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(halo(&h).color, Some(Rgba::new(0x33, 0x66, 0x99, 128)));
    assert_eq!(h.state().session.undo_depth(), undo + 1, "one undo step");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(halo(&h).color, Some(before));
}

/// A text's outline (#3459) is set in the Format pane: its colour, width and fill shown once on,
/// and turned off, its letters filled again.
#[test]
fn a_text_takes_an_outline_in_the_format_pane() {
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::map::layout::{ElementKind, TextFill, TextOutline};
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Text", "template": "map"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let text = app.session.project.layouts[li].elements.iter().find(|e| matches!(e.kind, ElementKind::Text { .. })).unwrap().id;
    app.layout.selected = Some(text);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(3);
    let look = |h: &egui_kittest::Harness<'_, RustGisApp>| match &h.state().session.project.layouts[li].element(text).unwrap().kind {
        ElementKind::Text { outline, fill, color, .. } => (*outline, *fill, *color),
        _ => panic!("a text"),
    };
    let ink = look(&h).2;
    // Without an outline its Fill is still offered, for a hatch (#3459).
    assert!(h.query_by_label("Outline width").is_none() && h.query_by_label("Fill").is_some());
    h.get_by_label("Outline").click();
    h.run_steps(3);
    assert_eq!(look(&h).0, Some(TextOutline::new(ink, 0.5)));
    assert!(h.query_by_label("Outline width").is_some() && h.query_by_label("Outline color").is_some());
    h.get_by_label("Fill").click();
    h.run_steps(3);
    h.get_by_label("None").click();
    h.run_steps(3);
    assert_eq!(look(&h).1, TextFill::None);
    // Off, the outline goes and the letters are filled again, in one step.
    h.get_by_label("Outline").click();
    h.run_steps(3);
    assert_eq!((look(&h).0, look(&h).1), (None, TextFill::Solid));
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(look(&h).1, TextFill::None);
}

/// A text's letters are hatched from the Format pane (#3459), without an outline: its angle,
/// spacing and width rows show once it is, and taking an outline away keeps the hatch.
#[test]
fn a_text_takes_a_hatch_in_the_format_pane() {
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::map::layout::{ElementKind, TextFill, TextHatch};
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Text", "template": "map"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let text = app.session.project.layouts[li].elements.iter().find(|e| matches!(e.kind, ElementKind::Text { .. })).unwrap().id;
    app.layout.selected = Some(text);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(3);
    let fill = |h: &egui_kittest::Harness<'_, RustGisApp>| match &h.state().session.project.layouts[li].element(text).unwrap().kind {
        ElementKind::Text { fill, .. } => *fill,
        _ => panic!("a text"),
    };
    assert!(h.query_by_label("Hatch spacing").is_none());
    h.get_by_label("Fill").click();
    h.run_steps(3);
    // Letters with neither a fill nor an outline wouldn't show: None isn't offered.
    assert!(h.query_by_label("None").is_none());
    h.get_by_label("Hatch").click();
    h.run_steps(3);
    assert_eq!(fill(&h), TextFill::Hatch(TextHatch::default()));
    for row in ["Hatch angle", "Hatch spacing", "Hatch width"] {
        assert!(h.query_by_label(row).is_some(), "{row}");
    }
    // An outline on and off again leaves the letters hatched.
    h.get_by_label("Outline").click();
    h.run_steps(3);
    h.get_by_label("Outline").click();
    h.run_steps(3);
    assert_eq!(fill(&h), TextFill::Hatch(TextHatch::default()));
    // An angle past the row's range, as a command may set it, isn't rewritten by showing it.
    h.state_mut().run("layout.update", json!({"element": text, "fill": {"hatch": {"angle": 179.95}}})).unwrap();
    let steps = h.state().session.undo_depth();
    h.run_steps(5);
    assert_eq!(fill(&h), TextFill::Hatch(TextHatch { angle: 179.95, ..TextHatch::default() }));
    assert_eq!(h.state().session.undo_depth(), steps);
}

/// A scale bar's details are set in the Format pane through layout.update, each one undo step.
#[test]
fn a_scale_bar_takes_its_details_in_the_format_pane() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::{NodeT, Queryable};
    use rustgis_engine::map::layout::{ElementKind, ScaleBarFit, ScaleLabelPosition};
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Bar", "template": "map"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let bar = app.session.project.layouts[li].elements.iter().find(|e| matches!(e.kind, ElementKind::ScaleBar { .. })).unwrap().id;
    app.layout.selected = Some(bar);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(3);
    let set = |h: &egui_kittest::Harness<'_, RustGisApp>| match &h.state().session.project.layouts[li].element(bar).unwrap().kind {
        ElementKind::ScaleBar { label_position, unit_label, fit, .. } => (*label_position, unit_label.clone(), *fit),
        _ => panic!("a scale bar"),
    };
    assert_eq!(set(&h), (ScaleLabelPosition::Above, None, ScaleBarFit::AdjustDivisionValue));
    for label in
        ["Subdivisions", "Divisions before zero", "Decimals", "Text size", "Label position", "Unit label", "Unit label position", "Fit"]
    {
        assert!(h.query_by_label(label).is_some(), "{label}");
    }
    // Left empty, the field shows what the bar prints: an automatic unit's abbreviation
    // depends on the frame's scale, a fixed unit's is its own.
    let hint = |h: &egui_kittest::Harness<'_, RustGisApp>| h.get_by_label("Unit label").accesskit_node().placeholder().map(str::to_owned);
    assert_eq!(hint(&h).as_deref(), Some("Unit's abbreviation"));
    h.state_mut().run("layout.update", json!({"element": bar, "units": "kilometers"})).unwrap();
    h.run_steps(2);
    assert_eq!(hint(&h).as_deref(), Some("km"));
    h.get_by_label("Label position").click();
    h.run_steps(2);
    h.get_by_label("Below the bar").click();
    h.run_steps(2);
    assert_eq!(set(&h).0, ScaleLabelPosition::Below);
    h.get_by_label("Fit").click();
    h.run_steps(2);
    h.get_by_label("Adjust width").click();
    h.run_steps(2);
    assert_eq!(set(&h).2, ScaleBarFit::AdjustWidth);
    // Decimals as a chart's: automatic at first, fixed when picked, automatic again.
    let decimals = |h: &egui_kittest::Harness<'_, RustGisApp>| match &h.state().session.project.layouts[li].element(bar).unwrap().kind {
        ElementKind::ScaleBar { decimals, .. } => *decimals,
        _ => panic!("a scale bar"),
    };
    assert_eq!(decimals(&h), None);
    h.get_by_label("Decimals").click();
    h.run_steps(2);
    h.get_by_role_and_label(Role::Button, "2").click();
    h.run_steps(2);
    assert_eq!(decimals(&h), Some(2));
    h.get_by_label("Decimals").click();
    h.run_steps(2);
    h.get_by_role_and_label(Role::Button, "Automatic").click();
    h.run_steps(2);
    assert_eq!(decimals(&h), None);
    // Typed, the unit label is set once left.
    h.get_by_label("Unit label").focus();
    h.run_steps(2);
    h.get_by_label("Unit label").type_text("Feet");
    h.run_steps(2);
    h.get_by_label("Subdivisions").focus();
    h.run_steps(3);
    assert_eq!(set(&h).1.as_deref(), Some("Feet"));
    // Unticked, no unit label prints; one undo step brings the text back.
    h.get_by_role_and_label(Role::CheckBox, "Show unit label").click();
    h.run_steps(3);
    assert_eq!(set(&h).1.as_deref(), Some(""));
    assert!(h.query_by_label("Unit label position").is_none());
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.run_steps(3);
    assert_eq!(set(&h).1.as_deref(), Some("Feet"));
    // Hidden and shown again, the typed label comes back, not the abbreviation; one undo
    // step hides it again.
    h.get_by_role_and_label(Role::CheckBox, "Show unit label").click();
    h.run_steps(3);
    assert_eq!(set(&h).1.as_deref(), Some(""));
    h.get_by_role_and_label(Role::CheckBox, "Show unit label").click();
    h.run_steps(3);
    assert_eq!(set(&h).1.as_deref(), Some("Feet"));
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.run_steps(3);
    assert_eq!(set(&h).1.as_deref(), Some(""));
    // A show that was undone can be shown again: the kept text is read, not taken.
    h.get_by_role_and_label(Role::CheckBox, "Show unit label").click();
    h.run_steps(3);
    assert_eq!(set(&h).1.as_deref(), Some("Feet"));
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.run_steps(3);
    assert_eq!(set(&h).1.as_deref(), Some(""));
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.run_steps(3);
    assert_eq!(set(&h).1.as_deref(), Some("Feet"));
    // Back to the abbreviation, then hidden and shown: the old "Feet" is forgotten.
    h.state_mut().run("layout.update", json!({"layout": li, "element": bar, "unitLabel": null})).unwrap();
    h.run_steps(3);
    assert_eq!(set(&h).1, None);
    h.get_by_role_and_label(Role::CheckBox, "Show unit label").click();
    h.run_steps(3);
    assert_eq!(set(&h).1.as_deref(), Some(""));
    h.get_by_role_and_label(Role::CheckBox, "Show unit label").click();
    h.run_steps(3);
    assert_eq!(set(&h).1, None);
    // Hidden while it is being typed, the label isn't written back as the field loses its
    // focus; the typed text is the one kept.
    h.get_by_label("Unit label").focus();
    h.run_steps(2);
    h.get_by_label("Unit label").type_text("Yards");
    h.run_steps(2);
    h.get_by_role_and_label(Role::CheckBox, "Show unit label").click();
    h.run_steps(3);
    assert_eq!(set(&h).1.as_deref(), Some(""));
    assert!(h.state().layout.typing.is_empty());
    h.get_by_role_and_label(Role::CheckBox, "Show unit label").click();
    h.run_steps(3);
    assert!(set(&h).1.is_some_and(|t| t.ends_with("Yards")), "{:?}", set(&h).1);
    // One subdivision is none, as the bar already has: no change, no undo step.
    let subdivisions = |h: &egui_kittest::Harness<'_, RustGisApp>| match &h.state().session.project.layouts[li].element(bar).unwrap().kind {
        ElementKind::ScaleBar { subdivisions, .. } => *subdivisions,
        _ => panic!("a scale bar"),
    };
    let depth = h.state().session.undo_depth();
    for (typed, expected, steps) in [("1", 0, 0), ("3", 3, 1)] {
        h.get_by_label("Subdivisions").focus();
        h.run_steps(2);
        h.get_by_label("Subdivisions").type_text(typed);
        h.key_press(egui::Key::Enter);
        h.run_steps(3);
        assert_eq!(subdivisions(&h), expected, "{typed}");
        assert_eq!(h.state().session.undo_depth(), depth + steps, "{typed}");
    }
    // A unit label being typed when the bar is no longer shown is saved, and an emptied one
    // gives the abbreviation back.
    for (draft, expected) in [("Miles", Some("Miles")), ("", None)] {
        h.state_mut().layout.selected = Some(bar);
        h.run_steps(2);
        h.state_mut().layout.typing.insert((li, bar, "unitLabel".into()), draft.into());
        h.state_mut().layout.selected = None;
        h.run_steps(3);
        assert!(h.state().layout.typing.is_empty(), "{draft:?}");
        assert_eq!(set(&h).1.as_deref(), expected, "{draft:?}");
    }
}

/// A number dragged in the Format pane and let go is applied (#607): X moves the element by
/// the drag, though the pane lends the saved X each frame (it used to end where it started).
#[test]
fn dragging_x_in_the_format_pane_moves_the_element() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Drag"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let title = app.session.project.layouts[li].elements.iter().find(|e| e.name == "Title").unwrap().clone();
    app.layout.selected = Some(title.id);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(3);
    // X is the pane's first number, the topmost: Name, X, Y, Width, Height.
    let at = h.query_all_by_role(Role::SpinButton).map(|n| n.rect()).min_by(|a, b| a.min.y.total_cmp(&b.min.y)).unwrap().center();
    let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    let undo = h.state().session.undo_depth();
    h.event(Event::PointerMoved(at));
    h.step();
    h.event(button(at, true));
    h.step();
    // Dragged right over several frames (0.5 mm a point), then let go without moving.
    for i in 1..=4 {
        h.event(Event::PointerMoved(at + vec2(10.0 * i as f32, 0.0)));
        h.step();
    }
    h.event(button(at + vec2(40.0, 0.0), false));
    h.run_steps(3);
    let e = h.state().session.project.layouts[li].element(title.id).unwrap().clone();
    assert!(e.x - title.x > 10.0, "moved from {} to {}", title.x, e.x);
    assert_eq!(e.y, title.y, "only X changed");
    // Applied once, on release: one undo step, not one a frame of the drag.
    assert_eq!(h.state().session.undo_depth(), undo + 1, "one undo step");
    assert_eq!(h.state().session.undo_label(), Some("Element Properties"));
}

#[test]
fn dragging_the_angle_in_the_format_pane_turns_the_arrow() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::map::layout::{ElementKind, line_angle};
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Turn", "template": "blank"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let id = app.run("layout.addElement", json!({"kind": "arrow", "angle": 0, "length": 60})).unwrap()["element"].as_u64().unwrap() as u32;
    app.layout.selected = Some(id);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(3);
    // Angle is the line's last number, the bottommost.
    let at = h.query_all_by_role(Role::SpinButton).map(|n| n.rect()).max_by(|a, b| a.min.y.total_cmp(&b.min.y)).unwrap().center();
    let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    let undo = h.state().session.undo_depth();
    h.event(Event::PointerMoved(at));
    h.step();
    h.event(button(at, true));
    h.step();
    // Dragged right over several frames, then let go without moving: the turn is kept.
    for i in 1..=4 {
        h.event(Event::PointerMoved(at + vec2(10.0 * i as f32, 0.0)));
        h.step();
    }
    h.event(button(at + vec2(40.0, 0.0), false));
    h.run_steps(3);
    let e = h.state().session.project.layouts[li].element(id).unwrap().clone();
    let ElementKind::Line { dir, head, .. } = e.kind else { panic!("{:?}", e.kind) };
    let a = line_angle((e.x, e.y, e.w, e.h), dir, head);
    assert!(a > 10.0, "turned to {a}°");
    assert_eq!(h.state().session.undo_depth(), undo + 1, "one undo step");
}

/// A line curved through points has no angle to set: neither the row nor the rotation handle (#5199).
#[test]
fn a_curved_line_offers_no_angle() {
    use egui_kittest::kittest::Queryable;
    for curved in [false, true] {
        let mut app = RustGisApp::with_sample();
        app.run("layout.new", json!({"name": "Turn", "template": "blank"})).unwrap();
        let li = app.session.active_layout.unwrap();
        let mut line = json!({"kind": "arrow"});
        if curved {
            line["points"] = json!([[20, 60], [45, 30], [80, 40]]);
        }
        app.layout.selected = Some(app.run("layout.addElement", line).unwrap()["element"].as_u64().unwrap() as u32);
        let page = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(800.0, 600.0));
        let handle = super::handles::rotate_handle(&app, &app.session.project.layouts[li], page, 2.0);
        assert_eq!(handle.is_none(), curved);
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                with_format(app, ui);
            },
            app,
        );
        h.run_steps(3);
        assert_eq!(h.query_all_by_label("Angle").count() == 0, curved);
    }
}

/// A text size typed in the Format pane is set once, on Enter; Escape brings back the size
/// from before, without a step (#1194).
#[test]
fn a_size_typed_in_the_format_pane_is_one_undo_step_and_escape_brings_it_back() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::map::layout::ElementKind;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Sizes"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let title = app.session.project.layouts[li].elements.iter().find(|e| e.name == "Title").unwrap().id;
    app.layout.selected = Some(title);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            // As the app does each frame: Escape noted, then the shortcuts, which take it.
            crate::widgets::note_escape(ui.ctx());
            crate::chrome::shortcuts(app, &ui.ctx().clone());
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(3);
    let size = |app: &RustGisApp| match &app.session.project.layouts[li].element(title).unwrap().kind {
        ElementKind::Text { size, .. } => *size,
        kind => panic!("{kind:?}"),
    };
    let before = size(h.state());
    let undo = h.state().session.undo_depth();
    let type_size = |h: &mut egui_kittest::Harness<'_, RustGisApp>, text: &str, key: egui::Key, steps: usize| {
        h.get_by_role_and_label(Role::SpinButton, "Size").focus();
        h.run();
        h.event(egui::Event::Text(text.into()));
        h.run();
        assert_eq!(h.state().session.undo_depth(), steps, "nothing is set while typing");
        h.key_press(key);
        h.run();
    };
    type_size(&mut h, "23", egui::Key::Enter, undo);
    assert_eq!(size(h.state()), 23.0);
    assert_eq!(h.state().session.undo_depth(), undo + 1);
    type_size(&mut h, "30", egui::Key::Escape, undo + 1);
    assert_eq!(size(h.state()), 23.0, "Escape brings back the size from before");
    assert_eq!(h.state().session.undo_depth(), undo + 1);
    h.state_mut().run("edit.undo", json!(null)).unwrap();
    assert_eq!(size(h.state()), before);
}

/// A drag in the picker of a text's colour, in the shared text form, is one undo step (#1194).
#[test]
fn a_colour_drag_in_the_format_pane_is_one_undo_step() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::map::layout::ElementKind;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Colour"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let title = app.session.project.layouts[li].elements.iter().find(|e| e.name == "Title").unwrap().id;
    app.layout.selected = Some(title);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(3);
    let color = |app: &RustGisApp| match &app.session.project.layouts[li].element(title).unwrap().kind {
        ElementKind::Text { color, .. } => *color,
        kind => panic!("{kind:?}"),
    };
    let before = color(h.state());
    let undo = h.state().session.undo_depth();
    let pane_numbers = h.query_all_by_role(Role::SpinButton).count();
    h.get_by_role(Role::ColorWell).click();
    h.run();
    // The picker's first number (red) follows the pane's own.
    let at = h.query_all_by_role(Role::SpinButton).nth(pane_numbers).unwrap().rect().center();
    h.hover_at(at);
    h.drag_at(at);
    h.step();
    for dx in [16.0, 32.0, 48.0] {
        h.hover_at(at + vec2(dx, 0.0));
        h.step();
        assert_ne!(color(h.state()), before, "the page follows the picker");
        assert_eq!(h.state().session.undo_depth(), undo + 1, "one step however many frames");
    }
    h.drop_at(at + vec2(48.0, 0.0));
    h.run();
    assert_eq!(h.state().session.undo_depth(), undo + 1);
    h.state_mut().run("edit.undo", json!(null)).unwrap();
    assert_eq!(color(h.state()), before);
}

/// Raising a transparent text fill's opacity through the shared text form keeps the RGB stored
/// behind its zero alpha (#5337).
#[test]
fn a_zero_alpha_text_fill_picker_keeps_its_stored_rgb() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Transparent text"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let text = app.session.project.layouts[li].elements.iter().find(|e| matches!(e.kind, ElementKind::Text { .. })).unwrap().id;
    let before = Rgba::new(0x33, 0x66, 0x99, 0);
    app.run("layout.update", json!({"layout": li, "element": text, "color": before.hex()})).unwrap();
    app.run("ui.pane.format", json!({})).unwrap();
    app.layout.selected = Some(text);
    let mut h = format_harness(app);
    h.run_steps(3);
    let color = |h: &egui_kittest::Harness<'_, RustGisApp>| match &h.state().session.project.layouts[li].element(text).unwrap().kind {
        ElementKind::Text { color, .. } => *color,
        kind => panic!("{kind:?}"),
    };
    assert_eq!(color(&h), before);
    let undo = h.state().session.undo_depth();
    h.query_all_by_role(Role::ColorWell).find(|well| well.value().as_deref() == Some("#33669900")).unwrap().click();
    h.run_steps(3);
    assert_eq!(color(&h), before, "opening the picker changes nothing");
    h.query_all_by_role(Role::SpinButton).find(|field| field.value().is_some_and(|value| value.starts_with("A "))).unwrap().focus();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.event(egui::Event::Text("0.5".into()));
    h.run();
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(color(&h), Rgba::new(0x33, 0x66, 0x99, 128));
    assert_eq!(h.state().session.undo_depth(), undo + 1, "one undo step");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(color(&h), before);
}

/// A layout's text has the shared text form (#516): the page's dynamic text as well as the
/// map's, each added to the text and saved; the size in the range text graphics have.
#[test]
fn a_layout_text_offers_the_page_s_dynamic_text() {
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::map::layout::ElementKind;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Tokens"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let title = app.session.project.layouts[li].elements.iter().find(|e| e.name == "Title").unwrap().id;
    app.layout.selected = Some(title);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(3);
    let text = |h: &egui_kittest::Harness<'_, RustGisApp>| match &h.state().session.project.layouts[li].element(title).unwrap().kind {
        ElementKind::Text { text, .. } => text.clone(),
        _ => panic!("a text"),
    };
    let before = text(&h);
    for item in ["Page number  {page}", "Map scale  {scale}"] {
        h.get_by_label("Insert Dynamic Text").click();
        h.run_steps(2);
        h.get_by_label(item).click();
        h.run_steps(2);
    }
    assert_eq!(text(&h), format!("{before}{{page}}{{scale}}"));
    // Larger than text graphics drew before, as a layout's text could already be.
    h.state_mut().run("layout.update", json!({"layout": li, "element": title, "size": 999})).unwrap();
    let size = match &h.state().session.project.layouts[li].element(title).unwrap().kind {
        ElementKind::Text { size, .. } => *size,
        _ => panic!("a text"),
    };
    assert_eq!(size, *rustgis_engine::map::graphics::FONT_SIZE.end());
}

/// An overview frame's properties show its extent indicator's colour and width (#213), and
/// its Remove button takes the indicator away.
#[test]
fn an_overview_frame_shows_its_extent_indicator() {
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::map::layout::ElementKind;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Overview"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let main = app.session.project.layouts[li].elements.iter().find(|e| matches!(e.kind, ElementKind::MapFrame { .. })).unwrap().id;
    let inset = app.run("layout.addFrame", json!({"x": 200, "y": 150, "w": 60, "h": 40})).unwrap()["element"].as_u64().unwrap() as u32;
    app.run("layout.addElement", json!({"kind": "extentIndicator", "frame": inset, "of": main, "width": 1.5})).unwrap();
    app.layout.selected = Some(inset);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(3);
    assert!(h.query_by_label("Extent Indicator").is_some(), "the section shows for an overview frame");
    h.get_by_label("Remove Extent Indicator").click();
    h.run_steps(2);
    let kind = &h.state().session.project.layouts[li].element(inset).unwrap().kind;
    assert!(matches!(kind, ElementKind::MapFrame { extent_of: None, .. }), "removed");
    h.run_steps(2);
    assert!(h.query_by_label("Remove Extent Indicator").is_none(), "and its section with it");
}

/// With several extent indicators (#3394) each has its block, named with its frame's id, and its
/// Remove button takes that one away.
#[test]
fn an_overview_frame_removes_one_of_several_extent_indicators() {
    use egui_kittest::kittest::Queryable;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Overview"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let main = app.session.project.layouts[li].first_frame().unwrap();
    let mut frame = || app.run("layout.addFrame", json!({"x": 200, "y": 150, "w": 60, "h": 40})).unwrap()["element"].as_u64().unwrap();
    let (inset, other) = (frame() as u32, frame() as u32);
    for of in [main, other] {
        app.run("layout.addElement", json!({"kind": "extentIndicator", "frame": inset, "of": of})).unwrap();
    }
    let rows = [main, other].map(|id| format!("Outlines {} ({id})", app.session.project.layouts[li].element(id).unwrap().name));
    app.layout.selected = Some(inset);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 1100.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(3);
    assert!(h.query_by_label("Extent Indicators").is_some());
    assert!(rows.iter().all(|row| h.query_by_label(row).is_some()), "{rows:?}");
    h.get_all_by_label("Remove Extent Indicator").nth(1).unwrap().click();
    h.run_steps(3);
    let left = h.state().session.project.layouts[li].element(inset).unwrap().kind.extent_indicators();
    assert_eq!(left.iter().map(|i| i.of).collect::<Vec<_>>(), [main]);
    assert!(h.query_by_label("Extent Indicator").is_some(), "one again");
    assert_eq!(h.get_all_by_label("Remove Extent Indicator").count(), 1);
}

/// A frame with an extent indicator has a "Number them" box (#3394), which numbers its outlines;
/// without one it has none.
#[test]
fn an_overview_frame_numbers_its_extent_indicators() {
    use egui_kittest::kittest::Queryable;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Overview"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let main = app.session.project.layouts[li].first_frame().unwrap();
    let inset = app.run("layout.addFrame", json!({"x": 200, "y": 150, "w": 60, "h": 40})).unwrap()["element"].as_u64().unwrap() as u32;
    app.layout.selected = Some(inset);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 1100.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(3);
    assert!(h.query_by_label("Number them").is_none(), "nothing to number yet");
    h.state_mut().run("layout.addElement", json!({"kind": "extentIndicator", "frame": inset, "of": main})).unwrap();
    h.run_steps(3);
    let numbered = |app: &RustGisApp| {
        serde_json::to_value(&app.session.project.layouts[li].element(inset).unwrap().kind).unwrap()["MapFrame"]["extent_numbers"] == true
    };
    h.get_by_label("Number them").click();
    h.run_steps(3);
    assert!(numbered(h.state()));
    h.get_by_label("Number them").click();
    h.run_steps(3);
    assert!(!numbered(h.state()), "and off again");
}

/// An extent indicator's Fill box (#4019) fills its outline with the outline's colour at a quarter
/// of its strength, and takes the fill away again.
#[test]
fn an_extent_indicator_takes_a_fill_and_drops_it() {
    use egui_kittest::kittest::Queryable;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Overview"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let main = app.session.project.layouts[li].first_frame().unwrap();
    let inset = app.run("layout.addFrame", json!({"x": 200, "y": 150, "w": 60, "h": 40})).unwrap()["element"].as_u64().unwrap() as u32;
    app.run("layout.addElement", json!({"kind": "extentIndicator", "frame": inset, "of": main})).unwrap();
    app.layout.selected = Some(inset);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 1100.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(3);
    let fill = |app: &RustGisApp| app.session.project.layouts[li].element(inset).unwrap().kind.extent_indicators()[0].fill;
    assert_eq!(fill(h.state()), None);
    h.get_by_role_and_label(egui::accesskit::Role::CheckBox, "Fill").click();
    h.run_steps(3);
    let red = rustgis_engine::map::layout::INDICATOR_COLOR.0;
    assert_eq!(fill(h.state()), Some(rustgis_engine::map::Rgba([red[0], red[1], red[2], 0x40])));
    h.get_by_role_and_label(egui::accesskit::Role::CheckBox, "Fill").click();
    h.run_steps(3);
    assert_eq!(fill(h.state()), None, "and off again");
}

/// A frame's Section Lines section (#2863) adds one each way, renames it, says one isn't drawn
/// when its place is outside the frame, and removes it.
#[test]
fn a_frame_adds_names_and_removes_section_lines() {
    use egui_kittest::kittest::Queryable;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Sections"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let frame = app.session.project.layouts[li].first_frame().unwrap();
    app.run("layout.update", json!({"element": frame, "center": [10, 50], "scale": 1e7})).unwrap();
    app.layout.selected = Some(frame);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 1800.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    let held = |app: &RustGisApp| match &app.session.project.layouts[li].element(frame).unwrap().kind {
        rustgis_engine::map::layout::ElementKind::MapFrame { sections, .. } => {
            sections.iter().map(|s| (s.name.clone(), s.line.code())).collect::<Vec<_>>()
        }
        _ => panic!("a map frame"),
    };
    h.run_steps(3);
    h.get_by_label("Section Lines").click();
    h.run_steps(12);
    h.get_by_label("Add Vertical").click();
    h.run_steps(3);
    assert_eq!(held(h.state()), [("A".to_string(), "vertical")]);
    assert!(h.query_by_label_contains("Not drawn").is_none());
    // Renamed when the field is left.
    let name = h.get_all_by_role(egui::accesskit::Role::TextInput).find(|n| n.value().as_deref() == Some("A")).unwrap();
    name.focus();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run_steps(1);
    h.event(egui::Event::Text("Serra".into()));
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(held(h.state()), [("Serra".to_string(), "vertical")]);
    // A name another line has is refused, and that is said.
    h.get_by_label("Add Vertical").click();
    h.run_steps(3);
    let said = h.state().session.notices.len();
    let name = h.get_all_by_role(egui::accesskit::Role::TextInput).find(|n| n.value().as_deref() == Some("A")).unwrap();
    name.focus();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run_steps(1);
    h.event(egui::Event::Text("serra".into()));
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(held(h.state()), [("Serra".to_string(), "vertical"), ("A".to_string(), "vertical")]);
    let notices = &h.state().session.notices;
    assert!(notices.len() > said && notices.iter().skip(said).any(|n| n.text.contains("Serra")), "{notices:?}");
    h.state_mut().run("layout.update", json!({"element": frame, "section": {"name": "A", "remove": true}})).unwrap();
    h.run_steps(3);
    // Moved off the frame, it says so.
    h.state_mut().run("layout.update", json!({"element": frame, "section": {"name": "Serra", "at": [-150, 0]}})).unwrap();
    h.run_steps(3);
    assert!(h.query_by_label("Not drawn: its place is outside the frame").is_some());
    h.get_by_label("Remove Section Line").click();
    h.run_steps(3);
    assert!(held(h.state()).is_empty());
    assert!(h.query_by_label("Remove Section Line").is_none());
}

/// A frame's Border section (#2557): Default Border shows only for a border of its own, and
/// gives the frame the default one back.
#[test]
fn a_frame_border_goes_back_to_the_default() {
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::map::layout::ElementKind;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Borders"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let frame = app.session.project.layouts[li].elements.iter().find(|e| matches!(e.kind, ElementKind::MapFrame { .. })).unwrap().id;
    app.layout.selected = Some(frame);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 1400.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(3);
    h.get_by_label("Border").click();
    h.run_steps(3);
    assert!(h.query_by_label("Default Border").is_none(), "the default border has nothing to go back to");
    h.state_mut().run("layout.update", json!({"layout": li, "element": frame, "border": {"width": 0}})).unwrap();
    h.run_steps(3);
    h.get_by_label("Default Border").click();
    h.run_steps(2);
    let kind = &h.state().session.project.layouts[li].element(frame).unwrap().kind;
    assert!(!kind.has_custom_border(), "the default border again");
    h.run_steps(2);
    assert!(h.query_by_label("Default Border").is_none(), "and its button gone");
}

/// A legend's properties list the layers of its frame's map; unticking one leaves it out of
/// the legend.
#[test]
fn a_legend_leaves_out_the_layers_unticked() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::map::layout::ElementKind;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Legend"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let legend = app.session.project.layouts[li].elements.iter().find(|e| matches!(e.kind, ElementKind::Legend { .. })).unwrap().id;
    // A layer the section doesn't list (graphics here), left out through the command, stays
    // left out whatever is ticked.
    app.session.map_mut().layers.iter_mut().find(|l| l.name == "Cities").unwrap().graphics = true;
    app.run("layout.update", json!({"element": legend, "exclude": ["Cities"]})).unwrap();
    app.layout.selected = Some(legend);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 1200.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(3);
    assert!(h.query_by_role_and_label(Role::CheckBox, "Cities").is_none());
    h.get_by_role_and_label(Role::CheckBox, "Rivers").click();
    h.run_steps(2);
    let left_out = |h: &egui_kittest::Harness<'_, RustGisApp>| match &h.state().session.project.layouts[li].element(legend).unwrap().kind {
        ElementKind::Legend { exclude, .. } => exclude.clone(),
        _ => panic!("a legend"),
    };
    assert_eq!(left_out(&h), ["Cities", "Rivers"]);
    // Ticked again, it's listed again.
    h.get_by_role_and_label(Role::CheckBox, "Rivers").click();
    h.run_steps(2);
    assert_eq!(left_out(&h), ["Cities"]);
}

/// A legend's Layers section lists them as the legend draws them, moves one a place up or down
/// in one undo step, and goes back to the map's order (#3294).
#[test]
fn a_legends_layers_are_moved_in_the_format_pane() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::{NodeT, Queryable};
    use rustgis_engine::map::layout::ElementKind;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Legend"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let legend = app.session.project.layouts[li].elements.iter().find(|e| matches!(e.kind, ElementKind::Legend { .. })).unwrap().id;
    // A web layer with a legend, over the first vector layer: not the last of the list.
    let mut web = rustgis_engine::map::TileLayer::new("Walls", rustgis_engine::map::TileKind::Raster, "https://h/{z}/{x}/{y}.png");
    web.legends = vec![Default::default()];
    web.over = Some(app.session.map().layers[0].id);
    app.session.map_mut().tiles.push(web);
    let map = app.session.map();
    let drawn: Vec<String> = map
        .stack()
        .into_iter()
        .map(|d| match d {
            rustgis_engine::map::Drawn::Layer(i) => map.layers[i].name.clone(),
            rustgis_engine::map::Drawn::Tile(i) => map.tiles[i].name.clone(),
        })
        .collect();
    assert_eq!(drawn[0], "Walls");
    let last = drawn.len() - 1;
    assert!(last >= 2, "{drawn:?}");
    app.layout.selected = Some(legend);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 1400.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(3);
    h.get_by_label("Layers").click();
    h.run_steps(10);
    let order = |h: &egui_kittest::Harness<'_, RustGisApp>| match &h.state().session.project.layouts[li].element(legend).unwrap().kind {
        ElementKind::Legend { layer_order, .. } => layer_order.clone(),
        _ => panic!("a legend"),
    };
    let listed = |h: &egui_kittest::Harness<'_, RustGisApp>| {
        let mut rows: Vec<(f32, String)> =
            drawn.iter().map(|n| (h.get_by_role_and_label(Role::CheckBox, n).rect().min.y, n.clone())).collect();
        rows.sort_by(|a, b| a.0.total_cmp(&b.0));
        rows.into_iter().map(|(_, n)| n).collect::<Vec<_>>()
    };
    // Each row's arrows are named for its layer.
    let disabled = |h: &egui_kittest::Harness<'_, RustGisApp>, way: &str| {
        listed(h).iter().map(|n| h.get_by_label(&format!("Move {n} {way}")).accesskit_node().is_disabled()).collect::<Vec<_>>()
    };
    let press = |h: &mut egui_kittest::Harness<'_, RustGisApp>, way: &str, row: usize| {
        let name = listed(h)[row].clone();
        h.get_by_label(&format!("Move {name} {way}")).click();
        h.run_steps(3);
    };
    assert_eq!(listed(&h), drawn);
    assert!(h.query_by_label("Reset").is_none(), "nothing to put back");
    let ends = |end: usize| (0..=last).map(|i| i == end).collect::<Vec<_>>();
    assert_eq!(disabled(&h, "up"), ends(0));
    assert_eq!(disabled(&h, "down"), ends(last));
    // Down from the first row: the whole list written, the first two swapped.
    let depth = h.state().session.undo_depth();
    press(&mut h, "down", 0);
    let mut down = drawn.clone();
    down.swap(0, 1);
    assert_eq!(order(&h), down);
    assert_eq!(listed(&h), down);
    assert_eq!(h.state().session.undo_depth(), depth + 1);
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.run_steps(3);
    assert!(order(&h).is_empty());
    assert_eq!(listed(&h), drawn);
    // Up from the last row.
    press(&mut h, "up", last);
    let mut up = drawn.clone();
    up.swap(last - 1, last);
    assert_eq!(order(&h), up);
    // A layer left out moves as any other and stays left out.
    h.get_by_role_and_label(Role::CheckBox, &up[0]).click();
    h.run_steps(3);
    press(&mut h, "down", 0);
    let mut moved = up.clone();
    moved.swap(0, 1);
    assert_eq!(order(&h), moved);
    match &h.state().session.project.layouts[li].element(legend).unwrap().kind {
        ElementKind::Legend { exclude, .. } => assert_eq!(exclude, &[up[0].clone()]),
        _ => panic!("a legend"),
    }
    h.get_by_label("Reset").click();
    h.run_steps(3);
    assert!(order(&h).is_empty());
    assert_eq!(listed(&h), drawn);
    assert!(h.query_by_label("Reset").is_none(), "and its button gone");
    // The keyboard's focus goes with the layer it moves: Enter twice moves it two places.
    h.get_by_label(&format!("Move {} up", drawn[last])).focus();
    h.run_steps(2);
    for _ in 0..2 {
        h.key_press(egui::Key::Enter);
        h.run_steps(3);
    }
    let mut twice = drawn.clone();
    twice[last - 2..].rotate_right(1);
    assert_eq!(order(&h), twice);
}

/// An order made before opens the section in it; a layer it doesn't name follows those it
/// does, and a move puts an ordered layer the section doesn't list after those it lists.
#[test]
fn a_legends_layers_section_opens_in_the_legends_order() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::map::layout::ElementKind;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Legend"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let legend = app.session.project.layouts[li].elements.iter().find(|e| matches!(e.kind, ElementKind::Legend { .. })).unwrap().id;
    app.run("layout.update", json!({"element": legend, "layerOrder": ["Rivers", "Cities"]})).unwrap();
    app.session.map_mut().layers.iter_mut().find(|l| l.name == "Cities").unwrap().graphics = true;
    app.layout.selected = Some(legend);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 1400.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(3);
    assert!(h.query_by_label("Reset").is_some());
    assert!(h.query_by_role_and_label(Role::CheckBox, "Cities").is_none());
    let rivers = h.get_by_role_and_label(Role::CheckBox, "Rivers").rect().min.y;
    let countries = h.get_by_role_and_label(Role::CheckBox, "Countries").rect().min.y;
    assert!(rivers < countries, "ordered first, though the map draws it elsewhere");
    h.get_by_label("Move Rivers down").click();
    h.run_steps(3);
    let ordered = match &h.state().session.project.layouts[li].element(legend).unwrap().kind {
        ElementKind::Legend { layer_order, .. } => layer_order.clone(),
        _ => panic!("a legend"),
    };
    assert_eq!(ordered.last().map(String::as_str), Some("Cities"), "{ordered:?}");
    assert!(ordered.iter().position(|n| n == "Rivers") == Some(1), "{ordered:?}");
}

/// An order of its own, or a layer left out, can be reset in the pane though the legend lists no
/// layer there (#3321). A left-out name the map no longer has brings no section up.
#[test]
fn a_legend_listing_no_layer_can_still_be_reset() {
    use egui_kittest::kittest::Queryable;
    for params in [json!({"layerOrder": ["Rivers"]}), json!({"exclude": ["Rivers"]})] {
        let (mut h, li, legend) = a_legend_listing_no_layer(&params, None);
        assert!(h.query_by_label("Select All").is_none(), "{params}");
        h.get_by_label("Reset").click();
        h.run_steps(3);
        assert_eq!(legend_listing(&h, li, legend), (Vec::new(), Vec::new()), "{params}");
        assert!(h.query_by_label("Layers").is_none(), "nothing left to list: {params}");
    }
    let (h, li, legend) = a_legend_listing_no_layer(&json!({}), Some("Gone"));
    assert_eq!(legend_listing(&h, li, legend).0, ["Gone"]);
    assert!(h.query_by_label("Layers").is_none() && h.query_by_label("Reset").is_none(), "nothing to reset");
}

/// A legend set to `params` whose map's layers it can't list, selected in the Format pane, leaving
/// out `gone` too: a name the map doesn't have, which only a file can hold, as `layout.update`
/// refuses it.
fn a_legend_listing_no_layer(params: &serde_json::Value, gone: Option<&str>) -> (egui_kittest::Harness<'static, RustGisApp>, usize, u32) {
    use rustgis_engine::map::layout::ElementKind;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Legend"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let legend = app.session.project.layouts[li].elements.iter().find(|e| matches!(e.kind, ElementKind::Legend { .. })).unwrap().id;
    let mut p = params.clone();
    p["element"] = json!(legend);
    app.run("layout.update", p).unwrap();
    let element = app.session.project.layouts[li].element_mut(legend).unwrap();
    let ElementKind::Legend { exclude, .. } = &mut element.kind else { panic!("a legend") };
    exclude.extend(gone.map(String::from));
    for l in &mut app.session.map_mut().layers {
        l.graphics = true;
    }
    app.layout.selected = Some(legend);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 1400.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(3);
    (h, li, legend)
}

/// A legend of the sample's layers and `extra` copies, "Extra 000" on, with its Layers section
/// open in the Format pane.
fn legend_tree(extra: u32, params: serde_json::Value) -> (egui_kittest::Harness<'static, RustGisApp>, usize, u32) {
    use egui_kittest::kittest::Queryable;
    let mut app = RustGisApp::with_four_layer_sample();
    app.run("layer.symbology", json!({"layer": "Countries", "type": "unique", "field": "continent"})).unwrap();
    for i in 0..extra {
        let mut copy = app.session.map().layers.iter().find(|l| l.name == "Cities").unwrap().clone();
        copy.id = 1000 + i;
        copy.name = format!("Extra {i:03}");
        app.session.map_mut().layers.push(copy);
    }
    app.run("layout.new", json!({"name": "Legend"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let legend = app.session.project.layouts[li].elements.iter().find(|e| matches!(e.kind, ElementKind::Legend { .. })).unwrap().id;
    let mut p = params;
    p["element"] = json!(legend);
    app.run("layout.update", p).unwrap();
    app.layout.selected = Some(legend);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 1600.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(3);
    // An order or a layer left out opens it already.
    if h.query_by_role_and_label(egui::accesskit::Role::CheckBox, "Cities").is_none() {
        h.get_by_label("Layers").click();
        h.run_steps(10);
    }
    (h, li, legend)
}

/// The filter box of a legend's Layers section, if it shows one.
fn layer_filter<'a>(h: &'a egui_kittest::Harness<'_, RustGisApp>) -> Option<egui_kittest::Node<'a>> {
    use egui_kittest::kittest::Queryable;
    h.query_by_role_and_label(egui::accesskit::Role::TextInput, "Filter layers")
}

/// `text` in place of what the Layers filter holds.
fn type_layer_filter(h: &mut egui_kittest::Harness<'_, RustGisApp>, text: &str) {
    layer_filter(h).unwrap().focus();
    h.run_steps(2);
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.key_press(Key::Backspace);
    h.run_steps(2);
    layer_filter(h).unwrap().type_text(text);
    h.run_steps(3);
}

/// Over eight layers, a legend's Layers section filters them by name, in any case; ▲ and ▼ then
/// swap a layer with the nearest one shown, and ticking keeps the hidden layers left out (#3306).
#[test]
fn a_legends_layers_are_filtered_by_name() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::{NodeT, Queryable};
    let (h, ..) = legend_tree(4, json!({}));
    assert!(h.query_by_role_and_label(Role::CheckBox, "Extra 003").is_some());
    assert!(layer_filter(&h).is_none(), "eight layers: none");

    let (mut h, li, legend) = legend_tree(8, json!({"layerOrder": ["Rivers", "Cities", "Countries"], "exclude": ["Cities"]}));
    let shown = |h: &egui_kittest::Harness<'_, RustGisApp>, n: &str| h.query_by_role_and_label(Role::CheckBox, n).is_some();
    let kept = |h: &egui_kittest::Harness<'_, RustGisApp>| match &h.state().session.project.layouts[li].element(legend).unwrap().kind {
        ElementKind::Legend { exclude, layer_order, .. } => (exclude.clone(), layer_order.clone()),
        _ => panic!("a legend"),
    };
    // Spaces alone filter nothing out.
    type_layer_filter(&mut h, "  ");
    assert!(shown(&h, "Cities") && shown(&h, "Extra 007"));
    type_layer_filter(&mut h, "no such layer");
    assert!(!shown(&h, "Rivers"));
    assert!(h.query_by_label("No layers match your search.").is_some());
    assert!(h.query_by_label("Reset").is_some());
    type_layer_filter(&mut h, " RI ");
    assert!(shown(&h, "Rivers") && shown(&h, "Countries"));
    assert!(!shown(&h, "Cities") && !shown(&h, "Extra 000"));
    assert!(h.query_by_label("No layers match your search.").is_none());
    let disabled = |h: &egui_kittest::Harness<'_, RustGisApp>, l: &str| h.get_by_label(l).accesskit_node().is_disabled();
    assert!(disabled(&h, "Move Rivers up"), "the first shown");
    assert!(disabled(&h, "Move Countries down"), "the last shown");
    // Up over the hidden Cities, which keeps its place.
    let depth = h.state().session.undo_depth();
    h.get_by_label("Move Countries up").click();
    h.run_steps(3);
    assert_eq!(kept(&h).1[..3], ["Countries", "Cities", "Rivers"]);
    assert_eq!(h.state().session.undo_depth(), depth + 1);
    h.get_by_label("Move Countries down").click();
    h.run_steps(3);
    assert_eq!(kept(&h).1[..3], ["Rivers", "Cities", "Countries"]);
    h.get_by_role_and_label(Role::CheckBox, "Rivers").click();
    h.run_steps(3);
    assert_eq!(kept(&h).0, ["Cities", "Rivers"]);
}

/// The names a legend leaves out, and its own order.
fn legend_listing(h: &egui_kittest::Harness<'_, RustGisApp>, li: usize, legend: u32) -> (Vec<String>, Vec<String>) {
    match &h.state().session.project.layouts[li].element(legend).unwrap().kind {
        rustgis_engine::map::layout::ElementKind::Legend { exclude, layer_order, .. } => {
            let mut exclude = exclude.clone();
            exclude.sort();
            (exclude, layer_order.clone())
        }
        _ => panic!("a legend"),
    }
}

/// Select All and Select None tick or untick every layer shown, the matches alone under a filter,
/// each one undo step, and keep what the section doesn't list (#3321).
#[test]
fn a_legends_layers_are_all_listed_or_left_out() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::{NodeT, Queryable};
    let (mut h, li, legend) = legend_tree(8, json!({"exclude": ["Extra 000", "Extra 001", "Lakes"]}));
    // Lakes stays on the map without being listed; Extra 000 leaves it.
    let layers = &mut h.state_mut().session.map_mut().layers;
    layers.iter_mut().find(|l| l.name == "Lakes").unwrap().graphics = true;
    layers.retain(|l| l.name != "Extra 000");
    h.run_steps(3);
    let disabled = |h: &egui_kittest::Harness<'_, RustGisApp>, l: &str| h.get_by_label(l).accesskit_node().is_disabled();
    let press = |h: &mut egui_kittest::Harness<'_, RustGisApp>, l: &str| {
        let depth = h.state().session.undo_depth();
        h.get_by_label(l).click();
        h.run_steps(3);
        assert_eq!(h.state().session.undo_depth(), depth + 1, "{l}: one undo step");
    };
    let out = |h: &egui_kittest::Harness<'_, RustGisApp>| legend_listing(h, li, legend).0;

    press(&mut h, "Select All");
    assert_eq!(out(&h), ["Lakes"], "Lakes, not listed here, stays left out; Extra 000, gone from the map, drops out");
    assert!(disabled(&h, "Select All"), "all listed already");

    press(&mut h, "Select None");
    let mut every: Vec<String> = ["Cities", "Countries", "Lakes", "Rivers"].map(String::from).to_vec();
    every.extend((1..8).map(|i| format!("Extra {i:03}")));
    every.sort();
    assert_eq!(out(&h), every);
    assert!(disabled(&h, "Select None"), "all left out already");
    assert!(!disabled(&h, "Select All"));
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.run_steps(3);
    assert_eq!(out(&h), ["Lakes"]);

    // Under a filter, the matches alone: Countries and Rivers.
    type_layer_filter(&mut h, "ri");
    press(&mut h, "Select None");
    assert_eq!(out(&h), ["Countries", "Lakes", "Rivers"]);
    assert!(disabled(&h, "Select None"), "every match left out, though others are listed");
    type_layer_filter(&mut h, "");
    h.get_by_role_and_label(Role::CheckBox, "Cities").click();
    h.run_steps(3);
    type_layer_filter(&mut h, "ri");
    press(&mut h, "Select All");
    assert_eq!(out(&h), ["Cities", "Lakes"], "a hidden layer stays left out");
    assert!(legend_listing(&h, li, legend).1.is_empty(), "the order untouched");

    type_layer_filter(&mut h, "no such layer");
    assert!(h.query_by_label("Select All").is_none() && h.query_by_label("Select None").is_none());
}

/// Reset lists every layer again in the map's order, in one undo step, and keeps the legend's own
/// texts; it shows while there is something to put back (#3321).
#[test]
fn a_legends_layers_reset_to_the_map() {
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::map::layout::ElementKind;
    let (mut h, li, legend) = legend_tree(0, json!({"classLabels": {"Countries": {"Africa": "Renamed here"}}}));
    assert!(h.query_by_label("Reset").is_none(), "nothing to put back");
    for params in
        [json!({"exclude": ["Cities"]}), json!({"layerOrder": ["Rivers"]}), json!({"exclude": ["Cities"], "layerOrder": ["Rivers"]})]
    {
        let mut p = params.clone();
        p["element"] = json!(legend);
        h.state_mut().run("layout.update", p).unwrap();
        h.run_steps(3);
        let before = legend_listing(&h, li, legend);
        let depth = h.state().session.undo_depth();
        h.get_by_label("Reset").click();
        h.run_steps(3);
        assert_eq!(legend_listing(&h, li, legend), (Vec::new(), Vec::new()), "{params}");
        assert_eq!(h.state().session.undo_depth(), depth + 1, "{params}");
        assert!(h.query_by_label("Reset").is_none(), "{params}");
        h.state_mut().run("edit.undo", json!({})).unwrap();
        h.run_steps(3);
        assert_eq!(legend_listing(&h, li, legend), before, "{params}");
        h.get_by_label("Reset").click();
        h.run_steps(3);
    }
    match &h.state().session.project.layouts[li].element(legend).unwrap().kind {
        ElementKind::Legend { class_labels, .. } => {
            assert_eq!(class_labels.of("Countries").and_then(|o| o.get("Africa")).map(|s| s.as_str()), Some("Renamed here"))
        }
        _ => panic!("a legend"),
    }
}

/// Every layer's row opens on its labels: the layer's own box and, drawn by classes, a box per
/// class holding the legend's text; it stays open when moved (#3306, #3436).
#[test]
fn a_legends_layers_expand_to_their_labels() {
    use egui_kittest::kittest::Queryable;
    let (mut h, ..) = legend_tree(0, json!({}));
    let mut web = rustgis_engine::map::TileLayer::new("Walls", rustgis_engine::map::TileKind::Raster, "https://h/{z}/{x}/{y}.png");
    web.legends = vec![Default::default()];
    h.state_mut().session.map_mut().tiles.push(web);
    h.run_steps(3);
    let countries = h.state().session.map().layers.iter().find(|l| l.name == "Countries").unwrap();
    let classes = rustgis_engine::render::layout::class_row_labels(countries);
    assert!(classes.len() > 2, "{classes:?}");
    for every in ["Countries", "Cities", "Rivers", "Lakes", "Walls"] {
        assert!(h.query_by_label(&format!("Show the labels of {every}")).is_some(), "{every}");
    }
    let class_box = |c: &str| format!("Label of {c} in Countries");
    assert!(h.query_by_label("Label of Countries").is_none(), "closed at first");
    // A layer drawn in one symbol, and a web layer, have their own box alone.
    for one in ["Rivers", "Walls"] {
        h.get_by_label(&format!("Show the labels of {one}")).click();
        h.run_steps(3);
        assert!(h.query_by_label(&format!("Label of {one}")).is_some(), "{one}");
        assert_eq!(h.query_all_by_label_contains(&format!(" in {one}")).count(), 0, "{one}");
        h.get_by_label(&format!("Hide the labels of {one}")).click();
        h.run_steps(3);
    }
    let legend = h.state().layout.selected.unwrap();
    h.state_mut()
        .run("layout.update", json!({"element": legend, "classLabels": {"Countries": {classes[0].clone(): "Renamed here"}}}))
        .unwrap();
    h.run_steps(2);
    h.get_by_label("Show the labels of Countries").click();
    h.run_steps(3);
    assert_eq!(box_text(&h, "Label of Countries"), "");
    assert_eq!(box_text(&h, &class_box(&classes[0])), "Renamed here");
    assert_eq!(box_text(&h, &class_box(&classes[1])), "", "the label the layer shows for it as its hint");
    let rows: Vec<f32> = classes.iter().map(|c| h.get_by_label(&class_box(c)).rect().min.y).collect();
    assert!(rows.windows(2).all(|w| w[0] < w[1]), "in the legend's order: {classes:?}");
    let way = if h.query_by_label("Move Countries up").is_some_and(|n| !egui_kittest::kittest::NodeT::accesskit_node(&n).is_disabled()) {
        "up"
    } else {
        "down"
    };
    h.get_by_label(&format!("Move Countries {way}")).click();
    h.run_steps(3);
    assert!(h.query_by_label("Hide the labels of Countries").is_some(), "still expanded in its new place");
    assert_eq!(box_text(&h, &class_box(&classes[0])), "Renamed here");
    h.get_by_label("Hide the labels of Countries").click();
    h.run_steps(3);
    assert!(h.query_by_label("Label of Countries").is_none());
}

/// Each class of a legend's layer has a box beside its label, ticked while the legend lists the
/// class: unticking leaves it out and ticking lists it again, one undo step each (#3735).
#[test]
fn a_legends_class_box_leaves_the_class_out() {
    use egui::accesskit::{Role, Toggled};
    use egui_kittest::kittest::{NodeT, Queryable};
    let (mut h, li, legend) = countries_open(0, json!({}));
    let countries = h.state().session.map().layers.iter().find(|l| l.name == "Countries").unwrap();
    let classes = rustgis_engine::render::layout::class_row_labels(countries);
    let hidden = |h: &egui_kittest::Harness<'_, RustGisApp>| {
        let kind = serde_json::to_value(&h.state().session.project.layouts[li].element(legend).unwrap().kind).unwrap();
        kind["Legend"]["hidden_classes"]["Countries"].clone()
    };
    let tick = |c: &str| format!("List {c} of Countries");
    let ticked = |h: &egui_kittest::Harness<'_, RustGisApp>, c: &str| {
        h.get_by_role_and_label(Role::CheckBox, &tick(c)).accesskit_node().toggled() == Some(Toggled::True)
    };
    assert!(classes.iter().all(|c| ticked(&h, c)), "every class listed at first");
    let depth = h.state().session.undo_depth();
    // Saved in order, whichever goes first.
    let mut both = vec![classes[0].clone(), classes[1].clone()];
    both.sort();
    for (c, left_out) in [(&classes[1], json!([classes[1]])), (&classes[0], json!(both)), (&classes[1], json!([classes[0]]))] {
        h.get_by_role_and_label(Role::CheckBox, &tick(c)).click();
        h.run_steps(3);
        assert_eq!(hidden(&h), left_out, "{c}");
    }
    assert_eq!(h.state().session.undo_depth(), depth + 3);
    assert!(!ticked(&h, &classes[0]) && ticked(&h, &classes[1]));
}

/// Each class of a legend's layer has a patch colour button beside its label (#3735); with a patch
/// of its own, Reset beside it gives the class its symbol again, one undo step.
#[test]
fn a_legends_class_has_a_patch_colour_and_a_reset() {
    use egui_kittest::kittest::Queryable;
    let (mut h, li, legend) = countries_open(0, json!({}));
    let countries = h.state().session.map().layers.iter().find(|l| l.name == "Countries").unwrap();
    let classes = rustgis_engine::render::layout::class_row_labels(countries);
    let patches = |h: &egui_kittest::Harness<'_, RustGisApp>| {
        let kind = serde_json::to_value(&h.state().session.project.layouts[li].element(legend).unwrap().kind).unwrap();
        kind["Legend"]["patches"].clone()
    };
    for c in &classes {
        assert!(h.query_by_label(&format!("Patch colour of {c} in Countries")).is_some(), "{c}");
    }
    let reset = format!("Reset the patch of {}", classes[0]);
    assert!(h.query_by_label(&reset).is_none(), "no reset without a patch");
    h.state_mut()
        .run("layout.update", json!({"element": legend, "patches": {"Countries": {classes[0].clone(): {"fill": "#8C8C8C"}}}}))
        .unwrap();
    h.run_steps(3);
    let depth = h.state().session.undo_depth();
    h.get_by_label(&reset).click();
    h.run_steps(3);
    assert_eq!(patches(&h), serde_json::Value::Null);
    assert_eq!(h.state().session.undo_depth(), depth + 1);
    assert!(h.query_by_label(&reset).is_none());
    // Size-by rows also get a patch colour button (#3735).
    {
        let cities = h.state_mut().session.map_mut().layers.iter_mut().find(|l| l.name == "Cities").unwrap();
        let field = cities
            .dataset
            .fields
            .iter()
            .find(|f| matches!(f.ty, rustgis_engine::data::FieldType::Double | rustgis_engine::data::FieldType::Integer))
            .unwrap()
            .name
            .clone();
        cities.size_by = Some(rustgis_engine::map::symbol_by::SizeBy {
            field,
            min: 0.0,
            max: 100.0,
            min_size: 4.0,
            max_size: 16.0,
            scaling: Default::default(),
            legend_values: Vec::new(),
        });
    }
    h.run_steps(2);
    h.get_by_label("Show the labels of Cities").click();
    h.run_steps(3);
    let cities = h.state().session.map().layers.iter().find(|l| l.name == "Cities").unwrap();
    let sized = rustgis_engine::render::layout::class_row_labels(cities);
    assert!(!sized.is_empty(), "expected size-by rows");
    for c in &sized {
        assert!(h.query_by_label(&format!("Patch colour of {c} in Cities")).is_some(), "{c}");
    }
}

/// The colour bar of a heat map (#5082) or bins takes no patch, but a layer of the same name not
/// drawn as one keeps its patch buttons, though the other comes first.
#[test]
fn a_heat_map_or_bins_leave_their_namesake_its_patch_buttons() {
    use rustgis_engine::map::effects::{Aggregation, HeatMap};
    let bins = Aggregation::bins(true, 24.0);
    leaves_its_namesake_its_patch_buttons(Aggregation { heat: Some(HeatMap::default()), ..bins.clone() });
    leaves_its_namesake_its_patch_buttons(bins);
}

fn leaves_its_namesake_its_patch_buttons(aggregation: rustgis_engine::map::effects::Aggregation) {
    use egui_kittest::kittest::Queryable;
    let (mut h, _, _) = legend_tree(0, json!({}));
    let layers = &mut h.state_mut().session.map_mut().layers;
    assert_eq!(layers[0].name, "Cities");
    layers[0].aggregation = Some(aggregation);
    h.run_steps(2);
    h.get_by_label("Show the labels of Cities").click();
    h.run_steps(5);
    assert!(h.query_by_label("Patch colour of Cities").is_none(), "a colour bar alone has none");
    let countries = h.state_mut().session.map_mut().layers.iter_mut().find(|l| l.name == "Countries").unwrap();
    countries.name = "Cities".into();
    let classes = rustgis_engine::render::layout::class_row_labels(countries);
    h.run_steps(5);
    assert!(!classes.is_empty());
    for c in &classes {
        assert!(h.query_by_label(&format!("Patch colour of {c} in Cities")).is_some(), "{c}");
    }
}

/// What the box labelled `label` holds.
fn box_text(h: &egui_kittest::Harness<'_, RustGisApp>, label: &str) -> String {
    use egui_kittest::kittest::Queryable;
    h.get_by_label(label).value().unwrap_or_default()
}

/// Focuses the box labelled `label` and types `text` in place of what it holds, without leaving it.
fn type_label(h: &mut egui_kittest::Harness<'_, RustGisApp>, label: &str, text: &str) {
    use egui_kittest::kittest::Queryable;
    h.get_by_label(label).focus();
    h.run_steps(2);
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.key_press(Key::Backspace);
    h.run_steps(2);
    h.get_by_label(label).type_text(text);
    h.run_steps(3);
}

fn leave_box(h: &mut egui_kittest::Harness<'_, RustGisApp>) {
    h.key_press(Key::Enter);
    h.run_steps(3);
}

/// A legend's own texts, for layers and for Countries' classes.
fn legend_texts(app: &RustGisApp, li: usize, legend: u32) -> (serde_json::Value, serde_json::Value) {
    let kind = serde_json::to_value(&app.session.project.layouts[li].element(legend).unwrap().kind).unwrap();
    (kind["Legend"]["labels"].clone(), kind["Legend"]["class_labels"]["Countries"].clone())
}

/// A legend with Countries' labels open.
fn countries_open(extra: u32, params: serde_json::Value) -> (egui_kittest::Harness<'static, RustGisApp>, usize, u32) {
    use egui_kittest::kittest::Queryable;
    let (mut h, li, legend) = legend_tree(extra, params);
    h.get_by_label("Show the labels of Countries").click();
    h.run_steps(5);
    (h, li, legend)
}

/// Leaving a layer's or a class's box sets the legend's own text in one undo step; emptied, it
/// shows the original again; unchanged, it sends nothing (#3436).
#[test]
fn a_legends_labels_are_set_in_its_boxes() {
    use egui_kittest::kittest::Queryable;
    for (label, shown) in [("Label of Countries", "Países"), ("Label of Africa in Countries", "África")] {
        let (mut h, li, legend) = countries_open(0, json!({"layerOrder": ["Countries"]}));
        let before = legend_texts(h.state(), li, legend);
        let (depth, symbology) = (h.state().session.undo_depth(), format!("{:?}", h.state().session.map().layers[0].renderer));
        h.get_by_label(label).focus();
        h.run_steps(2);
        leave_box(&mut h);
        assert_eq!(h.state().session.undo_depth(), depth, "{label}: unchanged");
        type_label(&mut h, label, "   ");
        leave_box(&mut h);
        assert_eq!(h.state().session.undo_depth(), depth, "{label}: blank over none");
        assert_eq!(box_text(&h, label), "", "{label}");

        type_label(&mut h, label, shown);
        assert_eq!(h.state().session.undo_depth(), depth, "{label}: nothing while typing");
        leave_box(&mut h);
        assert_eq!(h.state().session.undo_depth(), depth + 1, "{label}");
        assert_eq!(box_text(&h, label), shown);
        let (layers, classes) = legend_texts(h.state(), li, legend);
        if label == "Label of Countries" {
            assert_eq!(layers, json!({"Countries": shown}));
            let row = format!("{shown} (Countries)");
            assert!(h.query_by_role_and_label(egui::accesskit::Role::CheckBox, &row).is_some(), "the row shows it");
        } else {
            assert_eq!(classes, json!({"Africa": shown}));
        }
        assert_eq!(format!("{:?}", h.state().session.map().layers[0].renderer), symbology, "the layer is left as it was");

        h.state_mut().run("edit.undo", json!({})).unwrap();
        h.run_steps(3);
        assert_eq!(box_text(&h, label), "", "{label}: undone");
        assert_eq!(legend_texts(h.state(), li, legend), before);
        h.state_mut().run("edit.redo", json!({})).unwrap();
        h.run_steps(3);
        for emptied in ["", "  "] {
            type_label(&mut h, label, emptied);
            leave_box(&mut h);
            assert_eq!(legend_texts(h.state(), li, legend), before, "{label} {emptied:?}");
            assert_eq!(box_text(&h, label), "");
            h.state_mut().run("edit.undo", json!({})).unwrap();
            h.run_steps(3);
            assert_eq!(box_text(&h, label), shown);
        }
    }
}

/// Text typed into a label box is saved when the box stops being shown before it loses focus:
/// another element picked, the pane closed, its row closed or filtered out, a command that draws
/// the page first (#3436).
#[test]
fn a_legends_typed_label_is_saved_when_its_box_goes() {
    use egui_kittest::kittest::Queryable;
    for exit in ["element", "pane", "row", "filter", "section", "command"] {
        for label in ["Label of Countries", "Label of Africa in Countries"] {
            let (mut h, li, legend) = countries_open(8, json!({"layerOrder": ["Countries"]}));
            let depth = h.state().session.undo_depth();
            type_label(&mut h, label, "Typed");
            match exit {
                "element" => h.state_mut().layout.selected = None,
                "pane" => h.state_mut().ui.right = None,
                "row" => h.get_by_label("Hide the labels of Countries").click(),
                "filter" => type_layer_filter(&mut h, "rivers"),
                "section" => h.get_by_label("Layers").click(),
                _ => super::commit_drafts(h.state_mut()),
            }
            h.run_steps(10);
            let (layers, classes) = legend_texts(h.state(), li, legend);
            let saved = if label == "Label of Countries" { &layers["Countries"] } else { &classes["Africa"] };
            assert_eq!(saved, "Typed", "{exit}: {label}");
            assert_eq!(h.state().session.undo_depth(), depth + 1, "{exit}: {label}");
            // A box still focused after a command goes on being typed into.
            assert!(exit == "command" || h.state().layout.typing.is_empty(), "{exit}: {label}");
        }
    }
}

/// A label the command refuses, too long or one too many, stays in its box to be corrected (#3436).
#[test]
fn a_legends_refused_label_stays_in_its_box() {
    use rustgis_engine::map::layout::{MAX_LEGEND_LABEL_CHARS, MAX_LEGEND_LABELS};
    let (mut h, li, legend) = countries_open(0, json!({"layerOrder": ["Countries"]}));
    let long = "a".repeat(MAX_LEGEND_LABEL_CHARS + 1);
    for label in ["Label of Countries", "Label of Africa in Countries"] {
        let (before, mark) = (legend_texts(h.state(), li, legend), h.state().session.notice_mark());
        let depth = h.state().session.undo_depth();
        type_label(&mut h, label, &long);
        leave_box(&mut h);
        assert_eq!(legend_texts(h.state(), li, legend), before, "{label}: refused, never cut");
        assert_eq!(box_text(&h, label), long, "{label}: kept to be corrected");
        assert_eq!(h.state().session.undo_depth(), depth, "{label}");
        assert_eq!(h.state().session.notices_since(mark).iter().filter(|n| n.error).count(), 1, "{label}");
    }
    type_label(&mut h, "Label of Countries", &long[1..]);
    leave_box(&mut h);
    assert_eq!(legend_texts(h.state(), li, legend).0, json!({"Countries": &long[1..]}));
    // A legend with all the labels it keeps refuses another layer's.
    let element = h.state_mut().session.project.layouts[li].element_mut(legend).unwrap();
    let ElementKind::Legend { labels, .. } = &mut element.kind else { panic!("a legend") };
    *labels = (0..MAX_LEGEND_LABELS).map(|i| (format!("gone {i}"), "x".to_string())).collect();
    // A command, so the view reads the layout again.
    h.state_mut().run("layout.update", json!({"element": legend, "subtitle": "Full"})).unwrap();
    h.run_steps(3);
    assert_eq!(box_text(&h, "Label of Countries"), "");
    let (depth, mark) = (h.state().session.undo_depth(), h.state().session.notice_mark());
    type_label(&mut h, "Label of Countries", "One more");
    leave_box(&mut h);
    assert_eq!(h.state().session.undo_depth(), depth);
    assert_eq!(h.state().session.notices_since(mark).iter().filter(|n| n.error).count(), 1);
    assert_eq!(box_text(&h, "Label of Countries"), "One more", "kept to be corrected");
}

/// A refused label stays to be corrected when its box is hidden while its legend stays shown, and
/// is said once; a value set meanwhile takes its place (#3436).
#[test]
fn a_legends_refused_label_outlives_its_hidden_box() {
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::map::layout::MAX_LEGEND_LABEL_CHARS;
    let long = "a".repeat(MAX_LEGEND_LABEL_CHARS + 1);
    // Hidden with the text still being typed, or once it is refused.
    for refused_first in [false, true] {
        for exit in ["row", "filter", "section"] {
            for label in ["Label of Countries", "Label of Africa in Countries"] {
                let case = format!("{exit}, {label}, refused first: {refused_first}");
                let (mut h, li, legend) = countries_open(8, json!({"layerOrder": ["Countries"]}));
                let before = legend_texts(h.state(), li, legend);
                let (depth, mark) = (h.state().session.undo_depth(), h.state().session.notice_mark());
                type_label(&mut h, label, &long);
                if refused_first {
                    leave_box(&mut h);
                }
                for shown in [false, true] {
                    match exit {
                        "row" if shown => h.get_by_label("Show the labels of Countries").click(),
                        "row" => h.get_by_label("Hide the labels of Countries").click(),
                        "filter" => type_layer_filter(&mut h, if shown { "" } else { "rivers" }),
                        _ => h.get_by_label("Layers").click(),
                    }
                    h.run_steps(10);
                }
                assert_eq!(box_text(&h, label), long, "{case}");
                assert_eq!(legend_texts(h.state(), li, legend), before, "{case}");
                assert_eq!(h.state().session.undo_depth(), depth, "{case}");
                assert_eq!(h.state().session.notices_since(mark).iter().filter(|n| n.error).count(), 1, "{case}");
            }
        }
    }
    let (mut h, li, legend) = countries_open(0, json!({"layerOrder": ["Countries"]}));
    type_label(&mut h, "Label of Countries", &long);
    h.get_by_label("Hide the labels of Countries").click();
    h.run_steps(5);
    h.state_mut().run("layout.update", json!({"layout": li, "element": legend, "labels": {"Countries": "Elsewhere"}})).unwrap();
    h.get_by_label("Show the labels of Countries").click();
    h.run_steps(5);
    assert_eq!(box_text(&h, "Label of Countries"), "Elsewhere");
}

/// A label the command takes leaves nothing kept, its box shown or hidden: undone, the box shows
/// the legend's text again, and the same text can be set again (#3436).
#[test]
fn a_legends_accepted_label_is_not_kept() {
    use egui_kittest::kittest::Queryable;
    // Left in its box, or saved as its row closes.
    for hidden_first in [false, true] {
        for label in ["Label of Countries", "Label of Africa in Countries"] {
            let case = format!("{label}, hidden first: {hidden_first}");
            let (mut h, li, legend) = countries_open(0, json!({"layerOrder": ["Countries"]}));
            let before = legend_texts(h.state(), li, legend);
            type_label(&mut h, label, "Typed");
            if !hidden_first {
                leave_box(&mut h);
            }
            h.get_by_label("Hide the labels of Countries").click();
            h.run_steps(5);
            let set = legend_texts(h.state(), li, legend);
            assert_ne!(set, before, "{case}");
            assert!(h.state().layout.sent.is_empty(), "{case}");
            h.state_mut().run("edit.undo", json!({})).unwrap();
            h.get_by_label("Show the labels of Countries").click();
            h.run_steps(5);
            assert_eq!(box_text(&h, label), "", "{case}");
            type_label(&mut h, label, "Typed");
            leave_box(&mut h);
            assert_eq!(legend_texts(h.state(), li, legend), set, "{case}");
        }
    }
}

/// A row with the legend's own text still names its layer, so two given one text tell apart, and a
/// class box names its class beside it, empty, being typed, refused or filled (#3436).
#[test]
fn a_legends_own_texts_still_say_what_they_rename() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    let (h, ..) = countries_open(
        0,
        json!({"layerOrder": ["Countries"], "labels": {"Rivers": "Water", "Lakes": "Water", "Cities": "Cities"},
               "classLabels": {"Countries": {"Africa": "Asia"}}}),
    );
    for row in ["Water (Rivers)", "Water (Lakes)", "Countries", "Cities"] {
        assert!(h.query_by_role_and_label(Role::CheckBox, row).is_some(), "{row}");
    }
    let mut h = h;
    let long = "a".repeat(rustgis_engine::map::layout::MAX_LEGEND_LABEL_CHARS + 1);
    let beside = |h: &egui_kittest::Harness<'_, RustGisApp>, class: &str| {
        let name = h.get_by_label(class).rect();
        let held = h.get_by_label(&format!("Label of {class} in Countries")).rect();
        assert!(name.max.x <= held.min.x && (name.center().y - held.center().y).abs() < 4.0, "{class}: {name:?} {held:?}");
        held
    };
    // Filled, and empty.
    let filled = beside(&h, "Africa");
    let empty = beside(&h, "Europe");
    // The boxes line up under the layer's, whatever their classes' names measure.
    assert_eq!(filled.min.x, empty.min.x);
    assert_eq!(h.get_by_label("Label of Countries").rect().min.x, empty.min.x);
    // Being typed, the box stays where it was; refused, it still says its class.
    type_label(&mut h, "Label of Europe in Countries", &long);
    assert_eq!(beside(&h, "Europe").min.x, empty.min.x);
    leave_box(&mut h);
    beside(&h, "Europe");
    assert_eq!(box_text(&h, "Label of Europe in Countries"), long);
}

/// The filter finds a layer by the legend's own text for it as by its name (#3436).
#[test]
fn a_legends_layer_filter_finds_its_own_text() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    let (mut h, li, legend) = legend_tree(8, json!({"labels": {"Rivers": "Waterways"}, "layerOrder": ["Rivers"]}));
    for typed in ["waterw", "river"] {
        type_layer_filter(&mut h, typed);
        assert!(h.query_by_role_and_label(Role::CheckBox, "Waterways (Rivers)").is_some(), "{typed}");
        assert!(h.query_by_role_and_label(Role::CheckBox, "Cities").is_none(), "{typed}");
    }
    // Its own text or its name, not the two as the row shows them.
    type_layer_filter(&mut h, "(riv");
    assert!(h.query_by_label("No layers match your search.").is_some());
    type_layer_filter(&mut h, "river");
    // The layer keeps its name for every legend and command, so its box sets `labels` under it.
    h.get_by_label("Show the labels of Rivers").click();
    h.run_steps(3);
    type_label(&mut h, "Label of Rivers", "Streams");
    leave_box(&mut h);
    assert_eq!(legend_texts(h.state(), li, legend).0, json!({"Rivers": "Streams"}));
}

/// A hundred layers scroll in a box of their own, so what follows the list stays near (#3306).
#[test]
fn a_hundred_layers_scroll_in_the_legends_section() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    let (mut h, ..) = legend_tree(100, json!({"layerOrder": ["Extra 000"]}));
    let top = layer_filter(&h).unwrap().rect().max.y;
    let below = h.get_by_label("Reset").rect().min.y;
    assert!(below - top < 360.0, "{top} {below}");
    layer_filter(&h).unwrap().focus();
    h.run_steps(2);
    layer_filter(&h).unwrap().type_text("extra 099");
    h.run_steps(3);
    assert!(h.query_by_role_and_label(Role::CheckBox, "Extra 099").is_some());
    assert!(h.query_by_role_and_label(Role::CheckBox, "Extra 000").is_none());
    // Short again, the list has no box, and the text typed before hides nothing.
    h.state_mut().session.map_mut().layers.retain(|l| !l.name.starts_with("Extra"));
    h.run_steps(3);
    assert!(layer_filter(&h).is_none());
    assert!(h.query_by_role_and_label(Role::CheckBox, "Rivers").is_some());
}

/// A filter typed and classes opened in one layout's legend leave another layout's alone (#3306).
#[test]
fn a_legends_layer_filter_is_its_layouts_own() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    let (mut h, _, legend) = legend_tree(8, json!({"layerOrder": ["Rivers", "Countries"]}));
    h.get_by_label("Show the labels of Countries").click();
    h.run_steps(3);
    layer_filter(&h).unwrap().focus();
    h.run_steps(2);
    layer_filter(&h).unwrap().type_text("riv");
    h.run_steps(3);
    assert!(h.query_by_role_and_label(Role::CheckBox, "Lakes").is_none());
    h.state_mut().run("layout.new", json!({"name": "Other"})).unwrap();
    let li = h.state().session.active_layout.unwrap();
    let other = h.state().session.project.layouts[li].elements.iter().find(|e| matches!(e.kind, ElementKind::Legend { .. })).unwrap().id;
    assert_eq!(other, legend, "the same element id in both");
    h.state_mut().run("layout.update", json!({"element": other, "layerOrder": ["Rivers", "Countries"]})).unwrap();
    h.state_mut().layout.selected = Some(other);
    h.run_steps(10);
    assert!(h.query_by_role_and_label(Role::CheckBox, "Lakes").is_some());
    assert!(h.query_by_label("Show the labels of Countries").is_some(), "and its labels closed");
}

/// The filter finds a name in any case, a Greek sigma too, whose lower case depends on its place
/// (#3306).
#[test]
fn a_legends_layer_filter_folds_a_final_sigma() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    let (mut h, ..) = legend_tree(8, json!({"layerOrder": ["Rivers"]}));
    h.state_mut().run("layer.rename", json!({"layer": "Lakes", "name": "ΟΔΟΣ"})).unwrap();
    for typed in ["Σ", "οδος", "οδοσ"] {
        layer_filter(&h).unwrap().focus();
        h.run_steps(2);
        h.key_press_modifiers(Modifiers::COMMAND, Key::A);
        h.key_press(Key::Backspace);
        h.run_steps(2);
        layer_filter(&h).unwrap().type_text(typed);
        h.run_steps(3);
        assert!(h.query_by_role_and_label(Role::CheckBox, "ΟΔΟΣ").is_some(), "{typed}");
        assert!(h.query_by_role_and_label(Role::CheckBox, "Rivers").is_none(), "{typed}");
    }
}

/// A legend's Subtitle in the Format pane writes it, follows the project and removes it, one
/// undo step each (#3324).
#[test]
fn a_legends_subtitle_is_set_in_the_format_pane() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    let (mut h, li, legend) = legend_tree(0, json!({"layerOrder": ["Rivers"]}));
    let saved = |h: &egui_kittest::Harness<'_, RustGisApp>| match &h.state().session.project.layouts[li].element(legend).unwrap().kind {
        k @ ElementKind::Legend { .. } => serde_json::to_value(k).unwrap()["Legend"]["subtitle"].as_str().unwrap_or("").to_string(),
        _ => panic!("a legend"),
    };
    let depth = h.state().session.undo_depth();
    h.get_by_role_and_label(Role::TextInput, "Subtitle").focus();
    h.run_steps(2);
    h.get_by_role_and_label(Role::TextInput, "Subtitle").type_text("By region");
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert_eq!(saved(&h), "By region");
    assert_eq!(h.state().session.undo_depth(), depth + 1);
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.run_steps(3);
    assert_eq!(saved(&h), "");
    assert_eq!(h.get_by_role_and_label(Role::TextInput, "Subtitle").value().unwrap_or_default(), "");
}

/// A legend's Fit and Layer names in the Format pane: shown at their defaults on opening and
/// sending nothing then, each change one undo step, picking the current fit none, and a column
/// count past six set at six.
#[test]
fn a_legends_fit_and_layer_names_are_one_undo_step_each() {
    use egui::accesskit::{Action, ActionData, ActionRequest, Role, Toggled};
    use egui_kittest::kittest::{NodeT, Queryable};
    use rustgis_engine::map::layout::{ElementKind, LayerNames, LegendFit};
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Key", "template": "map"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let legend = app.session.project.layouts[li].elements.iter().find(|e| matches!(e.kind, ElementKind::Legend { .. })).unwrap().id;
    app.layout.selected = Some(legend);
    let set = |app: &RustGisApp| match &app.session.project.layouts[li].element(legend).unwrap().kind {
        ElementKind::Legend { fit, show_layer_names, columns, .. } => (*fit, *show_layer_names, *columns),
        other => panic!("{other:?}"),
    };
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    let depth = h.state().session.undo_depth();
    h.run_steps(3);
    // Opening the pane sends nothing, and shows a plain legend's defaults.
    assert_eq!(h.state().session.undo_depth(), depth, "opening the pane changed nothing");
    assert_eq!(set(h.state()), (LegendFit::Manual, LayerNames::Shown, 1));
    let shown_fit = |h: &egui_kittest::Harness<'_, RustGisApp>| h.get_by_role_and_label(Role::ComboBox, "Fit").value();
    let names_ticked =
        |h: &egui_kittest::Harness<'_, RustGisApp>| h.get_by_role_and_label(Role::CheckBox, "Layer names").accesskit_node().toggled();
    assert_eq!(shown_fit(&h).as_deref(), Some("Manual"));
    assert_eq!(names_ticked(&h), Some(Toggled::True));
    let pick = |h: &mut egui_kittest::Harness<'_, RustGisApp>, item: &str| {
        h.get_by_role_and_label(Role::ComboBox, "Fit").click();
        h.run_steps(2);
        h.get_by_label(item).click();
        h.run_steps(3);
    };
    pick(&mut h, "Manual");
    assert_eq!(h.state().session.undo_depth(), depth, "the fit already set is no step");
    pick(&mut h, "Shrink the text");
    assert_eq!(set(h.state()).0, LegendFit::AdjustSize);
    assert_eq!(h.state().session.undo_depth(), depth + 1, "one step");
    assert_eq!(shown_fit(&h).as_deref(), Some("Shrink the text"));
    pick(&mut h, "Add columns");
    assert_eq!(set(h.state()).0, LegendFit::AdjustColumns);
    assert_eq!(h.state().session.undo_depth(), depth + 2);
    assert_eq!(shown_fit(&h).as_deref(), Some("Add columns"));
    // Manual again, picked while another fit is set: a change, so one step.
    pick(&mut h, "Manual");
    assert_eq!(set(h.state()).0, LegendFit::Manual);
    assert_eq!(h.state().session.undo_depth(), depth + 3);
    assert_eq!(shown_fit(&h).as_deref(), Some("Manual"));
    pick(&mut h, "Add columns, then shrink the text");
    assert_eq!(set(h.state()).0, LegendFit::AdjustColumnsAndSize);
    assert_eq!(h.state().session.undo_depth(), depth + 4);
    assert_eq!(shown_fit(&h).as_deref(), Some("Add columns, then shrink the text"));
    h.get_by_role_and_label(Role::CheckBox, "Layer names").click();
    h.run_steps(3);
    assert_eq!(set(h.state()).1, LayerNames::Hidden);
    assert_eq!(h.state().session.undo_depth(), depth + 5);
    assert_eq!(names_ticked(&h), Some(Toggled::False));
    // Past the most columns, set as assistive technology does: kept at six, in one step.
    let (node, tree) = h.get_by_role_and_label(Role::SpinButton, "Columns").accesskit_node().locate();
    h.event(egui::Event::AccessKitActionRequest(ActionRequest {
        action: Action::SetValue,
        target_tree: tree,
        target_node: node,
        data: Some(ActionData::NumericValue(9.0)),
    }));
    h.run_steps(3);
    assert_eq!(set(h.state()), (LegendFit::AdjustColumnsAndSize, LayerNames::Hidden, 6));
    assert_eq!(h.state().session.undo_depth(), depth + 6);
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(set(h.state()), (LegendFit::AdjustColumnsAndSize, LayerNames::Hidden, 1), "one step undoes the columns alone");
}

/// A legend's Sizes in the Format pane: the value the legend has, set by a command or read from a
/// file, shown without sending anything, each change one undo step and picking the current one none.
#[test]
fn a_legends_sizes_are_picked_in_the_format_pane() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::map::layout::{ElementKind, LegendSizes};
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Key", "template": "map"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let legend = app.session.project.layouts[li].elements.iter().find(|e| matches!(e.kind, ElementKind::Legend { .. })).unwrap().id;
    app.run("layout.update", json!({"element": legend, "sizes": "nested"})).unwrap();
    app.layout.selected = Some(legend);
    let set = |app: &RustGisApp| match &app.session.project.layouts[li].element(legend).unwrap().kind {
        ElementKind::Legend { sizes, .. } => *sizes,
        other => panic!("{other:?}"),
    };
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    let depth = h.state().session.undo_depth();
    h.run_steps(3);
    let shown = |h: &egui_kittest::Harness<'_, RustGisApp>| h.get_by_role_and_label(Role::ComboBox, "Sizes").value();
    assert_eq!(h.state().session.undo_depth(), depth, "opening the pane changed nothing");
    assert_eq!(shown(&h).as_deref(), Some("Nested on one base"));
    let pick = |h: &mut egui_kittest::Harness<'_, RustGisApp>, item: &str| {
        h.get_by_role_and_label(Role::ComboBox, "Sizes").click();
        h.run_steps(2);
        // The item, not the combo box showing the same words.
        h.get_by_role_and_label(Role::Button, item).click();
        h.run_steps(3);
    };
    pick(&mut h, "Nested on one base");
    assert_eq!(h.state().session.undo_depth(), depth, "the sizes already set are no step");
    pick(&mut h, "One row each");
    assert_eq!(set(h.state()), LegendSizes::Rows);
    assert_eq!(h.state().session.undo_depth(), depth + 1, "one step");
    assert_eq!(shown(&h).as_deref(), Some("One row each"));
    pick(&mut h, "One row each");
    assert_eq!(h.state().session.undo_depth(), depth + 1);
    pick(&mut h, "Nested on one base");
    assert_eq!(set(h.state()), LegendSizes::Nested);
    assert_eq!(h.state().session.undo_depth(), depth + 2);
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.run_steps(3);
    assert_eq!(set(h.state()), LegendSizes::Rows);
    assert_eq!(shown(&h).as_deref(), Some("One row each"));
    // A file's value that is not a name shows as the default, and picking the default sends nothing.
    for e in &mut h.state_mut().session.project.layouts[li].elements {
        if let ElementKind::Legend { sizes, .. } = &mut e.kind {
            *sizes = LegendSizes::Invalid;
        }
    }
    let depth = h.state().session.undo_depth();
    h.run_steps(3);
    assert_eq!(shown(&h).as_deref(), Some("One row each"));
    pick(&mut h, "One row each");
    assert_eq!(h.state().session.undo_depth(), depth);
    assert_eq!(set(h.state()), LegendSizes::Invalid);
}

/// The layout view with the Format pane beside it, as the app draws them: after following
/// what agents ran (`RustGisApp::logic`), and saving drafts at the end.
fn with_format(app: &mut RustGisApp, ui: &mut egui::Ui) {
    super::follow_project(app);
    let t = crate::theme::Tokens::get(ui.ctx());
    if app.ui.right == Some(crate::RightPane::Format) {
        egui::Panel::right("format_pane").exact_size(320.0).show(ui, |ui| super::format(app, ui, &t));
    }
    super::show(app, ui);
    super::save_drafts(app);
}

/// The grid's Type picked in the Format pane goes through `layout.update`, so the step a type
/// change clears is said with its loss code, once (#4067).
#[test]
fn the_format_panes_grid_type_says_the_step_it_cleared() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::data::loss::LossCode;
    use rustgis_engine::map::layout::{ElementKind, GridKind};
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Hike"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let frame = app.session.project.layouts[li].elements.iter().find(|e| e.kind.code() == "mapFrame").unwrap().id;
    app.run("layout.addElement", json!({"kind": "grid", "step": 10})).unwrap();
    app.run("ui.pane.format", json!({})).unwrap();
    app.layout.selected = Some(frame);
    let mark = app.session.notice_mark();
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 1400.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(3);
    h.get_by_role_and_label(Role::ComboBox, "Type").click();
    h.run_steps(2);
    h.get_by_label("Measured grid").click();
    h.run_steps(3);
    let kind = &h.state().session.project.layouts[li].element(frame).unwrap().kind;
    assert!(matches!(kind, ElementKind::MapFrame { grid: Some(g), .. } if g.kind == GridKind::Measured && g.step == 0.0), "{kind:?}");
    let said: Vec<_> = h
        .state()
        .session
        .notices_since(mark)
        .iter()
        .filter(|n| n.loss() == Some(LossCode::ChangedGridTypeStep))
        .map(|n| n.text.clone())
        .collect();
    assert!(said.len() == 1 && said[0].contains("step of 10\u{b0}"), "{said:?}");
}

/// A frame's grid in the Format pane: a graticule's degree rows, or a measured grid's
/// coordinate system (typed, set once left), short labels and MGRS labels.
#[test]
fn a_measured_grid_is_set_in_the_format_pane() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::map::layout::ElementKind;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Hike"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let frame = app.session.project.layouts[li].elements.iter().find(|e| e.kind.code() == "mapFrame").unwrap().id;
    app.run("layout.addElement", json!({"kind": "grid"})).unwrap();
    app.run("ui.pane.format", json!({})).unwrap();
    app.layout.selected = Some(frame);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 1400.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(3);
    let grid = |h: &egui_kittest::Harness<'_, RustGisApp>| match &h.state().session.project.layouts[li].element(frame).unwrap().kind {
        ElementKind::MapFrame { grid, .. } => grid.clone().unwrap(),
        _ => panic!("not a frame"),
    };
    assert!(h.query_by_label("N/S/E/W").is_some() && h.query_by_label("Coordinate system").is_none(), "a graticule's rows");
    h.state_mut().run("layout.update", json!({"element": frame, "grid": {"type": "measured"}})).unwrap();
    h.run_steps(3);
    assert!(h.query_by_label("N/S/E/W").is_none(), "no degrees for a measured grid");
    assert!(h.query_by_label("Short labels").is_some());
    // A system typed is set once the field is left; until then, the grid's stays.
    h.get_by_role_and_label(Role::TextInput, "Coordinate system").focus();
    h.run_steps(2);
    h.get_by_role_and_label(Role::TextInput, "Coordinate system").type_text("EPSG:2056");
    h.run_steps(2);
    assert_eq!(grid(&h).crs, None, "not while typing");
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(grid(&h).crs.as_deref(), Some("EPSG:2056"));
    h.get_by_label("Short labels").click();
    h.run_steps(2);
    assert!(grid(&h).short);
    // MGRS labels need a WGS 84 UTM zone: refused over LV95, nothing changed; with the map's
    // or the frame's zone they're set, and short labels go, as MGRS's are short already.
    h.get_by_label("MGRS labels").click();
    h.run_steps(2);
    assert!(!grid(&h).mgrs && grid(&h).crs.as_deref() == Some("EPSG:2056"));
    h.state_mut().run("layout.update", json!({"element": frame, "grid": {"crs": ""}})).unwrap();
    h.run_steps(2);
    h.get_by_label("MGRS labels").click();
    h.run_steps(3);
    assert!(grid(&h).mgrs);
    assert!(h.query_by_label("Short labels").is_none());
}

/// The Format pane's grid colour button starts from the stored RGB even when the colour is fully
/// transparent, and raising its opacity keeps that RGB in one undo step (#5297).
#[test]
fn a_transparent_grid_colour_keeps_its_rgb_when_its_alpha_is_raised() {
    use egui::accesskit::{Action, ActionData, ActionRequest, Role};
    use egui_kittest::kittest::{NodeT, Queryable};
    use rustgis_engine::map::Rgba;
    use rustgis_engine::map::layout::ElementKind;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Grid colour", "template": "blank"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let frame = app.run("layout.addFrame", json!({"layout": li, "x": 10, "y": 10, "w": 180, "h": 120})).unwrap()["element"]
        .as_u64()
        .unwrap() as u32;
    app.run("layout.addElement", json!({"layout": li, "kind": "grid", "color": "#33669900"})).unwrap();
    app.run("ui.pane.format", json!({})).unwrap();
    app.layout.selected = Some(frame);
    let before = Rgba::new(0x33, 0x66, 0x99, 0);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 1400.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(3);
    let grid_color = |h: &egui_kittest::Harness<'_, RustGisApp>| match &h.state().session.project.layouts[li].element(frame).unwrap().kind {
        ElementKind::MapFrame { grid: Some(g), .. } => g.color,
        kind => panic!("{kind:?}"),
    };
    assert_eq!(grid_color(&h), before, "showing the control keeps the colour");
    let undo = h.state().session.undo_depth();
    let pane_numbers = h.query_all_by_role(Role::SpinButton).count();
    let wells: Vec<_> = h.query_all_by_role(Role::ColorWell).collect();
    assert_eq!(wells.len(), 1, "the grid's colour");
    assert_eq!(wells[0].value().as_deref(), Some("#33669900"), "the swatch starts from the stored blue");
    wells[0].click();
    h.run_steps(3);
    assert_eq!(grid_color(&h), before, "opening the picker picks nothing");
    assert_eq!(h.state().session.undo_depth(), undo);
    let spins: Vec<_> = h.query_all_by_role(Role::SpinButton).collect();
    assert_eq!(spins.len(), pane_numbers + 4, "RGBA fields");
    let alpha = spins.iter().find(|s| s.value().is_some_and(|v| v.starts_with("A "))).unwrap();
    assert_eq!(alpha.value().as_deref(), Some("A 0.000"), "the stored opacity");
    let (node, tree) = alpha.accesskit_node().locate();
    h.event(egui::Event::AccessKitActionRequest(ActionRequest {
        action: Action::SetValue,
        target_tree: tree,
        target_node: node,
        data: Some(ActionData::NumericValue(1.0)),
    }));
    h.run_steps(3);
    assert_eq!(grid_color(&h), before.with_alpha(255), "raising opacity reveals the stored blue");
    assert_eq!(h.state().session.undo_depth(), undo + 1, "one undo step");
    h.state_mut().run("edit.undo", json!(null)).unwrap();
    assert_eq!(grid_color(&h), before);
}

/// Selecting an element opens the Format pane, a tab like the others (#516). Closing it keeps
/// the selection, and selecting another element brings it back.
#[test]
fn a_selected_element_is_formatted_in_its_pane() {
    use crate::RightPane::{Bookmarks, Format};
    use egui_kittest::kittest::Queryable;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Format"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let ids: Vec<u32> = app.session.project.layouts[li].elements.iter().map(|e| e.id).collect();
    app.run("ui.pane.bookmarks", json!({})).unwrap();
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(2);
    assert_eq!(h.state().ui.right, Some(Bookmarks), "nothing selected, nothing opened");
    h.state_mut().run("ui.pane.format", json!({})).unwrap();
    h.run_steps(2);
    assert!(h.query_by_label("Select an element to format it.").is_some(), "opened by hand: nothing to format");
    h.state_mut().run("ui.pane.format", json!({})).unwrap();
    h.state_mut().layout.selected = ids.first().copied();
    h.run_steps(2);
    assert_eq!((h.state().ui.right, h.state().ui.right_open.clone()), (Some(Format), vec![Bookmarks, Format]), "a tab beside the others");
    assert!(h.query_all_by_label("Name").next().is_some(), "the element's properties");
    // Closed: the selection stays, and the pane doesn't come back by itself.
    h.state_mut().run("ui.pane.format", json!({})).unwrap();
    h.run_steps(2);
    assert_eq!((h.state().ui.right, h.state().layout.selected), (Some(Bookmarks), ids.first().copied()));
    // Another element selected: it is back.
    h.state_mut().layout.selected = ids.get(1).copied();
    h.run_steps(2);
    assert_eq!(h.state().ui.right, Some(Format));
    // A name being typed when the pane closes is kept, the element still selected.
    use egui::accesskit::Role;
    let name = |h: &egui_kittest::Harness<'_, RustGisApp>| h.state().session.project.layouts[li].element(ids[1]).unwrap().name.clone();
    let before = name(&h);
    h.query_all_by_role(Role::TextInput).find(|n| n.value().as_deref() == Some(before.as_str())).unwrap().focus();
    h.run_steps(2);
    h.query_all_by_role(Role::TextInput).find(|n| n.is_focused()).unwrap().type_text("Draft");
    h.run_steps(2);
    assert_eq!(name(&h), before, "still being typed");
    h.state_mut().run("ui.pane.format", json!({})).unwrap();
    h.run_steps(2);
    assert!(name(&h).contains("Draft"), "saved when the pane closed: {}", name(&h));
    assert_eq!(h.state().layout.selected, ids.get(1).copied());
    h.state_mut().run("ui.pane.format", json!({})).unwrap();
    h.run_steps(2);
    // The layout out of sight, under Model Designer or for the map: nothing to edit.
    let hint = |h: &egui_kittest::Harness<'_, RustGisApp>| h.query_by_label("Select an element to format it.").is_some();
    (h.state_mut().mb.open, h.state_mut().mb.active) = (true, true);
    h.run_steps(2);
    assert!(hint(&h), "under Model Designer");
    (h.state_mut().mb.open, h.state_mut().mb.active) = (false, false);
    h.run_steps(2);
    assert!(!hint(&h));
    h.state_mut().run("layout.close", json!({})).unwrap();
    h.run_steps(2);
    assert!(hint(&h), "on the map");
    assert_eq!(h.state().ui.right, Some(Format), "the pane stays, as other panes do");
    // Closed, then the element of the same id selected in another layout: that is another
    // element, so the pane opens for it.
    h.state_mut().run("ui.pane.format", json!({})).unwrap();
    h.state_mut().run("layout.new", json!({"name": "Other"})).unwrap();
    let other = h.state().session.active_layout.unwrap();
    assert!(h.state().session.project.layouts[other].element(ids[1]).is_some(), "the id exists there too");
    h.state_mut().layout.selected = ids.get(1).copied();
    h.run_steps(2);
    assert_eq!(h.state().ui.right, Some(Format));
}

/// Picking Automatic or None for a chart's title drops its own title being typed, so the
/// field losing its focus doesn't bring it back (#2487).
#[test]
fn a_charts_title_mode_drops_the_title_being_typed() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::map::layout::ElementKind;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Charts"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let p = json!({"layout": li, "kind": "chart", "layer": "Cities", "title": "Mine"});
    let id = app.run("layout.addElement", p).unwrap()["element"].as_u64().unwrap() as u32;
    app.layout.selected = Some(id);
    let mut h = egui_kittest::Harness::builder().with_size(vec2(420.0, 1600.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            let layout = app.session.project.layouts[li].clone();
            egui::ScrollArea::vertical().show(ui, |ui| super::properties(app, ui, &layout, li));
        },
        app,
    );
    h.run_steps(2);
    h.query_all_by_role(Role::TextInput).find(|n| n.value().as_deref() == Some("Mine")).unwrap().focus();
    h.run_steps(2);
    h.query_all_by_role(Role::TextInput).find(|n| n.is_focused()).unwrap().type_text(" draft");
    h.run_steps(2);
    assert!(!h.state().layout.typing.is_empty(), "being typed");
    h.get_by_role_and_label(Role::Button, "None").click();
    h.run_steps(3);
    let title = match &h.state().session.project.layouts[li].element(id).unwrap().kind {
        ElementKind::Chart { title, .. } => title.clone(),
        k => panic!("{k:?}"),
    };
    assert_eq!(title.as_deref(), Some(""), "no title, not the one typed");
    assert!(h.state().layout.typing.is_empty());
}

/// The Color by class box colours a chart's bars by its layer's classes, and clears it again
/// (#2487 part 3).
#[test]
fn color_by_class_colours_a_charts_bars() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::map::layout::ElementKind;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Charts"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let p = json!({"layout": li, "kind": "chart", "layer": "Countries", "field": "pop_est", "group": "continent"});
    let id = app.run("layout.addElement", p).unwrap()["element"].as_u64().unwrap() as u32;
    app.layout.selected = Some(id);
    let mut h = egui_kittest::Harness::builder().with_size(vec2(420.0, 1600.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            let layout = app.session.project.layouts[li].clone();
            egui::ScrollArea::vertical().show(ui, |ui| super::properties(app, ui, &layout, li));
        },
        app,
    );
    let classes = |h: &egui_kittest::Harness<RustGisApp>| {
        matches!(h.state().session.project.layouts[li].element(id).map(|e| &e.kind), Some(ElementKind::Chart { classes: true, .. }))
    };
    h.run_steps(2);
    assert!(!classes(&h));
    for on in [true, false] {
        h.get_by_role_and_label(Role::CheckBox, "Color by class").click();
        h.run_steps(2);
        assert_eq!(classes(&h), on);
    }
}

/// A chart is made a range in the Format pane (#5314): grouped, of its groups' least and greatest
/// value, with no statistic to pick; its second field, order by difference, ends' names and scale
/// each have a row, which bars don't show.
#[test]
fn a_range_is_set_in_the_format_pane() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::map::layout::{ChartForm, ChartOrder, ElementKind};
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Charts"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let p = json!({"layout": li, "kind": "chart", "layer": "Countries", "field": "pop_est", "group": "continent"});
    let id = app.run("layout.addElement", p).unwrap()["element"].as_u64().unwrap() as u32;
    app.layout.selected = Some(id);
    let mut h = egui_kittest::Harness::builder().with_size(vec2(420.0, 1600.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            let layout = app.session.project.layouts[li].clone();
            egui::ScrollArea::vertical().show(ui, |ui| super::properties(app, ui, &layout, li));
        },
        app,
    );
    let kind = |h: &egui_kittest::Harness<RustGisApp>| h.state().session.project.layouts[li].element(id).unwrap().kind.clone();
    let pick = |h: &mut egui_kittest::Harness<RustGisApp>, row: &str, item: &str| {
        h.get_by_role_and_label(Role::ComboBox, row).click();
        h.run_steps(2);
        // The open list's, under its row: a later row may show the same text.
        h.get_all_by_role_and_label(Role::Button, item).next().unwrap().click();
        h.run_steps(3);
    };
    h.run_steps(2);
    for row in ["Second field", "First end", "Minimum", "Line color"] {
        assert!(h.query_by_label(row).is_none(), "{row} on bars");
    }
    pick(&mut h, "Form", "Range");
    assert_eq!(kind(&h).chart_form(), Some(ChartForm::Range));
    assert!(kind(&h).chart_title().unwrap().starts_with("Minimum and maximum of pop_est"));
    assert!(h.query_by_label("Statistic").is_none() && h.query_by_label("Line color").is_some());
    pick(&mut h, "Order", "Largest difference first");
    assert!(matches!(kind(&h), ElementKind::Chart { order: ChartOrder::Difference, .. }));
    // Its scale's start is fixed where it is now, below every value.
    let check = |h: &mut egui_kittest::Harness<RustGisApp>, row: &str| {
        h.get_all_by_role_and_label(Role::CheckBox, row).next().unwrap().click();
        h.run_steps(3);
    };
    check(&mut h, "Minimum");
    let look = kind(&h).chart_look().unwrap();
    assert!(look.min.is_some() && look.max.is_none(), "{look:?}");
    // A second field from its list, and grouped, none again.
    let other = kind_field(&h.state().session, "Countries", "pop_est");
    h.state_mut().run("layout.update", json!({"layout": li, "element": id, "field2": other})).unwrap();
    h.run_steps(2);
    assert!(h.query_by_label("Statistic").is_some());
    pick(&mut h, "Second field", "None");
    assert!(matches!(kind(&h), ElementKind::Chart { field2: None, form: ChartForm::Range, .. }));
    // Counting, its bars chart a text; its least and greatest value are of numbers alone.
    for (form, offered) in [("range", false), ("bars", true)] {
        h.state_mut().run("layout.update", json!({"layout": li, "element": id, "statistic": "count", "form": form})).unwrap();
        h.run_steps(2);
        h.get_by_role_and_label(Role::ComboBox, "Field").click();
        h.run_steps(2);
        assert_eq!(h.query_all_by_role_and_label(Role::Button, "region_un").next().is_some(), offered, "{form}");
        h.get_all_by_role_and_label(Role::Button, "pop_est").next().unwrap().click();
        h.run_steps(3);
    }
    // A minimum kept from the range, past the maximum given to its bars since, doesn't refuse it.
    h.state_mut().run("layout.update", json!({"layout": li, "element": id, "min": 10, "max": 5})).unwrap();
    h.run_steps(2);
    pick(&mut h, "Form", "Range");
    let look = kind(&h).chart_look().unwrap();
    assert_eq!((look.form, look.min, look.max), (ChartForm::Range, None, Some(5.0)));
}

/// The first number of `layer` but `field`.
fn kind_field(s: &rustgis_engine::Session, layer: &str, field: &str) -> String {
    let ds = &s.map().layer_by_name(layer).unwrap().dataset;
    ds.fields.iter().find(|f| f.ty.is_numeric() && f.name != field).unwrap().name.clone()
}

/// The Stack by list stacks a grouped chart's bars by another field, and is shown only while
/// the chart groups and sums or counts (#2487 part 3b).
#[test]
fn stack_by_stacks_a_charts_bars() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::map::layout::ElementKind;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Charts"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let p = json!({"layout": li, "kind": "chart", "layer": "Countries", "field": "pop_est", "group": "continent"});
    let id = app.run("layout.addElement", p).unwrap()["element"].as_u64().unwrap() as u32;
    app.layout.selected = Some(id);
    let mut h = egui_kittest::Harness::builder().with_size(vec2(420.0, 1600.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            let layout = app.session.project.layouts[li].clone();
            egui::ScrollArea::vertical().show(ui, |ui| super::properties(app, ui, &layout, li));
        },
        app,
    );
    let stack = |h: &egui_kittest::Harness<RustGisApp>| match h.state().session.project.layouts[li].element(id).map(|e| &e.kind) {
        Some(ElementKind::Chart { stack, .. }) => stack.clone(),
        _ => None,
    };
    h.run_steps(2);
    assert_eq!(stack(&h), None);
    h.get_by_role_and_label(Role::ComboBox, "Stack by").click();
    h.run_steps(2);
    // One near the top of the list: the countries' fields come in their file's order (#4196),
    // and the last is past the list's height.
    h.get_by_label("region_un").click();
    h.run_steps(3);
    assert_eq!(stack(&h).as_deref(), Some("region_un"));
    // Taking a mean lets the stack go, and the row with it.
    h.state_mut().run("layout.update", json!({"layout": li, "element": id, "statistic": "mean"})).unwrap();
    h.run_steps(2);
    assert_eq!(stack(&h), None);
    assert!(h.query_by_label("Stack by").is_none());
}

/// Capture To Clipboard draws the text still being typed into the Format pane.
#[test]
fn a_capture_keeps_the_text_being_typed() {
    let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
    app.run("layout.new", json!({"name": "Typing"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let title = app.session.project.layouts[li].elements.iter().find(|e| e.name == "Title").unwrap().id;
    app.layout.typing.insert((li, title, "text".into()), "Typed".into());
    // The pane drew this field last frame and it still has focus.
    app.layout.drawn = Some((li, title));
    app.run("ui.captureLayout", json!(null)).unwrap();
    let text = match &app.session.project.layouts[li].element(title).unwrap().kind {
        super::ElementKind::Text { text, .. } => text.clone(),
        _ => String::new(),
    };
    assert_eq!(text, "Typed");
}

/// The draft field of the name box of the frame's section line called `name`.
///
/// A name no line has (one removed before the field is built) gets 0, which no line ever has:
/// instances count from 1.
fn section_field(app: &RustGisApp, li: usize, frame: u32, name: &str) -> super::format::Field {
    let kind = &app.session.project.layouts[li].element(frame).unwrap().kind;
    let instance = match kind {
        super::ElementKind::MapFrame { sections, .. } => sections.iter().find(|s| s.name == name).map(|s| s.instance.id()),
        _ => None,
    };
    super::format::Field::Section(instance.unwrap_or_default(), name.into())
}

/// The draft field of the coordinate system box of the frame's grid at place `n`.
fn grid_field(app: &RustGisApp, li: usize, frame: u32, n: usize) -> super::format::Field {
    let kind = &app.session.project.layouts[li].element(frame).unwrap().kind;
    super::format::Field::Grid(kind.grid_list().nth(n).unwrap().instance.id())
}

/// A map frame with a measured grid and two section lines, A and B, in a new layout.
fn frame_with_grid_and_sections() -> (RustGisApp, usize, u32) {
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Typing"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let frame = app.session.project.layouts[li].elements.iter().find(|e| matches!(e.kind, super::ElementKind::MapFrame { .. })).unwrap().id;
    app.run("layout.update", json!({"layout": li, "element": frame, "grid": {"type": "measured"}})).unwrap();
    for _ in 0..2 {
        app.run("layout.addElement", json!({"layout": li, "kind": "section", "frame": frame})).unwrap();
    }
    (app, li, frame)
}

/// A frame's section names and its grid's CRS.
fn names_and_crs(app: &RustGisApp, li: usize, frame: u32) -> (Vec<String>, Option<String>) {
    match &app.session.project.layouts[li].element(frame).unwrap().kind {
        super::ElementKind::MapFrame { sections, grid, .. } => {
            (sections.iter().map(|s| s.name.clone()).collect(), grid.as_ref().and_then(|g| g.crs.clone()))
        }
        k => panic!("{k:?}"),
    }
}

/// A section line's name and a grid's CRS being typed are saved when their element stops being
/// shown, as the other Format boxes' text is, or refused with the command's reason (#3406).
#[test]
fn a_section_lines_typed_name_and_a_grids_crs_are_saved_when_their_element_goes() {
    let (mut app, li, frame) = frame_with_grid_and_sections();
    super::follow_project(&mut app);
    let (names, _) = names_and_crs(&app, li, frame);
    assert_eq!(names.len(), 2, "{names:?}");
    let (depth, accepted) = (app.session.undo_depth(), app.session.notice_mark());
    app.layout.typing.insert((li, frame, section_field(&app, li, frame, "A")), " North ".into());
    app.layout.typing.insert((li, frame, grid_field(&app, li, frame, 0)), " EPSG:25832 ".into());
    app.layout.drawn = None;
    super::save_drafts(&mut app);
    let (saved, crs) = names_and_crs(&app, li, frame);
    assert_eq!(saved, vec!["North".to_string(), names[1].clone()]);
    assert_eq!(crs.as_deref(), Some("EPSG:25832"));
    assert!(app.layout.typing.is_empty());
    assert_eq!(app.session.undo_depth(), depth + 2, "one step each");
    assert!(app.session.notices_since(accepted).iter().all(|n| !n.error), "an accepted save raises no error");

    // Unchanged text sends nothing.
    app.layout.typing.insert((li, frame, section_field(&app, li, frame, "North")), "North".into());
    app.layout.typing.insert((li, frame, grid_field(&app, li, frame, 0)), "EPSG:25832".into());
    super::save_drafts(&mut app);
    assert_eq!(app.session.undo_depth(), depth + 2, "unchanged");

    // A refused name (another section line's, in any case) leaves the name and says why.
    let mark = app.session.notice_mark();
    let other = saved[1].to_lowercase();
    app.layout.typing.insert((li, frame, section_field(&app, li, frame, "North")), other);
    super::save_drafts(&mut app);
    assert_eq!(names_and_crs(&app, li, frame).0, saved);
    assert_eq!(app.session.notices_since(mark).iter().filter(|n| n.error).count(), 1);
    assert!(app.layout.typing.is_empty());

    // A CRS the command refuses stays unchanged and says why, once.
    let mark = app.session.notice_mark();
    app.layout.typing.insert((li, frame, grid_field(&app, li, frame, 0)), "not a coordinate system".into());
    super::save_drafts(&mut app);
    assert_eq!(names_and_crs(&app, li, frame).1.as_deref(), Some("EPSG:25832"));
    assert_eq!(app.session.notices_since(mark).iter().filter(|n| n.error).count(), 1);
    assert!(app.layout.typing.is_empty());

    // Emptied, the CRS goes back to the default; the frame being shown keeps its box's text.
    app.layout.typing.insert((li, frame, grid_field(&app, li, frame, 0)), "".into());
    app.layout.drawn = Some((li, frame));
    super::save_drafts(&mut app);
    assert_eq!(names_and_crs(&app, li, frame).1.as_deref(), Some("EPSG:25832"), "still being typed");
    super::commit_drafts(&mut app);
    assert_eq!(names_and_crs(&app, li, frame).1, None, "a command that draws the page saves it");
}

/// A section line removed or a grid turned off between typing and saving: the text has no box to
/// go to, so it is dropped with the element, nothing is changed and nothing panics (#3406).
#[test]
fn a_typed_section_name_or_crs_with_no_box_left_is_dropped() {
    let (mut app, li, frame) = frame_with_grid_and_sections();
    super::follow_project(&mut app);
    let (names, _) = names_and_crs(&app, li, frame);
    let gone = grid_field(&app, li, frame, 0);
    app.session.run("layout.update", &json!({"layout": li, "element": frame, "section": {"name": names[1], "remove": true}})).unwrap();
    app.session.run("layout.update", &json!({"layout": li, "element": frame, "grid": false})).unwrap();
    let before = (names_and_crs(&app, li, frame), app.session.undo_depth());
    app.layout.typing.insert((li, frame, section_field(&app, li, frame, "B")), "Gone".into());
    app.layout.typing.insert((li, frame, section_field(&app, li, frame, "Z")), "Nowhere".into());
    app.layout.typing.insert((li, frame, gone), "EPSG:25832".into());
    app.layout.drawn = None;
    super::save_drafts(&mut app);
    assert_eq!((names_and_crs(&app, li, frame), app.session.undo_depth()), before);
    assert!(app.layout.typing.is_empty());
}

#[test]
fn moving_the_open_layout_does_not_reopen_format() {
    let mut app = RustGisApp::with_sample();
    for name in ["First", "Second"] {
        app.run("layout.new", json!({"name": name})).unwrap();
    }
    let layout = &app.session.project.layouts[app.session.active_layout.unwrap()];
    app.layout.selected = layout.elements.first().map(|element| element.id);
    let mut h = format_harness(app);
    h.run_steps(3);
    assert_eq!(h.state().ui.right, Some(crate::RightPane::Format));
    h.state_mut().ui.right = None;
    h.state_mut().run("layout.move", json!({"name": "Second", "to": 0})).unwrap();
    h.run_steps(3);
    assert!(h.state().layout.selected.is_some());
    assert_eq!(h.state().ui.right, None);
}

#[test]
fn moving_a_layout_keeps_the_draft_in_the_open_format_field() {
    let mut app = RustGisApp::with_sample();
    for name in ["First", "Second"] {
        app.run("layout.new", json!({"name": name})).unwrap();
    }
    let before = app.session.active_layout.unwrap();
    let element = app.session.project.layouts[before].elements.iter().find(|e| e.name == "Title").unwrap();
    let (id, original) = (element.id, element.kind.clone());
    app.layout.drawn = Some((before, id));
    app.layout.typing.insert((before, id, "text".into()), "Still typing".into());
    app.run("layout.move", json!({"name": "Second", "to": 0})).unwrap();
    let after = app.session.active_layout.unwrap();
    assert_ne!(before, after);
    super::save_drafts(&mut app);
    assert_eq!(app.layout.typing.get(&(after, id, "text".into())).map(String::as_str), Some("Still typing"));
    assert_eq!(app.session.project.layouts[after].element(id).unwrap().kind, original);
}

#[test]
fn nudge_undo_keys_follow_the_layout_when_it_moves() {
    let mut app = RustGisApp::with_sample();
    for name in ["First", "Second"] {
        app.run("layout.new", json!({"name": name})).unwrap();
    }
    let active = |app: &RustGisApp| app.session.project.layouts[app.session.active_layout.unwrap()].instance_id();
    let key = app.layout.nudge_key(active(&app), 1, 0.0);
    app.run("layout.move", json!({"name": "Second", "to": 0})).unwrap();
    let same = app.layout.nudge_key(active(&app), 1, 0.2);
    assert_eq!(same, key);
    app.run("layout.activate", json!({"name": "First"})).unwrap();
    let other = app.layout.nudge_key(active(&app), 1, 0.3);
    assert_ne!(other, key);
}

/// Text being typed for a layout's element stays that layout's when the layouts change places
/// (a move, a removal, a copy, an undo), however that came (the app, an agent through the
/// session itself, a script): it never reaches the element of the same id in the layout now
/// at its old place (#2802).
#[test]
fn a_draft_follows_its_layout_when_the_layouts_change_places() {
    let title_of = |app: &RustGisApp, name: &str| {
        let l = app.session.project.layouts.iter().find(|l| l.name == name).unwrap();
        let e = l.elements.iter().find(|e| e.name == "Title").unwrap();
        match &e.kind {
            super::ElementKind::Text { text, .. } => (e.id, text.clone()),
            _ => (e.id, String::new()),
        }
    };
    let place = |app: &RustGisApp, name: &str| app.session.project.layouts.iter().position(|l| l.name == name).unwrap();
    for by_agent in [false, true] {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        for n in ["A", "B", "C"] {
            app.run("layout.new", json!({"name": n})).unwrap();
        }
        let (title, before) = title_of(&app, "A");
        assert_eq!(title, title_of(&app, "C").0, "the same id in both layouts");
        super::follow_project(&mut app);
        app.layout.typing.insert((place(&app, "A"), title, "text".into()), "Typed for A".into());
        let to_front = json!({"name": "C", "to": 0});
        if by_agent {
            app.session.run("layout.move", &to_front).unwrap();
        } else {
            app.run("layout.move", to_front).unwrap();
        }
        // The end of the frame: the pane no longer shows the field.
        super::save_drafts(&mut app);
        assert_eq!(title_of(&app, "A").1, "Typed for A", "agent: {by_agent}");
        assert_eq!(title_of(&app, "C").1, before, "agent: {by_agent}");
    }
    // A layout removed with its draft: the draft goes with it.
    let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
    for n in ["A", "B"] {
        app.run("layout.new", json!({"name": n})).unwrap();
    }
    let (title, before) = title_of(&app, "B");
    super::follow_project(&mut app);
    app.layout.typing.insert((place(&app, "A"), title, "text".into()), "Typed for A".into());
    app.session.run("layout.remove", &json!({"name": "A"})).unwrap();
    super::save_drafts(&mut app);
    assert_eq!(title_of(&app, "B").1, before);
    assert!(app.layout.typing.is_empty());
    // Removed and another made in its stead within one frame (an agent's two commands): as
    // many layouts as before, but the draft's is gone, and so is the draft.
    app.run("layout.new", json!({"name": "C"})).unwrap();
    let (_, before_c) = title_of(&app, "C");
    super::follow_project(&mut app);
    app.layout.typing.insert((place(&app, "B"), title, "text".into()), "Typed for B".into());
    app.session.run("layout.remove", &json!({"name": "B"})).unwrap();
    app.session.run("layout.new", &json!({"name": "D"})).unwrap();
    super::save_drafts(&mut app);
    assert_eq!((title_of(&app, "C").1, title_of(&app, "D").1), (before_c.clone(), before_c.clone()));
    assert!(app.layout.typing.is_empty());
    // Removed and another made at its place within one frame, under another name or its own:
    // the draft is dropped, never written into the new layout.
    for name in ["F", "E"] {
        app.run("layout.new", json!({"name": "E"})).unwrap();
        super::follow_project(&mut app);
        app.layout.typing.insert((place(&app, "E"), title, "text".into()), "Typed for E".into());
        app.session.run("layout.remove", &json!({"name": "E"})).unwrap();
        app.session.run("layout.new", &json!({"name": name})).unwrap();
        super::save_drafts(&mut app);
        assert_eq!(title_of(&app, name).1, before_c, "{name}");
        assert!(app.layout.typing.is_empty(), "{name}");
        app.session.run("layout.remove", &json!({"name": name})).unwrap();
    }
    // Renamed, by an agent between frames: the draft stays with it.
    super::follow_project(&mut app);
    app.layout.typing.insert((place(&app, "C"), title, "text".into()), "Typed for C".into());
    app.session.run("layout.rename", &json!({"name": "C", "newName": "X"})).unwrap();
    super::save_drafts(&mut app);
    assert_eq!(title_of(&app, "X").1, "Typed for C");
    // Renamed, and its old name given to another, in one go: the draft stays with its own
    // layout, not the one now called what it was.
    super::follow_project(&mut app);
    app.layout.typing.insert((place(&app, "D"), title, "text".into()), "Typed for D".into());
    app.session.run("layout.rename", &json!({"name": "D", "newName": "Q"})).unwrap();
    app.session.run("layout.rename", &json!({"name": "X", "newName": "D"})).unwrap();
    super::save_drafts(&mut app);
    assert_eq!((title_of(&app, "Q").1, title_of(&app, "D").1), ("Typed for D".to_string(), "Typed for C".to_string()));
    // Copied: the draft is the original's, not the copy's.
    super::follow_project(&mut app);
    app.layout.typing.insert((place(&app, "Q"), title, "text".into()), "Typed again".into());
    app.session.run("layout.duplicate", &json!({"name": "Q", "newName": "Q2"})).unwrap();
    super::save_drafts(&mut app);
    assert_eq!((title_of(&app, "Q").1, title_of(&app, "Q2").1), ("Typed again".to_string(), "Typed for D".to_string()));
}

/// Text being typed when another project opens is for the old one: it never reaches the
/// element of the same id in the new one, whether the app opened it or an agent did through
/// the session itself (the MCP relay, the file bridge).
#[test]
fn a_draft_is_dropped_with_its_project() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    for by_agent in [false, true] {
        let mut app = RustGisApp::with_sample();
        app.run("layout.new", json!({"name": "Drafts"})).unwrap();
        let li = app.session.active_layout.unwrap();
        let title = app.session.project.layouts[li].elements.iter().find(|e| e.name == "Title").unwrap().id;
        let text = serde_json::to_string(&app.session.project).unwrap();
        app.layout.selected = Some(title);
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                with_format(app, ui);
            },
            app,
        );
        h.run_steps(3);
        h.query_all_by_role(Role::TextInput).find(|n| n.value().as_deref() == Some("Title")).unwrap().focus();
        h.run_steps(2);
        h.query_all_by_role(Role::TextInput).find(|n| n.is_focused()).unwrap().type_text("Draft");
        h.run_steps(2);
        assert!(!h.state().layout.typing.is_empty(), "being typed");
        let open = json!({"text": text});
        if by_agent {
            // As the relay runs an agent's command: on the session, past `RustGisApp::run`;
            // the copy's layout opened in the same go.
            h.state_mut().session.run("project.openText", &open).unwrap();
            h.state_mut().session.run("layout.activate", &json!({"layout": li})).unwrap();
        } else {
            h.state_mut().run("project.openText", open).unwrap();
        }
        h.run_steps(2);
        let app = h.state();
        assert_eq!(app.session.project.layouts[li].element(title).map(|e| e.name.as_str()), Some("Title"), "agent: {by_agent}");
        assert!(app.layout.typing.is_empty() && app.layout.selected.is_none(), "agent: {by_agent}");
    }
}

/// Element ids are per layout: opening another layout ends the selection, so Delete or
/// Ctrl+D never reaches the element of the same id there.
#[test]
fn opening_another_layout_clears_the_selection() {
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "First"})).unwrap();
    app.run("layout.new", json!({"name": "Second"})).unwrap();
    app.run("layout.activate", json!({"name": "First"})).unwrap();
    let first = app.session.active_layout.unwrap();
    let title = app.session.project.layouts[first].elements.iter().find(|e| e.name == "Title").unwrap().id;
    app.layout.selected = Some(title);
    app.run("layout.removeElement", json!({"element": 999_999})).ok();
    assert_eq!(app.layout.selected, Some(title), "a command in the same layout keeps it");
    app.run("layout.activate", json!({"name": "Second"})).unwrap();
    assert_ne!(app.session.active_layout, Some(first));
    assert!(app.session.project.layouts[app.session.active_layout.unwrap()].element(title).is_some(), "the id exists there too");
    assert_eq!(app.layout.selected, None);
}

#[test]
fn dragged_elements_snap_to_the_nearest_line() {
    let lines = (vec![0.0, 100.0, 150.0], vec![0.0, 50.0]);
    assert_eq!(snap_to(&[98.5, 120.0], &lines.0, 2.0), Some((1.5, 100.0)));
    assert_eq!(snap_to(&[90.0], &lines.0, 2.0), None);
    let r = (10.0, 10.0, 40.0, 20.0);
    // Moved: the right edge (50 + 49) is nearest a line, so the box lands with it on 100.
    let (moved, sx, sy) = landing(r, None, (49.0, 0.5), Some((&lines, 2.0)));
    assert_eq!((moved, sx, sy), ((60.0, 10.5, 40.0, 20.0), Some(100.0), None));
    // Without snapping it lands where the pointer put it.
    assert_eq!(landing(r, None, (49.0, 0.5), None).0, (59.0, 10.5, 40.0, 20.0));
    // Resized from the bottom-right handle: only those edges snap (148.5 → 150, 49 → 50);
    // the top-left stays.
    let (sized, sx, sy) = landing(r, Some(4), (98.5, 19.0), Some((&lines, 2.0)));
    assert_eq!((sized, sx, sy), ((10.0, 10.0, 140.0, 40.0), Some(150.0), Some(50.0)));
}

/// Dragging out of the top ruler adds a horizontal guide; dragging it back onto the ruler
/// removes it.
#[test]
fn guides_come_out_of_the_rulers_and_go_back() {
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Guides", "template": "blank"})).unwrap();
    let area = Rc::new(Cell::new(Rect::NOTHING));
    let shown = area.clone();
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1000.0, 760.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            shown.set(ui.available_rect_before_wrap());
            super::show(app, ui);
        },
        app,
    );
    h.run_steps(3);
    let li = h.state().session.active_layout.unwrap();
    let layout = h.state().session.project.layouts[li].clone();
    let (page, s) = page_rect(&h.state().layout, area.get(), &layout);
    let drag = |h: &mut egui_kittest::Harness<'_, RustGisApp>, from: Pos2, to: Pos2| {
        let button = |pos: Pos2, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        h.event(Event::PointerMoved(from));
        h.step();
        h.event(button(from, true));
        h.step();
        for i in 1..=6 {
            h.event(Event::PointerMoved(from + (to - from) * i as f32 / 6.0));
            h.step();
        }
        h.event(button(to, false));
        h.step();
    };
    let ruler = Pos2::new(page.center().x, area.get().top() + RULER / 2.0);
    let at = to_screen(page, s, (0.0, 40.0));
    drag(&mut h, ruler, Pos2::new(ruler.x, at.y));
    let y = h.state().session.project.layouts[li].guides.y.clone();
    assert_eq!(y.len(), 1, "a guide was added: {y:?}");
    assert!((y[0] - 40.0).abs() < 0.5, "at about 40 mm: {y:?}");
    drag(&mut h, Pos2::new(page.center().x, to_screen(page, s, (0.0, y[0])).y), ruler);
    assert!(h.state().session.project.layouts[li].guides.y.is_empty(), "dropped on the ruler, it's gone");
}

/// Each layout keeps its own zoom and pan of the page. One not opened yet fits the page, and
/// so does a new layout given the name of one renamed, removed or of another project.
#[test]
fn each_layout_keeps_its_page_view() {
    type H<'a> = egui_kittest::Harness<'a, RustGisApp>;
    type View = (f32, egui::Vec2);
    const FIT: View = (0.0, egui::Vec2::ZERO);
    fn run(h: &mut H<'_>, id: &str, params: serde_json::Value) -> View {
        h.state_mut().run(id, params).unwrap();
        h.run_steps(2);
        (h.state().layout.zoom, h.state().layout.pan)
    }
    fn set(h: &mut H<'_>, view: View) {
        let layout = &mut h.state_mut().layout;
        (layout.zoom, layout.pan) = view;
        h.run_steps(2);
    }
    let (a, b): (View, View) = ((2.0, vec2(30.0, -20.0)), (3.0, vec2(-40.0, 10.0)));
    let open = |name: &str| json!({"name": name});

    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "A", "template": "blank"})).unwrap();
    app.run("layout.new", json!({"name": "B", "template": "blank"})).unwrap();
    let text = serde_json::to_string(&app.session.project).unwrap();
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1000.0, 760.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(3);

    set(&mut h, b);
    assert_eq!(run(&mut h, "layout.activate", open("A")), FIT, "not opened yet: fits the page");
    set(&mut h, a);
    assert_eq!(run(&mut h, "layout.activate", open("B")), b, "back as it was left");
    assert_eq!(run(&mut h, "layout.activate", open("A")), a);

    // Showing the map and coming back keeps it; a copy starts with its own.
    run(&mut h, "layout.close", json!({}));
    assert_eq!(run(&mut h, "layout.activate", open("A")), a, "closed and opened again");
    assert_eq!(run(&mut h, "layout.duplicate", json!({"name": "A", "newName": "A2"})), FIT, "a copy fits the page");
    assert_eq!(run(&mut h, "layout.activate", open("A")), a, "the copy didn't change it");

    // B's name freed by renaming it: a new B doesn't get its view.
    run(&mut h, "layout.activate", open("B"));
    assert_eq!(run(&mut h, "layout.rename", json!({"name": "B", "newName": "C"})), FIT, "renamed: fits the page");
    run(&mut h, "layout.activate", open("A"));
    assert_eq!(run(&mut h, "layout.new", json!({"name": "B", "template": "blank"})), FIT, "a new layout with a used name");

    // A's name freed by removing it while open.
    run(&mut h, "layout.activate", open("A"));
    set(&mut h, a);
    run(&mut h, "layout.remove", open("A"));
    assert_eq!(run(&mut h, "layout.new", json!({"name": "A", "template": "blank"})), FIT, "a new layout after the removal");

    // Another project with a layout of the same name.
    set(&mut h, a);
    run(&mut h, "project.openText", json!({"text": text}));
    assert_eq!(run(&mut h, "layout.activate", open("A")), FIT, "another project's layout");
}

#[test]
fn widening_a_hairline_keeps_it_thin() {
    let rule = (10.0, 30.0, 100.0, 0.15);
    assert_eq!(resized(rule, 3, 20.0, 5.0), (10.0, 30.0, 120.0, 0.15));
    assert_eq!(resized(rule, 7, -10.0, 0.0), (0.0, 30.0, 110.0, 0.15));
    // Corner and top/bottom handles size the height, at least 2 mm.
    assert_eq!(resized(rule, 4, 0.0, 0.5), (10.0, 30.0, 100.0, 2.0));
    assert_eq!(resized(rule, 5, 0.0, 0.5), (10.0, 30.0, 100.0, 2.0));
}

/// Two numbers kept across a drag (#607) share a key only for the same layout, element and field.
#[test]
fn number_key_is_one_per_layout_element_and_field() {
    assert_ne!(super::number_key(1, 7, "rows"), super::number_key(0, 7, "rows"));
    assert_ne!(super::number_key(1, 7, "rows"), super::number_key(1, 8, "rows"));
    assert_ne!(super::number_key(1, 7, "rows"), super::number_key(1, 7, "columns"));
}

/// A 4 x 4 PNG of one opaque colour, as the bytes of its file.
fn png_bytes([r, g, b]: [u8; 3]) -> Vec<u8> {
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(4, 4, image::Rgba([r, g, b, 255])).write_to(&mut png, image::ImageFormat::Png).unwrap();
    png.into_inner()
}

/// The layout view with the Format pane beside it, drawn after a first frame that installs the
/// fonts.
fn format_harness(app: RustGisApp) -> egui_kittest::Harness<'static, RustGisApp> {
    let mut fonts = false;
    egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    )
}

/// Clicks Choose File… with the dialog answering `picked` (cancelled when `None`).
fn choose_file(h: &mut egui_kittest::Harness<'_, RustGisApp>, picked: Option<&str>) {
    use egui_kittest::kittest::Queryable;
    crate::dialogs::PICKED.with(|p| *p.borrow_mut() = picked.map(String::from));
    h.get_by_label("Choose File…").click();
    h.run_steps(3);
    assert!(crate::dialogs::PICKED.with(|p| p.borrow().is_none()), "the dialog was asked");
}

/// A picture's file in the Format pane: its name shown (the folders never in the label's text, only
/// on hover and as its description for screen readers), opening sends nothing, Choose File…
/// cancelled sends nothing, a file picked is read and remembered in one undo step, and a file
/// that isn't a picture changes nothing.
#[test]
fn a_pictures_file_is_shown_and_chosen_again_in_one_undo_step() {
    use egui_kittest::kittest::Queryable;
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| dir.path().join(name).display().to_string();
    let (first, second, note) = (at("first.png"), at("second.png"), at("note.png"));
    std::fs::write(&first, png_bytes([0x1F, 0x5C, 0x84])).unwrap();
    std::fs::write(&second, png_bytes([0xE8, 0xB0, 0x4A])).unwrap();
    std::fs::write(&note, "a note, not a picture").unwrap();
    crate::dialogs::PICKED.with(|p| *p.borrow_mut() = None);
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Logo"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let added = app.run("layout.addElement", json!({"layout": li, "kind": "picture", "path": first})).unwrap();
    let id = added["element"].as_u64().unwrap() as u32;
    app.layout.selected = Some(id);
    // The picture's kept file and its image.
    let picture = |app: &RustGisApp| {
        let kind = &app.session.project.layouts[li].element(id).unwrap().kind;
        let ElementKind::Picture { image, .. } = kind else { panic!("{kind:?}") };
        (kind.picture_source().map(String::from), image.clone())
    };
    let mut h = format_harness(app);
    let depth = h.state().session.undo_depth();
    h.run_steps(3);
    assert_eq!(h.state().session.undo_depth(), depth, "opening the pane changed nothing");
    let (source, first_image) = picture(h.state());
    assert_eq!(source.as_deref(), Some(first.as_str()));
    h.get_by_label("first.png");
    assert!(h.query_by_label(&first).is_none(), "the folders are never the label's text");
    choose_file(&mut h, None);
    assert_eq!(h.state().session.undo_depth(), depth, "a cancelled dialog sends nothing");
    assert_eq!(picture(h.state()), (Some(first.clone()), first_image.clone()));
    choose_file(&mut h, Some(&second));
    let (source, second_image) = picture(h.state());
    assert_eq!(source.as_deref(), Some(second.as_str()));
    assert_ne!(second_image, first_image, "the picked file is read");
    assert_eq!(h.state().session.undo_depth(), depth + 1, "one step");
    h.get_by_label("second.png");
    assert!(h.query_by_label("first.png").is_none());
    let mark = h.state().session.notice_mark();
    choose_file(&mut h, Some(&note));
    assert_eq!(picture(h.state()), (Some(second.clone()), second_image), "a file that isn't a picture changes nothing");
    assert_eq!(h.state().session.undo_depth(), depth + 1, "a refused file is no step");
    let refused: Vec<String> = h.state().session.notices_since(mark).iter().filter(|n| n.error).map(|n| n.text.clone()).collect();
    assert!(refused.iter().any(|t| t.contains("isn't a PNG or JPEG image")), "{refused:?}");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(picture(h.state()), (Some(first.clone()), first_image));
    // A picture added from an image has no file.
    use base64::Engine as _;
    let image = base64::engine::general_purpose::STANDARD.encode(png_bytes([0x30, 0x90, 0x40]));
    let added = h.state_mut().run("layout.addElement", json!({"layout": li, "kind": "picture", "image": image})).unwrap();
    h.state_mut().layout.selected = added["element"].as_u64().map(|v| v as u32);
    h.run_steps(3);
    h.get_by_label("No file");
    assert!(h.query_by_label("first.png").is_none());
    crate::dialogs::PICKED.with(|p| *p.borrow_mut() = None);
}

/// A text element has no picture rows.
#[test]
fn a_text_element_has_no_picture_rows() {
    use egui_kittest::kittest::Queryable;
    crate::dialogs::PICKED.with(|p| *p.borrow_mut() = None);
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Words"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let added = app.run("layout.addElement", json!({"layout": li, "kind": "text", "text": "Title"})).unwrap();
    app.layout.selected = added["element"].as_u64().map(|v| v as u32);
    let mut h = format_harness(app);
    h.run_steps(3);
    h.get_by_label("Name");
    assert!(h.query_by_label("Choose File…").is_none());
    assert!(h.query_by_label("No file").is_none());
    assert!(h.query_by_label("Shape").is_none());
}

/// A picture's Shape row cuts it to a circle or a rounded rectangle (#5200), one undo step each;
/// Corner radius shows only for a rounded one, and starts at 3 mm.
#[test]
fn a_pictures_shape_is_picked_in_the_format_pane() {
    use base64::Engine as _;
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::map::layout::PictureClip;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Photos", "template": "blank"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let image = base64::engine::general_purpose::STANDARD.encode(png_bytes([0x30, 0x90, 0x40]));
    let added = app.run("layout.addElement", json!({"layout": li, "kind": "picture", "image": image})).unwrap();
    let id = added["element"].as_u64().unwrap() as u32;
    app.layout.selected = Some(id);
    let clip = |app: &RustGisApp| app.session.project.layouts[li].element(id).unwrap().kind.picture_clip();
    let mut h = format_harness(app);
    h.run_steps(3);
    let depth = h.state().session.undo_depth();
    assert!(h.query_by_label("Corner radius").is_none(), "a rectangle has no corner radius");
    for (label, expected, steps) in [("Circle", (PictureClip::Circle, 0.0), 1), ("Rounded rectangle", (PictureClip::Rounded, 3.0), 2)] {
        h.get_by_label("Shape").click();
        h.run_steps(2);
        h.get_by_label(label).click();
        h.run_steps(3);
        assert_eq!(clip(h.state()), Some(expected), "{label}");
        assert_eq!(h.state().session.undo_depth(), depth + steps, "{label}");
    }
    h.get_by_label("Corner radius");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.run_steps(3);
    assert_eq!(clip(h.state()), Some((PictureClip::Circle, 0.0)));
    assert!(h.query_by_label("Corner radius").is_none());
}

/// The layout view says the pictures it draws as a grey box once, again only when that changes,
/// and forgets it when none is left.
#[test]
fn the_layout_view_says_a_picture_drawn_as_a_grey_box_once() {
    let dir = tempfile::tempdir().unwrap();
    let logo = dir.path().join("logo.png").display().to_string();
    std::fs::write(&logo, png_bytes([0x1F, 0x5C, 0x84])).unwrap();
    let mut app = RustGisApp::with_sample();
    let mut grey = Layout::new("Grey", 297.0, 210.0);
    let source = Some("/data/logos/north.png".to_string());
    grey.add("North", (10.0, 10.0, 30.0, 15.0), ElementKind::picture(String::new(), source));
    app.run("layout.import", json!({"text": serde_json::to_string(&grey).unwrap()})).unwrap();
    let li = app.session.project.layouts.iter().position(|l| l.name == "Grey").unwrap();
    // What the view says of the layout's pictures when its page is drawn twice as it is.
    let said = |app: &mut RustGisApp| -> Vec<String> {
        let mark = app.session.notice_mark();
        let layout = app.session.project.layouts[li].clone();
        use rustgis_engine::render::layout::{pictures_not_drawn, pictures_notices};
        super::say_pictures(app, pictures_notices(&pictures_not_drawn(&layout, &[])));
        super::say_pictures(app, pictures_notices(&pictures_not_drawn(&layout, &[])));
        let notices = app.session.notices_since(mark);
        notices.iter().map(|n| n.text.clone()).filter(|t| t.contains("layout picture(s)")).collect()
    };
    let first = said(&mut app);
    assert_eq!(first.len(), 1, "{first:?}");
    assert!(first[0].starts_with("1 layout picture(s) have no image") && first[0].contains("north.png"), "{first:?}");
    assert!(!first[0].contains("/data/logos"), "never the folders: {first:?}");
    assert!(app.layout.picture_warning.is_some());
    // A second grey picture: the text changes, so it is said again, once.
    app.session.project.layouts[li].add("Blank", (50.0, 10.0, 30.0, 15.0), ElementKind::picture(String::new(), None));
    let second = said(&mut app);
    assert_eq!(second.len(), 1, "{second:?}");
    assert!(second[0].starts_with("2 layout picture(s) have no image"), "{second:?}");
    // Both read from a file again: nothing more is said, and the notice is forgotten.
    let pictures: Vec<u32> =
        app.session.project.layouts[li].elements.iter().filter(|e| matches!(e.kind, ElementKind::Picture { .. })).map(|e| e.id).collect();
    assert_eq!(pictures.len(), 2);
    for id in pictures {
        app.run("layout.update", json!({"layout": li, "element": id, "path": logo})).unwrap();
    }
    assert_eq!(said(&mut app), Vec::<String>::new());
    assert_eq!(app.layout.picture_warning, None);
}

/// A frame shaped by the selected features is drawn again as the selection changes, and says that it
/// is drawn as its rectangle each time nothing is selected, once however often it is then drawn (#5083).
#[test]
fn a_frame_says_it_lost_its_shape_each_time_nothing_is_selected() {
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Shaped"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let frame = |e: &&rustgis_engine::map::layout::Element| matches!(e.kind, ElementKind::MapFrame { .. });
    let id = app.session.project.layouts[li].elements.iter().find(frame).unwrap().id;
    app.run("layout.update", json!({"element": id, "shape": {"layer": "Countries", "selectedOnly": true}})).unwrap();
    let mark = app.session.notice_mark();
    let said = |h: &egui_kittest::Harness<'_, RustGisApp>| {
        let notices = h.state().session.notices_since(mark);
        notices.iter().filter(|n| n.text.ends_with("no feature of 'Countries' is selected")).count()
    };
    let mut h = format_harness(app);
    h.run_steps(3);
    assert_eq!(said(&h), 1);
    for times in [2, 3] {
        h.state_mut().layout.zoom += 0.5;
        h.run_steps(3);
        assert_eq!(said(&h), times - 1, "not said again for the same page");
        let before = h.state().layout.key;
        h.state_mut().run("select.byAttributes", json!({"layer": "Countries", "where": "NAME = 'Brazil'"})).unwrap();
        h.run_steps(3);
        assert_ne!(h.state().layout.key, before, "drawn again");
        assert_eq!(said(&h), times - 1);
        h.state_mut().run("select.clear", json!({})).unwrap();
        h.run_steps(3);
        assert_eq!(said(&h), times);
    }
}

/// The layout view checks its pictures once a layout and revision: a zoom draws the page again
/// without checking them again, and a change to the layout checks them again.
#[test]
fn the_layout_view_checks_its_pictures_once_a_change() {
    let mut app = RustGisApp::with_sample();
    let mut grey = Layout::new("Grey", 297.0, 210.0);
    let source = Some("/data/logos/north.png".to_string());
    grey.add("North", (10.0, 10.0, 30.0, 15.0), ElementKind::picture(String::new(), source));
    app.run("layout.import", json!({"text": serde_json::to_string(&grey).unwrap()})).unwrap();
    let li = app.session.project.layouts.iter().position(|l| l.name == "Grey").unwrap();
    let id = app.session.project.layouts[li].elements.iter().find(|e| e.name == "North").unwrap().id;
    app.session.active_layout = Some(li);
    let mark = app.session.notice_mark();
    // How often the view has said the layout's grey pictures.
    let said = |h: &egui_kittest::Harness<'_, RustGisApp>| {
        h.state().session.notices_since(mark).iter().filter(|n| n.text.contains("layout picture(s)")).count()
    };
    let mut h = format_harness(app);
    h.run_steps(3);
    assert_eq!(said(&h), 1, "the page drawn says its grey picture");
    assert_eq!(h.state().layout.pictures_checked, Some((li, h.state().session.revision)));
    let drawn = h.state().layout.key;
    // Forgotten by hand: only a check would say it again.
    h.state_mut().layout.picture_warning = None;
    h.state_mut().layout.zoom = 2.0;
    h.run_steps(3);
    assert_ne!(h.state().layout.key, drawn, "the zoomed page was drawn again");
    assert_eq!(said(&h), 1, "a zoom at the same revision doesn't check the pictures again");
    h.state_mut().run("layout.update", json!({"layout": li, "element": id, "name": "Arrow"})).unwrap();
    h.run_steps(3);
    assert_eq!(said(&h), 2, "a change checks them again");
    assert_eq!(h.state().layout.pictures_checked, Some((li, h.state().session.revision)));
}

/// A refused series read must not turn the chart's fallback reach into a saved maximum.
#[test]
fn a_chart_keeps_automatic_maximum_when_its_series_cannot_be_read() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Charts", "template": "map"})).unwrap();
    let li = app.session.active_layout.unwrap();
    app.run("layout.series", json!({"layer": "Countries"})).unwrap();
    let id = app.run("layout.addElement", json!({"kind": "chart", "layer": "Countries", "field": "pop_est"})).unwrap()["element"]
        .as_u64()
        .unwrap() as u32;
    app.layout.selected = Some(id);
    // Model a partial retained index; the engine tests exercise actual source windows.
    app.session.map_mut().layers.iter_mut().find(|l| l.name == "Countries").unwrap().dataset.windowed = true;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(420.0, 1800.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            let layout = app.session.project.layouts[li].clone();
            egui::ScrollArea::vertical().show(ui, |ui| super::properties(app, ui, &layout, li));
        },
        app,
    );
    let maximum = |h: &egui_kittest::Harness<RustGisApp>| match &h.state().session.project.layouts[li].element(id).unwrap().kind {
        ElementKind::Chart { max, .. } => *max,
        _ => panic!("a chart"),
    };
    h.run_steps(2);
    let mark = h.state().session.notice_mark();
    h.get_by_role_and_label(Role::CheckBox, "Maximum").click();
    h.run_steps(3);
    assert_eq!(maximum(&h), None, "a refused read must not persist the 100 fallback");
    assert!(h.state().session.notices_since(mark).iter().any(|n| n.text.contains("Load All Features")));
    h.state_mut().session.map_mut().layers.iter_mut().find(|l| l.name == "Countries").unwrap().dataset.windowed = false;
    h.run_steps(2);
    h.get_by_role_and_label(Role::CheckBox, "Maximum").click();
    h.run_steps(3);
    assert!(maximum(&h).is_some_and(|n| n > 100.0), "complete data supplies its actual reach");
}

/// With column breaks set, the Format pane's Columns box and the fits that add columns are
/// disabled, as the command refuses them (#3445); the other fits stay pickable.
#[test]
fn a_legends_column_breaks_disable_columns_and_the_fits_that_add_them() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::{NodeT, Queryable};
    use rustgis_engine::map::layout::ElementKind;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Key", "template": "map"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let legend = app.session.project.layouts[li].elements.iter().find(|e| matches!(e.kind, ElementKind::Legend { .. })).unwrap().id;
    app.layout.selected = Some(legend);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    let disabled = |h: &mut egui_kittest::Harness<'_, RustGisApp>| {
        h.run_steps(3);
        let columns = h.get_by_role_and_label(Role::SpinButton, "Columns").accesskit_node().is_disabled();
        h.get_by_role_and_label(Role::ComboBox, "Fit").click();
        h.run_steps(2);
        let fits = ["Manual", "Shrink the text", "Add columns", "Add columns, then shrink the text"]
            // The combo shows the current fit's text too: the last of the two is its row.
            .map(|item| h.query_all_by_label(item).last().unwrap().accesskit_node().is_disabled());
        h.key_press(egui::Key::Escape);
        h.run_steps(3);
        (columns, fits)
    };
    assert_eq!(disabled(&mut h), (false, [false; 4]), "without breaks, as ever");
    h.state_mut().run("layout.update", json!({"element": legend, "columnBreaks": ["Rivers"]})).unwrap();
    let depth = h.state().session.undo_depth();
    assert_eq!(disabled(&mut h), (true, [false, false, true, true]));
    assert_eq!(h.state().session.undo_depth(), depth, "showing them sends nothing");
    h.state_mut().run("layout.update", json!({"element": legend, "columnBreaks": []})).unwrap();
    assert_eq!(disabled(&mut h), (false, [false; 4]), "the breaks taken off");
}

/// One row takes off the columns and the fit that adds them in the one step, and disables Columns,
/// those fits and the layers' column checks, as the command refuses them (#3487).
#[test]
fn a_legends_one_row_check_takes_its_columns_and_disables_them() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::{NodeT, Queryable};
    use rustgis_engine::map::layout::{ElementKind, LegendFit};
    let (mut h, li, legend, drawn) = a_legend_to_break(0);
    h.state_mut().run("layout.update", json!({"element": legend, "columns": 3, "fit": "adjustColumns"})).unwrap();
    h.run_steps(3);
    let depth = h.state().session.undo_depth();
    h.get_by_role_and_label(Role::CheckBox, "One row").click();
    h.run_steps(3);
    let kind = h.state().session.project.layouts[li].element(legend).unwrap().kind.clone();
    let ElementKind::Legend { one_row, columns, fit, .. } = kind else { panic!("a legend") };
    assert_eq!((one_row, columns, fit), (true, 1, LegendFit::Manual));
    assert_eq!(h.state().session.undo_depth(), depth + 1);
    assert!(h.get_by_role_and_label(Role::SpinButton, "Columns").accesskit_node().is_disabled());
    let check = format!("{} starts a column", drawn[1]);
    assert!(h.get_by_role_and_label(Role::CheckBox, &check).accesskit_node().is_disabled());
}

/// The sample's layers, as a legend draws them, with `more` copies of the first to reach past the
/// column limit, and its legend selected in the Format pane with the Layers section open.
fn a_legend_to_break(more: usize) -> (egui_kittest::Harness<'static, RustGisApp>, usize, u32, Vec<String>) {
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::map::Drawn;
    use rustgis_engine::map::layout::ElementKind;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Key", "template": "map"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let legend = app.session.project.layouts[li].elements.iter().find(|e| matches!(e.kind, ElementKind::Legend { .. })).unwrap().id;
    for i in 0..more {
        let mut layer = app.session.map().layers[0].clone();
        layer.name = format!("Copy {i}");
        app.session.map_mut().layers.push(layer);
    }
    let map = app.session.map();
    let drawn: Vec<String> = map
        .stack()
        .into_iter()
        .map(|d| match d {
            Drawn::Layer(i) => map.layers[i].name.clone(),
            Drawn::Tile(i) => map.tiles[i].name.clone(),
        })
        .collect();
    app.layout.selected = Some(legend);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 1400.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(3);
    h.get_by_label("Layers").click();
    h.run_steps(10);
    (h, li, legend, drawn)
}

/// A legend's column breaks, columns and fit.
fn legend_breaks(
    h: &egui_kittest::Harness<'_, RustGisApp>,
    li: usize,
    legend: u32,
) -> (Vec<String>, usize, rustgis_engine::map::layout::LegendFit) {
    match &h.state().session.project.layouts[li].element(legend).unwrap().kind {
        rustgis_engine::map::layout::ElementKind::Legend { column_breaks, columns, fit, .. } => (column_breaks.clone(), *columns, *fit),
        other => panic!("{other:?}"),
    }
}

/// The «starts a column» check of `name`: whether it's ticked, and whether it's disabled.
fn break_check(h: &egui_kittest::Harness<'_, RustGisApp>, name: &str) -> (bool, bool) {
    use egui::accesskit::{Role, Toggled};
    use egui_kittest::kittest::{NodeT, Queryable};
    let label = format!("{name} starts a column");
    let node = h.get_by_role_and_label(Role::CheckBox, &label);
    let node = node.accesskit_node();
    (node.toggled() == Some(Toggled::True), node.is_disabled())
}

fn press_break(h: &mut egui_kittest::Harness<'_, RustGisApp>, name: &str) {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    h.get_by_role_and_label(Role::CheckBox, &format!("{name} starts a column")).click();
    h.run_steps(3);
}

/// Each layer's check in the Layers section starts a column at it, or stops, in one undo step, the
/// breaks written in the order drawn (#3445). Opening and filtering send nothing.
#[test]
fn a_legends_layers_start_columns_from_the_format_pane() {
    let (mut h, li, legend, drawn) = a_legend_to_break(0);
    let depth = h.state().session.undo_depth();
    for name in &drawn {
        assert_eq!(break_check(&h, name), (false, name == &drawn[0]), "{name}");
    }
    assert_eq!(h.state().session.undo_depth(), depth, "opening sends nothing");
    press_break(&mut h, &drawn[2]);
    assert_eq!(legend_breaks(&h, li, legend).0, [drawn[2].clone()]);
    assert_eq!(h.state().session.undo_depth(), depth + 1);
    press_break(&mut h, &drawn[1]);
    assert_eq!(legend_breaks(&h, li, legend).0, drawn[1..3]);
    assert_eq!(break_check(&h, &drawn[1]), (true, false));
    press_break(&mut h, &drawn[1]);
    assert_eq!(legend_breaks(&h, li, legend).0, [drawn[2].clone()]);
    press_break(&mut h, &drawn[2]);
    assert!(legend_breaks(&h, li, legend).0.is_empty());
    assert_eq!(h.state().session.undo_depth(), depth + 4);
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.run_steps(3);
    assert_eq!(break_check(&h, &drawn[2]), (true, false), "undone");
}

/// The first break takes the columns and a fit that adds them with it, in the one step.
#[test]
fn a_legends_first_break_takes_its_columns_and_fit_in_one_step() {
    use rustgis_engine::map::layout::LegendFit;
    for (fit, kept) in [("adjustColumns", LegendFit::Manual), ("adjustColumnsAndSize", LegendFit::AdjustSize)] {
        let (mut h, li, legend, drawn) = a_legend_to_break(0);
        h.state_mut().run("layout.update", json!({"element": legend, "columns": 3, "fit": fit})).unwrap();
        h.run_steps(3);
        let before = legend_breaks(&h, li, legend);
        let depth = h.state().session.undo_depth();
        press_break(&mut h, &drawn[1]);
        assert_eq!(legend_breaks(&h, li, legend), (vec![drawn[1].clone()], 1, kept), "{fit}");
        assert_eq!(h.state().session.undo_depth(), depth + 1, "{fit}");
        h.state_mut().run("edit.undo", json!({})).unwrap();
        h.run_steps(3);
        assert_eq!(legend_breaks(&h, li, legend), before, "{fit}");
    }
}

/// The unticked checks that can't start a column are disabled: a layer left out, the first listed,
/// and the rest once five hold a break. A break goes with its layer as it moves, one already set can
/// always come off, and Reset leaves them.
#[test]
fn a_legends_break_checks_are_disabled_where_no_column_can_start() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    let (mut h, li, legend, drawn) = a_legend_to_break(4);
    assert!(drawn.len() >= 7, "{drawn:?}");
    // The top layer left out: the next is the first listed.
    h.get_by_role_and_label(Role::CheckBox, &drawn[0]).click();
    h.run_steps(3);
    assert_eq!(break_check(&h, &drawn[0]), (false, true), "left out");
    assert_eq!(break_check(&h, &drawn[1]), (false, true), "first listed");
    for name in &drawn[2..7] {
        press_break(&mut h, name);
    }
    assert_eq!(legend_breaks(&h, li, legend).0, drawn[2..7]);
    h.get_by_role_and_label(Role::CheckBox, &drawn[0]).click();
    h.run_steps(3);
    assert_eq!(break_check(&h, &drawn[1]), (false, true), "at the limit");
    assert_eq!(break_check(&h, &drawn[2]), (true, false), "one set can be taken off");
    // Moved to the top, a layer keeps its break and its check is disabled.
    for _ in 0..2 {
        h.get_by_label(&format!("Move {} up", drawn[2])).click();
        h.run_steps(3);
    }
    assert_eq!(break_check(&h, &drawn[2]), (true, false), "first, its break kept");
    // Left out, it keeps its break too, still to be taken off.
    h.get_by_role_and_label(Role::CheckBox, &drawn[3]).click();
    h.run_steps(3);
    assert_eq!(break_check(&h, &drawn[3]), (true, false), "left out, its break kept");
    h.get_by_label("Reset").click();
    h.run_steps(3);
    assert_eq!(legend_breaks(&h, li, legend).0.len(), 5, "Reset leaves the breaks");
    for _ in 0..2 {
        h.get_by_label(&format!("Move {} up", drawn[2])).click();
        h.run_steps(3);
    }
    press_break(&mut h, &drawn[2]);
    assert_eq!(legend_breaks(&h, li, legend).0, drawn[3..7]);
    assert_eq!(break_check(&h, &drawn[2]), (false, true), "off, the first starts none again");
}

/// Under a filter, a check keeps the breaks of the rows hidden.
#[test]
fn a_legends_break_under_a_filter_keeps_the_hidden_ones() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    let (mut h, li, legend, drawn) = a_legend_to_break(8);
    press_break(&mut h, &drawn[1]);
    let depth = h.state().session.undo_depth();
    let filter = h.get_by_role_and_label(Role::TextInput, "Filter layers");
    filter.focus();
    h.run_steps(2);
    h.get_by_role_and_label(Role::TextInput, "Filter layers").type_text(&drawn[2]);
    h.run_steps(3);
    assert!(h.query_by_role_and_label(Role::CheckBox, &format!("{} starts a column", drawn[1])).is_none());
    assert_eq!(h.state().session.undo_depth(), depth, "filtering sends nothing");
    press_break(&mut h, &drawn[2]);
    assert_eq!(legend_breaks(&h, li, legend).0, drawn[1..3]);
}

/// Remove Column Breaks, beside the disabled Columns box, clears every break in one step, one on a
/// layer with no row of its own too; without breaks there is no button.
#[test]
fn a_legends_column_breaks_are_all_removed_from_the_pane() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::{NodeT, Queryable};
    let (mut h, li, legend, drawn) = a_legend_to_break(0);
    assert!(h.query_by_label("Remove Column Breaks").is_none(), "nothing to remove");
    h.state_mut().run("layout.update", json!({"element": legend, "columnBreaks": ["Rivers"]})).unwrap();
    // On the map still, but no longer listed, as a raster drawn on a ramp: no row for it.
    h.state_mut().session.map_mut().layers.iter_mut().find(|l| l.name == "Rivers").unwrap().graphics = true;
    h.run_steps(3);
    assert!(drawn.iter().any(|n| n == "Rivers"));
    assert!(h.query_by_role_and_label(Role::CheckBox, "Rivers starts a column").is_none());
    // In a row of its own: beside the box it widened the pane past its edge, 1200 here.
    let button = h.get_by_label("Remove Column Breaks").rect();
    let columns = h.get_by_role_and_label(Role::SpinButton, "Columns").rect();
    assert!(button.max.x <= 1200.0 && button.min.y >= columns.max.y, "{button:?} {columns:?}");
    let depth = h.state().session.undo_depth();
    h.get_by_label("Remove Column Breaks").click();
    h.run_steps(3);
    assert!(legend_breaks(&h, li, legend).0.is_empty());
    assert_eq!(h.state().session.undo_depth(), depth + 1);
    assert!(!h.get_by_role_and_label(Role::SpinButton, "Columns").accesskit_node().is_disabled());
    assert!(h.query_by_label("Remove Column Breaks").is_none());
}

/// A legend's patch width and height are typed in the Format pane through layout.update, each one
/// undo step, and a value out of range settles on its limit (#3559).
#[test]
fn a_legend_takes_its_patch_size_in_the_format_pane() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::map::layout::ElementKind;
    let (mut h, li, legend) = legend_format(vec2(1200.0, 900.0));
    let patch = |h: &egui_kittest::Harness<'_, RustGisApp>| match &h.state().session.project.layouts[li].element(legend).unwrap().kind {
        ElementKind::Legend { patch_width, patch_height, .. } => (*patch_width, *patch_height),
        _ => panic!("a legend"),
    };
    assert_eq!(patch(&h), (16.0, 9.0), "the defaults");
    let type_in = |h: &mut egui_kittest::Harness<'_, RustGisApp>, label: &str, text: &str| {
        h.get_by_role_and_label(Role::SpinButton, label).focus();
        h.run();
        h.event(egui::Event::Text(text.into()));
        h.run();
        h.key_press(egui::Key::Enter);
        h.run();
    };
    let undo = h.state().session.undo_depth();
    type_in(&mut h, "Patch width", "32");
    assert_eq!(patch(&h), (32.0, 9.0));
    assert_eq!(h.state().session.undo_depth(), undo + 1, "one step");
    type_in(&mut h, "Patch height", "18");
    assert_eq!(patch(&h), (32.0, 18.0));
    assert_eq!(h.state().session.undo_depth(), undo + 2, "one step");
    type_in(&mut h, "Patch width", "500");
    type_in(&mut h, "Patch height", "1");
    assert_eq!(patch(&h), (100.0, 3.0), "the limits");
}

/// A legend's area patch shape is picked in the Format pane through layout.update, each choice one
/// undo step; the shape already set, or the default over a file's unknown name, sends nothing (#3835).
#[test]
fn a_legends_area_patch_shape_is_picked_in_the_format_pane() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::map::layout::{ElementKind, LegendPatchShape};
    let (mut h, li, legend) = legend_format(vec2(1200.0, 900.0));
    let set = |h: &egui_kittest::Harness<'_, RustGisApp>| match &h.state().session.project.layouts[li].element(legend).unwrap().kind {
        ElementKind::Legend { patch_shape, .. } => *patch_shape,
        other => panic!("{other:?}"),
    };
    let shown = |h: &egui_kittest::Harness<'_, RustGisApp>| h.get_by_role_and_label(Role::ComboBox, "Area patch").value();
    let pick = |h: &mut egui_kittest::Harness<'_, RustGisApp>, item: &str| {
        h.get_by_role_and_label(Role::ComboBox, "Area patch").click();
        h.run_steps(2);
        // The item, not the combo box showing the same words.
        h.get_by_role_and_label(Role::Button, item).click();
        h.run_steps(3);
    };
    let depth = h.state().session.undo_depth();
    assert_eq!(shown(&h).as_deref(), Some("Rectangle"));
    pick(&mut h, "Rectangle");
    assert_eq!(h.state().session.undo_depth(), depth, "the shape already set is no step");
    pick(&mut h, "Rounded");
    assert_eq!(set(&h), LegendPatchShape::Rounded);
    assert_eq!(h.state().session.undo_depth(), depth + 1, "one step");
    pick(&mut h, "Circle");
    assert_eq!(set(&h), LegendPatchShape::Circle);
    assert_eq!(h.state().session.undo_depth(), depth + 2, "one step");
    assert_eq!(shown(&h).as_deref(), Some("Circle"));
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.run_steps(3);
    assert_eq!(set(&h), LegendPatchShape::Rounded);
    assert_eq!(shown(&h).as_deref(), Some("Rounded"));
    for e in &mut h.state_mut().session.project.layouts[li].elements {
        if let ElementKind::Legend { patch_shape, .. } = &mut e.kind {
            *patch_shape = LegendPatchShape::Invalid;
        }
    }
    // Changed by hand, so say so: the pane copies the layout again only at a new revision.
    h.state_mut().session.revision += 1;
    let depth = h.state().session.undo_depth();
    h.run_steps(3);
    assert_eq!(shown(&h).as_deref(), Some("Rectangle"));
    pick(&mut h, "Rectangle");
    assert_eq!(h.state().session.undo_depth(), depth);
    assert_eq!(set(&h), LegendPatchShape::Invalid);
}

/// A legend's wrap is switched on in the Format pane at the room a class label has, the width typed
/// within and past its limits, and switched off again, each change one undo step; the pane follows
/// an undo and a legend that already has a width (#3854).
#[test]
fn a_legends_wrap_is_set_in_the_format_pane() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::map::layout::{ElementKind, LEGEND_WRAP_RANGE};
    use rustgis_engine::render::layout::legend_wrap_room_mm;
    let (mut h, li, legend) = legend_format(vec2(1200.0, 900.0));
    let wrap = |h: &egui_kittest::Harness<'_, RustGisApp>| match &h.state().session.project.layouts[li].element(legend).unwrap().kind {
        ElementKind::Legend { wrap_width, .. } => *wrap_width,
        other => panic!("{other:?}"),
    };
    // What ticking offers: the room a label has in the legend's own box, columns, text and patch.
    let room = |h: &egui_kittest::Harness<'_, RustGisApp>| {
        let e = h.state().session.project.layouts[li].element(legend).unwrap();
        match &e.kind {
            ElementKind::Legend { columns, text_size, patch_width, .. } => legend_wrap_room_mm(e.w, *columns, *text_size, *patch_width),
            other => panic!("{other:?}"),
        }
    };
    let type_in = |h: &mut egui_kittest::Harness<'_, RustGisApp>, label: &str, text: &str| {
        h.get_by_role_and_label(Role::SpinButton, label).focus();
        h.run();
        h.event(egui::Event::Text(text.into()));
        h.run();
        h.key_press(egui::Key::Enter);
        h.run();
    };
    let tick = |h: &mut egui_kittest::Harness<'_, RustGisApp>| {
        h.get_by_role_and_label(Role::CheckBox, "Wrap names").click();
        h.run_steps(3);
    };
    let row_shown = |h: &egui_kittest::Harness<'_, RustGisApp>| h.query_by_role_and_label(Role::SpinButton, "Wrap width").is_some();
    let depth = h.state().session.undo_depth();
    assert_eq!((wrap(&h), row_shown(&h)), (None, false), "off: no width row");
    tick(&mut h);
    let start = room(&h).clamp(*LEGEND_WRAP_RANGE.start(), *LEGEND_WRAP_RANGE.end());
    assert_eq!(wrap(&h), Some(start), "the room a label has");
    assert!(
        start < h.state().session.project.layouts[li].element(legend).unwrap().w,
        "less than the box: the patch and the indent are in it"
    );
    assert!(row_shown(&h));
    assert_eq!(h.state().session.undo_depth(), depth + 1, "one step");
    type_in(&mut h, "Wrap width", "40");
    assert_eq!(wrap(&h), Some(40.0), "within the limits, as typed");
    assert_eq!(h.state().session.undo_depth(), depth + 2, "one step");
    type_in(&mut h, "Wrap width", "1");
    assert_eq!(wrap(&h), Some(*LEGEND_WRAP_RANGE.start()), "the lower limit");
    type_in(&mut h, "Wrap width", "99999");
    assert_eq!(wrap(&h), Some(*LEGEND_WRAP_RANGE.end()), "the upper limit");
    assert_eq!(h.state().session.undo_depth(), depth + 4, "one step each");
    tick(&mut h);
    assert_eq!((wrap(&h), row_shown(&h)), (None, false), "off again");
    assert_eq!(h.state().session.undo_depth(), depth + 5, "one step");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.run_steps(3);
    assert_eq!((wrap(&h), row_shown(&h)), (Some(*LEGEND_WRAP_RANGE.end()), true), "an undo brings the width back into the pane");
    // A legend that already has a width, as a file or a script gives it, shows it ticked.
    h.state_mut().run("layout.update", json!({"element": legend, "wrapWidth": 22.5})).unwrap();
    h.run_steps(3);
    assert!(row_shown(&h));
    assert_eq!(h.get_by_role_and_label(Role::SpinButton, "Wrap width").value().as_deref(), Some("22.5 mm"));
}

/// The width the Format pane offers for a wrap is the room in the columns the legend is drawn in:
/// those its column breaks open, and one for each class in one row, not its `columns` box, which
/// those two leave disabled (#3854).
#[test]
fn a_legends_wrap_starts_from_the_columns_it_is_drawn_in() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::map::layout::{ElementKind, MAX_LEGEND_COLUMNS};
    use rustgis_engine::render::layout::{class_row_labels, legend_lists, legend_wrap_room_mm};
    let (mut h, li, legend) = legend_format(vec2(1200.0, 900.0));
    let room_in = |h: &egui_kittest::Harness<'_, RustGisApp>, columns: usize| {
        let e = h.state().session.project.layouts[li].element(legend).unwrap();
        match &e.kind {
            ElementKind::Legend { text_size, patch_width, .. } => legend_wrap_room_mm(e.w, columns, *text_size, *patch_width).max(5.0),
            other => panic!("{other:?}"),
        }
    };
    let start = |h: &mut egui_kittest::Harness<'_, RustGisApp>| {
        h.get_by_role_and_label(Role::CheckBox, "Wrap names").click();
        h.run_steps(3);
        let got = match &h.state().session.project.layouts[li].element(legend).unwrap().kind {
            ElementKind::Legend { wrap_width, .. } => wrap_width.expect("ticked"),
            other => panic!("{other:?}"),
        };
        h.get_by_role_and_label(Role::CheckBox, "Wrap names").click();
        h.run_steps(3);
        got
    };
    let one_column = start(&mut h);
    assert_eq!(one_column, room_in(&h, 1), "the columns box, one");
    // A break at Rivers opens a second column: the room is that of two.
    h.state_mut().run("layout.update", json!({"element": legend, "columnBreaks": ["Rivers"]})).unwrap();
    h.run_steps(3);
    assert_eq!(start(&mut h), room_in(&h, 2), "one column break, two columns");
    assert!(room_in(&h, 2) < one_column);
    // In one row each class has a column, with no limit: the sample map has more classes than the
    // most columns a legend takes by its breaks or its box, and the start counts them all.
    h.state_mut().run("layout.update", json!({"element": legend, "columnBreaks": []})).unwrap();
    // A box wide enough that the room of 6 columns and of every entry differ above the 5 mm floor.
    h.state_mut().run("layout.update", json!({"element": legend, "oneRow": true, "x": 10, "w": 259})).unwrap();
    h.run_steps(3);
    let entries: usize = h
        .state()
        .session
        .project
        .maps
        .first()
        .map(|m| m.layers.iter().filter(|l| legend_lists(l)).map(|l| class_row_labels(l).len().max(1)).sum())
        .expect("the sample's map");
    assert!(entries > MAX_LEGEND_COLUMNS, "{entries} entries: more than a legend's columns box takes");
    assert_eq!(start(&mut h), room_in(&h, entries), "one row, a column for each entry");
}

/// A legend's line rows are made straight or a zigzag in the Format pane through layout.update, each
/// choice one undo step; the one already set sends nothing (#3736).
#[test]
fn a_legends_line_patch_is_picked_in_the_format_pane() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::map::layout::{ElementKind, LegendLinePatch};
    let (mut h, li, legend) = legend_format(vec2(1200.0, 900.0));
    let set = |h: &egui_kittest::Harness<'_, RustGisApp>| match &h.state().session.project.layouts[li].element(legend).unwrap().kind {
        ElementKind::Legend { line_patch, .. } => *line_patch,
        other => panic!("{other:?}"),
    };
    let shown = |h: &egui_kittest::Harness<'_, RustGisApp>| h.get_by_role_and_label(Role::ComboBox, "Line patch").value();
    let pick = |h: &mut egui_kittest::Harness<'_, RustGisApp>, item: &str| {
        h.get_by_role_and_label(Role::ComboBox, "Line patch").click();
        h.run_steps(2);
        // The item, not the combo box showing the same words.
        h.get_by_role_and_label(Role::Button, item).click();
        h.run_steps(3);
    };
    let depth = h.state().session.undo_depth();
    assert_eq!(shown(&h).as_deref(), Some("Zigzag"));
    pick(&mut h, "Zigzag");
    assert_eq!(h.state().session.undo_depth(), depth, "the one already set is no step");
    pick(&mut h, "Straight");
    assert_eq!(set(&h), LegendLinePatch::Straight);
    assert_eq!(shown(&h).as_deref(), Some("Straight"));
    pick(&mut h, "Zigzag");
    assert_eq!(set(&h), LegendLinePatch::Zigzag);
    assert_eq!(h.state().session.undo_depth(), depth + 2, "a step each");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.run_steps(3);
    assert_eq!((set(&h), shown(&h).as_deref()), (LegendLinePatch::Straight, Some("Straight")));
}

/// A legend's point symbols and row spacing are set in the Format pane through layout.update, each
/// one undo step, a value out of range settling on its limit (#3736).
#[test]
fn a_legend_takes_its_point_size_and_row_spacing_in_the_format_pane() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::map::layout::ElementKind;
    let (mut h, li, legend) = legend_format(vec2(1200.0, 900.0));
    let set = |h: &egui_kittest::Harness<'_, RustGisApp>| match &h.state().session.project.layouts[li].element(legend).unwrap().kind {
        ElementKind::Legend { scaling, .. } => (scaling.points_with_text, scaling.point_scale, scaling.row_gap),
        other => panic!("{other:?}"),
    };
    let depth = h.state().session.undo_depth();
    h.get_by_role_and_label(Role::ComboBox, "Point symbols").click();
    h.run_steps(2);
    h.get_by_role_and_label(Role::Button, "With the text").click();
    h.run_steps(3);
    assert_eq!(h.get_by_role_and_label(Role::ComboBox, "Point symbols").value().as_deref(), Some("With the text"));
    for (label, text) in [("Point scale", "150"), ("Row spacing", "900")] {
        h.get_by_role_and_label(Role::SpinButton, label).focus();
        h.run();
        h.event(egui::Event::Text(text.into()));
        h.run();
        h.key_press(egui::Key::Enter);
        h.run();
    }
    assert_eq!(set(&h), (true, 1.5, 3.0));
    assert_eq!(h.state().session.undo_depth(), depth + 3, "a step each");
}

/// The three levels of a legend's texts, as its element holds them.
fn legend_levels(h: &egui_kittest::Harness<'_, RustGisApp>, li: usize, legend: u32) -> rustgis_engine::map::layout::LegendStyles {
    match &h.state().session.project.layouts[li].element(legend).unwrap().kind {
        rustgis_engine::map::layout::ElementKind::Legend { styles, .. } => *styles,
        other => panic!("{other:?}"),
    }
}

/// A legend's title, layer name and label levels, in the order of their rows.
fn levels(h: &egui_kittest::Harness<'_, RustGisApp>, li: usize, legend: u32) -> [rustgis_engine::map::layout::LegendLevel; 3] {
    let styles = legend_levels(h, li, legend);
    [styles.title, styles.layer, styles.label]
}

/// Types `text` in the number box called `label` and presses Enter.
fn type_number(h: &mut egui_kittest::Harness<'_, RustGisApp>, label: &str, text: &str) {
    use egui_kittest::kittest::Queryable;
    h.get_by_role_and_label(egui::accesskit::Role::SpinButton, label).focus();
    h.run();
    h.event(egui::Event::Text(text.into()));
    h.run();
    h.key_press(egui::Key::Enter);
    h.run();
}

/// Each level's size in the Format pane (#3676), in percent of its usual one: one undo step, none
/// kept at 100 %, held to 50 to 300 %, and the other levels and keys left alone.
#[test]
fn a_legends_level_size_is_typed_in_the_format_pane() {
    let (mut h, li, legend) = legend_format(vec2(1200.0, 1100.0));
    for (i, label) in ["Title size", "Layer name size", "Label size"].into_iter().enumerate() {
        let before = levels(&h, li, legend);
        assert_eq!(before[i].size, None, "{label}");
        let undo = h.state().session.undo_depth();
        type_number(&mut h, label, "150");
        let mut expected = before;
        expected[i].size = Some(1.5);
        assert_eq!(levels(&h, li, legend), expected, "{label}");
        assert_eq!(h.state().session.undo_depth(), undo + 1, "{label}: one step");
        h.state_mut().run("edit.undo", json!({})).unwrap();
        h.run_steps(3);
        assert_eq!(levels(&h, li, legend), before, "{label}");
        type_number(&mut h, label, "150");
        type_number(&mut h, label, "100");
        assert_eq!(levels(&h, li, legend), before, "{label}: 100 % is the usual size, not kept");
        // Kept to the decimal the box shows, as the factor that reads so.
        for (typed, kept) in [("53.3", 0.533), ("53.33", 0.533), ("99.96", 1.0)] {
            type_number(&mut h, label, typed);
            assert_eq!(levels(&h, li, legend)[i].size, rustgis_engine::map::layout::LegendLevel::own_size(kept), "{label}: {typed}");
        }
        type_number(&mut h, label, "20");
        assert_eq!(levels(&h, li, legend)[i].size, Some(0.5), "{label}");
        type_number(&mut h, label, "900");
        assert_eq!(levels(&h, li, legend)[i].size, Some(3.0), "{label}");
    }
}

/// Each level's weight in the Format pane (#3676): its usual one, bold or regular.
#[test]
fn a_legends_level_weight_is_picked_in_the_format_pane() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    let (mut h, li, legend) = legend_format(vec2(1200.0, 1100.0));
    for (i, list) in ["Title weight", "Layer name weight", "Label weight"].into_iter().enumerate() {
        for (choice, bold) in [("Bold", Some(true)), ("Regular", Some(false)), ("Usual", None)] {
            let mut expected = levels(&h, li, legend);
            expected[i].bold = bold;
            let undo = h.state().session.undo_depth();
            h.get_by_role_and_label(Role::ComboBox, list).click();
            h.run_steps(2);
            h.get_by_role_and_label(Role::Button, choice).click();
            h.run_steps(3);
            assert_eq!(levels(&h, li, legend), expected, "{list}: {choice}");
            assert_eq!(h.state().session.undo_depth(), undo + 1, "{list}: {choice}: one step");
        }
    }
}

/// Each level's weight list says what its own usual weight is (#3676).
#[test]
fn a_legends_level_weight_says_what_usual_is_for_its_level() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    for (list, hint) in [
        ("Title weight", "Usual: bold"),
        ("Layer name weight", "Usual: bold over classes, regular for a layer drawn in one symbol"),
        ("Label weight", "Usual: regular"),
    ] {
        let (mut h, _, _) = legend_format(vec2(1200.0, 1100.0));
        h.get_by_role_and_label(Role::ComboBox, list).hover();
        h.run_steps(8);
        assert!(h.query_by_label(hint).is_some(), "{list}");
    }
}

/// Each level's ink check says that, unticked, the level's colour is its own (#3676).
#[test]
fn a_legends_level_ink_check_says_the_colour_is_the_levels_own() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    for check in ["Title in the legend's ink", "Layer name in the legend's ink", "Label in the legend's ink"] {
        let (mut h, _, _) = legend_format(vec2(1200.0, 1100.0));
        h.get_by_role_and_label(Role::CheckBox, check).hover();
        h.run_steps(8);
        let hint =
            "Unticked, the level keeps a colour of its own, starting at the legend's ink: a later change of that ink doesn't change it";
        assert!(h.query_by_label(hint).is_some(), "{check}");
    }
}

/// Each level's colour in the Format pane (#3676): the legend's ink while ticked; unticked, it
/// starts at that ink, so nothing changes on the page until another is picked.
#[test]
fn a_legends_level_colour_is_taken_at_the_legends_ink_and_given_back() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::map::Rgba;
    let (mut h, li, legend) = legend_format(vec2(1200.0, 1100.0));
    let rows = [
        ("Title in the legend's ink", "Title color"),
        ("Layer name in the legend's ink", "Layer name color"),
        ("Label in the legend's ink", "Label color"),
    ];
    for ink in [None, Some("#336699")] {
        h.state_mut().run("layout.update", json!({"layout": li, "element": legend, "color": ink})).unwrap();
        h.run_steps(3);
        for (i, (check, button)) in rows.into_iter().enumerate() {
            assert!(h.query_by_label(button).is_none(), "{button}: none while it follows the legend's ink");
            let before = levels(&h, li, legend);
            let undo = h.state().session.undo_depth();
            h.get_by_role_and_label(Role::CheckBox, check).click();
            h.run_steps(3);
            let mut expected = before;
            expected[i].color = Some(ink.map_or(rustgis_engine::map::layout::INK, |hex| Rgba::from_hex(hex).unwrap()));
            assert_eq!(levels(&h, li, legend), expected, "{check}");
            assert_eq!(h.state().session.undo_depth(), undo + 1, "{check}: one step");
            // On its own line: beside the check it is cut off once the words run longer (AGENTS.md "Reach").
            assert!(h.get_by_label(button).rect().top() >= h.get_by_role_and_label(Role::CheckBox, check).rect().bottom(), "{button}");
            h.get_by_role_and_label(Role::CheckBox, check).click();
            h.run_steps(3);
            assert_eq!(levels(&h, li, legend), before, "{check}");
        }
    }
}

/// The rows show the levels a command set (#3676), and take no change while the legend is locked.
#[test]
fn a_legends_level_rows_show_what_a_command_set_and_lock_with_the_legend() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::{NodeT, Queryable};
    let (mut h, li, legend) = legend_format(vec2(1200.0, 1100.0));
    let set = json!({"layout": li, "element": legend, "titleSizeFactor": 1.5, "titleBold": false, "titleColor": "#336699"});
    h.state_mut().run("layout.update", set).unwrap();
    h.run_steps(3);
    let size = h.get_by_role_and_label(Role::SpinButton, "Title size");
    assert_eq!(size.accesskit_node().numeric_value(), Some(150.0));
    let weight = h.get_by_role_and_label(Role::ComboBox, "Title weight");
    assert_eq!(weight.accesskit_node().value().as_deref(), Some("Regular"));
    assert!(h.query_by_label("Title color").is_some());
    h.state_mut().run("layout.update", json!({"layout": li, "element": legend, "locked": true})).unwrap();
    h.run_steps(3);
    for (role, name) in [(Role::SpinButton, "Title size"), (Role::ComboBox, "Title weight"), (Role::CheckBox, "Title in the legend's ink")]
    {
        assert!(h.get_by_role_and_label(role, name).accesskit_node().is_disabled(), "{name}");
    }
}

/// A harness on the Format pane, `size` wide and tall, with a map layout's legend selected.
fn legend_format(size: egui::Vec2) -> (egui_kittest::Harness<'static, RustGisApp>, usize, u32) {
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Fonts", "template": "map"})).unwrap();
    let legend = app.run("layout.addElement", json!({"kind": "legend"})).unwrap()["element"].as_u64().unwrap() as u32;
    let li = app.session.active_layout.unwrap();
    app.layout.selected = Some(legend);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(size).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(3);
    (h, li, legend)
}

/// A legend's Font in the Format pane (#3639): a generic family or a named one's fallback picked
/// from the list is stored as one undoable step.
#[test]
fn a_legends_font_is_picked_in_the_format_pane() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::map::layout::{ElementKind, FontFamily};
    const MISSING: &str = "A Family Nobody Has Installed 3639";
    // The families indexed, so a name is shown as not installed from the first frame.
    rustgis_engine::render::families::installed();
    let (mut h, li, legend) = legend_format(vec2(1200.0, 1100.0));
    let saved = move |h: &egui_kittest::Harness<'_, RustGisApp>| match &h.state().session.project.layouts[li].element(legend).unwrap().kind
    {
        ElementKind::Legend { font, font_name, .. } => (*font, font_name.clone()),
        other => panic!("{other:?}"),
    };
    let pick = |h: &mut egui_kittest::Harness<'_, RustGisApp>, list: &str, family: &str| {
        h.get_by_role_and_label(Role::ComboBox, list).click();
        h.run_steps(2);
        h.get_by_role_and_label(Role::Button, family).click();
        h.run_steps(3);
    };
    assert_eq!(saved(&h), (FontFamily::Sans, None));
    let undo = h.state().session.undo_depth();
    pick(&mut h, "Font", "Serif");
    assert_eq!(saved(&h), (FontFamily::Serif, None));
    assert_eq!(h.state().session.undo_depth(), undo + 1, "one step");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.run_steps(3);
    assert_eq!(saved(&h), (FontFamily::Sans, None), "one step undoes it");
    assert!(h.query_by_role_and_label(Role::ComboBox, "Fallback").is_none(), "a generic family needs none");

    h.state_mut().run("layout.update", json!({"element": legend, "font": MISSING, "fallback": "serif"})).unwrap();
    h.run_steps(3);
    let undo = h.state().session.undo_depth();
    pick(&mut h, "Fallback", "Sans-serif");
    assert_eq!(saved(&h), (FontFamily::Sans, Some(MISSING.to_string())), "the name is kept");
    assert_eq!(h.state().session.undo_depth(), undo + 1, "one step");
    pick(&mut h, "Font", "Serif");
    assert_eq!(saved(&h), (FontFamily::Serif, None), "a generic family drops the name");
}

/// A family this computer hasn't doesn't widen a legend's Format pane (#3639).
#[test]
fn a_legends_missing_font_does_not_widen_the_format_pane() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    rustgis_engine::render::families::installed();
    let (mut h, _, legend) = legend_format(vec2(320.0, 1400.0));
    // The right edge of the pane's column of fields, as the title's field fills it.
    let column = h.get_by_role_and_label(Role::TextInput, "Title").rect().right();
    let change = json!({"element": legend, "font": "A Family Nobody Has Installed 3639", "fallback": "serif"});
    h.state_mut().run("layout.update", change).unwrap();
    h.run_steps(4);
    for rect in [
        h.get_by_role_and_label(Role::ComboBox, "Font").rect(),
        h.get_by_label_contains("This font isn't installed here").rect(),
        h.get_by_role_and_label(Role::TextInput, "Title").rect(),
    ] {
        assert!(rect.right() <= column + 0.5, "{rect:?} past {column}");
    }
}

/// A grid's halo is on to start with in the Format pane, and set through layout.update.
#[test]
fn a_grids_halo_is_set_in_the_format_pane() {
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::map::layout::{ElementKind, GRID_HALO, TextHalo};
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Grid", "template": "map"})).unwrap();
    app.run("layout.addElement", json!({"kind": "grid"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let frame = app.session.project.layouts[li].elements.iter().find(|e| matches!(e.kind, ElementKind::MapFrame { .. })).unwrap().id;
    app.layout.selected = Some(frame);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 1600.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(3);
    let halo = |h: &egui_kittest::Harness<'_, RustGisApp>| match &h.state().session.project.layouts[li].element(frame).unwrap().kind {
        ElementKind::MapFrame { grid: Some(g), .. } => g.halo,
        _ => panic!("a frame with a grid"),
    };
    assert_eq!(halo(&h), GRID_HALO);
    assert!(h.query_by_label("Halo width").is_some());
    h.get_by_label("Halo").click();
    h.run_steps(3);
    assert_eq!(halo(&h), TextHalo { on: false, ..GRID_HALO });
    assert!(h.query_by_label("Halo width").is_none());
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(halo(&h), GRID_HALO);
}

/// A map frame's grids each have rows of their own (#4019): added, changed and removed there.
#[test]
fn several_grids_are_set_in_the_format_pane() {
    use egui_kittest::kittest::Queryable;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Grids"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let frame = app.session.project.layouts[li].first_frame().unwrap();
    app.run("layout.update", json!({"element": frame, "grid": {"step": 40}})).unwrap();
    app.run("ui.pane.format", json!({})).unwrap();
    app.layout.selected = Some(frame);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 2400.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(3);
    let steps = |app: &RustGisApp| {
        app.session.project.layouts[li].element(frame).unwrap().kind.grid_list().map(|g| (g.step, g.labels)).collect::<Vec<_>>()
    };
    h.get_by_label("Add Grid").click();
    h.run_steps(5);
    assert_eq!(steps(h.state()), [(40.0, true), (0.0, true)]);
    // The second grid's own Labels box changes it alone.
    h.get_all_by_role_and_label(egui::accesskit::Role::CheckBox, "Labels").nth(1).unwrap().click();
    h.run_steps(3);
    assert_eq!(steps(h.state()), [(40.0, true), (0.0, false)]);
    h.get_by_label("Remove Grid 1").click();
    h.run_steps(3);
    assert_eq!(steps(h.state()), [(0.0, false)]);
}

/// A coordinate system the command refused stays with its grid, to be corrected, when an earlier
/// grid is removed (#4019), whether it was refused just now or frames ago.
#[test]
fn removing_a_grid_keeps_a_refused_coordinate_system_for_the_next() {
    for earlier in [false, true] {
        a_refused_coordinate_system_after_a_removal(earlier);
    }
}

fn a_refused_coordinate_system_after_a_removal(refused_frames_ago: bool) {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Grids"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let frame = app.session.project.layouts[li].first_frame().unwrap();
    app.run("layout.update", json!({"element": frame, "grid": {"type": "measured", "step": 1000}})).unwrap();
    app.run("layout.update", json!({"element": frame, "grid": {"index": 1, "type": "measured", "step": 500}})).unwrap();
    app.run("ui.pane.format", json!({})).unwrap();
    app.layout.selected = Some(frame);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 2400.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(3);
    h.get_all_by_role_and_label(Role::TextInput, "Coordinate system").nth(1).unwrap().focus();
    h.run_steps(3);
    h.get_all_by_role_and_label(Role::TextInput, "Coordinate system").nth(1).unwrap().type_text("not a coordinate system");
    h.run_steps(3);
    if refused_frames_ago {
        // Focus moves to the first box: the second one's text is sent, refused and kept.
        h.get_all_by_role_and_label(Role::TextInput, "Coordinate system").next().unwrap().focus();
        h.run_steps(5);
    }
    h.get_by_label("Remove Grid 1").click();
    h.run_steps(5);
    let shown = h.get_all_by_role_and_label(Role::TextInput, "Coordinate system").next().unwrap().value();
    assert_eq!(shown.as_deref(), Some("not a coordinate system"));
}

/// A coordinate system being typed goes to its own grid when another one is removed (#4019).
#[test]
fn removing_a_grid_keeps_what_is_typed_for_another() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Grids"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let frame = app.session.project.layouts[li].first_frame().unwrap();
    app.run("layout.update", json!({"element": frame, "grid": {"type": "measured", "step": 1000}})).unwrap();
    app.run("layout.update", json!({"element": frame, "grid": {"index": 1, "type": "measured", "step": 500}})).unwrap();
    app.run("ui.pane.format", json!({})).unwrap();
    app.layout.selected = Some(frame);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 2400.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(3);
    h.get_all_by_role_and_label(Role::TextInput, "Coordinate system").nth(1).unwrap().focus();
    h.run_steps(3);
    h.get_all_by_role_and_label(Role::TextInput, "Coordinate system").nth(1).unwrap().type_text("EPSG:25832");
    h.run_steps(3);
    h.get_by_label("Remove Grid 1").click();
    h.run_steps(5);
    let grids: Vec<_> =
        h.state().session.project.layouts[li].element(frame).unwrap().kind.grid_list().map(|g| (g.step, g.crs.clone())).collect();
    assert_eq!(grids, [(500.0, Some("EPSG:25832".to_string()))]);
}

/// The frame of [`frame_with_grid_and_sections`] with three grids alike and a third section line.
fn frame_with_three_grids_and_sections() -> (RustGisApp, usize, u32) {
    let (mut app, li, frame) = frame_with_grid_and_sections();
    for n in 1..3 {
        app.run("layout.update", json!({"layout": li, "element": frame, "grid": {"index": n, "type": "measured"}})).unwrap();
    }
    app.run("layout.addElement", json!({"layout": li, "kind": "section", "frame": frame})).unwrap();
    super::follow_project(&mut app);
    (app, li, frame)
}

fn grid_crs(app: &RustGisApp, li: usize, frame: u32) -> Vec<Option<String>> {
    app.session.project.layouts[li].element(frame).unwrap().kind.grid_list().map(|g| g.crs.clone()).collect()
}

/// A grid removed from outside the pane: what was typed for another grid never lands on the one
/// that took its place (#4353).
#[test]
fn a_typed_crs_does_not_move_to_another_grid() {
    // Typed for the grid removed, then for the one after it.
    for typed in [0, 1] {
        let (mut app, li, frame) = frame_with_three_grids_and_sections();
        app.layout.typing.insert((li, frame, grid_field(&app, li, frame, typed)), "EPSG:25832".into());
        app.run("layout.addElement", json!({"layout": li, "kind": "grid", "frame": frame, "index": 0, "off": true})).unwrap();
        app.layout.drawn = None;
        super::save_drafts(&mut app);
        let crs = grid_crs(&app, li, frame);
        // Typed for the removed grid, no other one gets it; the last is never typed into.
        let untouched = if typed == 0 { &crs[..] } else { &crs[1..] };
        assert!(untouched.iter().all(Option::is_none), "typed in grid {typed}: {crs:?}");
        // The second grid's text followed it.
        assert_eq!(crs[0].as_deref(), (typed == 1).then_some("EPSG:25832"), "typed in grid {typed}: {crs:?}");
    }
}

/// An undo that puts a removed grid back: the text stays off the restored grid (#4353).
#[test]
fn a_typed_crs_does_not_move_to_a_grid_an_undo_restores() {
    let (mut app, li, frame) = frame_with_three_grids_and_sections();
    app.run("layout.addElement", json!({"layout": li, "kind": "grid", "frame": frame, "index": 0, "off": true})).unwrap();
    super::follow_project(&mut app);
    app.layout.typing.insert((li, frame, grid_field(&app, li, frame, 0)), "EPSG:25832".into());
    app.run("edit.undo", json!({})).unwrap();
    app.layout.drawn = None;
    super::save_drafts(&mut app);
    assert_eq!(grid_crs(&app, li, frame), [None, Some("EPSG:25832".to_string()), None]);
}

/// A line renamed from outside keeps that name: what was typed for it is dropped, for good.
#[test]
fn a_typed_section_name_is_dropped_when_its_line_is_renamed_from_outside() {
    let (mut app, li, frame) = frame_with_three_grids_and_sections();
    app.layout.typing.insert((li, frame, section_field(&app, li, frame, "A")), "North".into());
    app.run("layout.update", json!({"layout": li, "element": frame, "section": {"name": "A", "newName": "Z"}})).unwrap();
    super::follow_project(&mut app);
    app.layout.drawn = None;
    super::save_drafts(&mut app);
    assert_eq!(names_and_crs(&app, li, frame).0, ["Z", "B", "C"]);
    app.run("edit.undo", json!({})).unwrap();
    super::save_drafts(&mut app);
    assert_eq!(names_and_crs(&app, li, frame).0, ["A", "B", "C"]);
}

/// What was typed for a grid removed from outside is not saved to it when an undo brings it back.
#[test]
fn a_dropped_crs_does_not_come_back_with_its_grid() {
    let (mut app, li, frame) = frame_with_three_grids_and_sections();
    app.layout.typing.insert((li, frame, grid_field(&app, li, frame, 0)), "EPSG:25832".into());
    app.run("layout.addElement", json!({"layout": li, "kind": "grid", "frame": frame, "index": 0, "off": true})).unwrap();
    super::follow_project(&mut app);
    app.run("edit.undo", json!({})).unwrap();
    app.layout.drawn = None;
    super::save_drafts(&mut app);
    assert_eq!(grid_crs(&app, li, frame), [None, None, None]);
}

/// A line removed and another given its name before the pane looks again, as one script does.
#[test]
fn a_typed_section_name_does_not_rename_a_new_line_of_the_same_name() {
    let (mut app, li, frame) = frame_with_three_grids_and_sections();
    app.layout.typing.insert((li, frame, section_field(&app, li, frame, "A")), "North".into());
    app.session.run("layout.update", &json!({"layout": li, "element": frame, "section": {"name": "A", "remove": true}})).unwrap();
    app.session.run("layout.addElement", &json!({"layout": li, "kind": "section", "frame": frame})).unwrap();
    app.layout.drawn = None;
    super::save_drafts(&mut app);
    assert_eq!(names_and_crs(&app, li, frame).0, ["B", "C", "A"]);
}

/// A section line removed from outside the pane: the name typed for it renames no other (#4353).
#[test]
fn a_typed_section_name_does_not_rename_another_line() {
    let (mut app, li, frame) = frame_with_three_grids_and_sections();
    let (names, _) = names_and_crs(&app, li, frame);
    app.layout.typing.insert((li, frame, section_field(&app, li, frame, "A")), "North".into());
    app.run("layout.update", json!({"layout": li, "element": frame, "section": {"name": names[0], "remove": true}})).unwrap();
    app.layout.drawn = None;
    super::save_drafts(&mut app);
    assert_eq!(names_and_crs(&app, li, frame).0, names[1..]);
}

/// In the Format pane itself: the keys stay in the grid's or the line's box when an earlier one is
/// removed from outside, and what is typed is saved to it (#4353).
#[test]
fn the_box_being_typed_in_follows_its_grid_or_section_line() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    for (section, moved) in [(false, false), (true, false), (false, true), (true, true)] {
        let (mut app, li, frame) = frame_with_three_grids_and_sections();
        // A layout before it, to take away while its box is typed in.
        let li = if moved {
            app.run("layout.new", json!({"name": "Before"})).unwrap();
            app.run("layout.move", json!({"name": "Before", "to": 0})).unwrap();
            app.session.active_layout = Some(li + 1);
            li + 1
        } else {
            li
        };
        app.run("ui.pane.format", json!({})).unwrap();
        app.layout.selected = Some(frame);
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 6000.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                with_format(app, ui);
            },
            app,
        );
        h.run_steps(3);
        // The second grid's box, or line B's name.
        if section {
            h.query_all_by_role(Role::TextInput).find(|n| n.value().as_deref() == Some("B")).unwrap().focus();
        } else {
            h.query_all_by_role_and_label(Role::TextInput, "Coordinate system").nth(1).unwrap().focus();
        }
        h.run_steps(2);
        let focused = |h: &egui_kittest::Harness<'_, RustGisApp>, text: &str| {
            h.query_all_by_role(Role::TextInput).find(|n| n.is_focused()).unwrap().type_text(text)
        };
        focused(&h, if section { "1" } else { "EPSG:" });
        h.run_steps(2);
        if moved {
            h.state_mut().run("layout.remove", json!({"name": "Before"})).unwrap();
        } else if section {
            let off = json!({"layout": li, "element": frame, "section": {"name": "A", "remove": true}});
            h.state_mut().run("layout.update", off).unwrap();
        } else {
            h.state_mut().run("layout.addElement", json!({"layout": li, "kind": "grid", "frame": frame, "index": 0, "off": true})).unwrap();
        }
        let li = if moved { li - 1 } else { li };
        h.run_steps(3);
        if !section {
            focused(&h, "2056");
            h.run_steps(2);
        }
        h.key_press(egui::Key::Enter);
        h.run_steps(3);
        if section {
            let names = names_and_crs(h.state(), li, frame).0;
            let at = names.iter().position(|n| n.contains('1'));
            assert_eq!(at, Some(if moved { 1 } else { 0 }), "moved {moved}: {names:?}");
        } else {
            let crs = grid_crs(h.state(), li, frame);
            let at = crs.iter().position(|c| c.as_deref() == Some("EPSG:2056"));
            assert_eq!(at, Some(if moved { 1 } else { 0 }), "moved {moved}: {crs:?}");
        }
    }
}

/// Unticking Show grid with a coordinate system half typed saves it first, so an undo gives the
/// grid back with it (#4353).
#[test]
fn unticking_show_grid_saves_the_crs_being_typed_first() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    let (mut app, li, frame) = frame_with_grid_and_sections();
    app.run("ui.pane.format", json!({})).unwrap();
    app.layout.selected = Some(frame);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 3000.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(3);
    h.get_by_role_and_label(Role::TextInput, "Coordinate system").focus();
    h.run_steps(2);
    h.get_by_role_and_label(Role::TextInput, "Coordinate system").type_text("EPSG:2056");
    h.run_steps(2);
    h.get_by_label("Show grid").click();
    h.run_steps(3);
    assert_eq!(grid_crs(h.state(), li, frame), []);
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(grid_crs(h.state(), li, frame), [Some("EPSG:2056".to_string())]);
}

/// The number being typed for the second grid is still typed when the first is removed from
/// outside and the headers go (#4353).
#[test]
fn an_interval_being_typed_stays_when_its_grid_is_left_alone() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    let (mut app, li, frame) = frame_with_grid_and_sections();
    app.run("layout.update", json!({"layout": li, "element": frame, "grid": {"index": 1, "type": "measured"}})).unwrap();
    app.run("ui.pane.format", json!({})).unwrap();
    app.layout.selected = Some(frame);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 6000.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(3);
    h.query_all_by_role_and_label(Role::SpinButton, "Interval").nth(1).unwrap().focus();
    h.run_steps(2);
    h.event(egui::Event::Text("50".into()));
    h.run_steps(2);
    let off = json!({"layout": li, "kind": "grid", "frame": frame, "index": 0, "off": true});
    h.state_mut().run("layout.addElement", off).unwrap();
    h.run_steps(3);
    h.event(egui::Event::Text("0".into()));
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    let kind = &h.state().session.project.layouts[li].element(frame).unwrap().kind;
    assert_eq!(kind.grid_list().map(|g| g.step).collect::<Vec<_>>(), [500.0]);
}

/// Clicking and panning inside a map frame framed by a publication border or a neatline reaches
/// the map frame instead of selecting or dragging the border, while the border stays pickable on
/// its margin (#5858).
#[test]
fn layout_wizard_frame_and_neatline_do_not_block_map_click_or_pan() {
    let click = |h: &mut egui_kittest::Harness<'_, RustGisApp>, pos: Pos2| {
        let button = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        h.event(Event::PointerMoved(pos));
        h.step();
        h.event(button(true));
        h.step();
        h.event(button(false));
        h.run_steps(2);
    };
    let drag = |h: &mut egui_kittest::Harness<'_, RustGisApp>, from: Pos2, to: Pos2, modifiers: Modifiers| {
        let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers };
        h.event(Event::PointerMoved(from));
        h.step();
        h.event(button(from, true));
        h.step();
        h.event(Event::PointerMoved(to));
        h.step();
        h.event(button(to, false));
        h.run_steps(3);
    };
    let center_of = |h: &egui_kittest::Harness<'_, RustGisApp>, li: usize, id: u32| {
        let ElementKind::MapFrame { center, .. } = h.state().session.project.layouts[li].element(id).unwrap().kind else {
            panic!("not a map frame");
        };
        center
    };
    let harness_for = |app: RustGisApp| {
        let area = Rc::new(Cell::new(Rect::NOTHING));
        let shown = area.clone();
        let mut fonts = false;
        let h = egui_kittest::Harness::builder().with_size(vec2(1000.0, 760.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                shown.set(ui.available_rect_before_wrap());
                super::show(app, ui);
            },
            app,
        );
        (h, area)
    };

    // 1. Publication layout (Layout Wizard defaults): "Frame" sits above "Map Frame".
    let mut app = RustGisApp::with_sample();
    app.run("layout.publication", json!({})).unwrap();
    let li = app.session.active_layout.unwrap();
    let layout = app.session.project.layouts[li].clone();
    let frame_id = layout.first_frame().unwrap();
    let border = layout.elements.iter().find(|e| e.name == "Frame").unwrap().clone();
    let frame = layout.element(frame_id).unwrap().clone();
    assert!(
        layout.draw_order(border.id).unwrap().0 > layout.draw_order(frame_id).unwrap().0,
        "the publication border is drawn over the map frame"
    );
    let (mut h, area) = harness_for(app);
    h.run_steps(3);
    let (page, s) = page_rect(&h.state().layout, area.get(), &layout);
    let map_mm = (frame.x + frame.w / 2.0, frame.y + frame.h / 2.0);
    assert_eq!(layout.hit(map_mm.0, map_mm.1), Some(frame_id));
    click(&mut h, to_screen(page, s, map_mm));
    assert_eq!(h.state().layout.selected, Some(frame_id), "click inside map selects map frame");

    let before_center = center_of(&h, li, frame_id);
    let before_border = (border.x, border.y);
    h.state_mut().layout.navigate = true;
    let map_pos = to_screen(page, s, map_mm);
    drag(&mut h, map_pos, map_pos + vec2(30.0, 20.0), Modifiers::NONE);
    let after_center = center_of(&h, li, frame_id);
    assert_ne!(after_center, before_center, "Pan/Zoom Map pans the map frame");
    let border_now = h.state().session.project.layouts[li].element(border.id).unwrap();
    assert_eq!((border_now.x, border_now.y), before_border, "the border stays put");

    let margin_mm = (border.x + 1.0, border.y + 1.0);
    assert_eq!(layout.hit(margin_mm.0, margin_mm.1), Some(border.id), "margin point hits only the border");
    click(&mut h, to_screen(page, s, margin_mm));
    assert_eq!(h.state().layout.selected, Some(border.id), "click on margin still selects the border");

    // 2. Letter layout with a Neatline added on top.
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"page": "letter"})).unwrap();
    let li = app.session.active_layout.unwrap();
    app.run("layout.addElement", json!({"layout": li, "kind": "rectangle"})).unwrap();
    let layout = app.session.project.layouts[li].clone();
    let frame_id = layout.first_frame().unwrap();
    let neat = layout.elements.iter().find(|e| e.name == "Neatline").unwrap().clone();
    let frame = layout.element(frame_id).unwrap().clone();
    let (mut h, area) = harness_for(app);
    h.run_steps(3);
    let (page, s) = page_rect(&h.state().layout, area.get(), &layout);
    let map_mm = (frame.x + frame.w / 2.0, frame.y + frame.h / 2.0);
    assert_eq!(layout.hit(map_mm.0, map_mm.1), Some(frame_id));
    click(&mut h, to_screen(page, s, map_mm));
    assert_eq!(h.state().layout.selected, Some(frame_id), "click inside neatline selects map frame");

    let before_center = center_of(&h, li, frame_id);
    h.state_mut().layout.navigate = true;
    let map_pos = to_screen(page, s, map_mm);
    drag(&mut h, map_pos, map_pos + vec2(30.0, 20.0), Modifiers::NONE);
    assert_ne!(center_of(&h, li, frame_id), before_center, "Pan/Zoom Map pans the map frame under a neatline");
    let neat_now = h.state().session.project.layouts[li].element(neat.id).unwrap();
    assert_eq!((neat_now.x, neat_now.y), (neat.x, neat.y), "the neatline stays put");

    let margin_mm = (neat.x + 1.0, neat.y + 1.0);
    assert_eq!(layout.hit(margin_mm.0, margin_mm.1), Some(neat.id), "neatline margin hits the neatline");
    click(&mut h, to_screen(page, s, margin_mm));
    assert_eq!(h.state().layout.selected, Some(neat.id), "click on neatline margin selects the neatline");
}

#[test]
fn editing_polygon_coordinates_keeps_the_boundary_open() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"template":"blank"})).unwrap();
    let id = app
        .run(
            "layout.addElement",
            json!({"kind":"text","text":"Test","x":10,"y":10,"w":80,"h":60,
        "flowPolygon":[[0.1,0],[0.9,0],[0.5,1]]}),
        )
        .unwrap()["element"]
        .as_u64()
        .unwrap() as u32;
    app.layout.selected = Some(id);
    app.run("ui.pane.format", json!({})).unwrap();
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200., 900.)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            crate::widgets::note_escape(ui.ctx());
            crate::chrome::shortcuts(app, &ui.ctx().clone());
            with_format(app, ui);
        },
        app,
    );
    h.run_steps(4);
    h.get_by_label("Edit vertices").click();
    h.run_steps(3);
    // Applying an untouched inset triangle must preserve the box used
    // for rotation and for restoring rectangular text.
    let li = h.state().session.active_layout.unwrap();
    let before = h.state().session.project.layouts[li].clone();
    h.get_by_label("Apply changes").click();
    h.run_steps(3);
    assert!(!h.state().layout.drawing_text());
    assert_eq!(h.state().session.project.layouts[li], before);
    h.get_by_label("Edit vertices").click();
    h.run_steps(3);
    for key in [egui::Key::Enter, egui::Key::Escape] {
        h.get_by_role_and_label(Role::SpinButton, "X (mm)").focus();
        h.run_steps(3);
        h.event(egui::Event::Text("15".into()));
        h.run_steps(2);
        h.key_press(key);
        h.run_steps(3);
        assert!(h.state().layout.drawing_text(), "{key:?} belongs to the coordinate field");
    }
}
