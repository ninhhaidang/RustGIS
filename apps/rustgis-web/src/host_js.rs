//! The JavaScript side of `host.rs`: the calls into the host page's `window.rustgisHost`.
//! Every member is read when it is used and only counts when it is a function; whatever the page
//! gives is hostile input (a getter that throws, a list of a billion entries, a name of a megabyte).

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast as _, JsValue};
use wasm_bindgen_futures::JsFuture;

use rustgis_ui_egui::i18n;

use crate::host::{self, Bytes, HostCommand, HostQueue, Raw};
use crate::parts::Notes;

/// Whether this visit is inside another page (`?embed`), set once by [`set_embedded`].
static EMBEDDED: AtomicBool = AtomicBool::new(false);
/// The most UTF-16 units of a reason read from the host page; a longer one is cut before it is copied.
const REASON_INPUT: u32 = 4 * host::MAX_REASON_CHARS as u32;

/// Host commands waiting for the next frame.
pub type Queue = Rc<RefCell<HostQueue>>;

/// What the host page made of a pick.
pub enum Taken {
    /// It left the pick to the browser's dialog.
    Fallthrough,
    /// The files to read (none when it cancelled or everything was refused); its notices and the
    /// web addresses it gave are already in `notes` and the queue.
    Files(Vec<web_sys::File>),
}

fn note(notes: &Notes, text: String, error: bool) {
    notes.lock().unwrap_or_else(|e| e.into_inner()).push((text, error));
}

/// Says whether this visit is inside another page (`?embed`), where the host page is ignored
/// ([`host::members_allowed`]). Called before anything else here.
pub fn set_embedded(embedded: bool) {
    EMBEDDED.store(embedded, Ordering::Relaxed);
}

/// `window.rustgisHost` and its member `name`, when that is a function and the host page may be
/// used. The one gate every call into the host page passes.
fn member(name: &str) -> Option<(JsValue, js_sys::Function)> {
    if !host::members_allowed(EMBEDDED.load(Ordering::Relaxed)) {
        return None;
    }
    lookup(name)
}

/// `window.rustgisHost` and its member `name`, when that is a function, whether or not the page
/// may be used.
fn lookup(name: &str) -> Option<(JsValue, js_sys::Function)> {
    let window = web_sys::window()?;
    let host = js_sys::Reflect::get(&window, &"rustgisHost".into()).ok()?;
    if !host.is_object() {
        return None;
    }
    let function = js_sys::Reflect::get(&host, &name.into()).ok()?.dyn_into::<js_sys::Function>().ok()?;
    Some((host, function))
}

/// A member of a host's object, `None` when it is missing, `undefined` or `null`, or reading it throws.
fn get(object: &JsValue, key: &str) -> Option<JsValue> {
    js_sys::Reflect::get(object, &key.into()).ok().filter(|v| !v.is_undefined() && !v.is_null())
}

/// `value` as text: `None` when it isn't a string, and an empty string, without a copy, when it is
/// longer than `max` UTF-16 units (never fewer than its bytes), which the callers refuse as they do
/// an empty one.
fn text(value: &JsValue, max: u32) -> Option<String> {
    let string = value.dyn_ref::<js_sys::JsString>()?;
    if string.length() > max {
        return Some(String::new());
    }
    Some(string.as_string().unwrap_or_default())
}

/// The start of `value` as text, `None` when it isn't a string: at most [`REASON_INPUT`] units are copied.
fn head(value: &JsValue) -> Option<String> {
    let string = value.dyn_ref::<js_sys::JsString>()?;
    string.substring(0, REASON_INPUT).as_string()
}

fn set(object: &js_sys::Object, key: &str, value: &JsValue) {
    // A plain object we made: setting a member can't fail.
    let _ = js_sys::Reflect::set(object, &key.into(), value);
}

/// What a thrown or rejected value says: an `Error`'s message, else the value as text.
fn reason(error: &JsValue) -> String {
    let text = get(error, "message").and_then(|m| head(&m)).or_else(|| head(error)).unwrap_or_default();
    host::short(&text)
}

/// The address as the page sees it: a relative one (`/data/a.tif`) made absolute, for the app's
/// fetch layer takes only absolute ones. One that can't be made so is left for the command to refuse.
pub(crate) fn resolve(url: &str) -> String {
    let base = web_sys::window().and_then(|w| w.location().href().ok());
    match base {
        Some(base) => web_sys::Url::new_with_base(url, &base).map(|u| u.href()).unwrap_or_else(|_| url.to_string()),
        None => url.to_string(),
    }
}

