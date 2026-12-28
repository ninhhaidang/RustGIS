//! The file picker retains browser File handles. The dedicated worker reads them
//! synchronously in bounded blocks so existing Read + Seek readers work unchanged.
use js_sys::{Array, Promise, Uint8Array};
use rustgis_ui_egui::{Inbox, Slot, WORKER_PICK};
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use wasm_bindgen::prelude::*;

#[wasm_bindgen(module = "/src/worker.js")]
extern "C" {
    #[wasm_bindgen(js_name=selectFile)]
    fn select_file(key: &str, file: &web_sys::File) -> u32;
    #[wasm_bindgen(js_name=releaseFile)]
    fn release_file(id: u32);
    fn dispatch(packet: Uint8Array, handles: &str, progress: &js_sys::Function, module: JsValue) -> Promise;
    #[wasm_bindgen(js_name=cancel)]
    fn stop();
    fn lookup(key: &str, name: &str) -> Option<Array>;
    #[wasm_bindgen(catch)]
    fn block(key: &str, offset: f64, count: u32) -> Result<Uint8Array, JsValue>;
}

thread_local! {
    static PICKS: std::cell::RefCell<std::collections::HashMap<String,String>> = Default::default();
}
pub fn begin_pick(key: &str) {
    if let Some((_, param)) = key.split_once(':') {
        PICKS.with_borrow_mut(|p| p.insert(param.to_owned(), key.to_owned()));
    }
}
pub fn picked(key: &str, file: Option<&web_sys::File>, inbox: &Inbox) {
    if let Some(file) = file {
        let Some((_, param)) = key.split_once(':') else { return };
        if !PICKS.with_borrow(|p| p.get(param).is_some_and(|k| k == key)) {
            return;
        }
        let id = select_file(param, file);
        inbox.lock().unwrap_or_else(|e| e.into_inner()).push((format!("{WORKER_PICK}{key}/{}", file.name()), id.to_le_bytes().to_vec()));
    }
}

pub fn release(id: u32) {
    release_file(id);
}

pub fn cancel() {
    stop();
}

pub fn run(packet: Vec<u8>, handles: Vec<(&'static str, u32)>, output: Slot<Result<Vec<u8>, String>>, progress: Slot<String>) {
    let callback = Closure::<dyn FnMut(String)>::new(move |message| {
        *progress.lock().unwrap_or_else(|e| e.into_inner()) = Some(message);
    });
    let handles = match serde_json::to_string(&handles) {
        Ok(text) => text,
        Err(e) => {
            *output.lock().unwrap_or_else(|e| e.into_inner()) = Some(Err(e.to_string()));
            return;
        }
    };
    let promise = dispatch(Uint8Array::from(packet.as_slice()), &handles, callback.as_ref().unchecked_ref(), wasm_bindgen::module());
    wasm_bindgen_futures::spawn_local(async move {
        let result = wasm_bindgen_futures::JsFuture::from(promise)
            .await
            .map(|v| Uint8Array::new(&v).to_vec())
            .map_err(|e| e.as_string().unwrap_or_else(|| "The analysis worker stopped".into()));
        drop(callback);
        *output.lock().unwrap_or_else(|e| e.into_inner()) = Some(result);
    });
}

struct Source {
    key: String,
    pos: u64,
    len: u64,
}

impl Read for Source {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = (self.len.saturating_sub(self.pos)).min(buf.len() as u64).min(1 << 20) as usize;
        if n == 0 {
            return Ok(0);
        }
        let bytes = block(&self.key, self.pos as f64, n as u32).map_err(|_| io::Error::other("Cannot read the selected file"))?;
        let target =
            buf.get_mut(..n).filter(|b| b.len() == bytes.length() as usize).ok_or_else(|| io::Error::other("Incomplete file read"))?;
        bytes.copy_to(target);
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for Source {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.pos = match to {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::Current(n) => self.pos.checked_add_signed(n),
            SeekFrom::End(n) => self.len.checked_add_signed(n),
        }
        .ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.pos)
    }
}

#[wasm_bindgen(js_name=executeAnalysis)]
pub fn execute_analysis(packet: &[u8]) -> Result<Vec<u8>, String> {
    rustgis_engine::cmd::gp::worker::execute(packet, |key, name| {
        let info = lookup(key, name)?;
        let id = info.get(0).as_f64()? as u64;
        let len = info.get(1).as_f64()? as u64;
        Some((id, Box::new(BufReader::with_capacity(1 << 20, Source { key: key.to_owned(), pos: 0, len }))))
    })
}
