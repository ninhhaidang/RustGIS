//! A plugin for tests, written in the WebAssembly text format (feature `testing`).
//!
//! It answers by the first letter of the command or tool id. Requests are serialized with
//! sorted keys, so the id starts at byte 15 (`{"abi":1,"id":"…`) and a one-letter command's
//! params start at byte 56 (`{"abi":1,"id":"f","kind":"command","lang":"en","params":…}`; every
//! interface language code is two letters).
//!
//! - `h` (hello): logs "hi" and returns `{"hello": "world"}`.
//! - `f` (forward): sends its params to RustGIS as a host request and returns the reply.
//! - `s` (spin): loops forever (stopped by the fuel limit).
//! - `g` (garbage): returns a reply outside its memory.
//! - `o` (out of memory): asks for 4 GB, then traps.
//! - `e` (error): fails with "nope".
//! - `m` (make, a tool): returns a point layer "Made" and a message.
//! - `x` (select, a tool): selects rows 0 and 2 of the layer "Cities".
//! - `r` (read, a tool with a `file` parameter, declared with the `files` permission): returns
//!   what `m` does. A request carrying files has `files` before `id` (byte 15 is then the `"`
//!   closing `"files"`), so it's answered the same way.
//! - `p` (panel state): returns a fixed panel state (see [`panel_state`]), as the Historical
//!   Imagery plugin's would look.
//! - `q` (echo): returns the request itself, so a test sees what the plugin was sent; its
//!   `panel` (the panel's values) is then the answer's, and is taken in again.
//! - `u` (show panel): returns `{"panel": {"open": true}}`, a command asking for its panel to
//!   open ([`panel_opening_package`] declares it).
//! - `t` (tool host request): what `f` does for a tool request with no layers, whose params start
//!   at byte 65 (`{"abi":1,"id":"t","kind":"tool","lang":"en","layers":{},"params":…}`): it sends
//!   its params to RustGIS as a host request and returns the reply as the tool's reply, so a test
//!   sees what a tool's host answers.
//!
//! [`panel_manifest`] declares a panel over `p` and `q`, and [`pick_manifest`] one of picks on
//! the map over `q`. With a panel, requests carry `panel` before `params`, so `f` reads them only
//! from plugins without one.

use std::io::Write;

const WAT: &str = r#"
(module
  (import "rustgis" "call" (func $call (param i32 i32) (result i32)))
  (import "rustgis" "result" (func $result (param i32)))
  (import "rustgis" "log" (func $log (param i32 i32)))
  (memory (export "memory") 2)
  (global $heap (mut i32) (i32.const 8192))
  (data (i32.const 0) "{\22ok\22:{\22hello\22:\22world\22}}")
  (data (i32.const 64) "hi")
  (data (i32.const 128) "{\22error\22:\22nope\22}")
  (data (i32.const 192) "{\22ok\22:")
  (data (i32.const 2048) "PANEL_DATA")
  (data (i32.const 256) "{\22ok\22:{\22layers\22:[{\22name\22:\22Made\22,\22geojson\22:{\22type\22:\22FeatureCollection\22,\22features\22:[{\22type\22:\22Feature\22,\22properties\22:{\22n\22:1},\22geometry\22:{\22type\22:\22Point\22,\22coordinates\22:[1,2]}}]}}],\22messages\22:[\22made\22]}}")
  (data (i32.const 1024) "{\22ok\22:{\22selection\22:{\22layer\22:\22Cities\22,\22rows\22:[0,2]}}}")
  (data (i32.const 1536) "{\22ok\22:{\22panel\22:{\22open\22:true}}}")
  (func $alloc (export "rustgis_alloc") (param $n i32) (result i32)
    (local $p i32)
    (local.set $p (global.get $heap))
    (global.set $heap (i32.add (global.get $heap) (local.get $n)))
    (if (i32.gt_u (global.get $heap) (i32.mul (memory.size) (i32.const 65536)))
      (then (drop (memory.grow (i32.add (i32.div_u (local.get $n) (i32.const 65536)) (i32.const 1))))))
    (local.get $p))
  (func $reply (param $p i32) (param $n i32) (result i64)
    (i64.or (i64.shl (i64.extend_i32_u (local.get $p)) (i64.const 32)) (i64.extend_i32_u (local.get $n))))
  (func $copy (param $d i32) (param $s i32) (param $n i32)
    (block $done (loop $l
      (br_if $done (i32.eqz (local.get $n)))
      (i32.store8 (local.get $d) (i32.load8_u (local.get $s)))
      (local.set $d (i32.add (local.get $d) (i32.const 1)))
      (local.set $s (i32.add (local.get $s) (i32.const 1)))
      (local.set $n (i32.sub (local.get $n) (i32.const 1)))
      (br $l))))
  (func (export "rustgis_call") (param $p i32) (param $n i32) (result i64)
    (local $c i32) (local $len i32) (local $buf i32)
    (local.set $c (i32.load8_u (i32.add (local.get $p) (i32.const 15))))
    (if (i32.eq (local.get $c) (i32.const 104)) (then
      (call $log (i32.const 64) (i32.const 2))
      (return (call $reply (i32.const 0) (i32.const 24)))))
    (if (i32.eq (local.get $c) (i32.const 102)) (then
      (local.set $len (call $call (i32.add (local.get $p) (i32.const 56)) (i32.sub (local.get $n) (i32.const 57))))
      (local.set $buf (call $alloc (local.get $len)))
      (call $result (local.get $buf))
      (return (call $reply (local.get $buf) (local.get $len)))))
    (if (i32.eq (local.get $c) (i32.const 116)) (then
      (local.set $len (call $call (i32.add (local.get $p) (i32.const 65)) (i32.sub (local.get $n) (i32.const 66))))
      (local.set $buf (call $alloc (local.get $len)))
      (call $result (local.get $buf))
      (return (call $reply (local.get $buf) (local.get $len)))))
    (if (i32.eq (local.get $c) (i32.const 115)) (then (loop $l (br $l))))
    (if (i32.eq (local.get $c) (i32.const 103)) (then (return (i64.const 0x7fff000000000010))))
    (if (i32.eq (local.get $c) (i32.const 111)) (then (drop (memory.grow (i32.const 65000))) unreachable))
    (if (i32.eq (local.get $c) (i32.const 109)) (then (return (call $reply (i32.const 256) (i32.const 195)))))
    (if (i32.or (i32.eq (local.get $c) (i32.const 114)) (i32.eq (local.get $c) (i32.const 34)))
      (then (return (call $reply (i32.const 256) (i32.const 195)))))
    (if (i32.eq (local.get $c) (i32.const 120)) (then (return (call $reply (i32.const 1024) (i32.const 52)))))
    (if (i32.eq (local.get $c) (i32.const 112)) (then (return (call $reply (i32.const 2048) (i32.const PANEL_LEN)))))
    (if (i32.eq (local.get $c) (i32.const 117)) (then (return (call $reply (i32.const 1536) (i32.const 30)))))
    (if (i32.eq (local.get $c) (i32.const 113)) (then
      (local.set $buf (call $alloc (i32.add (local.get $n) (i32.const 7))))
      (call $copy (local.get $buf) (i32.const 192) (i32.const 6))
      (call $copy (i32.add (local.get $buf) (i32.const 6)) (local.get $p) (local.get $n))
      (i32.store8 (i32.add (i32.add (local.get $buf) (i32.const 6)) (local.get $n)) (i32.const 125))
      (return (call $reply (local.get $buf) (i32.add (local.get $n) (i32.const 7))))))
    (call $reply (i32.const 128) (i32.const 16)))
)
"#;