/// Starts the host's `pick`, if it has one, now: the host may need the click's user activation. The
/// answer, which may be a promise, is given to [`take_pick`].
pub fn call_pick(purpose: &str, many: bool) -> Option<Result<JsValue, JsValue>> {
    let (host_page, pick) = member("pick")?;
    let (word, _) = host::host_purpose(purpose);
    let extensions = js_sys::Array::new();
    for extension in host::host_extensions(purpose) {
        extensions.push(&JsValue::from_str(&extension));
    }
    let options = js_sys::Object::new();
    set(&options, "purpose", &JsValue::from_str(word));
    set(&options, "extensions", &extensions);
    set(&options, "multiple", &JsValue::from_bool(many));
    Some(pick.call1(&host_page, &options))
}

/// `length` of a typed array or buffer the host gave, read through `Reflect` (a getter that throws, in
/// a subclass or a Proxy, is an error here, not an exception through this frame).
fn length_of(value: &JsValue) -> Option<usize> {
    let length = js_sys::Reflect::get(value, &"length".into()).ok()?.as_f64()?;
    (length.is_finite() && length >= 0.0).then_some(length as usize)
}

/// A `Uint8Array` over the host's `ArrayBuffer`, made with `Reflect::construct` so a Proxy that passed
/// the `instanceof` check and throws is an error.
fn view_of(buffer: &JsValue) -> Option<js_sys::Uint8Array> {
    let constructor = js_sys::Reflect::get(&js_sys::global(), &"Uint8Array".into()).ok()?.dyn_into::<js_sys::Function>().ok()?;
    let view = js_sys::Reflect::construct(&constructor, &js_sys::Array::of1(buffer)).ok()?;
    view.dyn_into::<js_sys::Uint8Array>().ok()
}

/// One entry of the host's answer, and the bytes it gave (with their length).
fn read_entry(item: &JsValue) -> (Raw, Option<(js_sys::Uint8Array, usize)>) {
    let name = get(item, "name").and_then(|n| text(&n, host::MAX_NAME_INPUT));
    let url = get(item, "url").map(|u| text(&u, host::MAX_URL_BYTES as u32).unwrap_or_default());
    let (bytes, view) = match get(item, "bytes") {
        None => (Bytes::Missing, None),
        Some(value) => {
            let view = if let Some(array) = value.dyn_ref::<js_sys::Uint8Array>() {
                Some(array.clone())
            } else if value.is_instance_of::<js_sys::ArrayBuffer>() {
                view_of(&value)
            } else {
                None
            };
            match view.and_then(|view| length_of(&view).map(|length| (view, length))) {
                Some((view, length)) => (Bytes::Len(length), Some((view, length))),
                None => (Bytes::Bad, None),
            }
        }
    };
    (Raw { name, bytes, url }, view)
}

/// Reads the host's answer to the pick started by [`call_pick`]: files to read through the
/// browser's own path (`read_together`, with its limits), web addresses queued to add or open. What
/// is left out, and what failed, is said in `notes`.
pub async fn take_pick(
    call: Result<JsValue, JsValue>,
    purpose: &str,
    many: bool,
    mark: &str,
    data_upload: bool,
    notes: &Notes,
    queue: &Queue,
) -> Taken {
    let answer = match call {
        Ok(value) => JsFuture::from(js_sys::Promise::resolve(&value)).await,
        Err(error) => Err(error),
    };
    let answer = match answer {
        Ok(answer) => answer,
        Err(error) => {
            note(notes, host::pick_failed(&reason(&error)), true);
            return Taken::Files(Vec::new());
        }
    };
    // `null` leaves the pick to the browser's dialog; an empty list is the host cancelling.
    if answer.is_null() || answer.is_undefined() {
        return Taken::Fallthrough;
    }
    // Read through `Reflect`, which reports a throwing getter or Proxy trap as an error: a call that
    // throws unwinds through this frame instead.
    let total = if answer.dyn_ref::<js_sys::Array>().is_some() {
        js_sys::Reflect::get(&answer, &"length".into()).ok().and_then(|n| n.as_f64()).filter(|n| n.is_finite() && *n >= 0.0)
    } else {
        None
    };
    let Some(total) = total.map(|n| n as usize) else {
        note(notes, host::bad_answer(), true);
        return Taken::Files(Vec::new());
    };
    let (mut raws, mut views) = (Vec::new(), Vec::new());
    for index in 0..total.min(host::MAX_ENTRIES) {
        let Ok(item) = js_sys::Reflect::get(&answer, &JsValue::from_f64(index as f64)) else {
            note(notes, host::bad_answer(), true);
            return Taken::Files(Vec::new());
        };
        let (raw, view) = read_entry(&item);
        raws.push(raw);
        views.push(view);
    }
    let (word, _) = host::host_purpose(purpose);
    let plan = host::plan(&raws, total, word, many);
    for (text, error) in plan.notes {
        note(notes, text, error);
    }
    let mut full = 0;
    for command in plan.urls {
        if queue.borrow_mut().push(command.resolved(resolve)).is_err() {
            full += 1;
        }
    }
    if full > 0 {
        note(notes, host::queue_full(full), true);
    }
    // The same size refusals as the browser's own picker, made before any bytes are copied into a
    // file: read_together makes them again on what is left.
    let picked: Vec<(String, js_sys::Uint8Array, usize)> = plan
        .files
        .into_iter()
        .filter_map(|(index, name)| views.get_mut(index)?.take().map(|(view, length)| (name, view, length)))
        .collect();
    let metadata: Vec<(String, f64)> = picked.iter().map(|(name, _, length)| (name.clone(), *length as f64)).collect();
    let markers = if mark.is_empty() || mark == rustgis_ui_egui::SHAPEFILE_PICK {
        crate::picker::cst_markers(metadata.iter().map(|(name, _)| name.clone()))
    } else {
        Default::default()
    };
    let (refused, errors) =
        if data_upload { crate::picker::refused_uploads(mark, &metadata, &markers) } else { (vec![false; picked.len()], Vec::new()) };
    for error in errors {
        note(notes, error, true);
    }
    let mut files = Vec::new();
    for ((name, view, _), refused) in picked.into_iter().zip(refused) {
        if refused {
            continue;
        }
        let parts = js_sys::Array::new();
        parts.push(&view);
        match web_sys::File::new_with_u8_array_sequence(&parts, &name) {
            Ok(file) => files.push(file),
            Err(error) => note(notes, i18n::fmt("{name}: {reason}", &[("name", &name), ("reason", &reason(&error))]), true),
        }
    }
    Taken::Files(files)
}

