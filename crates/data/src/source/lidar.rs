//! LiDAR point clouds (LAS, LAZ, COPC, and a virtual point cloud listing them) as a source: an evenly spread sample of the file's points is
//! read once ([`crate::lidar`]), and views are answered from it, so projects save the file's path
//! rather than its points. The original point count is retained so a display sample cannot be
//! materialized as a complete cloud.

use super::{Batch, FeatureSource, Request, SourceInfo};
use crate::Result;
use crate::raster::Crs;
use crate::{Dataset, Feature, Geometry};
use rustgis_geom::{Coord, Extent};
use std::path::Path;

pub struct LidarSource {
    info: SourceInfo,
    features: Vec<Feature>,
    skipped: usize,
    /// Of a filtered read, the points the filter couldn't be asked of
    /// ([`crate::lidar::Cloud::unread`]); 0 for an unfiltered read.
    unread: u64,
    /// The system the points are held in, as the file holds them ([`FeatureSource::coord_crs`]).
    crs: Crs,
    /// Each point's place in longitude/latitude, in the order of `features`, for a read of a box
    /// there to test (NaN for one with none, which no box holds); `None` when the points are held
    /// in longitude/latitude.
    places: Option<Vec<Coord>>,
}

impl LidarSource {
    /// Opens a local cloud for display without presenting its sample as the whole file.
    pub fn open_path(path: &Path, name: &str) -> Result<LidarSource> {
        Self::open_path_with_crs(path, name, None)
    }

    /// Opens a local cloud with an optional override for its stored coordinates.
    pub fn open_path_with_crs(path: &Path, name: &str, crs: Option<Crs>) -> Result<LidarSource> {
        let f = std::io::BufReader::new(crate::provenance::open(path)?);
        Self::from_read(crate::lidar::read_sample(f, name, crs)?)
    }

    /// Opens an uploaded cloud for display, retaining the original point count.
    pub fn open_bytes(bytes: &[u8], name: &str) -> Result<LidarSource> {
        Self::open_bytes_with_crs(bytes, name, None)
    }

    /// Opens an uploaded cloud with an optional override for its stored coordinates.
    pub fn open_bytes_with_crs(bytes: &[u8], name: &str, crs: Option<Crs>) -> Result<LidarSource> {
        Self::from_read(crate::lidar::read_sample(std::io::Cursor::new(bytes), name, crs)?)
    }

    /// Opens a local cloud keeping the points `filter` keeps: the sample is spread over those
    /// ([`crate::lidar::read_sample_filtered`]).
    pub fn open_path_filtered(path: &Path, name: &str, crs: Option<Crs>, filter: &crate::lidar_filter::PointFilter) -> Result<LidarSource> {
        let f = std::io::BufReader::new(crate::provenance::open(path)?);
        Self::from_read(crate::lidar::read_sample_filtered(f, name, crs, filter)?)
    }

    /// Opens an uploaded cloud keeping the points `filter` keeps.
    pub fn open_bytes_filtered(
        bytes: &[u8],
        name: &str,
        crs: Option<Crs>,
        filter: &crate::lidar_filter::PointFilter,
    ) -> Result<LidarSource> {
        Self::from_read(crate::lidar::read_sample_filtered(std::io::Cursor::new(bytes), name, crs, filter)?)
    }

    /// Opens the tiles a virtual point cloud lists as one cloud ([`crate::vpc`]), with the colour
    /// fields when `colours` (a saved layer that had them) though no tile has colours now.
    pub fn open_vpc(path: &Path, name: &str, crs: Option<Crs>, colours: bool) -> Result<LidarSource> {
        Self::from_read(crate::vpc::read(path, name, crs, colours)?)
    }

    /// Opens a new virtual point cloud on a worker. Calls `stamp` once with the paths from
    /// the parsed list before opening the tiles, so the worker can detect later changes.
    pub fn open_vpc_ahead(path: &Path, name: &str, crs: Option<Crs>, stamp: impl FnMut(Vec<std::path::PathBuf>)) -> Result<LidarSource> {
        Self::from_read(crate::vpc::read_ahead(path, name, crs, stamp)?)
    }

