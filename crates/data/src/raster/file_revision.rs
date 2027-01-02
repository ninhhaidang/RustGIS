//! Runtime identity of the local GeoTIFF used to decode a displayed raster.
//! Metadata comparison, not a content hash: rewrites preserving every compared field are not detected.
//! Windows compares length, modification and creation times; Unix also compares device, inode and ctime.
use std::{fs::Metadata, path::Path};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileRevision {
    len: u64,
    modified: std::time::SystemTime,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
    #[cfg(windows)]
    created: u64,
}

impl FileRevision {
    /// The path a revision was read from is not part of it: the callers check the path they hold,
    /// so a changed working directory never looks like a changed file.
    pub fn capture(metadata: &Metadata) -> std::io::Result<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        #[cfg(windows)]
        use std::os::windows::fs::MetadataExt;
        Ok(Self {
            len: metadata.len(),
            modified: metadata.modified()?,
            #[cfg(unix)]
            identity: (metadata.dev(), metadata.ino(), metadata.ctime(), metadata.ctime_nsec()),
            #[cfg(windows)]
            created: metadata.creation_time(),
        })
    }

    /// Checks fresh metadata at the live path against this verified revision.
    pub fn check_file(&self, path: &Path) -> std::result::Result<(), String> {
        let metadata = std::fs::metadata(path).map_err(|e| format!("Could not read the current image file metadata: {e}"))?;
        self.check_metadata(&metadata)
    }

    fn check_metadata(&self, metadata: &Metadata) -> std::result::Result<(), String> {
        let current = Self::capture(metadata).map_err(|e| format!("Could not verify the current image file metadata: {e}"))?;
        if *self == current {
            Ok(())
        } else {
            Err("The image file changed since its pixels were loaded. Use Reload Data, then retry the operation.".into())
        }
    }
}

impl FileRevision {
    /// The revision of the file at `path` as it is now, or `None` when its metadata can't be read.
    pub fn of(path: &Path) -> Option<Self> {
        std::fs::metadata(path).ok().and_then(|m| Self::capture(&m).ok())
    }
}

impl super::Raster {
    /// Records `revision` as that of the file its pixels came from: for pixels another reader
    /// assembled from the file (a GeoTIFF on this computer read in place), checked against it as
    /// they were read, so the checks that pair later reads of the file with them can be made.
    pub fn set_source_revision(&mut self, revision: FileRevision) {
        self.source_file = Some(Ok(revision));
    }

    /// Records the revision of pixels made with the GeoTIFF's embedded metadata alone.
    pub fn set_embedded_source_revision(&mut self, revision: FileRevision) {
        self.set_source_revision(revision);
        self.set_pam_snapshot(super::pam::Snapshot::embedded_only());
    }

    /// Verified metadata of the original file that supplied these pixels, without reading it.
    pub fn original_file_revision(&self) -> std::result::Result<&FileRevision, String> {
        match &self.source_file {
            Some(Ok(original)) => Ok(original),
            Some(Err(error)) => Err(format!(
                "The original image file revision could not be captured ({error}). Check filesystem metadata support/access, or export the image as a GeoTIFF to another location and add it."
            )),
            None => Err("The displayed image has no verified original file revision. Use Reload Data, then retry the operation.".into()),
        }
    }

    /// Checks fresh metadata at the live path when a read starts or its prepared result lands.
    pub fn check_original_file(&self, path: &Path) -> std::result::Result<(), String> {
        self.original_file_revision()?.check_file(path)?;
        self.original_pam_snapshot()?.check(path)
    }

    /// Records the adjacent metadata used by the in-place decoder.
    pub fn set_pam_snapshot(&mut self, snapshot: super::pam::Snapshot) {
        self.source_pam = Some(snapshot);
    }

    /// Metadata selected when the original TIFF was admitted, without reopening either sidecar.
    pub fn original_pam_snapshot(&self) -> Result<&super::pam::Snapshot, String> {
        self.source_pam
            .as_ref()
            .ok_or_else(|| "The displayed image has no verified .aux.xml snapshot. Use Reload Data, then retry the operation.".into())
    }

    /// The verified adjacent metadata paired with the raster, if it was captured.
    pub fn original_pam_revision(&self) -> Option<&super::pam::Revision> {
        self.source_pam.as_ref()?.revision().ok()
    }

    /// Compares the stored revisions without I/O. A missing snapshot cannot verify a match.
    pub fn matches_pam_snapshot(&self, snapshot: &super::pam::Snapshot) -> bool {
        self.source_pam.as_ref().is_some_and(|original| original.matches(snapshot))
    }

    /// Whether two rasters came from the same local TIFF and sidecar selection.
    pub fn matches_original_source(&self, other: &Self) -> bool {
        self.original_file_revision().ok().zip(other.original_file_revision().ok()).is_some_and(|(a, b)| a == b)
            && other.source_pam.as_ref().is_some_and(|snapshot| self.matches_pam_snapshot(snapshot))
    }

