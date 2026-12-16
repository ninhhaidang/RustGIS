//! Projected copies of the same geometry, shared between the layers that hold it. A tool that
//! adds fields to a layer's rows in a new layer, such as Join Field, makes a layer whose rows
//! share their geometry with the one it read ([`Features::shares_geometry`]); drawn, each would
//! otherwise make its own copy of that geometry in the map's projection, as large as the geometry
//! itself. The copies are listed here without being held: one lives as long as a layer holds it,
//! and a layer drawn later with the same geometry, in the same system and projection, takes it.
//!
//! [`Features::shares_geometry`]: rustgis_data::Features::shares_geometry

use std::sync::{Arc, Mutex, Weak};

use rustgis_data::Geometry;
use rustgis_data::raster::Crs;
use rustgis_geom::Extent;

/// A projected copy of one geometry, as [`crate::Layer::projected_in`] made it.
#[derive(Clone)]
pub(crate) struct Shared {
    pub(crate) geoms: Arc<Vec<Option<Geometry>>>,
    pub(crate) extents: Arc<Vec<Extent>>,
    pub(crate) vertices: usize,
    /// How many features have a place that can't be given in longitude/latitude, when the copy
    /// counted them (a layer held in another system).
    pub(crate) unplaced: Option<Result<usize, String>>,
}

struct Kept {
    /// The geometry it is a copy of ([`rustgis_data::Features::geometry_key`]).
    shapes: Weak<()>,
    /// The system that geometry is held in.
    crs: Crs,
    /// The projection, by the key layers keep their copies by ([`crate::Layer::is_cached`]).
    key: String,
    /// The datum grids there were when it was made ([`grid_generation`]): one that arrives since
    /// can move its places, so it is made again.
    ///
    /// [`grid_generation`]: rustgis_data::raster::crs::grid_generation
    grids: u64,
    geoms: Weak<Vec<Option<Geometry>>>,
    extents: Weak<Vec<Extent>>,
    vertices: usize,
    unplaced: Option<Result<usize, String>>,
}

impl Kept {
    fn live(&self) -> bool {
        self.shapes.strong_count() > 0 && self.geoms.strong_count() > 0 && self.extents.strong_count() > 0
    }
}

static KEPT: Mutex<Vec<Kept>> = Mutex::new(Vec::new());

fn kept() -> std::sync::MutexGuard<'static, Vec<Kept>> {
    // The list holds no data of its own, only the way to copies layers hold: recover it.
    KEPT.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The copy of geometry `shapes`, held in `crs`, in the projection `key` names, made with the
/// datum grids of generation `grids`, while a layer holds one.
pub(crate) fn find(shapes: &Weak<()>, crs: Crs, key: &str, grids: u64) -> Option<Shared> {
    let mut kept = kept();
    kept.retain(Kept::live);
    let k = kept.iter().find(|k| k.shapes.ptr_eq(shapes) && k.crs == crs && k.key == key && k.grids == grids)?;
    Some(Shared { geoms: k.geoms.upgrade()?, extents: k.extents.upgrade()?, vertices: k.vertices, unplaced: k.unplaced.clone() })
}

/// Lets a layer drawn later with the same geometry take `copy`, made with the datum grids of
/// generation `grids` ([`find`]).
pub(crate) fn keep(shapes: Weak<()>, crs: Crs, key: &str, grids: u64, copy: &Shared) {
    let mut kept = kept();
    kept.retain(|k| k.live() && !(k.shapes.ptr_eq(&shapes) && k.crs == crs && k.key == key));
    kept.push(Kept {
        shapes,
        crs,
        key: key.to_string(),
        grids,
        geoms: Arc::downgrade(&copy.geoms),
        extents: Arc::downgrade(&copy.extents),
        vertices: copy.vertices,
        unplaced: copy.unplaced.clone(),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A copy made before a datum grid arrived isn't taken after it: the grid can move its places.
    #[test]
    fn a_copy_from_before_a_grid_arrived_is_made_again() {
        let shapes = Arc::new(());
        let copy = Shared { geoms: Arc::new(vec![None]), extents: Arc::new(vec![Extent::EMPTY]), vertices: 0, unplaced: None };
        keep(Arc::downgrade(&shapes), Crs::LonLat, "grid-test", 7, &copy);
        assert!(find(&Arc::downgrade(&shapes), Crs::LonLat, "grid-test", 7).is_some(), "the same grids share it");
        assert!(find(&Arc::downgrade(&shapes), Crs::LonLat, "grid-test", 8).is_none(), "a grid arrived since");
    }
}
