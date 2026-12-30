//! Stable codes for ordinary failures. Codes are assigned where the failure is known,
//! never inferred from diagnostic wording. String-returning APIs retain a leading `[code]`.

use std::{borrow::Cow, fmt};

/// A single declaration keeps variants, specifications and lookup coverage together.
macro_rules! error_codes {
    ($($code:ident => ($id:literal, $meaning:literal, $action:literal $(,)?),)*) => {
        /// An ordinary failure, distinct from a successful operation that loses data.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        #[non_exhaustive]
        pub enum ErrorCode { $($code,)* }

        impl ErrorCode {
            pub const ALL: &'static [Self] = &[$(Self::$code,)*];

            pub const fn spec(self) -> ErrorSpec {
                match self {
                    $(Self::$code => ErrorSpec { id: $id, meaning: $meaning, action: $action },)*
                }
            }
        }
    };
}

/// The same explanation is available offline and in the guide.
pub struct ErrorSpec {
    pub id: &'static str,
    pub meaning: &'static str,
    pub action: &'static str,
}

error_codes! {
    UnsupportedPackage => (
        "error.unsupported-package",
        "RustGIS recognises this project, map or layer package but cannot read its package format.",
        "Unpack the archive with a compatible archive program, then add the data inside. See the diagnostic for the package type and suggested files.",
    ),
    UnknownCommand => (
        "error.unknown-command",
        "The command identifier is not registered in this RustGIS session.",
        "Check the command identifier in Command Search or in the list returned by rustgis-cli commands.",
    ),
    MissingGeoreferencing => (
        "error.missing-georeferencing",
        "This raster has no known position on the map.",
        "Georeference the image first, or choose a raster with known coordinates.",
    ),
    CogBandLimit => (
        "error.cog-band-limit",
        "A cloud-optimised GeoTIFF cannot hold all the bands of this warped layer.",
        "Set \"cog\" to false to write every band in a plain GeoTIFF.",
    ),
    IncompatibleCoordinateBody => (
        "error.incompatible-coordinate-body",
        "These coordinates and the map refer to different celestial bodies.",
        "Use coordinates and a coordinate system for the same body as the map.",
    ),
    CoordinateConversionFailed => (
        "error.coordinate-conversion-failed",
        "This position could not be converted using the selected coordinate system.",
        "Check the coordinates and their source coordinate system. Make sure the position is within the supported area.",
    ),
    LayerNotFound => (
        "error.layer-not-found",
        "The requested layer is not in the current map.",
        "Check the layer name or id in the current map. Reopen the source or select a layer that still exists.",
    ),
    WrongLayerType => (
        "error.wrong-layer-type",
        "The target layer is not the feature or raster layer required by the command.",
        "Choose a layer of the type named in the message. If the command specifies a layer, change or remove that layer name or ID before trying again.",
    ),
    LayerReadInPlace => (
        "error.layer-read-in-place",
        "This layer is being read directly from its source and is not ready for editing.",
        "Use Load All Features for the named layer, then retry the edit. In a task, put the load step before the edit.",
    ),
    NoActiveLayer => (
        "error.no-active-layer",
        "The command needs a layer, but no existing layer is selected.",
        "Select a layer in the Layers pane, or give the command a layer name or id.",
    ),
    InvalidExpression => (
        "error.invalid-expression",
        "An expression could not be read because its syntax is invalid.",
        "Check the expression for missing values, quotes, parentheses or keywords and unexpected characters, then try again.",
    ),
    FieldNotFound => (
        "error.field-not-found",
        "The requested field is not in the resolved layer or standalone table.",
        "Check the field name in the target data. Choose an existing field or add it before retrying.",
    ),
    RowNotFound => (
        "error.row-not-found",
        "The requested row number is not present in the resolved layer or standalone table.",
        "Open the target's current rows and choose an existing row. Command row numbers start at 0 and can change after deletion or reload.",
    ),
    TableNotFound => (
        "error.table-not-found",
        "The requested standalone table is not in the current project.",
        "Check the table name or id in the current project. Reopen the source or choose an existing table.",
    ),
    LayoutNotFound => (
        "error.layout-not-found",
        "The requested layout is not in the current project.",
        "Check the layout name or index. Open an existing layout or create one before retrying.",
    ),
    NoActiveLayout => (
        "error.no-active-layout",
        "The command needs a layout, but none is open and there is no single layout to use.",
        "Open or create a layout, or supply an existing layout name or index.",
    ),
    MissingProgram => (
        "error.missing-program",
        "A required external program or its launch dependency could not be found when starting it.",
        "Check that the external program used by this operation and its runtime dependencies are installed. Check its configured program folder and PATH, then retry.",
    ),
    ProgramLaunchDenied => (
        "error.program-launch-denied",
        "The operating system refused to start a required external program.",
        "Check execution permissions and security settings for the program, its folder and runtime dependencies. Check the configured program folder and PATH, or reinstall the program, then retry.",
    ),
    FileNotFound => (
        "error.file-not-found",
        "A requested file, folder or program could not be found.",
        "Check the path and whether the file was moved or removed. Restore it or choose an existing path.",
    ),
    PermissionDenied => (
        "error.permission-denied",
        "The operating system refused access to a file or folder.",
        "Check the file and folder permissions, or choose a location you can read or write.",
    ),
    ApprovalRequired => (
        "error.approval-required",
        "This operation needs your approval, but this call cannot ask for or use it.",
        "Follow the diagnostic's guidance for this caller. Run the operation yourself in RustGIS, or use a caller that can request and consume your approval.",
    ),
    OperationNotPermitted => (
        "error.operation-not-permitted",
        "This caller or imported item is not permitted to perform this operation.",
        "Follow the diagnostic's guidance for the caller or imported item. Use a permitted caller or recreate the imported steps as instructed; approval does not remove every restriction.",
    ),
    OperationCancelled => (
        "error.operation-cancelled",
        "The operation was stopped at the caller's request.",
        "Run the operation again when you are ready.",
    ),
    ProjectPathRequired => (
        "error.project-path-required",
        "Choose where to save this project.",
        "Use Save As and choose a file location. For a command, supply a save path.",
    ),
    EditingDisabled => (
        "error.editing-disabled",
        "Editing is turned off for the current map.",
        "Turn on editing in the Edit tab, then try again.",
    ),
    DatabaseNotConnected => (
        "error.database-not-connected",
        "No database is connected for this operation.",
        "If you meant to disconnect, no further action is needed. To use PostGIS data, use the desktop app: open Home › Add Data › Database and choose Load for editing.",
    ),
    StorageFull => (
        "error.storage-full",
        "A write failed because the disk was full or its storage quota was used up.",
        "Free space or quota, or save to another disk. Check the result before relying on an incomplete output.",
    ),
    UnsupportedDocumentVersion => (
        "error.unsupported-document-version",
        "The saved document uses a format version this RustGIS cannot read.",
        "Update RustGIS to open the document. Keep the original file unchanged until a compatible version can read it.",
    ),
    ReadOnly => (
        "error.read-only",
        "A write targeted a read-only disk or folder.",
        "Choose a writable location, or make the intended disk or folder writable before retrying.",
    ),
    InvalidCrs => (
        "error.invalid-crs",
        "The supplied coordinate system identifier is malformed or ambiguous.",
        "Supply an explicit coordinate system identifier, such as EPSG:4326, or a complete WKT or PROJ definition.",
    ),
    FileTooLarge => (
        "error.file-too-large",
        "A file exceeded the size the operating system or filesystem permits.",
        "Write the output in smaller pieces, or choose a filesystem that supports larger files.",
    ),
    MemoryBudgetExceeded => (
        "error.memory-budget-exceeded",
        "This operation needs more memory than its safety limit allows.",
        "Reduce the input or output size, or work on smaller areas. For a grid, try a larger cell size.",
    ),
    OutOfMemory => (
        "error.out-of-memory",
        "The operating system reported that an allocation could not be satisfied.",
        "Close other programs or work on a smaller part of the data, for example by filtering or clipping first.",
    ),
    SourceAccessDenied => (
        "error.source-access-denied",
        "A database source requires a login or refused the supplied login.",
        "Check the connection credentials and whether the account is authorized to log in to this database. Reconnect with an authorized account.",
    ),
    MissingParameter => (
        "error.missing-parameter",
        "A required command parameter was not supplied.",
        "Supply the parameter named in the diagnostic. Check the command description for its accepted inputs.",
    ),
    InvalidParameter => (
        "error.invalid-parameter",
        "A supplied command parameter has an unsupported type, value or size.",
        "Correct the parameter named in the diagnostic using the accepted type, range or choices in the command description.",
    ),
    UnsupportedFormat => (
        "error.unsupported-format",
        "RustGIS has no reader for this kind of file.",
        "Check that the file is in one of the formats listed in Data formats and that its extension says which. For a companion file (such as .shx, .prj, .cpg or .mid), add it together with its primary file; otherwise convert the file to a supported format, such as GeoPackage, and add it again.",
    ),
    UnknownTool => (
        "error.unknown-tool",
        "No published geoprocessing tool has this name or identifier.",
        "Check the tool's name in the Geoprocessing pane or with rustgis-cli tools. A tool from an external suite or a plugin is listed only once its suite is located or its plugin loaded.",
    ),
    NothingSelected => (
        "error.nothing-selected",
        "The operation works on the selected features or rows, and none are selected.",
        "Select the features or rows to work on, for example with Select by Attributes or by clicking them on the map, then run it again.",
    ),
    NetworkTimeout => (
        "error.network-timeout",
        "A network request reached its time limit before it finished.",
        "Check the connection and that the service is available, then retry. If the request is large, ask for less data.",
    ),
    NetworkUnreachable => (
        "error.network-unreachable",
        "The request could not connect to or communicate with the remote service.",
        "Check the address, the connection and that the service is available, then retry. If a secure connection was refused because of its certificate, retrying won't help: check the certificate and the computer's date and time.",
    ),
}