    /// Whether this raster's pixels came from the file at `revision`, as it was then.
    pub(crate) fn is_from(&self, revision: &FileRevision) -> bool {
        matches!(&self.source_file, Some(Ok(original)) if original == revision)
    }

    /// Checks fresh metadata from this open handle against the original source.
    /// This does not verify that the live path still names the handle; check_original_file does.
    pub fn check_original_handle(&self, file: &std::fs::File) -> std::result::Result<(), String> {
        let original = self.original_file_revision()?;
        let metadata = file.metadata().map_err(|e| format!("Could not read the open image file metadata: {e}"))?;
        original.check_metadata(&metadata)
    }

    /// Reads the original axis-aligned TIFF grid that a full-resolution window uses.
    /// The caller opens the file under the displayed raster's guard, on a read worker.
    pub fn read_original_window_grid(
        &self,
        file: &std::fs::File,
        path: &Path,
    ) -> std::result::Result<(super::GeoTransform, u32, u32), String> {
        self.check_original_file(path)?;
        self.check_original_handle(file)?;
        if !self.georeferenced || super::world::beside(path).is_some() {
            return Err("The raster's original grid can't be read in windows".into());
        }
        let snapshot = self.original_pam_snapshot()?;
        snapshot.record_inputs(path);
        let grid = super::geotiff::read_window_grid(file, snapshot.metadata());
        if !matches!(grid, Err(crate::DataError::Cancelled)) {
            self.check_original_handle(file)?;
            self.check_original_file(path)?;
        }
        grid.map_err(|e| e.to_string())
    }