    /// Keeps the file count separate from its retained display sample.
    fn from_read(cloud: crate::lidar::Cloud) -> Result<LidarSource> {
        let crate::lidar::Cloud { ds, report, count, unread, places } = cloud;
        let crs = ds.coord_crs();
        let Dataset { name, geometry_type, fields, features, .. } = ds;
        // The extent in longitude/latitude, from the places that have one there.
        let extent = match &places {
            Some(places) => places.iter().filter(|c| c.is_finite()).fold(Extent::EMPTY, |mut e, c| {
                e.expand(*c);
                e
            }),
            None => features.rows().filter(|f| f.has_geometry()).fold(Extent::EMPTY, |e, f| e.union(&f.extent())),
        };
        // The reader's messages start with the layer's name, which the source's notes add.
        let prefix = format!("{name}: ");
        let notes = report.messages.into_iter().map(|m| m.map_text(|t| t.strip_prefix(&prefix).map(str::to_string).unwrap_or(t))).collect();
        let info = SourceInfo {
            name,
            format: "LiDAR",
            geometry_type,
            fields,
            extent,
            count: Some(count),
            crs: crs.definition_text(),
            indexed: false,
            notes,
            zm_dropped: false,
            crs_block: None,
        };
        Ok(LidarSource { info, features: features.into_vec(), skipped: report.skipped, unread, crs, places })
    }
}

impl FeatureSource for LidarSource {
    fn info(&self) -> &SourceInfo {
        &self.info
    }

    /// The system of the stored points, including any override.
    fn coord_crs(&self) -> Crs {
        self.crs
    }

    /// Point ids are zero-based places among the points the reader took: file offsets when it
    /// retained every point, and then dense; for a filtered cloud, places among those the filter
    /// kept, only when nothing went unread.
    fn window_row_order(&self, _: &Batch) -> Option<super::WindowRowOrder> {
        (self.unread == 0 && self.info.count == Some(self.features.len() as u64)).then_some(super::WindowRowOrder::IdsStartingAt(0))
    }

    /// A filtered cloud with unread points (past a cut-off or the decompression budget) leaves
    /// them out of `info.count`, so the points kept never stand for the whole source.
    fn holds_more_than(&self, _n: u64) -> Option<bool> {
        (self.unread > 0).then_some(true)
    }

    /// A box in the file's own system is tested against the points as they are.
    fn reads_own_box(&self) -> bool {
        true
    }

    /// Points that couldn't be read were already disclosed at open, rather than omitted by
    /// sampling.
    fn skipped_at_open(&self) -> usize {
        self.skipped
    }

    /// The notes at open count the points kept with no place in longitude/latitude.
    fn says_unplaced_at_open(&self) -> bool {
        true
    }

    /// Answers from retained points; a sample never constitutes a complete source read. A box in
    /// the file's own system ([`Request::own`]) is tested against the points as they are, else
    /// the extent against their places in longitude/latitude, which a point with none is outside
    /// of.
    fn read(&self, req: &Request) -> Result<Batch> {
        let own = req.own.filter(|(crs, _)| self.places.is_some() && *crs == self.crs).map(|(_, e)| e);
        let within = |c: Coord, e: &Extent| c.x >= e.min_x && c.x <= e.max_x && c.y >= e.min_y && c.y <= e.max_y;
        let inside = |(i, f): &(usize, &Feature)| match (own.as_ref().or(req.extent.as_ref()), &f.geometry) {
            (None, _) => true,
            (Some(_), None) => false,
            (Some(e), Some(g)) => match (&self.places, own.is_some(), g) {
                (Some(places), false, _) => places.get(*i).is_some_and(|c| within(*c, e)),
                (_, _, Geometry::Point(c)) => within(*c, e),
                (_, _, g) => e.intersects(&g.extent()),
            },
        };
        // One pass over the points (references, not copies), then every n-th match past the
        // limit, so the view stays covered evenly.
        let hits: Vec<&Feature> = self.features.iter().enumerate().filter(inside).map(|(_, f)| f).collect();
        // A window can only contain points retained in the display sample. Even when every
        // retained point matches, an oversized or damaged source has not been read whole.
        // Known conversion skips are accounted for separately in the whole read's report.
        let count = self.info.count.map(|n| n.saturating_sub(self.skipped as u64));
        let incomplete = self.unread > 0 || count.is_some_and(|n| n > self.features.len() as u64);
        let matched = if req.extent.is_none() { count.unwrap_or(hits.len() as u64) } else { hits.len() as u64 };
        let limit = req.limit.max(1);
        let step = hits.len().div_ceil(limit).max(1);
        let features: Vec<Feature> = hits.into_iter().step_by(step).take(limit).cloned().collect();
        Ok(Batch {
            complete: !incomplete && features.len() as u64 == matched,
            matched,
            features,
            skipped: 0,
            unread_dates: Vec::new(),
            rounded_dates: Vec::new(),
            null_text: Vec::new(),
            notes: Default::default(),
            not_utf8: Vec::new(),
            every_row: None,
        })
    }
}
