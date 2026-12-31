use crate::common::new_session;
use rustgis_engine::Project;

/// The keys a command's source reads from its parameters, found by scanning `src/cmd/*.rs`: the
/// command's function (or closure) and the functions it passes its parameters to (in its own
/// file, or another's as `module::name(…)`), a few calls deep.
/// Scans top-level Rust modules; helper subdirectories are not source files or command entries.
fn keys_read_by_commands() -> Vec<(String, std::collections::BTreeSet<String>)> {
    use std::collections::{BTreeMap, BTreeSet};
    type Fn = (Vec<String>, String);
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/cmd");
    // Each module's functions: their `&Value` arguments and bodies.
    let mut modules: BTreeMap<String, (String, BTreeMap<String, Fn>)> = BTreeMap::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if !path.is_file() || path.extension().is_none_or(|ext| ext != "rs") {
            continue;
        }
        let stem = path.file_stem().unwrap().to_string_lossy().to_string();
        let src = std::fs::read_to_string(&path).unwrap();
        let mut fns: BTreeMap<String, Fn> = BTreeMap::new();
        let mut rest = src.as_str();
        while let Some(at) = rest.find("fn ") {
            let after = &rest[at + 3..];
            let name: String = after.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
            let Some(open) = after.find('{') else { break };
            let body = balanced(&after[open..]);
            fns.entry(name).or_insert((value_args(&after[..open]), body.to_string()));
            rest = &after[open..];
        }
        modules.insert(stem, (src, fns));
    }
    let mut out = Vec::new();
    for (stem, (src, fns)) in &modules {
        let mut rest = src.as_str();
        while let Some(at) = rest.find("C::new(") {
            let call = balanced(&rest[at + 6..]);
            rest = &rest[at + 6..];
            let parts: Vec<&str> = call.splitn(2, '"').collect();
            let id: String = parts.get(1).unwrap_or(&"").chars().take_while(|c| *c != '"').collect();
            // After the three strings: a function name or a closure.
            let mut tail = call;
            for _ in 0..6 {
                tail = &tail[tail.find('"').map_or(tail.len(), |i| i + 1)..];
            }
            let tail = tail.trim_start_matches([',', ' ', '\n']);
            let mut keys = BTreeSet::new();
            let mut todo: Vec<(String, Fn)> = Vec::new();
            if let Some(closure) = tail.strip_prefix('|') {
                let args = closure[..closure.find('|').unwrap()].split(',').map(|a| a.trim().to_string()).skip(1).collect();
                todo.push((stem.clone(), (args, tail.to_string())));
            } else {
                let name: String = tail.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                todo.extend(fns.get(&name).cloned().map(|f| (stem.clone(), f)));
            }
            let mut seen = BTreeSet::new();
            let mut depth = 0;
            while !todo.is_empty() && depth < 6 {
                for (module, (args, body)) in std::mem::take(&mut todo) {
                    let args: Vec<&String> = args.iter().filter(|a| !a.starts_with('_')).collect();
                    for a in &args {
                        // The helpers that read a key: `ps(p, "key")`…
                        for h in ["ps", "f", "b", "uint", "s_req", "color", "get_color", "band", "point", "limit", "method"] {
                            keys.extend(literal_keys(&body, &format!("{h}({a}, \"")));
                        }
                        keys.extend(literal_keys(&body, &format!("{a}.get(\"")));
                        keys.extend(literal_keys(&body, &format!("{a}[\"")));
                        if body.contains(&format!("layer_id({a})")) || body.contains(&format!("layer_id(&{a})")) {
                            keys.insert("layer".to_string());
                        }
                        if body.contains(&format!("table_index({a})")) {
                            keys.insert("table".to_string());
                        }
                    }
                    // The functions it passes one of its parameter values to, at any position: of
                    // those it calls at all, for [`calls`] looks for each name before a `(`.
                    let called = called_names(&body);
                    for (m, (_, mfns)) in &modules {
                        for (name, f) in mfns.iter().filter(|(name, _)| called.contains(name.as_str())) {
                            let qualified = if m == "mod" { format!("super::{name}") } else { format!("{m}::{name}") };
                            let call = if *m == module { name.as_str() } else { qualified.as_str() };
                            let key = format!("{m}::{name}");
                            // A dispatcher by kind: its arms read keys for other commands.
                            if matches!(key.as_str(), "items::item_bytes" | "items::item_output" | "items::item_output_within") {
                                continue;
                            }
                            if !seen.contains(&key) && args.iter().any(|a| calls(&body, call, a)) {
                                seen.insert(key);
                                todo.push((m.clone(), f.clone()));
                            }
                        }
                    }
                }
                depth += 1;
            }
            out.push((id, keys));
        }
    }
    out
}

