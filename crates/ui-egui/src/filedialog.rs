//! The system's file dialogs: `rfd` on the desktop, nothing on a phone (Android and iOS).
//!
//! `rfd` has no Android or iOS backend. The mobile app's own picker (Android's Storage Access
//! Framework, iOS's document picker) is asynchronous and reaches the front end through
//! `Services::open_async`, as the browser's does, so it can't stand in for these calls, which
//! return a path at once. What still comes here on a phone (choosing a folder, a few pickers
//! `open_async` doesn't cover) answers as if cancelled and says so: [`take_refused`] gives the
//! front end what to tell the user.

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub use desktop::FileDialog;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub use desktop::open_async;
#[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
pub(crate) use desktop::{Prompt, folder_purpose, open_file_purpose, purpose_id, save_purpose};

#[cfg(any(target_os = "android", target_os = "ios"))]
pub use phone::{FileDialog, take_refused};

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use companions::drop_picked_shapefile_companions;

#[cfg(not(target_arch = "wasm32"))]
mod companions {
    use std::collections::HashSet;
    use std::path::{Path, PathBuf};

    /// Splits a Shapefile companion path into `(base, suffix)`, where `suffix` includes its
    /// leading `.` (such as `.dbf` or `.shp.xml`).
    fn shapefile_companion_parts(path: &Path) -> Option<(PathBuf, String)> {
        let companions = rustgis_engine::data::formats::by_extension("shp").map_or(&[][..], |format| format.companions);
        if let Some(ext) = path.extension().and_then(|ext| ext.to_str())
            && companions.iter().any(|part| ext.eq_ignore_ascii_case(part))
        {
            return Some((path.with_extension(""), format!(".{ext}")));
        }
        let name = path.file_name()?.to_str()?;
        let base = rustgis_engine::data::formats::unread_shapefile_part(name)?;
        if base.is_empty() {
            return None;
        }
        let suffix = name.get(base.len()..)?.to_string();
        Some((path.with_file_name(base), suffix))
    }

    /// Appends `suffix` (including its leading `.`) to a base path without disturbing dots already
    /// in its file stem.
    fn append_suffix(base: &Path, suffix: &str) -> PathBuf {
        let mut path = base.as_os_str().to_os_string();
        path.push(suffix);
        PathBuf::from(path)
    }

    /// What tells two paths to one file apart from two distinct files on disk.
    #[derive(Eq, Hash, PartialEq)]
    enum FileIdentity {
        #[cfg(unix)]
        Inode(u64, u64),
        #[cfg(not(unix))]
        Path(PathBuf),
    }