/// The panel state command `p` answers: a release timeline like the Historical Imagery
/// plugin's, at its last release.
pub fn panel_state() -> serde_json::Value {
    let dates = [
        "2014-02-20",
        "2015-01-21",
        "2016-01-13",
        "2017-01-11",
        "2018-01-08",
        "2019-01-09",
        "2020-01-08",
        "2021-01-13",
        "2022-01-12",
        "2023-01-11",
        "2024-01-18",
        "2025-01-30",
        "2025-12-18",
    ];
    serde_json::json!({"panel": {
        "values": {"release": 12},
        "items": {
            "selected": {"text": "2025-12-18\nRelease 13192"},
            "release": {"min": 0, "max": 12, "labels": dates},
            "newer": {"enabled": false},
            "metadata": {"text": "Source: Maxar (Vivid)\nResolution: 0.3 m\nCaptured: 2025-06-02\nAccuracy: 5 m"}
        }
    }})
}

/// The test module.
pub fn wasm() -> Vec<u8> {
    let answer = serde_json::json!({"ok": panel_state()}).to_string();
    let data = answer.replace('\\', "\\5c").replace('"', "\\22");
    wat::parse_str(WAT.replace("PANEL_DATA", &data).replace("PANEL_LEN", &answer.len().to_string())).unwrap_or_default()
}

/// A manifest for the test module, with the given id and permissions.
pub fn manifest(id: &str, permissions: &[&str]) -> String {
    let mut m = serde_json::json!({
        "id": id,
        "name": format!("Test {id}"),
        "version": "1.0.0",
        "description": "A plugin for tests",
        "permissions": permissions,
        "commands": [
            {"id": "h", "label": "Hello", "icon": "star"},
            {"id": "f", "label": "Forward", "params": "a host request"},
            {"id": "s", "label": "Spin"},
            {"id": "g", "label": "Garbage"},
            {"id": "o", "label": "Out of memory"},
            {"id": "e", "label": "Error"}
        ],
        "tools": [
            {"id": "m", "name": "Make Points", "summary": "Makes a point", "params": [
                {"name": "input", "label": "Input", "kind": "vectorLayer", "required": true},
                {"name": "size", "label": "Size", "kind": "number", "default": 3},
                {"name": "mode", "label": "Mode", "kind": "choice", "choices": ["a", "b"], "default": "a"}
            ]},
            {"id": "x", "name": "Select Two", "params": [{"name": "input", "label": "Input", "kind": "layer"}]}
        ],
        "i18n": {"de": {"Hello": "Hallo"}}
    });
    // A file parameter needs `files`.
    if permissions.contains(&"files")
        && let Some(tools) = m["tools"].as_array_mut()
    {
        tools.push(serde_json::json!({"id": "r", "name": "Read File", "params": [
            {"name": "input", "label": "Input", "kind": "layer"},
            {"name": "model", "label": "Model", "kind": "file", "required": true, "extensions": ["nc", "nc4"]}
        ]}));
    }
    m.to_string()
}