/// `s` from its opening bracket to the matching close, skipping strings, raw strings and chars.
fn balanced(s: &str) -> &str {
    let b = s.as_bytes();
    let (mut depth, mut i) = (0i32, 0);
    while i < b.len() {
        match b[i] {
            b'r' if b.get(i + 1) == Some(&b'#') && b.get(i + 2) == Some(&b'"') => {
                i += s[i + 3..].find("\"#").map_or(b.len(), |n| n + 4);
            }
            b'"' => {
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
            }
            b'\'' if b.get(i + 2) == Some(&b'\'') => i += 2,
            b'\'' if b.get(i + 1) == Some(&b'\\') && b.get(i + 3) == Some(&b'\'') => i += 3,
            b'{' | b'(' | b'[' => depth += 1,
            b'}' | b')' | b']' => {
                depth -= 1;
                if depth == 0 {
                    return &s[..=i];
                }
            }
            _ => {}
        }
        i += 1;
    }
    s
}

/// Each name in `body` just before a `(`: the whole run of letters, digits and `_` there.
fn called_names(body: &str) -> std::collections::HashSet<&str> {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    body.match_indices('(')
        .filter_map(|(i, _)| {
            let head = &body[..i];
            let start = head.char_indices().rev().take_while(|(_, c)| word(*c)).last().map(|(j, _)| j)?;
            Some(&body[start..i])
        })
        .collect()
}

/// Whether `body` calls `name(…)` (not as part of a longer name) with `arg` itself as one of its
/// arguments (`p`, `&p`, `p.clone()`).
fn calls(body: &str, name: &str, arg: &str) -> bool {
    let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    body.match_indices(&format!("{name}(")).any(|(i, m)| {
        let before = body[..i].chars().next_back();
        if word(before) || before == Some('.') || (!name.contains("::") && before == Some(':')) {
            return false;
        }
        let args = balanced(&body[i + m.len() - 1..]);
        let inner = &args[1..args.len().saturating_sub(1)];
        // The arguments, split at top-level commas.
        let (mut depth, mut start, mut found) = (0i32, 0, false);
        for (j, c) in inner.char_indices().chain([(inner.len(), ',')]) {
            match c {
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => depth -= 1,
                ',' if depth == 0 => {
                    let a = inner[start..j].trim();
                    found |= [arg.to_string(), format!("&{arg}"), format!("{arg}.clone()")].contains(&a.to_string());
                    start = j + 1;
                }
                _ => {}
            }
        }
        found
    })
}

/// The names of the `&Value` arguments in a function signature.
fn value_args(sig: &str) -> Vec<String> {
    sig.split([',', '('])
        .filter_map(|a| {
            a.split_once(':').filter(|(_, t)| t.trim().starts_with("&") && t.contains("Value")).map(|(n, _)| n.trim().to_string())
        })
        .collect()
}

/// The string literals that follow `prefix` (not part of a longer name) in `body`.
fn literal_keys(body: &str, prefix: &str) -> Vec<String> {
    body.match_indices(prefix)
        .filter(|(i, _)| !body[..*i].chars().next_back().is_some_and(|c| c.is_alphanumeric() || c == '_'))
        .map(|(i, _)| body[i + prefix.len()..].chars().take_while(|c| *c != '"').collect::<String>())
        .filter(|k| !k.is_empty())
        .collect()
}

/// Checks every discovered command's declared keys, even when helper directories accompany modules.
#[test]
fn params_name_every_key_a_command_reads() {
    // Read by a shared helper but of no use to the command.
    let unused = [
        ("gp.spatialJoin", "input"),
        ("gp.zonalStats", "input"),
        ("gp.zonalStats", "target"),
        ("profile.alongSelected", "row"),
        // The scan sees `exports::write_here`'s shared read of `path`, which these exports never
        // reach: `takes_path` there guards it.
        ("pg.exportLayer", "path"),
        ("source.publish", "path"),
        ("share.analyzeGeoLens", "path"),
        ("share.publishGeoLens", "path"),
        ("stac.download", "path"),
        ("sources.remove", "name"),
        ("sources.remove", "extra"),
        // Checked only for a new group; a refresh names one that exists.
        ("service.refresh", "name"),
    ];
    let s = new_session(Project::default());
    let mut missing = Vec::new();
    let found = keys_read_by_commands();
    assert!(found.len() > 300, "the scan found {} commands", found.len());
    for (id, keys) in found {
        let Some(spec) = s.registry.get(&id) else { continue };
        let named = spec.param_keys().unwrap_or_default();
        let absent: Vec<_> = keys
            .iter()
            .filter(|k| {
                !named.contains(&k.as_str()) && !spec.params.contains(&format!("\"{k}\"")) && !unused.contains(&(id.as_str(), k.as_str()))
            })
            .collect();
        if !absent.is_empty() {
            missing.push(format!("{id}: {absent:?} (params {})", spec.params));
        }
    }
    assert!(missing.is_empty(), "{} commands read keys their params don't name:\n{}", missing.len(), missing.join("\n"));
}