    fn file_identity(path: &Path) -> Option<FileIdentity> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let meta = std::fs::metadata(path).ok()?;
            Some(FileIdentity::Inode(meta.dev(), meta.ino()))
        }
        #[cfg(not(unix))]
        {
            std::fs::canonicalize(path).ok().map(FileIdentity::Path)
        }
    }

    /// Drops Shapefile companions whose `.shp` is also in `paths`, keeping standalone `.dbf`
    /// tables. When `check_disk` is true (on the picker's worker thread), companions whose stem
    /// differs only in case from a picked `.shp` are matched by filesystem identity for both the
    /// `.shp` and the companion file itself, so case-insensitive volumes group `ROADS.shp` with
    /// `roads.dbf` while case-sensitive volumes keep distinct datasets (including aliased `.shp`
    /// files with separate `.dbf` attributes) separate.
    pub(crate) fn drop_picked_shapefile_companions(paths: Vec<PathBuf>, check_disk: bool) -> Vec<PathBuf> {
        if paths.len() <= 1 {
            return paths;
        }
        let shape_paths: Vec<(&PathBuf, PathBuf)> = paths
            .iter()
            .filter(|path| path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("shp")))
            .map(|path| (path, path.with_extension("")))
            .collect();
        if shape_paths.is_empty() {
            return paths;
        }
        let shapes: HashSet<&Path> = shape_paths.iter().map(|(_, base)| base.as_path()).collect();
        let mut shape_ids: Option<Vec<(FileIdentity, &Path)>> = None;
        let mut kept = Vec::with_capacity(paths.len());
        for path in &paths {
            if let Some((base, suffix)) = shapefile_companion_parts(path) {
                if shapes.contains(base.as_path()) {
                    continue;
                }
                if check_disk {
                    let ids = shape_ids.get_or_insert_with(|| {
                        shape_paths.iter().filter_map(|(shp, shp_base)| file_identity(shp).map(|id| (id, shp_base.as_path()))).collect()
                    });
                    if let Some(shp_id) = file_identity(&append_suffix(&base, ".shp"))
                        && let Some(part_id) = file_identity(path)
                        && ids.iter().any(|(id, shp_base)| {
                            *id == shp_id && file_identity(&append_suffix(shp_base, &suffix)).as_ref() == Some(&part_id)
                        })
                    {
                        continue;
                    }
                }
            }
            kept.push(path.clone());
        }
        kept
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn drops_all_shapefile_companions_and_keeps_standalone_dbf() {
            let dir = tempfile::tempdir().unwrap();
            let shape = dir.path().join("my.places.shp");
            let standalone = dir.path().join("table.dbf");
            let plain_xml = dir.path().join("my.places.xml");
            let companions = [
                "my.places.dbf",
                "my.places.shx",
                "my.places.prj",
                "my.places.cpg",
                "my.places.cst",
                "my.places.sbn",
                "my.places.sbx",
                "my.places.qix",
                "my.places.qpj",
                "my.places.qmd",
                "my.places.shp.xml",
                "my.places.shp.iso.xml",
                "my.places.shp.ea.iso.xml",
            ];
            let mut picked = vec![shape.clone(), standalone.clone(), plain_xml.clone()];
            picked.extend(companions.iter().map(|name| dir.path().join(name)));
            let kept = drop_picked_shapefile_companions(picked, false);
            assert_eq!(kept, vec![shape, standalone, plain_xml]);
        }

        #[test]
        fn case_mismatched_companion_follows_filesystem_identity() {
            let dir = tempfile::tempdir().unwrap();
            let shape = dir.path().join("ROADS.shp");
            let dbf = dir.path().join("roads.dbf");
            let sbn = dir.path().join("roads.sbn");
            std::fs::write(&shape, b"").unwrap();
            std::fs::write(&dbf, b"").unwrap();
            std::fs::write(&sbn, b"").unwrap();
            let same_on_disk = file_identity(&dir.path().join("roads.shp")) == file_identity(&shape);
            let kept = drop_picked_shapefile_companions(vec![shape.clone(), dbf.clone(), sbn.clone()], true);
            if same_on_disk {
                assert_eq!(kept, vec![shape]);
            } else {
                assert_eq!(kept, vec![shape.clone(), dbf.clone(), sbn.clone()]);
                #[cfg(unix)]
                {
                    // An aliased .shp with its own separate .dbf is a distinct dataset and stays.
                    std::os::unix::fs::symlink(&shape, dir.path().join("roads.shp")).unwrap();
                    let aliased_only_shp = drop_picked_shapefile_companions(vec![shape.clone(), dbf.clone(), sbn.clone()], true);
                    assert_eq!(aliased_only_shp, vec![shape.clone(), dbf.clone(), sbn.clone()]);

                    // When both the .shp and the companion resolve to the same files on disk, drop it.
                    std::os::unix::fs::symlink(&dbf, dir.path().join("ROADS.dbf")).unwrap();
                    std::os::unix::fs::symlink(&sbn, dir.path().join("ROADS.sbn")).unwrap();
                    let linked_both = drop_picked_shapefile_companions(vec![shape.clone(), dbf, sbn], true);
                    assert_eq!(linked_both, vec![shape]);
                }
            }
        }
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod desktop {
    use std::path::PathBuf;

    use crate::i18n::outgoing;

    /// `rfd::FileDialog`, as far as this crate uses it. The system shapes text itself, so what
    /// it is given is in logical order.
    pub struct FileDialog(rfd::FileDialog);

    impl FileDialog {
        pub fn new() -> Self {
            Self(rfd::FileDialog::new())
        }

        pub fn add_filter(self, name: impl Into<String>, extensions: &[impl ToString]) -> Self {
            Self(self.0.add_filter(&*outgoing(&name.into()), extensions))
        }

        pub fn set_title(self, title: impl Into<String>) -> Self {
            Self(self.0.set_title(&*outgoing(&title.into())))
        }

        #[cfg_attr(test, expect(dead_code, reason = "unit tests stand in for `dialogs::pick_save` and the picture picker"))]
        pub fn set_file_name(self, name: impl Into<String>) -> Self {
            Self(self.0.set_file_name(&*outgoing(&name.into())))
        }

        pub fn pick_file(self) -> Option<PathBuf> {
            self.0.pick_file()
        }

        #[cfg_attr(test, expect(dead_code, reason = "unit tests stand in for `dialogs::pick_save` and the picture picker"))]
        pub fn pick_files(self) -> Option<Vec<PathBuf>> {
            self.0.pick_files()
        }

        #[cfg_attr(test, expect(dead_code, reason = "unit tests answer `dialogs::pick_folder` from `PICKED`"))]
        pub fn pick_folder(self) -> Option<PathBuf> {
            self.0.pick_folder()
        }

        #[cfg_attr(test, expect(dead_code, reason = "unit tests stand in for `dialogs::pick_save` and the picture picker"))]
        pub fn save_file(self) -> Option<PathBuf> {
            self.0.save_file()
        }
    }

    use std::future::Future;
    use std::pin::Pin;
    use std::sync::{Arc, Mutex};
    use std::task::{Context, Poll, Wake, Waker};

    use base64::Engine;
    use serde::{Deserialize, Serialize};

    /// What a save, folder or plain open dialog offers and is called. Encoded in the picker
    /// purpose (the dialog is built before the action's continuation is looked up).
    #[derive(Clone, Default, Serialize, Deserialize)]
    pub(crate) struct Prompt {
        pub(crate) title: Option<String>,
        pub(crate) name: Option<String>,
        pub(crate) exts: Vec<String>,
        pub(crate) label: Option<String>,
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn encode_prompt(prompt: &Prompt) -> String {
        let bytes = serde_json::to_vec(prompt).unwrap_or_default();
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
    }

    fn decode_prompt(text: &str) -> Prompt {
        let Ok(bytes) = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(text) else {
            return Prompt::default();
        };
        serde_json::from_slice(&bytes).unwrap_or_default()
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn purpose(prefix: &str, id: u64, prompt: &Prompt) -> String {
        format!("{prefix}:{id}:{}", encode_prompt(prompt))
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn save_purpose(id: u64, prompt: &Prompt) -> String {
        purpose("save", id, prompt)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn folder_purpose(id: u64, prompt: &Prompt) -> String {
        purpose("folder", id, prompt)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn open_file_purpose(id: u64, prompt: &Prompt) -> String {
        purpose("openfile", id, prompt)
    }

    /// The continuation id of a save, folder or plain-open purpose; `None` for the open pickers
    /// that route by purpose name.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn purpose_id(purpose: &str) -> Option<u64> {
        let (word, rest) = purpose.split_once(':')?;
        if !matches!(word, "save" | "folder" | "openfile") {
            return None;
        }
        let (id, _) = rest.split_once(':')?;
        id.parse().ok()
    }

    /// The extension lists of the desktop's asynchronous open picker, matching the synchronous
    /// `dialogs::pick_open` calls they replace.
    const SHAPEFILE: &[&str] = &["shp", "dbf", "shx", "prj", "cpg", "cst", "zip"];
    const SHORTCUTS: &[&str] = &["json", "rgisshortcuts"];
    const SCRIPT: &[&str] = &["txt"];
    const QGIS_PROJECT: &[&str] = &["qgs", "qgz"];
    const RAMP: &[&str] = &["rgisramp", "xml", "qml", "txt", "clr", "cpt"];
    const LAYOUT: &[&str] = &["rgislayout"];
    const PLUGIN: &[&str] = &["rgplugin"];
    const DELIMITED: &[&str] = &["csv", "tsv", "txt", "dat", "gz", "xlsx", "xlsm", "xlsb", "xls", "ods"];
    const DXF: &[&str] = &["dxf"];
    const PICTURES: &[&str] = &["png", "jpg", "jpeg"];
    const VIDEO: &[&str] = &["mp4", "webm", "ogv", "mov"];

    /// Builds the asynchronous system dialog for an `open_async` purpose and whether it takes
    /// several files.
    fn async_dialog(purpose: &str) -> (rfd::AsyncFileDialog, bool) {
        let dialog = rfd::AsyncFileDialog::new();
        let with_filter = |dialog: rfd::AsyncFileDialog, name: &str, extensions: &[&str]| {
            dialog.add_filter(&*outgoing(name), extensions).add_filter(&*outgoing("All files"), &["*"])
        };
        let word = purpose.split(':').next().unwrap_or(purpose);
        match word {
            "project" => (with_filter(dialog, &crate::open_filter(), &crate::open_extensions()), false),
            "startupProject" => (with_filter(dialog, crate::tl!("RustGIS project"), &["rgis", "rgisx"]), false),
            "data" => (with_filter(dialog, crate::tl!("Vector and raster data"), &crate::add_data_extensions()), true),
            "shapefile" => (with_filter(dialog, crate::tl!("Shapefile"), SHAPEFILE), false),
            "text" => (with_filter(dialog, crate::tl!("Delimited text and spreadsheets"), DELIMITED), false),
            "dxf" => (with_filter(dialog, crate::tl!("DXF drawing"), DXF), false),
            "item" => (with_filter(dialog, crate::tl!("RustGIS items"), crate::ITEM_EXTS), false),
            "ramp" => (with_filter(dialog, crate::tl!("Colour ramps"), RAMP), false),
            "geolibre" => (with_filter(dialog, crate::tl!("GeoLibre project"), crate::GEOLIBRE_EXTS), false),
            "arcgisProject" => (with_filter(dialog, crate::tl!("ArcGIS Pro layers"), &["lyrx", "mapx"]), false),
            "qgisProject" => (with_filter(dialog, crate::tl!("QGIS project"), QGIS_PROJECT), false),
            "layout" => (with_filter(dialog, crate::tl!("RustGIS layout"), LAYOUT), false),
            "plugin" => (with_filter(dialog, crate::tl!("RustGIS plugin"), PLUGIN), false),
            "shortcuts" => (with_filter(dialog, crate::tl!("Keyboard shortcuts"), SHORTCUTS), false),
            "script" => (with_filter(dialog, crate::tl!("Script"), SCRIPT), false),
            "georefPoints" => (with_filter(dialog, crate::tl!("Control points"), crate::GCP_FILE_EXTENSIONS), false),
            "assistantPicture" => (with_filter(dialog, crate::tl!("Pictures"), crate::rustgis_assistant::attach::EXTENSIONS), true),
            "marker" => (with_filter(dialog, crate::tl!("Pictures"), crate::MARKER_EXTENSIONS), false),
            "picture" => (with_filter(dialog, crate::tl!("Pictures"), PICTURES), false),
            "video" => (with_filter(dialog, crate::tl!("Videos"), VIDEO), false),
            "toolfile" => {
                let exts: Vec<&str> = purpose
                    .strip_prefix(crate::TOOL_FILE_PURPOSE)
                    .unwrap_or("")
                    .split(',')
                    .map(str::trim)
                    .filter(|ext| !ext.is_empty())
                    .collect();
                let dialog = if exts.is_empty() {
                    dialog.add_filter(&*outgoing("All files"), &["*"])
                } else {
                    with_filter(dialog, &exts.join(", "), &exts)
                };
                (dialog, false)
            }
            _ => (with_filter(dialog, crate::tl!("Vector and raster data"), &crate::add_data_extensions()), false),
        }
    }

    #[test]
    fn add_data_picker_allows_several_files() {
        assert!(async_dialog("data").1);
        assert!(!async_dialog("project").1);
    }

    fn dialog_with(prompt: &Prompt, all_files: bool) -> rfd::AsyncFileDialog {
        let mut dialog = rfd::AsyncFileDialog::new();
        if let Some(title) = &prompt.title {
            dialog = dialog.set_title(&*outgoing(title));
        }
        if let Some(name) = &prompt.name {
            dialog = dialog.set_file_name(&*outgoing(name));
        }
        if let Some(label) = &prompt.label
            && !prompt.exts.is_empty()
        {
            dialog = dialog.add_filter(&*outgoing(label), &prompt.exts);
        }
        if all_files {
            dialog = dialog.add_filter(&*outgoing("All files"), &["*"]);
        }
        dialog
    }

    /// The future that shows `purpose`'s picker. Built on the window's thread (so a platform that
    /// needs the main thread for its dialog can set it up), then awaited on the picker's thread.
    fn pick_paths(purpose: &str) -> Pin<Box<dyn Future<Output = Option<Vec<PathBuf>>> + Send>> {
        if let Some(rest) = purpose.strip_prefix("save:") {
            let prompt = rest.split_once(':').map_or_else(Prompt::default, |(_, text)| decode_prompt(text));
            let dialog = dialog_with(&prompt, false);
            return Box::pin(async move { dialog.save_file().await.map(|file| vec![file.path().to_path_buf()]) });
        }
        if let Some(rest) = purpose.strip_prefix("folder:") {
            let prompt = rest.split_once(':').map_or_else(Prompt::default, |(_, text)| decode_prompt(text));
            let dialog = dialog_with(&prompt, false);
            return Box::pin(async move { dialog.pick_folder().await.map(|folder| vec![folder.path().to_path_buf()]) });
        }
        if let Some(rest) = purpose.strip_prefix("openfile:") {
            let prompt = rest.split_once(':').map_or_else(Prompt::default, |(_, text)| decode_prompt(text));
            let dialog = dialog_with(&prompt, true);
            return Box::pin(async move { dialog.pick_file().await.map(|file| vec![file.path().to_path_buf()]) });
        }
        let (dialog, many) = async_dialog(purpose);
        Box::pin(async move {
            if many {
                dialog.pick_files().await.map(|files| files.into_iter().map(|file| file.path().to_path_buf()).collect())
            } else {
                dialog.pick_file().await.map(|file| vec![file.path().to_path_buf()])
            }
        })
    }

    /// Blocks a worker thread on `future` without an async runtime.
    fn wait<F: Future>(future: F) -> F::Output {
        struct ThreadWake(std::thread::Thread);
        impl Wake for ThreadWake {
            fn wake(self: Arc<Self>) {
                self.0.unpark();
            }
            fn wake_by_ref(self: &Arc<Self>) {
                self.0.unpark();
            }
        }
        let mut future = std::pin::pin!(future);
        let waker = Waker::from(Arc::new(ThreadWake(std::thread::current())));
        let mut cx = Context::from_waker(&waker);
        loop {
            match future.as_mut().poll(&mut cx) {
                Poll::Ready(value) => return value,
                Poll::Pending => std::thread::park(),
            }
        }
    }

    /// Shows the system's open dialog for `purpose` without blocking the window's thread. The
    /// chosen paths (empty when cancelled or the dialog couldn't open) go to `done` on the picker's
    /// thread; the caller wakes the window there.
    pub fn open_async(purpose: &str, done: impl FnOnce(Vec<PathBuf>) + Send + 'static) {
        let future = pick_paths(purpose);
        let is_data = purpose == "data";
        let done = Arc::new(Mutex::new(Some(done)));
        let worker_done = done.clone();
        let spawned = std::thread::Builder::new().name("rustgis-file-picker".into()).spawn(move || {
            let paths = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| wait(future).unwrap_or_default())) {
                Ok(paths) => paths,
                Err(_) => {
                    log::warn!("the file picker failed");
                    Vec::new()
                }
            };
            #[cfg(not(target_arch = "wasm32"))]
            let paths = if is_data { super::drop_picked_shapefile_companions(paths, true) } else { paths };
            #[cfg(target_arch = "wasm32")]
            let _ = is_data;
            if let Some(done) = worker_done.lock().unwrap_or_else(|e| e.into_inner()).take() {
                done(paths);
            }
        });
        if let Err(e) = spawned {
            log::warn!("file picker thread couldn't start: {e}");
            if let Some(done) = done.lock().unwrap_or_else(|e| e.into_inner()).take() {
                done(Vec::new());
            }
        }
    }
}

#[cfg(any(target_os = "android", target_os = "ios"))]
mod phone {
    use std::path::PathBuf;

    /// `crate::filedialog::FileDialog`'s builder, as far as this crate uses it. Every dialog is cancelled.
    #[derive(Default)]
    pub struct FileDialog;

    impl FileDialog {
        pub fn new() -> Self {
            Self
        }

        pub fn add_filter(self, _name: impl Into<String>, _extensions: &[impl ToString]) -> Self {
            self
        }

        pub fn set_title(self, _title: impl Into<String>) -> Self {
            self
        }

        pub fn set_file_name(self, _name: impl Into<String>) -> Self {
            self
        }

        pub fn pick_file(self) -> Option<PathBuf> {
            none("open a file")
        }

        pub fn pick_files(self) -> Option<Vec<PathBuf>> {
            let _ = none("open a file");
            None
        }

        pub fn pick_folder(self) -> Option<PathBuf> {
            none("choose a folder")
        }

        pub fn save_file(self) -> Option<PathBuf> {
            none("save a file")
        }
    }

    /// What the user asked for and didn't get, until the next frame says it.
    static REFUSED: std::sync::Mutex<Vec<&'static str>> = std::sync::Mutex::new(Vec::new());

    /// Cancelled, and kept to be said in the window: there is no such picker on the phone.
    fn none(what: &'static str) -> Option<PathBuf> {
        log::warn!("no file dialog on a phone: can't {what}");
        REFUSED.lock().unwrap_or_else(|e| e.into_inner()).push(what);
        None
    }

    /// The pickers asked for since the last call that the phone doesn't have (`"open a file"`,
    /// `"choose a folder"`, `"save a file"`).
    pub fn take_refused() -> Vec<&'static str> {
        std::mem::take(&mut *REFUSED.lock().unwrap_or_else(|e| e.into_inner()))
    }
}