/// A test module that makes one fixed host call, independent of the panel request's layout.
pub fn wasm_with_host_call(request: &serde_json::Value) -> Vec<u8> {
    let request = request.to_string();
    let encoded: String = request.bytes().map(|byte| format!("\\{byte:02x}")).collect();
    let len = request.len();
    wat::parse_str(format!(
        r#"
        (module
            (import "rustgis" "call" (func $call (param i32 i32) (result i32)))
            (import "rustgis" "result" (func $result (param i32)))
            (memory (export "memory") 2)
            (global $heap (mut i32) (i32.const 4096))
            (data (i32.const 0) "{encoded}")
            (func (export "rustgis_alloc") (param $n i32) (result i32)
                (local $p i32)
                (local.set $p (global.get $heap))
                (global.set $heap (i32.add (global.get $heap) (local.get $n)))
                (local.get $p))
            (func (export "rustgis_call") (param i32 i32) (result i64)
                (local $len i32)
                (local.set $len (call $call (i32.const 0) (i32.const {len})))
                (call $result (i32.const 8192))
                (i64.or (i64.shl (i64.const 8192) (i64.const 32)) (i64.extend_i32_u (local.get $len)))))
    "#
    ))
    .unwrap_or_default()
}

/// A test module whose every call makes one fixed host call and then, whatever it replied,
/// answers `answer`: a command that adds data and answers in its own way.
pub fn wasm_calling_then_answering(request: &serde_json::Value, answer: &serde_json::Value) -> Vec<u8> {
    let request = request.to_string();
    let answer = serde_json::json!({ "ok": answer }).to_string();
    let encode = |text: &str| -> String { text.bytes().map(|byte| format!("\\{byte:02x}")).collect() };
    let at = request.len().div_ceil(16) * 16;
    // The request and the answer lie below the heap (32 KiB), the host's reply above 128 KiB. Larger
    // ones give no module, which fails the test at load, as the other helpers' bad input does.
    if at + answer.len() > 32768 {
        return Vec::new();
    }
    wat::parse_str(format!(
        r#"
        (module
            (import "rustgis" "call" (func $call (param i32 i32) (result i32)))
            (import "rustgis" "result" (func $result (param i32)))
            (memory (export "memory") 4)
            (global $heap (mut i32) (i32.const 32768))
            (data (i32.const 0) "{request_data}")
            (data (i32.const {at}) "{answer_data}")
            (func (export "rustgis_alloc") (param $n i32) (result i32)
                (local $p i32)
                (local.set $p (global.get $heap))
                (global.set $heap (i32.add (global.get $heap) (local.get $n)))
                (local.get $p))
            (func (export "rustgis_call") (param i32 i32) (result i64)
                (drop (call $call (i32.const 0) (i32.const {request_len})))
                (call $result (i32.const 131072))
                (i64.or (i64.shl (i64.const {at}) (i64.const 32)) (i64.const {answer_len}))))
    "#,
        request_data = encode(&request),
        answer_data = encode(&answer),
        request_len = request.len(),
        answer_len = answer.len(),
    ))
    .unwrap_or_default()
}

/// A test module that makes fixed host calls one after another, in one call of its own, and
/// answers what the last one replied: a command that asks for several things at once.
pub fn wasm_with_host_calls(requests: &[serde_json::Value]) -> Vec<u8> {
    calls_module(&[(None, None, requests)])
}

/// [`wasm_with_host_calls`] with the calls of each command, by its one-letter id (`'f'`, `'h'`…):
/// a plugin whose commands ask for different things. A command not listed makes no call.
pub fn wasm_with_host_calls_by_command(commands: &[(char, &[serde_json::Value])]) -> Vec<u8> {
    let commands: Vec<(Option<char>, Option<(usize, u8)>, &[serde_json::Value])> =
        commands.iter().map(|(id, requests)| (Some(*id), None, *requests)).collect();
    calls_module(&commands)
}

/// [`wasm_with_host_calls_by_command`] with an optional request-byte match after the command id.
/// Tests use it to make one command's fixed host calls depend on one short parameter.
pub fn wasm_with_host_calls_by_command_and_byte(commands: &[(char, Option<(usize, u8)>, &[serde_json::Value])]) -> Vec<u8> {
    let commands: Vec<(Option<char>, Option<(usize, u8)>, &[serde_json::Value])> =
        commands.iter().map(|(id, byte, requests)| (Some(*id), *byte, *requests)).collect();
    calls_module(&commands)
}

