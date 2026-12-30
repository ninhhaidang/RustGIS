//! Opening probes and bounded reads for MySQL and SQL Server.
use super::{Batch, Extent, Reproject, Request, Result, SourceInfo, clamp_limit};

/// Providers own their catalog queries, row decoding and statement timeouts.
/// Both measure the table with the same read used to draw a view.
pub(super) trait ServerTable: Sized {
    const PROBE_SECONDS: u64;
    const SAMPLE_ROWS: usize;
    fn metadata(&mut self) -> &mut SourceInfo;
    fn projection(&self) -> &Reproject;
    fn has_index(&self) -> bool;
    fn row_estimate(&self) -> Option<u64>;
    /// Set the row count before checking other SRIDs. Both the check and extent sampling depend on it.
    fn inspect_rows(&mut self, estimate: Option<u64>);
    fn check_zm(&mut self) {}
    fn window(&self, req: &Request) -> Result<Option<String>>;
    /// The timeout applies to each statement in seconds. None uses the provider default.
    fn sample(&self, req: &Request, limit: usize, window: Option<&str>, timeout: Option<u64>) -> Result<Batch>;

    fn finish_open(mut self) -> Result<Self> {
        self.metadata().indexed = self.has_index();
        let estimate = self.row_estimate();
        self.inspect_rows(estimate);
        // An unknown count can still yield a useful extent.
        if self.metadata().count != Some(0) {
            let extent = self.measure();
            self.metadata().extent = extent;
            if extent.is_empty() {
                self.metadata().notes.push("the table's extent couldn't be measured in time: zooming to the layer does nothing");
            }
            self.check_zm();
        }
        crate::progress::check()?;
        Ok(self)
    }

    fn measure(&self) -> Extent {
        let req = Request { extent: None, limit: Self::SAMPLE_ROWS, own: None };
        let Ok(batch) = self.read_within(&req, Some(Self::PROBE_SECONDS)) else {
            return Extent::EMPTY;
        };
        // Place each geometry vertex by vertex before combining the boxes.
        batch
            .features
            .into_iter()
            .filter_map(|f| f.geometry)
            .filter_map(|g| self.projection().read(g))
            .filter_map(|p| p.lonlat)
            .fold(Extent::EMPTY, |e, l| e.union(&l))
    }

    fn read_within(&self, req: &Request, timeout: Option<u64>) -> Result<Batch> {
        if self.projection().is_lonlat()
            && let Some(e) = req.extent
            && !e.intersects(&Extent::new(-180.0, -90.0, 180.0, 90.0))
        {
            return Ok(Batch::default());
        }
        // Validate the view even when the caller requests no rows.
        let window = self.window(req)?;
        let limit = clamp_limit(req.limit);
        if limit == 0 {
            return Ok(Batch::default());
        }
        self.sample(req, limit, window.as_deref(), timeout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Coord, DataError, Feature, Geometry, GeometryType};

    struct Memory {
        info: SourceInfo,
        projection: Reproject,
        count: Option<u64>,
        fail: bool,
    }

    impl Memory {
        fn new(count: Option<u64>, fail: bool) -> Self {
            Self {
                info: SourceInfo {
                    name: "places".into(),
                    format: "test",
                    geometry_type: GeometryType::Point,
                    fields: vec![],
                    extent: Extent::EMPTY,
                    count: None,
                    crs: "EPSG:4326".into(),
                    indexed: false,
                    notes: Default::default(),
                    zm_dropped: false,
                    crs_block: None,
                },
                projection: Reproject::known(None),
                count,
                fail,
            }
        }
    }

    impl ServerTable for Memory {
        const PROBE_SECONDS: u64 = 10;
        const SAMPLE_ROWS: usize = 20;
        fn metadata(&mut self) -> &mut SourceInfo {
            &mut self.info
        }
        fn projection(&self) -> &Reproject {
            &self.projection
        }
        fn has_index(&self) -> bool {
            true
        }
        fn row_estimate(&self) -> Option<u64> {
            self.count
        }
        fn inspect_rows(&mut self, estimate: Option<u64>) {
            self.info.count = estimate;
        }
        fn window(&self, req: &Request) -> Result<Option<String>> {
            if req.extent.is_some() {
                return Err(DataError::Format("unbounded view".into()));
            }
            Ok(None)
        }
        fn sample(&self, _: &Request, limit: usize, _: Option<&str>, timeout: Option<u64>) -> Result<Batch> {
            assert_ne!(self.info.count, Some(0));
            assert_eq!(timeout, Some(Self::PROBE_SECONDS));
            assert_eq!(limit, Self::SAMPLE_ROWS);
            if self.fail {
                return Err(DataError::Format("timeout".into()));
            }
            Ok(Batch { features: vec![Feature::new(1, Some(Geometry::Point(Coord::new(1.5, 2.5))), vec![])], ..Batch::default() })
        }
    }

    #[test]
    fn opening_measures_unknown_counts_and_distinguishes_empty_tables_from_failed_samples() {
        let unknown = Memory::new(None, false).finish_open().unwrap();
        assert!(unknown.info.indexed);
        assert_eq!(unknown.info.extent, Extent::new(1.5, 2.5, 1.5, 2.5));
        assert!(unknown.info.notes.is_empty());
        let empty = Memory::new(Some(0), true).finish_open().unwrap();
        assert!(empty.info.extent.is_empty());
        assert!(empty.info.notes.is_empty());
        let failed = Memory::new(Some(1), true).finish_open().unwrap();
        assert!(failed.info.extent.is_empty());
        assert!(failed.info.notes.iter().any(|note| note.contains("couldn't be measured")));
    }

    #[test]
    fn zero_limit_still_checks_the_view_but_skips_the_query() {
        let source = Memory::new(None, true);
        let mut req = Request { limit: 0, ..Request::all() };
        assert!(source.read_within(&req, None).unwrap().features.is_empty());
        req.extent = Some(Extent::new(0.0, 0.0, 1.0, 1.0));
        assert!(source.read_within(&req, None).is_err());
        req.extent = Some(Extent::new(200.0, 0.0, 201.0, 1.0));
        assert!(source.read_within(&req, None).unwrap().features.is_empty());
    }
}
