//! Discover references that layouts and presentations resolve in a particular map.
//! Visit each owner once. A rename can update both names of a profile, while
//! removal counts one affected element even when both names disappear.
use rustgis_map::layout::{Element, ElementKind, FrameShape};
use rustgis_map::presentation::PageKind;

pub(super) enum Reference<'a> {
    Element { layer: &'a mut String, fills: Option<&'a mut String> },
    Text(&'a mut String),
    Series(&'a mut String),
    Title(&'a mut String),
}

pub(super) fn frames<'a>(elements: &'a [Element], map: &'a str) -> impl Iterator<Item = u32> + 'a {
    elements.iter().filter_map(move |e| match &e.kind {
        ElementKind::MapFrame { map: name, .. } if name.eq_ignore_ascii_case(map) => Some(e.id),
        _ => None,
    })
}

/// Only the series selector needs updating for a change of case.
pub(super) fn series(project: &mut crate::Project, map: &str, mut visit: impl FnMut(&mut String)) {
    for layout in &mut project.layouts {
        if let Some(index) = &mut layout.series
            && frames(&layout.elements, map).any(|id| id == index.frame)
        {
            visit(&mut index.layer);
        }
    }
}

pub(super) fn publications(project: &mut crate::Project, map: &str, mut visit: impl FnMut(Reference<'_>)) {
    for layout in &mut project.layouts {
        let ids: Vec<_> = frames(&layout.elements, map).collect();
        if ids.is_empty() {
            continue;
        }
        // Statistics in a text use the first frame, regardless of element order.
        let reads_text = layout.first_frame().is_some_and(|id| ids.contains(&id));
        for element in &mut layout.elements {
            let reference = match &mut element.kind {
                ElementKind::Table { frame, layer, .. }
                | ElementKind::Chart { frame, layer, .. }
                | ElementKind::Colorbar { frame, layer: Some(layer), .. }
                    if ids.contains(frame) =>
                {
                    Reference::Element { layer, fills: None }
                }
                ElementKind::Profile(p) if ids.contains(&p.frame) => {
                    Reference::Element { layer: &mut p.layer, fills: p.fills.as_mut().map(|f| &mut f.layer) }
                }
                ElementKind::Bivariate(key) if ids.contains(&key.frame) => Reference::Element { layer: &mut key.layer, fills: None },
                ElementKind::MapFrame { shape: FrameShape::Layer { layer, .. }, .. } if ids.contains(&element.id) => {
                    Reference::Element { layer, fills: None }
                }
                ElementKind::Text { text, literal: false, .. } if reads_text => Reference::Text(text),
                _ => continue,
            };
            visit(reference);
        }
        if let Some(series) = &mut layout.series
            && ids.contains(&series.frame)
        {
            visit(Reference::Series(&mut series.layer));
        }
    }
    for page in project.presentations.iter_mut().flat_map(|p| &mut p.pages) {
        if matches!(&page.kind, PageKind::Map { map: name, .. } if name.eq_ignore_ascii_case(map)) {
            visit(Reference::Title(&mut page.title));
        }
    }
}