/// A module making `commands`' calls: each list for its command id (the byte at 15 of a command's
/// request, `{"abi":1,"id":"f"…`), or for every command when it has none.
fn calls_module(commands: &[(Option<char>, Option<(usize, u8)>, &[serde_json::Value])]) -> Vec<u8> {
    // The requests, then the heap the host's answers are put in, then the last reply.
    const REPLY: usize = 4 << 16;
    let (mut data, mut calls, mut at) = (String::new(), String::new(), 0usize);
    for (id, byte, requests) in commands {
        let mut block = String::new();
        for request in *requests {
            let request = request.to_string();
            let encoded: String = request.bytes().map(|byte| format!("\\{byte:02x}")).collect();
            data.push_str(&format!("(data (i32.const {at}) \"{encoded}\")\n"));
            block.push_str(&format!(
                "(local.set $len (call $call (i32.const {at}) (i32.const {len})))\n(call $result (i32.const {REPLY}))\n",
                len = request.len(),
            ));
            at += request.len();
        }
        match (id, byte) {
            (Some(id), Some((offset, byte))) => calls.push_str(&format!(
                "(if (i32.and (i32.eq (i32.load8_u (i32.add (local.get $request) (i32.const 15))) (i32.const {})) (i32.eq (i32.load8_u (i32.add (local.get $request) (i32.const {offset}))) (i32.const {byte}))) (then {block}))\n",
                u32::from(*id)
            )),
            (Some(id), None) => calls.push_str(&format!(
                "(if (i32.eq (i32.load8_u (i32.add (local.get $request) (i32.const 15))) (i32.const {})) (then {block}))\n",
                u32::from(*id)
            )),
            (None, None) => calls.push_str(&block),
            (None, Some(_)) => {}
        }
    }
    let heap = at.div_ceil(65536).max(1) * 65536;
    wat::parse_str(format!(
        r#"
        (module
            (import "rustgis" "call" (func $call (param i32 i32) (result i32)))
            (import "rustgis" "result" (func $result (param i32)))
            (memory (export "memory") 6)
            (global $heap (mut i32) (i32.const {heap}))
            {data}
            (func (export "rustgis_alloc") (param $n i32) (result i32)
                (local $p i32)
                (local.set $p (global.get $heap))
                (global.set $heap (i32.add (global.get $heap) (local.get $n)))
                (local.get $p))
            (func (export "rustgis_call") (param $request i32) (param i32) (result i64)
                (local $len i32)
                {calls}
                (i64.or (i64.shl (i64.const {REPLY}) (i64.const 32)) (i64.extend_i32_u (local.get $len)))))
    "#
    ))
    .unwrap_or_default()
}

/// Calls the host, handles its error as data, and returns a successful plugin result.
/// Exercises host-call rollback when the guest does not propagate the host's failure.
pub fn wasm_with_handled_host_error(request: &serde_json::Value) -> Vec<u8> {
    let request = request.to_string();
    let encode = |text: &str| text.bytes().map(|byte| format!("\\{byte:02x}")).collect::<String>();
    let heap = (request.len().div_ceil(65536) + 1) * 65536;
    let output = heap + 65536;
    let prefix = r#"{"ok":{"handled":"#;
    let body = output + prefix.len();
    wat::parse_str(format!(
        r#"
        (module
            (import "rustgis" "call" (func $call (param i32 i32) (result i32)))
            (import "rustgis" "result" (func $result (param i32)))
            (memory (export "memory") {pages})
            (global $heap (mut i32) (i32.const {heap}))
            (data (i32.const 0) "{request}")
            (data (i32.const {output}) "{prefix}")
            (func (export "rustgis_alloc") (param $n i32) (result i32)
                (local $p i32)
                (local.set $p (global.get $heap))
                (global.set $heap (i32.add (global.get $heap) (local.get $n)))
                (local.get $p))
            (func (export "rustgis_call") (param i32 i32) (result i64)
                (local $len i32)
                (local.set $len (call $call (i32.const 0) (i32.const {length})))
                (call $result (i32.const {body}))
                (i32.store8 (i32.add (i32.const {body}) (local.get $len)) (i32.const 125))
                (i32.store8 (i32.add (i32.const {body_plus_one}) (local.get $len)) (i32.const 125))
                (i64.or (i64.shl (i64.const {output}) (i64.const 32))
                    (i64.extend_i32_u (i32.add (local.get $len) (i32.const {extra}))))))
        "#,
        pages = output / 65536 + 2,
        request = encode(&request),
        prefix = encode(prefix),
        length = request.len(),
        body_plus_one = body + 1,
        extra = prefix.len() + 2,
    ))
    .unwrap_or_default()
}

/// A manifest for the test module with a panel like the Historical Imagery plugin's: texts, a
/// checkbox and a stepped slider running the echo command `q`, a range kept by the host, buttons,
/// and `p` as its state command.
pub fn panel_manifest(id: &str) -> String {
    let mut m: serde_json::Value = serde_json::from_str(&manifest(id, &[])).unwrap_or_default();
    if let Some(c) = m["commands"].as_array_mut() {
        c.push(serde_json::json!({"id": "p", "label": "Panel State"}));
        c.push(serde_json::json!({"id": "q", "label": "Echo"}));
        // Answered by their first letters, as `p` and `q` are.
        c.push(serde_json::json!({"id": "p-older", "label": "Older", "icon": "prev_extent"}));
        c.push(serde_json::json!({"id": "q-newer", "label": "Newer", "icon": "next_extent"}));
    }
    m["panel"] = serde_json::json!({
        "title": "Historical Imagery",
        "icon": "history",
        "help": "Step through the archived releases.",
        "state": "p",
        "items": [
            {"kind": "text", "id": "selected", "label": "Selected release", "text": "None yet"},
            {"kind": "checkbox", "id": "local", "label": "Only versions with local changes", "command": "q"},
            {"kind": "slider", "id": "release", "label": "Release timeline", "min": 0, "max": 0, "steps": true, "command": "q"},
            {"kind": "range", "id": "span", "label": "Year span", "min": 0, "max": 10, "default": [2, 8]},
            {"kind": "button", "command": "p-older", "id": "older"},
            {"kind": "button", "command": "q-newer", "id": "newer"},
            {"kind": "button", "command": "h", "id": "hello", "label": "Say Hello"},
            {"kind": "text", "id": "metadata", "label": "Location metadata"}
        ]
    });
    m["i18n"] =
        serde_json::json!({"de": {"Hello": "Hallo", "Historical Imagery": "Historische Luftbilder", "Release timeline": "Zeitleiste"}});
    m.to_string()
}

