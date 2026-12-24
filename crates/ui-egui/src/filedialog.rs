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
            "data" => (with_filter(dialog, crate::tl!("Vector and raster data"), &crate::add_data_extensions()), false),
            "shapefile" => (with_filter(dialog, crate::tl!("Shapefile"), SHAPEFILE), false),
            "text" => (with_filter(dialog, crate::tl!("Delimited text and spreadsheets"), DELIMITED), false),
            "dxf" => (with_filter(dialog, crate::tl!("DXF drawing"), DXF), false),
            "item" => (with_filter(dialog, crate::tl!("RustGIS items"), crate::ITEM_EXTS), false),
            "ramp" => (with_filter(dialog, crate::tl!("Colour ramps"), RAMP), false),
            "geolibre" => (with_filter(dialog, crate::tl!("GeoLibre project"), crate::GEOLIBRE_EXTS), false),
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