/// Marks only a failed program launch, keeping the operating system's diagnostic intact.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(crate) struct MissingProgram(#[source] pub(crate) std::io::Error);

/// A known failed launch, retaining the program and the operating system's owned cause.
#[derive(Debug, thiserror::Error)]
#[error("the operating system refused to start external program '{program}': {source}")]
pub(crate) struct ProgramLaunchDenied {
    pub(crate) program: String,
    #[source]
    pub(crate) source: std::io::Error,
}

impl ProgramLaunchDenied {
    pub(crate) fn redact(self, secrets: &[&str]) -> Self {
        Self { program: crate::without_secrets(self.program, secrets), source: crate::redact_io(self.source, secrets) }
    }
}

pub(crate) const IO_PLAIN_STORAGE_FULL: &str = "the disk is full: free some space, or save somewhere else";
pub(crate) const IO_PLAIN_QUOTA_EXCEEDED: &str = "the storage quota on this disk is used up: free some space, or save somewhere else";
pub(crate) const IO_PLAIN_FILE_TOO_LARGE: &str =
    "the file is larger than this disk or system allows: save it in pieces, or to a disk that holds larger files";
pub(crate) const IO_PLAIN_READ_ONLY: &str = "the disk or folder is read-only: save somewhere else";
pub(crate) const IO_PLAIN_PERMISSION_DENIED: &str =
    "RustGIS isn't allowed to use this file or folder: check its permissions, or choose another";