/// A manifest for the test module with a panel of picks on the map, as a classification plugin's
/// might be: a point that runs the echo command `q` (a seed to grow a sample from), a box that
/// runs it too, and a point that runs nothing (its place goes with the next request). With `edit`,
/// as such a plugin needs to add its samples.
pub fn pick_manifest(id: &str) -> String {
    let mut m: serde_json::Value = serde_json::from_str(&manifest(id, &["edit"])).unwrap_or_default();
    if let Some(c) = m["commands"].as_array_mut() {
        c.push(serde_json::json!({"id": "q", "label": "Echo"}));
        c.push(serde_json::json!({"id": "q-grow", "label": "Grow a Sample", "help": "Grows a training sample from the pixel clicked."}));
    }
    m["panel"] = serde_json::json!({
        "title": "Training Samples",
        "icon": "identify",
        "help": "Pick places on the map for the plugin.",
        "items": [
            {"kind": "text", "id": "about", "label": "Samples", "text": "Pick a pixel to grow a sample from it."},
            {"kind": "pick", "id": "seed", "command": "q-grow"},
            {"kind": "pick", "id": "area", "label": "Classify Inside a Box", "shape": "box", "command": "q"},
            {"kind": "pick", "id": "spot", "label": "Mark a Spot", "shape": "point"}
        ]
    });
    m["i18n"] = serde_json::json!({"de": {"Grow a Sample": "Probe wachsen lassen"}});
    m.to_string()
}

/// A `.rgplugin` package of the test module with [`pick_manifest`].
pub fn pick_package(id: &str) -> Vec<u8> {
    zip_of(&[("plugin.json", pick_manifest(id).as_bytes()), ("plugin.wasm", &wasm())])
}

/// A `.rgplugin` package of the test module with [`panel_manifest`].
pub fn panel_package(id: &str) -> Vec<u8> {
    zip_of(&[("plugin.json", panel_manifest(id).as_bytes()), ("plugin.wasm", &wasm())])
}

/// A `.rgplugin` package of the test module with [`panel_manifest`]'s panel and the command `u`,
/// whose answer asks for that panel to open.
pub fn panel_opening_package(id: &str) -> Vec<u8> {
    let mut m: serde_json::Value = serde_json::from_str(&panel_manifest(id)).unwrap_or_default();
    if let Some(c) = m["commands"].as_array_mut() {
        c.push(serde_json::json!({"id": "u", "label": "Show Panel"}));
    }
    zip_of(&[("plugin.json", m.to_string().as_bytes()), ("plugin.wasm", &wasm())])
}

/// A `.rgplugin` package of the test module.
pub fn package(id: &str, permissions: &[&str]) -> Vec<u8> {
    zip_of(&[("plugin.json", manifest(id, permissions).as_bytes()), ("plugin.wasm", &wasm())])
}

/// A `.rgplugin` package of the test module whose German translations are `words`.
pub fn translating_package(id: &str, words: &[(&str, &str)]) -> Vec<u8> {
    let mut m: serde_json::Value = serde_json::from_str(&manifest(id, &[])).unwrap_or_default();
    m["i18n"] = serde_json::json!({"de": words.iter().copied().collect::<std::collections::BTreeMap<_, _>>()});
    zip_of(&[("plugin.json", m.to_string().as_bytes()), ("plugin.wasm", &wasm())])
}

/// A skills package (no code) with the given skills, each a `SKILL.md` naming and describing it.
pub fn skills_package(id: &str, skills: &[&str]) -> Vec<u8> {
    let manifest = serde_json::json!({"id": id, "name": format!("Skills {id}"), "version": "1.0.0", "runtime": "skills", "skills": skills})
        .to_string();
    let texts: Vec<(String, String)> = skills
        .iter()
        .map(|s| (format!("skills/{s}/SKILL.md"), format!("---\nname: {s}\ndescription: The {s} skill.\n---\n\n# {s}\nDo {s}.\n")))
        .collect();
    let mut files: Vec<(&str, &[u8])> = vec![("plugin.json", manifest.as_bytes())];
    files.extend(texts.iter().map(|(p, t)| (p.as_str(), t.as_bytes())));
    zip_of(&files)
}

/// A zip archive of `files` (name, bytes), stored uncompressed.
pub fn zip_of(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, bytes) in files {
        if w.start_file(*name, opts).is_err() || w.write_all(bytes).is_err() {
            return Vec::new();
        }
    }
    w.finish().map(|c| c.into_inner()).unwrap_or_default()
}

/// The argument that tells a test binary, started as a process plugin, to act as one (see
/// [`serve_if_child`]). It doubles as a test filter that matches no test.
const CHILD_MARK: &str = "rustgis-plugin-child-mode";

/// `run` for a process plugin played by this test binary: it starts the test named `test` (in
/// the crate's tests, it calls [`serve_if_child`]) and nothing else.
#[cfg(not(target_arch = "wasm32"))]
pub fn child_run(test: &str) -> Vec<String> {
    let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default();
    [exe.as_str(), test, CHILD_MARK, "--exact", "--nocapture", "--test-threads=1"].iter().map(|s| s.to_string()).collect()
}

