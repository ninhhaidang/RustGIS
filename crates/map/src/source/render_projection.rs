//! Exact projected geometry from recent linked-layer chunks. The row IDs must match in order,
//! so a chunk from one view cannot be installed on another chunk's attributes.
use crate::{Layer, Unplaced};
use rustgis_data::{Geometry, memory::allocation_block, source::FeatureSource};
use rustgis_geom::Extent;
use std::sync::{Arc, Mutex, Weak};

#[derive(Clone)]
struct Projection {
    shapes: Arc<Vec<Option<Geometry>>>,
    extents: Arc<Vec<Extent>>,
    vertices: usize,
    unplaced: Option<usize>,
}

impl Projection {
    fn capture(layer: &Layer, key: &str) -> Option<Self> {
        if layer.projected_own || layer.projected.is_empty() || !layer.is_cached(key) {
            return None;
        }
        let unplaced = if layer.dataset.coord_crs() == rustgis_data::raster::Crs::LonLat {
            None
        } else {
            // Redraw a held chunk whose projection does not have a current loss count.
            let counted = &layer.flat_unplaced;
            if !counted.fits(layer) {
                return None;
            }
            Some(*counted.count.as_ref().ok()?)
        };
        Some(Self {
            shapes: Arc::clone(&layer.projected),
            extents: Arc::clone(&layer.projected_extents),
            vertices: layer.projected_vertices,
            unplaced,
        })
    }

    fn install(&self, layer: &mut Layer, key: &str) {
        let crs = layer.dataset.coord_crs();
        layer.projected = Arc::clone(&self.shapes);
        if !Arc::ptr_eq(&layer.projected_extents, &self.extents) {
            // An index of other boxes goes with them.
            layer.hit_index = Default::default();
        }
        layer.projected_extents = Arc::clone(&self.extents);
        layer.projected_vertices = self.vertices;
        layer.projected_own = false;
        layer.projected_rev = layer.geometry_rev;
        layer.projected_shapes = layer.dataset.features.geometry_key();
        layer.projected_for.clear();
        layer.projected_for.push_str(key);
        layer.projected_crs = Some(crs);
        layer.thinned = Default::default();
        layer.flat_unplaced = self.unplaced.map_or_else(Unplaced::default, |n| Unplaced::new(layer, Ok(n)));
    }

    fn bytes(&self) -> usize {
        // Each Arc allocation contains a Vec header and its strong and weak reference counts.
        // Use the same allocator overhead and alignment estimate as for the buffers.
        let arc_headers = 2 * allocation_block(size_of::<Vec<Extent>>() + 2 * size_of::<usize>());
        rustgis_data::source::memory::geometry_column_bytes(&self.shapes)
            .saturating_add(allocation_block(self.extents.capacity().saturating_mul(size_of::<Extent>())))
            .saturating_add(arc_headers)
    }
}

struct Chunk {
    ids: Vec<u64>,
    projection: Projection,
    bytes: usize,
    drawn_in: u64,
}

impl Chunk {
    fn matches(&self, rows: &rustgis_data::Features) -> bool {
        self.ids.len() == rows.len() && self.ids.iter().copied().eq(rows.rows().map(|row| row.id()))
    }
}

#[derive(Default)]
pub(super) struct ProjectedChunks {
    source: Option<Weak<dyn FeatureSource>>,
    key: String,
    generation: u64,
    limit: usize,
    chunks: Vec<Chunk>,
    held: usize,
    /// Renders and workers using the room for a kept view or drawn boxes.
    pauses: usize,
}

/// A render's access to one source and projection. Each frame advances the generation so an
/// older render cannot install geometry or retire chunks in the current frame's cache.
pub struct ProjectionFrame {
    cache: Arc<Mutex<ProjectedChunks>>,
    generation: u64,
}

/// Reserves room for a kept view or a drawn-box index until its buffers are published or dropped.
pub struct ProjectionPause {
    cache: Arc<Mutex<ProjectedChunks>>,
}

impl Drop for ProjectionPause {
    fn drop(&mut self) {
        let mut slot = self.cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        slot.pauses = slot.pauses.saturating_sub(1);
    }
}

impl ProjectedChunks {
    pub(super) fn pause(cache: &Arc<Mutex<Self>>) -> ProjectionPause {
        let mut slot = cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        slot.clear();
        slot.pauses += 1;
        ProjectionPause { cache: Arc::clone(cache) }
    }