pub(crate) const IO_PLAIN_OUT_OF_MEMORY: &str = "the computer ran out of memory: close other programs, or work on a smaller part of the data, such as by filtering or clipping it first";

/// Caller context retaining an owned system error's display, source and captured diagnostic code.
#[derive(Debug, thiserror::Error)]
#[error("{context}: {}", crate::io_text(.source))]
pub(crate) struct IoContext {
    context: String,
    code: Option<ErrorCode>,
    #[source]
    source: std::io::Error,
}

impl IoContext {
    pub(crate) fn redact(self, secrets: &[&str]) -> Self {
        Self { context: crate::without_secrets(self.context, secrets), code: self.code, source: crate::redact_io(self.source, secrets) }
    }
}

#[cfg(any(not(target_arch = "wasm32"), test))]
pub(crate) fn io_with_context(source: std::io::Error, context: impl std::fmt::Display) -> std::io::Error {
    // Readers recognise a guard refusal's concrete marker, rather than its I/O kind.
    if crate::open_guard::refusal(&source) {
        return source;
    }
    let code = ErrorCode::of_io(&source);
    std::io::Error::new(source.kind(), IoContext { context: context.to_string(), code, source })
}

impl ErrorCode {
    /// A typed terminal I/O failure; guard refusals and carried cancellation retain their own
    /// meaning instead of becoming generic filesystem errors.
    pub fn of_io(error: &std::io::Error) -> Option<Self> {
        if let Some(context) = error.get_ref().and_then(|inner| inner.downcast_ref::<IoContext>()) {
            return context.code;
        }
        if crate::open_guard::refusal(error)
            || error
                .get_ref()
                .and_then(|inner| inner.downcast_ref::<crate::DataError>())
                .is_some_and(|error| matches!(error, crate::DataError::Cancelled))
        {
            return None;
        }
        if error.get_ref().is_some_and(|inner| inner.is::<MissingProgram>()) {
            return Some(Self::MissingProgram);
        }
        if error.get_ref().is_some_and(|inner| inner.is::<ProgramLaunchDenied>()) {
            return Some(Self::ProgramLaunchDenied);
        }
        Self::from_io_kind(error.kind())
    }