/// A manifest for the process test plugin: the test module's commands and tools, run by `run`.
/// With `files`, its tool `r` takes a file.
pub fn process_manifest(id: &str, permissions: &[&str], run: &[String]) -> String {
    let mut m: serde_json::Value = serde_json::from_str(&manifest(id, permissions)).unwrap_or_default();
    m["runtime"] = serde_json::json!("process");
    m["run"] = serde_json::json!(run);
    if let Some(c) = m["commands"].as_array_mut() {
        c.push(serde_json::json!({"id": "n", "label": "Noisy"}));
        c.push(serde_json::json!({"id": "c", "label": "Crash"}));
        c.push(serde_json::json!({"id": "d", "label": "Say, then forward"}));
    }
    if let Some(t) = m["tools"].as_array_mut() {
        t.push(serde_json::json!({"id": "w", "name": "Work Forever", "params": []}));
    }
    m.to_string()
}

/// A manifest for the session test plugin (`"session": true`): the process test plugin's
/// commands, and `k`, `v`, `i` and `z` (see [`serve_if_child`]).
pub fn session_manifest(id: &str, permissions: &[&str], run: &[String]) -> String {
    let mut m: serde_json::Value = serde_json::from_str(&process_manifest(id, permissions, run)).unwrap_or_default();
    m["session"] = serde_json::json!(true);
    if let Some(c) = m["commands"].as_array_mut() {
        c.push(serde_json::json!({"id": "k", "label": "Ask Later"}));
        c.push(serde_json::json!({"id": "v", "label": "Heard"}));
        c.push(serde_json::json!({"id": "i", "label": "Process"}));
        c.push(serde_json::json!({"id": "z", "label": "Quit"}));
        c.push(serde_json::json!({"id": "l", "label": "Launch"}));
        c.push(serde_json::json!({"id": "p", "label": "Pause"}));
        c.push(serde_json::json!({"id": "w", "label": "Last Words"}));
        c.push(serde_json::json!({"id": "b", "label": "Bad Exit"}));
        c.push(serde_json::json!({"id": "y", "label": "Long Goodbye"}));
        c.push(serde_json::json!({"id": "r", "label": "Leave a Writer"}));
    }
    m.to_string()
}

