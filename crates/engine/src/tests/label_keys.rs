//! A rendered frame says which layer's feature each placed label is of (#4178).

use super::*;

fn frame(s: &mut Session) -> rustgis_render::Rendered {
    let view = rustgis_render::View { width: 1000.0, height: 700.0, pixels_per_point: 1.0, camera: s.map().camera, sky: false };
    rustgis_render::render_offscreen(s.map_mut(), &view).expect("a frame")
}

/// Every keyed label is its own feature's: its text is the label field's value for that feature.
/// The sample's labels are all of the Default class (class 0, the only one its layers have).
fn assert_paired(s: &Session, frame: &rustgis_render::Rendered) -> usize {
    let keyed: Vec<_> = frame.keyed_labels().collect();
    for (key, label) in &keyed {
        let layer = s.map().layers.iter().find(|l| l.id == key.0).unwrap_or_else(|| panic!("{}: its layer exists", label.text));
        let row = layer
            .dataset
            .features
            .rows()
            .position(|f| f.id() == key.1)
            .unwrap_or_else(|| panic!("{}: its feature is one of the layer's", label.text));
        assert_eq!(key.2, 0, "{}: the Default class", label.text);
        let field = layer.dataset.field_index(&layer.labels.default.field).expect("the label field");
        assert_eq!(label.text, layer.dataset.value(row, field).to_string(), "{}: the text is its feature's", label.text);
    }
    keyed.len()
}

#[test]
fn a_rendered_frame_names_the_feature_of_each_placed_label() {
    let mut s = world();
    let frame = frame(&mut s);
    assert!(assert_paired(&s, &frame) > 0, "the sample's countries are labelled");
}

#[test]
fn graphics_text_has_no_key_and_the_others_keep_theirs() {
    let mut s = world();
    let first = frame(&mut s);
    let unkeyed = first.labels.len() - assert_paired(&s, &first);
    s.run("graphics.add", &json!({"shape": "text", "points": [[0, 0]], "text": "A note"})).unwrap();
    let frame = frame(&mut s);
    let keyed = assert_paired(&s, &frame);
    assert!(keyed > 0);
    assert_eq!(frame.labels.len() - keyed, unkeyed + 1, "the text graphic is placed, with no key");
}
