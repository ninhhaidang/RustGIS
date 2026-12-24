//! Allocation accounting for the chunks of a complete traversal (drawing, exports).
use crate::memory::allocation_block;
use crate::{DataError, Extent, Feature, Geometry, Value};
use std::mem::size_of;

/// Allocated vector storage owned by a geometry, excluding the enum in its containing array.
pub fn geometry_bytes(g: &Geometry) -> usize {
    let ring = |r: &Vec<crate::Coord>| r.capacity().saturating_mul(size_of::<crate::Coord>());
    let parts = |p: &Vec<Vec<crate::Coord>>| {
        p.iter().fold(p.capacity().saturating_mul(size_of::<Vec<crate::Coord>>()), |n, r| n.saturating_add(ring(r)))
    };
    match g {
        Geometry::Point(_) => 0,
        Geometry::MultiPoint(p) => ring(p),
        Geometry::Line(p) => parts(p),
        Geometry::Polygon(p) => {
            p.iter().fold(p.capacity().saturating_mul(size_of::<Vec<Vec<crate::Coord>>>()), |n, r| n.saturating_add(parts(r)))
        }
    }
}

/// Heap storage owned by a row, including unused capacity and attribute strings.
pub fn feature_bytes(f: &Feature) -> usize {
    let attrs = f.attrs.iter().fold(f.attrs.capacity().saturating_mul(size_of::<Value>()), |n, v| {
        n.saturating_add(match v {
            Value::Text(s) => s.capacity(),
            _ => 0,
        })
    });
    attrs.saturating_add(shape_bytes(f))
}

/// Heap storage owned by a row's geometry, and by its heights and measures when it carries them.
pub(crate) fn shape_bytes(f: &Feature) -> usize {
    let zm = f.zm.as_deref().map_or(0, |zm| size_of::<crate::Zm>().saturating_add(zm.heap_bytes(&|bytes| bytes)));
    f.geometry.as_ref().map_or(0, geometry_bytes).saturating_add(zm)
}

/// Actual allocated chunk storage, including spare capacity.
pub fn features_bytes(features: &Vec<Feature>) -> usize {
    features.iter().fold(features.capacity().saturating_mul(size_of::<Feature>()), |n, f| n.saturating_add(feature_bytes(f)))
}

/// Gathers features into chunks of at most `bytes` of owned storage for
/// [`FeatureSource::visit_chunks`](super::FeatureSource::visit_chunks), handing each to the
/// visitor as it fills. A feature larger than the target on its own is handed over alone.
pub(crate) struct Chunker<'a> {
    bytes: usize,
    used: usize,
    features: Vec<Feature>,
    visit: &'a mut dyn FnMut(Vec<Feature>) -> crate::Result<()>,
}

impl<'a> Chunker<'a> {
    /// Refuses a zero target, which no feature fits.
    pub(crate) fn new(bytes: usize, visit: &'a mut dyn FnMut(Vec<Feature>) -> crate::Result<()>) -> crate::Result<Self> {
        if bytes == 0 {
            return Err(crate::DataError::Format("the chunk memory budget is zero".into()));
        }
        Ok(Chunker { bytes, used: 0, features: Vec::new(), visit })
    }

    /// Adds a feature, first handing over the chunk it would overflow.
    pub(crate) fn push(&mut self, feature: Feature) -> crate::Result<()> {
        let size = feature_bytes(&feature).saturating_add(size_of::<Feature>());
        if !self.features.is_empty() && self.used.saturating_add(size) > self.bytes {
            self.flush()?;
        }
        // A geometry is indivisible: a row bigger than the target is kept whole rather than
        // dropped or failing the whole traversal.
        if size > self.bytes {
            return (self.visit)(vec![feature]);
        }
        self.used = self.used.saturating_add(size);
        self.features.push(feature);
        Ok(())
    }

    /// Hands over the features gathered so far, if any.
    pub(crate) fn flush(&mut self) -> crate::Result<()> {
        if self.features.is_empty() {
            return Ok(());
        }
        let mut chunk = std::mem::take(&mut self.features);
        chunk.shrink_to_fit();
        self.used = 0;
        (self.visit)(chunk)
    }
}