/// In a test binary started by a process test plugin ([`child_run`]): answers one request as the
/// test module does, then exits. Elsewhere it returns at once.
///
/// - `h` logs "hi" and returns `{"hello": "world"}`; `f` sends its params as a host request
///   and returns the reply; `d` says an error first, then does what `f` does; `e` fails with "nope"; `n` prints a line that isn't JSON and a JSON object that isn't a message first;
///   `c` writes "boom" to its error output and exits without answering; `s` never answers;
///   `g` starts another copy of itself that never answers, logs its process id and never
///   answers either.
/// - Tools: `m` returns the layer "Made"; `x` selects rows 0 and 2 of "Cities"; `r` returns the
///   names of the files it was given as its messages; `w` logs "working", reports
///   progress "step 1 of 3" and never answers; `m` reports progress "making" first.
///
/// Started as a session (its first line `{"session": …}`), it keeps answering commands until
/// its input closes: `h`, `e`, `c` and `s` as above; `f` sends its params as a host request and
/// returns the reply, skipping events; `k` sends that request and answers at once, leaving the
/// reply for later; `v` returns what it has heard since (`events`, `answers`, and the latest
/// `view` event's view as `last_view`); `i` returns its
/// process id; `z` answers and exits; `l` starts a copy of itself that never answers, answers
/// with its process id and exits, leaving it running; `p` answers, then reads nothing for two
/// seconds; `w` answers, then sends its params as a host request, logs "last words" and exits at
/// once; `b` answers, writes "boom" to its error output and exits with status 3; `y` answers,
/// logs 70 lines, sends its params as a host request and exits at once; `r` starts a copy of
/// itself that writes into its output forever, answers with that copy's process id and exits.
#[cfg(not(target_arch = "wasm32"))]
pub fn serve_if_child() {
    use serde_json::{Value, json};
    use std::io::{BufRead, Write};
    if !std::env::args().any(|a| a == CHILD_MARK) {
        return;
    }
    let mut out = std::io::stdout();
    // The test harness has printed "test … " without a line end: start a line of our own.
    let _ = writeln!(out);
    let mut input = std::io::stdin().lock();
    let mut line = String::new();
    let _ = input.read_line(&mut line);
    let req: Value = serde_json::from_str(&line).unwrap_or_default();
    if req.get("session").is_some() {
        serve_session(input, out);
    }
    let params = req.get("params").cloned().unwrap_or_default();
    let reply = match req.get("id").and_then(Value::as_str).and_then(|s| s.chars().next()) {
        Some('h') => {
            let _ = writeln!(out, "{}", json!({"log": "hi"}));
            json!({"ok": {"hello": "world"}})
        }
        Some('f') => {
            let _ = writeln!(out, "{}", json!({"call": {"op": params["op"], "params": params["params"]}}));
            let _ = out.flush();
            let mut answer = String::new();
            let _ = input.read_line(&mut answer);
            serde_json::from_str(&answer).unwrap_or_else(|_| json!({"error": "no answer"}))
        }
        // An error notice first, then what `f` does.
        Some('d') => {
            let said = json!({"call": {"op": "host.notify", "params": {"text": "said before the call", "error": true}}});
            let _ = writeln!(out, "{said}");
            let _ = out.flush();
            let mut answer = String::new();
            let _ = input.read_line(&mut answer);
            let _ = writeln!(out, "{}", json!({"call": {"op": params["op"], "params": params["params"]}}));
            let _ = out.flush();
            answer.clear();
            let _ = input.read_line(&mut answer);
            let reply: Value = serde_json::from_str(&answer).unwrap_or_else(|_| json!({"error": "no answer"}));
            if params.get("fail").and_then(Value::as_bool) == Some(true)
                && reply.get("ok").and_then(|v| v.get("pending")).and_then(Value::as_bool) == Some(true)
            {
                json!({"error":"nope"})
            } else {
                reply
            }
        }
        Some('n') => {
            let _ = writeln!(out, "a library printing");
            let _ = writeln!(out, "{}", json!({"library": "a JSON object of its own"}));
            json!({"ok": {"n": 1}})
        }
        Some('c') => {
            eprintln!("boom");
            std::process::exit(3);
        }
        Some('w') => {
            let _ = writeln!(out, "{}", json!({"log": "working"}));
            let _ = writeln!(out, "{}", json!({"progress": "step 1 of 3"}));
            let _ = out.flush();
            loop {
                std::thread::sleep(std::time::Duration::from_secs(1)); // test-wait: keep the hung fixture alive until cancelled
            }
        }
        Some('s') => loop {
            std::thread::sleep(std::time::Duration::from_secs(1)); // test-wait: keep the hung fixture alive until cancelled
        },
        // Logs forever, as fast as it can, once its starter closes its input (so its lines never
        // race the starter's reply), saying on its error output once a full pipe chunk is waiting.
        Some('u') => {
            let chunk = format!("{}\n", json!({"log": "more"})).repeat(1_600);
            eprintln!("ready");
            let mut closed = String::new();
            let _ = input.read_line(&mut closed);
            let mut out = out.lock();
            let _ = out.write_all(chunk.as_bytes());
            let _ = out.flush();
            eprintln!("writing");
            loop {
                let _ = out.write_all(chunk.as_bytes());
            }
        }
        Some('g') => {
            let argv = child_run(&std::env::args().nth(1).unwrap_or_default());
            let spawned = argv.split_first().and_then(|(exe, args)| {
                std::process::Command::new(exe)
                    .args(args)
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::null())
                    .spawn()
                    .ok()
            });
            if let Some(mut grandchild) = spawned {
                if let Some(mut stdin) = grandchild.stdin.take() {
                    let _ = writeln!(stdin, "{}", json!({"id": "s", "params": {}}));
                }
                let _ = writeln!(out, "{}", json!({"log": grandchild.id().to_string()}));
                let _ = out.flush();
            }
            loop {
                std::thread::sleep(std::time::Duration::from_secs(1)); // test-wait: keep the hung fixture alive until cancelled
            }
        }
        Some('m') => {
            // Hold an actual tool request for cancellation tests; ordinary calls do not wait.
            if let (Some(ready), Some(release)) =
                (params.get("control_ready").and_then(Value::as_str), params.get("control_release").and_then(Value::as_str))
            {
                let _ = std::fs::write(ready, b"started");
                let start = std::time::Instant::now();
                while !std::path::Path::new(release).is_file() && start.elapsed() < std::time::Duration::from_secs(20) {
                    std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: hold the fixture until its release file appears
                }
            }
            let _ = writeln!(out, "{}", json!({"progress": "making"}));
            json!({"ok": {"layers": [{"name": "Made", "geojson": {"type": "FeatureCollection", "features": [
            {"type": "Feature", "properties": {"n": 1}, "geometry": {"type": "Point", "coordinates": [1, 2]}}]}}], "messages": ["made"]}})
        }
        Some('x') => json!({"ok": {"selection": {"layer": "Cities", "rows": [0, 2]}}}),
        Some('r') => {
            let names: Vec<Value> = req["files"].as_object().map(|f| f.values().map(|v| v["name"].clone()).collect()).unwrap_or_default();
            json!({"ok": {"layers": [], "messages": names}})
        }
        _ => json!({"error": "nope"}),
    };
    let _ = writeln!(out, "{reply}");
    let _ = out.flush();
    std::process::exit(0);
}