/// Starts the host's `save`, if it has one: `None` leaves the file to the browser's download. The
/// error is the host's synchronous throw, already worded.
pub fn start_save(name: &str, bytes: &[u8]) -> Option<Result<JsValue, String>> {
    let (host_page, save) = member("save")?;
    let argument = js_sys::Object::new();
    set(&argument, "name", &JsValue::from_str(name));
    set(&argument, "bytes", &js_sys::Uint8Array::from(bytes));
    Some(save.call1(&host_page, &argument).map_err(|error| host::save_failed(name, &reason(&error))))
}

/// The host's answer to `save` (a promise or a plain value): `true` or `false` as it is, `None` for
/// anything else; the reason when it was rejected.
pub async fn saved(call: JsValue) -> Result<Option<bool>, String> {
    JsFuture::from(js_sys::Promise::resolve(&call)).await.map(|value| value.as_bool()).map_err(|error| reason(&error))
}

/// Gives the host page's `onReady` its command handle, once the app has started, and returns what
/// to say. Under `?embed` nothing of the host page is used: it is said to be ignored when the page
/// defined any of it.
pub fn ready(queue: &Queue, ctx: &egui::Context, notes: &Notes) -> Vec<(String, bool)> {
    if EMBEDDED.load(Ordering::Relaxed) {
        let defined = ["pick", "save", "onReady"].into_iter().any(|name| lookup(name).is_some());
        return host::ignored_under_embed(true, defined).map(|said| (said, false)).into_iter().collect();
    }
    let Some((host_page, on_ready)) = member("onReady") else {
        return Vec::new();
    };
    let api = js_sys::Object::new();
    let method = |name: &'static str, make: fn(&str, Option<&str>) -> Option<HostCommand>| {
        let (queue, ctx) = (queue.clone(), ctx.clone());
        let closure = Closure::<dyn FnMut(JsValue, JsValue) -> Result<(), JsValue>>::new(move |url: JsValue, name_arg: JsValue| {
            let command = text(&url, host::MAX_URL_BYTES as u32)
                .and_then(|url| make(&url, text(&name_arg, host::MAX_NAME_INPUT).as_deref()))
                .ok_or_else(|| js_sys::Error::new(&format!("{name} needs a url (text, at most {} bytes)", host::MAX_URL_BYTES)))?;
            queue
                .borrow_mut()
                .push(command.resolved(resolve))
                .map_err(|_| js_sys::Error::new(&format!("RustGIS already holds {} host commands; try again shortly", host::MAX_QUEUE)))?;
            ctx.request_repaint();
            Ok(())
        });
        set(&api, name, closure.as_ref());
        // The page may keep the handle as long as it likes: these live as long as the page does.
        closure.forget();
    };
    method("addUrl", |url, name| HostCommand::add_url(url, name));
    method("openProjectUrl", |url, _| HostCommand::open_project(url));
    match on_ready.call1(&host_page, &api) {
        Ok(returned) => {
            // An `async` onReady that fails rejects instead of throwing.
            if returned.is_object() && get(&returned, "then").is_some_and(|then| then.is_function()) {
                let (notes, ctx) = (notes.clone(), ctx.clone());
                wasm_bindgen_futures::spawn_local(async move {
                    if let Err(error) = JsFuture::from(js_sys::Promise::resolve(&returned)).await {
                        note(&notes, host::ready_failed(&reason(&error)), true);
                        ctx.request_repaint();
                    }
                });
            }
            Vec::new()
        }
        Err(error) => vec![(host::ready_failed(&reason(&error)), true)],
    }
}