    /// Classify a known typed system cause. Other kinds stay unclassified for their caller
    /// to diagnose, rather than receiving a catch-all code.
    pub const fn from_io_kind(kind: std::io::ErrorKind) -> Option<Self> {
        use std::io::ErrorKind as K;
        match kind {
            K::NotFound => Some(Self::FileNotFound),
            K::PermissionDenied => Some(Self::PermissionDenied),
            K::StorageFull | K::QuotaExceeded => Some(Self::StorageFull),
            K::ReadOnlyFilesystem => Some(Self::ReadOnly),
            K::FileTooLarge => Some(Self::FileTooLarge),
            K::OutOfMemory => Some(Self::OutOfMemory),
            _ => None,
        }
    }

    /// Whether this code already says what the operating system's message says: the codes
    /// [`Self::from_io_kind`] assigns (file not found, permission denied, …). A summary that shows
    /// the code and the path can leave out the system's words, such as `No such file or directory
    /// (os error 2)`; a history or a report keeps them. Other codes, and an error without a code,
    /// need the producer's message to say what went wrong.
    pub const fn says_system_message(self) -> bool {
        matches!(
            self,
            Self::FileNotFound | Self::PermissionDenied | Self::StorageFull | Self::ReadOnly | Self::FileTooLarge | Self::OutOfMemory
        )
    }

    /// The plain sentence a summary says for this code about one file, in English with a `{file}`
    /// placeholder for the file's name, for the interface to translate: the one wording a toast,
    /// the status bar, a History line and a Needs attention row share. Only the codes that say the
    /// system's message ([`Self::says_system_message`]) and are about a file have one.
    pub const fn file_cause(self) -> Option<&'static str> {
        match self {
            Self::FileNotFound => Some("Couldn't find {file}."),
            Self::PermissionDenied => Some("The system refused access to {file}."),
            Self::StorageFull => Some("There is no room left on the disk for {file}."),
            Self::ReadOnly => Some("{file} is in a read-only place."),
            Self::FileTooLarge => Some("{file} is too large."),
            _ => None,
        }
    }

    /// Plain-English prefixes [`crate::io_text`] writes before ` ({os_error})` for this code
    /// instead of `i/o: ...`, so the interface can locate the system-message boundary and show the
    /// localized [`Self::file_cause`] or meaning.
    pub const fn io_plain_prefixes(self) -> &'static [&'static str] {
        match self {
            Self::StorageFull => &[IO_PLAIN_STORAGE_FULL, IO_PLAIN_QUOTA_EXCEEDED],
            Self::FileTooLarge => &[IO_PLAIN_FILE_TOO_LARGE],
            Self::ReadOnly => &[IO_PLAIN_READ_ONLY],
            Self::PermissionDenied => &[IO_PLAIN_PERMISSION_DENIED],
            Self::OutOfMemory => &[IO_PLAIN_OUT_OF_MEMORY],
            _ => &[],
        }
    }

    /// Add caller context without burying an existing leading code inside the message.
    /// When a producer separates its summary from details with a blank line, keep that summary
    /// first and add the caller context to the details.
    pub fn with_context(message: &str, context: impl std::fmt::Display) -> String {
        Fail::from_legacy(message).in_context(context).to_string()
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|code| code.spec().id == id)
    }

    pub fn doc_url(self) -> String {
        format!("https://rustgis.app/user-guide/error-codes/#{}", self.spec().id)
    }

    /// Preserve the diagnostic detail in APIs that currently return strings.
    pub fn message(self, detail: impl std::fmt::Display) -> String {
        format!("[{}] {detail}", self.spec().id)
    }

    /// Read only an explicit leading code, never words or user input inside a diagnostic.
    pub fn from_message(message: &str) -> Option<Self> {
        Fail::from_legacy(message).code()
    }
}

/// A failure's diagnostic and its known code, with room for caller context.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Fail<'a> {
    text: Cow<'a, str>,
    code: Option<ErrorCode>,
    prefix_len: usize,
    context: Option<String>,
}