    pub(super) fn begin(cache: &Arc<Mutex<Self>>, source: &Arc<dyn FeatureSource>, key: &str, limit: usize) -> Option<ProjectionFrame> {
        let generation = {
            let mut slot = cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if slot.pauses != 0 {
                return None;
            }
            let same = slot.source.as_ref().is_some_and(|old| Weak::ptr_eq(old, &Arc::downgrade(source)));
            if !same || slot.key != key {
                slot.clear();
                if allocation_block(key.len()) <= limit && slot.key.try_reserve_exact(key.len()).is_ok() {
                    slot.source = Some(Arc::downgrade(source));
                    slot.key.push_str(key);
                }
            }
            slot.limit = if slot.source.is_some() { limit } else { 0 };
            slot.trim(limit);
            slot.generation = slot.generation.wrapping_add(1);
            slot.generation
        };
        Some(ProjectionFrame { cache: Arc::clone(cache), generation })
    }

    pub(super) fn clear(&mut self) {
        *self = Self { generation: self.generation.wrapping_add(1), pauses: self.pauses, ..Default::default() };
    }

    pub(super) fn bytes(&self) -> usize {
        self.held
            .saturating_add(allocation_block(self.chunks.capacity().saturating_mul(size_of::<Chunk>())))
            .saturating_add(allocation_block(self.key.capacity()))
    }

    pub(super) fn trim(&mut self, limit: usize) {
        self.limit = self.limit.min(limit);
        while self.bytes() > self.limit {
            let Some(last) = self.chunks.pop() else {
                self.clear();
                break;
            };
            self.held = self.held.saturating_sub(last.bytes);
        }
    }

    /// Room for a chunk, including a metadata resize with the old allocation still live.
    fn room_for_chunk(&self) -> usize {
        let capacity = self.chunks.capacity();
        let resize = if self.chunks.len() == capacity {
            allocation_block(capacity.saturating_mul(2).max(4).saturating_mul(size_of::<Chunk>()))
        } else {
            0
        };
        self.limit.saturating_sub(self.bytes().saturating_add(resize))
    }
}

impl ProjectionFrame {
    pub fn reuse(&self, layer: &mut Layer, projection: &str) -> bool {
        let mut slot = self.cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.generation != slot.generation {
            return false;
        }
        let Some(first) = layer.dataset.features.row(0).map(|row| row.id()) else { return false };
        let Some(chunk) = slot.chunks.iter_mut().find(|chunk| chunk.ids.first() == Some(&first) && chunk.matches(&layer.dataset.features))
        else {
            return false;
        };
        chunk.drawn_in = self.generation;
        chunk.projection.install(layer, projection);
        true
    }

    pub fn keep(&self, layer: &Layer, key: &str) {
        let Some(projection) = Projection::capture(layer, key) else { return };
        let mut slot = self.cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.generation != slot.generation || slot.chunks.iter().any(|c| c.matches(&layer.dataset.features)) {
            return;
        }
        let rows = layer.dataset.features.len();
        let row_bytes = allocation_block(rows.saturating_mul(size_of::<u64>()));
        let bytes = projection.bytes().saturating_add(row_bytes);
        if bytes > slot.limit {
            return;
        }
        // Old chunks may leave to make room when the view changes. Keep those already
        // drawn this frame so an oversize view can reuse its first chunks on the next draw.
        while bytes > slot.room_for_chunk() {
            let Some(i) = slot.chunks.iter().rposition(|chunk| chunk.drawn_in != self.generation) else { return };
            let old = slot.chunks.swap_remove(i);
            slot.held = slot.held.saturating_sub(old.bytes);
        }
        let capacity = slot.chunks.capacity();
        if slot.chunks.len() == capacity && slot.chunks.try_reserve_exact(capacity.max(4)).is_err() {
            return;
        }
        let mut ids = Vec::new();
        if ids.try_reserve_exact(rows).is_err() {
            return;
        }
        ids.extend(layer.dataset.features.rows().map(|row| row.id()));
        slot.chunks.push(Chunk { ids, projection, bytes, drawn_in: self.generation });
        slot.held = slot.held.saturating_add(bytes);
    }

    /// Once a draw completes, release geometry outside it. Retain matching chunks from
    /// the previous view until then so they can be reused during a pan or a zoom.
    pub fn finish(&self) {
        let mut slot = self.cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.generation == slot.generation {
            let mut dropped = 0usize;
            slot.chunks.retain(|chunk| {
                if chunk.drawn_in == self.generation {
                    true
                } else {
                    dropped = dropped.saturating_add(chunk.bytes);
                    false
                }
            });
            slot.held = slot.held.saturating_sub(dropped);
        }
    }