/// The session test plugin: see [`serve_if_child`].
#[cfg(not(target_arch = "wasm32"))]
fn serve_session(mut input: impl std::io::BufRead, mut out: impl std::io::Write) -> ! {
    use serde_json::{Value, json};
    let (mut events, mut answers) = (Vec::<Value>::new(), Vec::<Value>::new());
    let mut last_view = Value::Null;
    let mut asked = 0u64;
    loop {
        let mut line = String::new();
        if input.read_line(&mut line).map_or(true, |n| n == 0) {
            std::process::exit(0);
        }
        let msg: Value = serde_json::from_str(&line).unwrap_or_default();
        if let Some(e) = msg.get("event") {
            if e == "view" {
                last_view = msg["view"].clone();
            }
            events.push(e.clone());
            continue;
        }
        let Some(req) = msg.get("command") else {
            answers.push(msg);
            continue;
        };
        let id = msg["id"].clone();
        let params = req.get("params").cloned().unwrap_or_default();
        let mut ask = |out: &mut dyn std::io::Write| {
            asked += 1;
            let _ = writeln!(out, "{}", json!({"call": {"op": params["op"], "params": params["params"]}, "id": format!("a{asked}")}));
            let _ = out.flush();
            format!("a{asked}")
        };
        let reply = match req.get("id").and_then(Value::as_str).and_then(|s| s.chars().next()) {
            Some('h') => json!({"ok": {"hello": "world"}}),
            Some('f') => {
                let want = ask(&mut out);
                loop {
                    let mut answer = String::new();
                    if input.read_line(&mut answer).map_or(true, |n| n == 0) {
                        std::process::exit(0);
                    }
                    let a: Value = serde_json::from_str(&answer).unwrap_or_default();
                    if let Some(e) = a.get("event") {
                        if e == "view" {
                            last_view = a["view"].clone();
                        }
                        events.push(e.clone());
                    } else if a["id"] == json!(want) {
                        break a;
                    }
                }
            }
            Some('r') => {
                let argv = child_run(&std::env::args().nth(1).unwrap_or_default());
                // Its output is this program's: it keeps writing there after this one exits.
                let spawned = argv.split_first().and_then(|(exe, args)| {
                    std::process::Command::new(exe)
                        .args(args)
                        .stdin(std::process::Stdio::piped())
                        .stderr(std::process::Stdio::piped())
                        .spawn()
                        .ok()
                });
                if let Some(mut g) = spawned {
                    let pid = g.id();
                    let mut err = g.stderr.take().map(std::io::BufReader::new);
                    if let Some(stdin) = g.stdin.as_mut() {
                        let _ = writeln!(stdin, "{}", json!({"id": "u", "params": {}}));
                        let _ = stdin.flush();
                    }
                    if let Some(err) = err.as_mut() {
                        let mut ready = String::new();
                        let _ = std::io::BufRead::read_line(err, &mut ready);
                    }
                    let _ = writeln!(out, "{}", json!({"ok": pid, "id": id}));
                    let _ = out.flush();
                    // Let the copy start writing only after our reply is out, and exit only once
                    // its first chunk is in the pipe.
                    drop(g.stdin.take());
                    if let Some(err) = err.as_mut() {
                        let mut started = String::new();
                        let _ = std::io::BufRead::read_line(err, &mut started);
                    }
                } else {
                    let _ = writeln!(out, "{}", json!({"ok": Value::Null, "id": id}));
                    let _ = out.flush();
                }
                std::process::exit(0);
            }
            Some('y') => {
                let _ = writeln!(out, "{}", json!({"ok": "bye", "id": id}));
                for i in 0..70 {
                    let _ = writeln!(out, "{}", json!({"log": format!("line {i}")}));
                }
                ask(&mut out);
                std::process::exit(0);
            }
            Some('b') => {
                let _ = writeln!(out, "{}", json!({"ok": "bye", "id": id}));
                let _ = out.flush();
                eprintln!("boom");
                std::process::exit(3);
            }
            Some('w') => {
                let _ = writeln!(out, "{}", json!({"ok": "bye", "id": id}));
                ask(&mut out);
                let _ = writeln!(out, "{}", json!({"log": "last words"}));
                let _ = out.flush();
                std::process::exit(0);
            }
            Some('p') => {
                let _ = writeln!(out, "{}", json!({"ok": "paused", "id": id}));
                let _ = out.flush();
                std::thread::sleep(std::time::Duration::from_secs(2)); // test-wait: simulate a session paused between commands
                continue;
            }
            // Answered first, so the request comes after the command.
            Some('k') => {
                let _ = writeln!(out, "{}", json!({"ok": "asked", "id": id}));
                ask(&mut out);
                continue;
            }
            Some('v') => {
                json!({"ok": {"events": std::mem::take(&mut events), "answers": std::mem::take(&mut answers), "last_view": last_view}})
            }
            Some('i') => json!({"ok": std::process::id()}),
            Some('c') => {
                eprintln!("boom");
                std::process::exit(3);
            }
            Some('s') => loop {
                std::thread::sleep(std::time::Duration::from_secs(1)); // test-wait: keep the hung session alive until stopped
            },
            Some('z') => {
                let _ = writeln!(out, "{}", json!({"ok": "bye", "id": id}));
                let _ = out.flush();
                std::process::exit(0);
            }
            Some('l') => {
                let argv = child_run(&std::env::args().nth(1).unwrap_or_default());
                let spawned = argv.split_first().and_then(|(exe, args)| {
                    std::process::Command::new(exe)
                        .args(args)
                        .stdin(std::process::Stdio::piped())
                        .stdout(std::process::Stdio::null())
                        .spawn()
                        .ok()
                });
                let pid = spawned.map(|mut g| {
                    if let Some(mut stdin) = g.stdin.take() {
                        let _ = writeln!(stdin, "{}", json!({"id": "s", "params": {}}));
                    }
                    g.id()
                });
                let _ = writeln!(out, "{}", json!({"ok": pid, "id": id}));
                let _ = out.flush();
                std::process::exit(0);
            }
            _ => json!({"error": "nope"}),
        };
        let mut reply = reply;
        reply["id"] = id;
        let _ = writeln!(out, "{reply}");
        let _ = out.flush();
    }
}