impl<'a> Fail<'a> {
    /// Recognise only a known code at the start. Keep the original text for exact redisplay.
    pub fn from_legacy(text: impl Into<Cow<'a, str>>) -> Self {
        let text = text.into();
        let leading = text.strip_prefix('[').and_then(|text| text.split_once("] "));
        let (code, prefix_len) =
            leading.and_then(|(id, _)| ErrorCode::from_id(id).map(|code| (Some(code), id.len() + 3))).unwrap_or_default();
        Self { text, code, prefix_len, context: None }
    }

    pub fn code(&self) -> Option<ErrorCode> {
        self.code
    }

    /// The original diagnostic following its leading code, or the entire text if none led.
    pub fn body(&self) -> &str {
        self.text.get(self.prefix_len..).unwrap_or(&self.text)
    }

    pub(crate) fn in_context(mut self, context: impl fmt::Display) -> Self {
        self.context = Some(context.to_string());
        self
    }
}

impl Fail<'static> {
    pub(crate) fn original(&self) -> &str {
        &self.text
    }

    pub(crate) fn into_original(self) -> String {
        self.text.into_owned()
    }

    pub(crate) fn map_original(self, f: impl FnOnce(String) -> String) -> Self {
        let code = self.code;
        Self { code, ..Self::from_legacy(f(self.into_original())) }
    }
}

impl From<&crate::DataError> for Fail<'static> {
    fn from(error: &crate::DataError) -> Self {
        Self { text: error.to_string().into(), code: error.code(), ..Self::default() }
    }
}

impl From<crate::DataError> for Fail<'static> {
    fn from(error: crate::DataError) -> Self {
        Self::from(&error)
    }
}