    pub fn invalidate(&self) {
        let mut slot = self.cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.generation == slot.generation {
            slot.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_data::source::{Batch, Request, SourceInfo};
    use rustgis_data::{Dataset, GeometryType};
    use rustgis_geom::Coord;

    struct Source(SourceInfo);
    impl FeatureSource for Source {
        fn info(&self) -> &SourceInfo {
            &self.0
        }

        fn read(&self, _: &Request) -> rustgis_data::Result<Batch> {
            Ok(Batch::default())
        }
    }

    fn source() -> Arc<dyn FeatureSource> {
        Arc::new(Source(SourceInfo {
            name: "points".into(),
            format: "test",
            geometry_type: GeometryType::Point,
            fields: Vec::new(),
            extent: Extent::EMPTY,
            count: Some(2),
            crs: "EPSG:4326".into(),
            indexed: false,
            notes: Default::default(),
            zm_dropped: false,
            crs_block: None,
        }))
    }

    #[test]
    fn a_redraw_reuses_a_projection_for_the_same_ordered_rows() {
        let source = source();
        let cache = Arc::new(Mutex::new(ProjectedChunks::default()));
        let frame = ProjectedChunks::begin(&cache, &source, "mercator grids 0", 1 << 20).unwrap();
        let mut data = Dataset::new("points", GeometryType::Point, Vec::new());
        data.push(Some(Geometry::Point(Coord::new(11.5, 48.7))), Vec::new());
        data.push(Some(Geometry::Point(Coord::new(12.0, 48.7))), Vec::new());
        let mut old = Layer::new(1, data.clone());
        old.projected();
        frame.keep(&old, "mercator");

        data.features = data.features.to_rows().into();
        let mut live = Layer::new(1, data);
        let redraw = ProjectedChunks::begin(&cache, &source, "mercator grids 0", 1 << 20).unwrap();
        assert!(redraw.reuse(&mut live, "mercator"));
        assert!(Arc::ptr_eq(&live.projected, &old.projected));
        assert!(live.is_cached("mercator"));

        let mut reordered = live.dataset.features.to_rows();
        reordered.reverse();
        live.dataset.features = reordered.into();
        assert!(!redraw.reuse(&mut live, "mercator"));
        live.dataset.features = old.dataset.features.clone();
        let new_frame = ProjectedChunks::begin(&cache, &source, "mercator grids 1", 1 << 20).unwrap();
        assert!(!new_frame.reuse(&mut live, "mercator"));
        assert!(!redraw.reuse(&mut live, "mercator"));
        new_frame.keep(&old, "mercator");
        assert!(new_frame.reuse(&mut live, "mercator"));
        let tight = ProjectedChunks::begin(&cache, &source, "mercator grids 1", 32).unwrap();
        tight.keep(&old, "mercator");
        assert!(!tight.reuse(&mut live, "mercator"));
    }

    #[test]
    fn a_held_projection_reuses_only_a_current_unplaced_count() {
        let source = source();
        let cache = Arc::new(Mutex::new(ProjectedChunks::default()));
        let mut data = Dataset::new("points", GeometryType::Point, Vec::new());
        data.held_in = rustgis_data::raster::Crs::Epsg(31467);
        data.push(Some(Geometry::Point(Coord::new(1e15, 5_400_000.0))), Vec::new());
        let mut drawn = Layer::new(1, data.clone());
        drawn.projected();
        assert_eq!(drawn.unplaced(), Some(&Ok(1)));

        let frame = ProjectedChunks::begin(&cache, &source, "counted", 1 << 20).unwrap();
        frame.keep(&drawn, "mercator");
        let mut live = Layer::new(1, data.clone());
        assert!(frame.reuse(&mut live, "mercator"));
        assert_eq!(live.unplaced(), Some(&Ok(1)));

        // A read can supply a projected buffer independently of its loss count.
        drawn.flat_unplaced = Unplaced::default();
        let frame = ProjectedChunks::begin(&cache, &source, "missing count", 1 << 20).unwrap();
        frame.keep(&drawn, "mercator");
        let mut live = Layer::new(1, data);
        assert!(!frame.reuse(&mut live, "mercator"), "a held projection must carry a count");
        live.projected();
        assert_eq!(live.unplaced(), Some(&Ok(1)));
    }

    #[test]
    fn drawn_box_packing_releases_projections_until_every_worker_is_done() {
        let source = source();
        let cache = Arc::new(Mutex::new(ProjectedChunks::default()));
        let mut data = Dataset::new("points", GeometryType::Point, Vec::new());
        data.push(Some(Geometry::Point(Coord::new(11.5, 48.7))), Vec::new());
        let mut layer = Layer::new(1, data);
        layer.projected();
        let frame = ProjectedChunks::begin(&cache, &source, "mercator", 1 << 20).unwrap();
        frame.keep(&layer, "mercator");
        assert!(cache.lock().unwrap().bytes() > 0);

        let old_packing = ProjectedChunks::pause(&cache);
        let new_packing = ProjectedChunks::pause(&cache);
        assert_eq!(cache.lock().unwrap().bytes(), 0);
        frame.keep(&layer, "mercator");
        assert_eq!(cache.lock().unwrap().bytes(), 0);

        drop(old_packing);
        assert!(ProjectedChunks::begin(&cache, &source, "mercator", 1 << 20).is_none());
        drop(new_packing);
        assert!(ProjectedChunks::begin(&cache, &source, "mercator", 1 << 20).is_some());
    }

    #[test]
    fn a_finished_drawn_index_counts_against_the_projection_limit() {
        let owner = super::super::SourceLayer { handle: Some(source()), ..Default::default() };
        let share = 1 << 20;
        let packing = owner.pause_projected_chunks();
        let index = super::super::DrawnBoxes::new(vec![(1, [0.0; 4])], || false).unwrap();
        let bytes = index.bytes();
        assert!(bytes > 0);
        {
            let mut drawn = owner.render_drawn.lock().unwrap();
            let ticket = drawn.begin(owner.handle.as_ref().unwrap(), "mercator", share).unwrap();
            drawn.finish(ticket, Some(index), share);
        }
        drop(packing);

        assert!(owner.projection_frame("mercator", share).is_some());
        assert!(owner.render_projection.lock().unwrap().limit <= share - bytes);

        // An in-flight render still carries its old share after the map adds a source.
        owner.trim_kept_view(share / 2);
        assert!(owner.projection_frame("mercator", share).is_some());
        assert!(owner.render_projection.lock().unwrap().limit <= share / 2 - bytes);
    }

    #[test]
    fn a_kept_view_reserves_room_from_other_projection_frames() {
        let share = 1 << 20;
        let owner = super::super::SourceLayer { handle: Some(source()), ..Default::default() };
        let snapshot = owner.clone();
        let mut data = Dataset::new("points", GeometryType::Point, Vec::new());
        data.push(Some(Geometry::Point(Coord::new(11.5, 48.7))), Vec::new());
        let mut layer = Layer::new(1, data);
        layer.projected();
        let bytes = layer.view_cache_bytes();

        let reservation = owner.pause_projected_chunks();
        assert!(snapshot.projection_frame("drawn", share).is_none());
        owner.keep_view("wider view", Extent::new(10.0, 47.0, 12.0, 49.0), 100.0, Some((vec![layer], bytes)));
        assert!(snapshot.projection_frame("drawn", share).is_none());
        drop(reservation);

        assert!(snapshot.projection_frame("drawn", share).is_some());
        assert!(owner.render_projection.lock().unwrap().limit <= share - bytes);
    }

    #[test]
    fn a_new_view_releases_old_geometry_when_it_needs_the_room() {
        let point = |id| {
            let mut data = Dataset::new("points", GeometryType::Point, Vec::new());
            let geometry = Some(Geometry::Point(Coord::new(11.5, 48.7)));
            data.features = vec![rustgis_data::Feature::new(id, geometry, Vec::new())].into();
            let mut layer = Layer::new(1, data);
            layer.projected();
            layer
        };
        let source = source();
        let cache = Arc::new(Mutex::new(ProjectedChunks::default()));
        let mut first = point(1);
        let mut second = point(2);
        let saved = ProjectedChunks::begin(&cache, &source, "mercator grids 0", 1 << 20).unwrap();
        saved.keep(&first, "mercator");
        saved.finish();
        let limit = cache.lock().unwrap().bytes();
        let newer = ProjectedChunks::begin(&cache, &source, "mercator grids 0", limit).unwrap();
        newer.keep(&second, "mercator");
        newer.finish();
        assert!(cache.lock().unwrap().bytes() <= limit);

        let redraw = ProjectedChunks::begin(&cache, &source, "mercator grids 0", limit).unwrap();
        assert!(!redraw.reuse(&mut first, "mercator"));
        assert!(redraw.reuse(&mut second, "mercator"));
    }
}
