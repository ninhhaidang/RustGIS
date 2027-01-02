//! What the session says of heights converted without the best model's grid.

use super::*;

/// Heights converted again by a less accurate model are said as heights, not as places.
#[test]
fn heights_approximated_again_are_said_as_heights() {
    let mut s = Session::new(Project::default());
    let of = |approximated, heights, layer: &str| {
        let (from, to) = ("heights above the ellipsoid".into(), "NAVD88 height".into());
        let label = rustgis_data::raster::crs::HeightsSaid { approximated, heights, layer: layer.into(), from, to }.label();
        (format!("HEIGHTS {label}"), label)
    };
    let heights = of(1, 2, "wells");
    let mark = s.notice_mark();
    s.note_grid_conversions(std::slice::from_ref(&heights));
    s.say_grid_notes();
    s.note_grid_conversions(std::slice::from_ref(&heights));
    s.say_grid_notes();
    // With another layer's, not said yet: one notice of the loss.
    s.note_grid_conversions(&[heights, of(3, 3, "springs")]);
    s.say_grid_notes();
    let said: Vec<String> = s
        .notices_since(mark)
        .iter()
        .filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::ApproximatedTransformation))
        .map(|n| n.text.clone())
        .collect();
    assert_eq!(said.len(), 3, "{said:?}");
    assert!(said[0].starts_with("Heights converted (1 of 2 in wells, heights above the ellipsoid to NAVD88 height): "), "{said:?}");
    let again = "1 conversion of heights used a less accurate geoid model or transformation, for want of a grid, as said before";
    assert_eq!(said[1], again);
    assert!(
        said[2].starts_with("Heights converted (3 of 3 in springs, heights above the ellipsoid to NAVD88 height): ")
            && said[2].ends_with(again),
        "{said:?}"
    );
}

/// A login in a layer's name is redacted before the name is cut, which would leave part of it.
#[test]
fn a_login_cut_in_a_notice_of_heights_is_redacted() {
    use crate::render::rustgis_tiles::logins;
    let secret = "synthetic-heights-login-7f3a91";
    let method = logins::Method::Header("X-Key".into());
    let binding = logins::activate("https://heights-notice.invalid", "synthetic-heights", method, secret, false).unwrap();
    let label = rustgis_data::raster::crs::HeightsSaid {
        approximated: 1,
        heights: 2,
        layer: format!("{} {secret}", "w".repeat(60)),
        from: "EGM96 height".into(),
        to: "NAVD88 height".into(),
    }
    .label();
    let mut s = Session::new(Project::default());
    s.note_grid_conversions(&[(format!("HEIGHTS {label}"), label)]);
    s.say_grid_notes();
    logins::deactivate(&binding);
    let said = s.notices.iter().map(|n| n.text.clone()).collect::<Vec<_>>();
    assert!(said.len() == 1 && said[0].contains("1 of 2 in www"), "{said:?}");
    assert!(!said[0].contains(&secret[..10]), "{said:?}");
}