impl fmt::Display for Fail<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Some(context) = &self.context else {
            return f.write_str(&self.text);
        };
        let body = self.body();
        if let Some(code) = self.code {
            write!(f, "[{}] ", code.spec().id)?;
            if self.prefix_len != 0
                && let Some((summary, detail)) = body.split_once("\n\n")
            {
                return write!(f, "{summary}\n\n{context}: {detail}");
            }
        } else if context.starts_with('[') {
            return write!(f, "\"{context}\": {body}");
        }
        write!(f, "{context}: {body}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_keeps_one_leading_code_and_the_original_detail() {
        let coded = ErrorCode::PermissionDenied.message("system detail");
        let once = ErrorCode::with_context(&coded, "parcels.gpkg");
        assert_eq!(once, "[error.permission-denied] parcels.gpkg: system detail");
        assert_eq!(ErrorCode::with_context(&once, "Add Data"), "[error.permission-denied] Add Data: parcels.gpkg: system detail");
        assert_eq!(ErrorCode::with_context("plain diagnostic", "path"), "path: plain diagnostic");
        let readable = ErrorCode::InvalidParameter.message("Cell size must be positive.\n\nOriginal input: -1");
        let scripted = ErrorCode::with_context(&readable, "line 2: raster.resample");
        let nested = ErrorCode::with_context(&scripted, "step 1 (Resample)");
        assert_eq!(
            nested,
            "[error.invalid-parameter] Cell size must be positive.\n\nstep 1 (Resample): line 2: raster.resample: Original input: -1"
        );
        assert_eq!(ErrorCode::from_message(&nested), Some(ErrorCode::InvalidParameter));
        for code in ErrorCode::ALL {
            let context = code.message("parcels.geojson");
            let message = ErrorCode::with_context("plain diagnostic", &context);
            assert_eq!(ErrorCode::from_message(&message), None, "{message}");
            assert!(message.contains(&context));
            let message = ErrorCode::with_context(&coded, &context);
            assert_eq!(ErrorCode::from_message(&message), Some(ErrorCode::PermissionDenied));
        }
    }

    #[test]
    fn failures_round_trip_legacy_text_with_context() {
        for &code in ErrorCode::ALL {
            let id = code.spec().id;
            for body in ["", "original detail", "Résumé\n\noriginal detail\n\nmore detail"] {
                let text = format!("[{id}] {body}");
                let failure = Fail::from_legacy(text.as_str());
                assert_eq!(failure.code(), Some(code));
                assert_eq!(failure.body(), body);
                assert_eq!(failure.to_string(), text);
            }

            let plain = format!("[{id}] original detail");
            let summary = format!("[{id}] Summary.\n\noriginal detail");
            for context in ["roads.gpkg", "Roads", "step 1 (Buffer)", "line 2: raster.resample", "[layer]"] {
                for (text, expected) in [
                    (&plain, format!("[{id}] {context}: original detail")),
                    (&summary, format!("[{id}] Summary.\n\n{context}: original detail")),
                ] {
                    let rendered = Fail::from_legacy(text.as_str()).in_context(context).to_string();
                    assert_eq!(rendered, expected);
                    let parsed = Fail::from_legacy(rendered);
                    assert_eq!(parsed.code(), Some(code));
                    assert_eq!(parsed.to_string(), expected);
                }
            }
        }

        for text in [
            "diagnostic",
            "[error.unknown] diagnostic",
            "[error.file-not-found]diagnostic",
            "[error.file-not-found]",
            " [error.file-not-found] diagnostic",
            "step 1: [error.file-not-found] diagnostic",
        ] {
            let failure = Fail::from_legacy(text);
            assert_eq!(failure.code(), None);
            assert_eq!(failure.body(), text);
            assert_eq!(failure.to_string(), text);
            assert_eq!(failure.in_context("[layer]").to_string(), format!("\"[layer]\": {text}"));
        }

        let detail = "Summary.\n\noriginal detail";
        let typed = Fail::from(crate::DataError::MissingGeoreferencing(detail.into()));
        assert_eq!(typed.code(), Some(ErrorCode::MissingGeoreferencing));
        assert_eq!(typed.to_string(), detail);
        assert_eq!(typed.in_context("roads.tif").to_string(), format!("[error.missing-georeferencing] roads.tif: {detail}"));

        let formatted = Fail::from(crate::DataError::Format("[error.file-not-found] untyped detail".into()));
        assert_eq!(formatted.code(), None);
        assert_eq!(formatted.in_context("roads.tif").to_string(), "roads.tif: [error.file-not-found] untyped detail");

        let command = crate::cmd_error::CmdError::from("[error.permission-denied] original detail");
        let mapped = command.map_message(|_| "[error.file-not-found] replacement".into());
        assert_eq!(mapped.message(), "[error.file-not-found] replacement");
        assert_eq!(mapped.code(), Some(ErrorCode::PermissionDenied));
        let failure = Fail::from(mapped);
        assert_eq!(failure.code(), Some(ErrorCode::PermissionDenied));
        assert_eq!(failure.to_string(), "[error.file-not-found] replacement");
    }

    #[test]
    fn only_the_system_io_codes_say_the_system_message() {
        use std::io::ErrorKind as K;
        let from_io: Vec<_> =
            [K::NotFound, K::PermissionDenied, K::StorageFull, K::QuotaExceeded, K::ReadOnlyFilesystem, K::FileTooLarge, K::OutOfMemory]
                .into_iter()
                .filter_map(ErrorCode::from_io_kind)
                .collect();
        for code in ErrorCode::ALL {
            assert_eq!(code.says_system_message(), from_io.contains(code), "{}", code.spec().id);
            if let Some(cause) = code.file_cause() {
                assert!(code.says_system_message() && cause.contains("{file}"), "{}", code.spec().id);
            }
        }
    }

    #[test]
    fn error_codes_have_matching_guide_entries() {
        let guide = include_str!("../../../docs/user-guide/error-codes.md").replace("\r\n", "\n");
        let mut ids = std::collections::HashSet::new();
        for code in ErrorCode::ALL {
            let spec = code.spec();
            assert!(ids.insert(spec.id), "duplicate error identifier: {}", spec.id);
            let heading = format!("### `{0}` {{ #{0} }}", spec.id);
            let entry = guide.split(&heading).nth(1).unwrap().split("\n### ").next().unwrap();
            assert!(entry.contains(spec.meaning));
            assert!(entry.contains(&format!("**What to do:** {}", spec.action)));
            assert_eq!(ErrorCode::from_id(spec.id), Some(*code));
            assert_eq!(ErrorCode::from_message(&code.message("details")), Some(*code));
            assert!(code.doc_url().ends_with(&format!("#{}", spec.id)));
        }
        for heading in guide.lines().filter_map(|line| line.strip_prefix("### `")) {
            let id = heading.split('`').next().unwrap();
            assert!(ErrorCode::from_id(id).is_some(), "guide lists unknown error code {id}");
        }
        assert_eq!(ErrorCode::from_message("no layer named '[error.no-active-layer] x'"), None);
        assert_eq!(ErrorCode::from_message("[error.unknown] details"), None);
    }
}