    /// Reads the exact TIFF grid with the metadata that supplied these displayed pixels.
    /// The caller opens the original file through provenance and runs on the read worker.
    pub fn read_original_image_grid(&self, file: &std::fs::File, path: &Path) -> std::result::Result<super::ImageGrid, String> {
        self.check_original_file(path)?;
        self.check_original_handle(file)?;
        let snapshot = self.original_pam_snapshot()?;
        snapshot.record_inputs(path);
        let pam = snapshot.parsed();
        // In the system a `"crs"` given placed it in, when that is how it is shown (#4500).
        let grid = super::geotiff::read_image_grid_with_pam(file, pam.as_deref(), self.crs_given.then_some(self.crs));
        if !matches!(grid, Err(crate::DataError::Cancelled)) {
            self.check_original_handle(file)?;
            self.check_original_file(path)?;
        }
        grid.map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    #[test]
    fn pam_partial_read_uses_the_admitted_sidecar_when_access_changes() {
        use std::os::unix::fs::PermissionsExt;

        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("image.tif");
        let primary = path.with_extension("tif.aux.xml");
        let secondary = path.with_extension("aux.xml");
        std::fs::write(&path, super::super::cog::example(32, 16)).unwrap();
        std::fs::write(&primary, "<PAMDataset><GeoTransform>500,10,0,800,0,-10</GeoTransform></PAMDataset>").unwrap();
        std::fs::write(&secondary, "<PAMDataset><GeoTransform>300,2,0,600,0,-2</GeoTransform></PAMDataset>").unwrap();
        let mut raster = super::super::read_path(&path).unwrap();
        assert_eq!(raster.transform.origin_x, 500.);
        std::fs::set_permissions(&primary, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::File::open(&primary).is_ok() {
            return;
        }
        // Isolate sidecar selection from the filesystem revision change of chmod.
        raster.source_pam.as_mut().unwrap().refresh_test_revision(&path);
        let part = super::super::Part::pixels((0, 8), (0, 8), (32, 32)).unwrap();
        let read = super::super::read_path_part(&path, part, 1024, Some(&raster)).unwrap().unwrap();
        assert_eq!(read.grid.0, raster.transform);
    }

    #[cfg(unix)]
    #[test]
    fn pam_grid_keeps_the_fallback_sidecar_the_display_selected() {
        use std::os::unix::fs::PermissionsExt;

        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("image.tif");
        let primary = path.with_extension("tif.aux.xml");
        let secondary = path.with_extension("aux.xml");
        let bytes = super::super::geotiff::write(&super::super::tests::small(), 0).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        std::fs::write(&primary, "<PAMDataset><GeoTransform>500,10,0,800,0,-10</GeoTransform></PAMDataset>").unwrap();
        std::fs::write(&secondary, "<PAMDataset><GeoTransform>300,2,0,600,0,-2</GeoTransform></PAMDataset>").unwrap();
        std::fs::set_permissions(&primary, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::File::open(&primary).is_ok() {
            return; // A privileged test user can read the file anyway.
        }
        let mut raster = super::super::read_path(&path).unwrap();
        assert_eq!(raster.transform.origin_x, 300.);
        assert!(raster.original_pam_revision().is_some());
        let image = std::fs::File::open(&path).unwrap();
        assert_eq!(raster.read_original_image_grid(&image, &path).unwrap().affine(), [300., 2., 0., 600., 0., -2.]);
        std::fs::set_permissions(&primary, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::set_permissions(&secondary, std::fs::Permissions::from_mode(0o000)).unwrap();
        // Isolate the sidecar read from any revision change caused by chmod.
        raster.source_pam.as_mut().unwrap().refresh_test_revision(&path);
        let image = std::fs::File::open(&path).unwrap();
        assert_eq!(raster.read_original_image_grid(&image, &path).unwrap().affine(), [300., 2., 0., 600., 0., -2.]);
    }

    #[cfg(unix)]
    #[test]
    fn pam_grid_keeps_admitted_metadata_if_a_sidecar_cannot_be_reopened() {
        use std::os::unix::fs::PermissionsExt;

        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("image.tif");
        let sidecar = path.with_extension("tif.aux.xml");
        let bytes = super::super::geotiff::write(&super::super::tests::small(), 0).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        std::fs::write(&sidecar, "<PAMDataset><GeoTransform>500,10,0,800,0,-10</GeoTransform></PAMDataset>").unwrap();
        let mut raster = super::super::read_path(&path).unwrap();
        let original = std::fs::File::open(&path).unwrap();
        assert_eq!(raster.read_original_image_grid(&original, &path).unwrap().affine(), [500., 10., 0., 800., 0., -10.]);
        std::fs::set_permissions(&sidecar, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::File::open(&sidecar).is_ok() {
            return; // A privileged test user can read the file anyway.
        }
        // Isolate the sidecar read from any revision change caused by chmod.
        raster.source_pam.as_mut().unwrap().refresh_test_revision(&path);
        raster.check_original_file(&path).unwrap();
        let original = std::fs::File::open(&path).unwrap();
        assert_eq!(raster.read_original_image_grid(&original, &path).unwrap().affine(), [500., 10., 0., 800., 0., -10.]);
    }

    #[test]
    fn pam_snapshot_is_required_for_a_live_path_check() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("image.tif");
        let mut raster = super::super::tests::small();
        let bytes = super::super::geotiff::write(&raster, 0).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        raster.set_source_revision(super::FileRevision::of(&path).unwrap());
        let error = raster.check_original_file(&path).unwrap_err();
        assert!(error.contains(".aux.xml") && error.contains("Reload Data"), "{error}");
        raster.set_pam_snapshot(super::super::pam::Snapshot::embedded_only());
        raster.check_original_file(&path).unwrap();
    }

    #[test]
    fn annotation_grid_revision_detects_replacement_with_the_same_length_and_modification_time() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("image.tif");
        let bytes = super::super::geotiff::write(&super::super::tests::small(), 0).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        let raster = super::super::geotiff::read_file(&path, "image").unwrap();
        let original = std::fs::File::open(&path).unwrap();
        let metadata = original.metadata().unwrap();
        raster.check_original_file(&path).unwrap();
        raster.check_original_handle(&original).unwrap();
        let replacement = folder.path().join("replacement.tif");
        std::fs::write(&replacement, &bytes).unwrap();
        let file = std::fs::File::options().write(true).open(&replacement).unwrap();
        file.set_times(std::fs::FileTimes::new().set_modified(metadata.modified().unwrap())).unwrap();
        drop(file);
        std::fs::remove_file(&path).unwrap();
        std::fs::rename(&replacement, &path).unwrap();
        // On Windows, coarse creation-time ticks (~15.6 ms) and NTFS file-system tunneling can
        // preserve the deleted file's creation time on the replacement; set a distinct creation
        // time while keeping length and modification time identical.
        #[cfg(windows)]
        {
            use std::os::windows::fs::FileTimesExt;
            let file = std::fs::File::options().write(true).open(&path).unwrap();
            file.set_times(
                std::fs::FileTimes::new()
                    .set_created(metadata.created().unwrap() + std::time::Duration::from_secs(2))
                    .set_modified(metadata.modified().unwrap()),
            )
            .unwrap();
        }
        let current = std::fs::metadata(&path).unwrap();
        assert_eq!(metadata.len(), current.len());
        assert_eq!(metadata.modified().unwrap(), current.modified().unwrap());
        // Retaining old metadata cannot make the live-path API accept the replacement.
        assert!(raster.check_original_file(&path).unwrap_err().contains("Reload Data"));
        let replacement_handle = std::fs::File::open(&path).unwrap();
        assert!(raster.check_original_handle(&replacement_handle).is_err());
    }

    #[test]
    fn annotation_grid_handle_validation_rejects_a_different_file() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("image.tif");
        let other = folder.path().join("other.tif");
        let bytes = super::super::geotiff::write(&super::super::tests::small(), 0).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        let mut other_bytes = bytes.clone();
        other_bytes.push(0); // Distinct metadata even on filesystems with coarse timestamps.
        std::fs::write(&other, &other_bytes).unwrap();
        let raster = super::super::geotiff::read_file(&path, "image").unwrap();
        assert!(raster.check_original_handle(&std::fs::File::open(&other).unwrap()).is_err());
        raster.check_original_file(&path).unwrap();
    }
}