/// A streamed row kept for a copy clipped to `extent` (in longitude/latitude): `None` when it has
/// no shape or its shape's extent there misses `extent`, else the row with exactly `width` values
/// (cut, or padded with nulls) and the heap bytes it holds. `to_lonlat` takes the row's shape from
/// the system its source gives it in ([`super::FeatureSource::coord_crs`]) to longitude/latitude,
/// where its extent is compared; the row is kept in its own. Fails, rather than aborting, when the
/// values can't be allocated.
pub fn clip_row(
    mut row: Feature,
    extent: &Extent,
    width: usize,
    to_lonlat: &crate::raster::Reprojection,
) -> Result<Option<(Feature, usize)>, DataError> {
    // A place at a time, without a converted copy of the shape; one that can't be converted is
    // left out of the extent, as a converted copy's missing place is.
    let lonlat = |g: &crate::Geometry| {
        if to_lonlat.is_identity() {
            return g.extent();
        }
        let mut e = Extent::EMPTY;
        g.for_each_coord(|c| {
            if let Some(m) = to_lonlat.point(c) {
                e.expand(m);
            }
        });
        e
    };
    if row.geometry.as_ref().is_none_or(|g| !lonlat(g).intersects(extent)) {
        return Ok(None);
    }
    row.attrs.truncate(width);
    row.attrs
        .try_reserve(width.saturating_sub(row.attrs.len()))
        .map_err(|_| DataError::Format("not enough memory for the copied attributes".into()))?;
    row.attrs.resize(width, Value::Null);
    let bytes = feature_bytes(&row);
    Ok(Some((row, bytes)))
}

/// A traversal either batches rows for a window or export, or gives them to a whole-layer
/// reader as they are decoded. Only the whole reader needs to measure its decoder's memory.
pub(crate) enum ReadRows<'a> {
    Chunks(Chunker<'a>),
    Whole {
        check_workspace: &'a dyn Fn(usize) -> crate::Result<()>,
        /// Only server walks use this to choose how to measure the WKB decode.
        #[cfg_attr(target_arch = "wasm32", allow(dead_code, reason = "only native server-row admission reads the budget"))]
        workspace_left: Option<&'a dyn Fn() -> usize>,
        visit: &'a mut dyn FnMut(Feature, usize) -> crate::Result<()>,
        /// Tracks mixed features and budget refusals when a read takes one row per geometry
        /// type for each mixed feature ([`super::FeatureSource::visit_every_kind`]).
        split: Option<&'a super::split::SplitProgress>,
    },
}

impl<'a> ReadRows<'a> {
    pub(crate) fn is_whole(&self) -> bool {
        matches!(self, ReadRows::Whole { .. })
    }

    /// Progress of a read that takes every geometry type of mixed features.
    pub(crate) fn split(&self) -> Option<&'a super::split::SplitProgress> {
        if let ReadRows::Whole { split, .. } = self { *split } else { None }
    }

    /// Bytes left in the read budget beside rows already kept, when the caller provides it.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn workspace_left(&self) -> Option<usize> {
        if let ReadRows::Whole { workspace_left, .. } = self { workspace_left.map(|left| left()) } else { None }
    }

    pub(crate) fn check_workspace(&self, bytes: usize) -> crate::Result<()> {
        if let ReadRows::Whole { check_workspace, .. } = self { check_workspace(bytes) } else { Ok(()) }
    }

    pub(crate) fn workspace_check(&self) -> Option<&'a dyn Fn(usize) -> crate::Result<()>> {
        if let ReadRows::Whole { check_workspace, .. } = self { Some(*check_workspace) } else { None }
    }

    /// A whole reader budgets every per-field loss count before allocating any of them.
    pub(crate) fn reserve_counts<const N: usize>(&self, width: usize, counts: [&mut Vec<usize>; N], beside: usize) -> crate::Result<usize> {
        if !self.is_whole() {
            return Ok(0);
        }
        let bytes = allocation_block(width.saturating_mul(size_of::<usize>())).saturating_mul(N);
        self.check_workspace(beside.saturating_add(bytes))?;
        for count in counts {
            count
                .try_reserve_exact(width)
                .map_err(|_| crate::DataError::Format("not enough memory for the reader's field counts".into()))?;
        }
        Ok(bytes)
    }

    pub(crate) fn push(&mut self, row: Feature, decoder: impl FnOnce() -> usize) -> crate::Result<()> {
        match self {
            ReadRows::Chunks(chunks) => chunks.push(row),
            ReadRows::Whole { visit, .. } => visit(row, decoder()),
        }
    }

    pub(crate) fn finish(&mut self) -> crate::Result<()> {
        match self {
            ReadRows::Chunks(chunks) => chunks.flush(),
            ReadRows::Whole { .. } => Ok(()),
        }
    }
}
