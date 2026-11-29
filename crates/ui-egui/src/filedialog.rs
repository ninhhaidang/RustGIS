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

        pub fn pick_folder(self) -> Option<PathBuf> {
            self.0.pick_folder()
        }

        #[cfg_attr(test, expect(dead_code, reason = "unit tests stand in for `dialogs::pick_save` and the picture picker"))]
        pub fn save_file(self) -> Option<PathBuf> {
            self.0.save_file()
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
