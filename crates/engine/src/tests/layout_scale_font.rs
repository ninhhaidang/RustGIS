use super::*;

/// A publication's scale bar box is measured again for the labels' new face, as for any other
/// change to them.
#[test]
fn a_publication_scale_box_follows_the_bars_font() {
    if !rustgis_render::fonts::serif_available() {
        return;
    }
    let mut s = world();
    s.run("layout.publication", &json!({"profile": "thesis-half", "extent": [-46.8, -11.6, -38.5, -2.2]})).unwrap();
    let li = s.project.layouts.len() - 1;
    let named = |s: &Session, n: &str| s.project.layouts[li].elements.iter().find(|e| e.name == n).unwrap().clone();
    let auto = |s: &Session| crate::cmd::layout::scale_box_auto(s, li).expect("an automatic box");
    let bar = named(&s, "Scale Bar").id;
    // A unit after the bar, whose width follows the face.
    let unit = json!({"layout": li, "element": bar, "unitLabel": "Kilometres", "unitLabelPosition": "afterBar"});
    s.run("layout.update", &unit).unwrap();
    let sans = named(&s, "Scale Box").w;
    s.run("layout.update", &json!({"layout": li, "element": bar, "font": "serif"})).unwrap();
    let serif = named(&s, "Scale Box").w;
    assert!((auto(&s) - sans).abs() > 0.05, "the faces measure differently: {sans} vs {}", auto(&s));
    assert!((serif - auto(&s)).abs() < 0.01, "measured for the serif: {serif} vs {}", auto(&s));
}
