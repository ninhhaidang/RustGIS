//! Data sources: favourites, recently added ones, saved ones and the library (see
//! [`crate::sources`]). Lists only; adding a source is its own command's (`layer.addData`,
//! `service.add`, `layer.addDatabase`…), as `sources.list` says for each kind.

use crate::notice_text::NoticeText;
use serde_json::{Value, json};

use super::ps;
use crate::sources::{KINDS, Source, URL_FLAGS, library};
use crate::{CmdResult, CommandSpec as C, Session};

pub fn commands() -> Vec<C> {
    vec![
        C::new("sources.list", "List Data Sources", "Home › Add › Data Sources", list).roles(&[]).effects(crate::policy::Effects::NONE).view(),
        C::new("sources.save", "Save Data Source", "Home › Add › Data Sources", |s, p| keep(s, p, "saved")).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files)).view().params(
            r#"{"kind": "service"|"database"|"stac"|"file"|"url"|"tiles"|"zarr"|"s3", "address": "its path, web address or connection (never with a password)", "name"?: text, "extra"?: {"type"?: service type, "layer"?: text, "service"?: "true" (a url source: a web service's features, read in pages), "coverage"?: "true" (a url source: a WCS coverage's GetCoverage address), "coverageCrs"?: "EPSG:<code>" (with coverage: the system it was asked in), "maxZoom"?: "a whole number, as text" and "attribution"?: text (a tiles source: its finest zoom and its credits), "encoding"?: "terrarium"|"mapbox" (a tiles source of heights, opened with raster.elevationFromTiles instead of map.addTiles)}}"#,
        ),
        C::new("sources.favourite", "Favourite Data Source", "Home › Add › Data Sources", favourite).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
            .view()
            .params(r#"{"kind": as sources.save, "address": text, "name"?: text, "extra"?: object, "on"?: bool (false: no longer a favourite)}"#),
        C::new("sources.remove", "Remove Data Source", "Home › Add › Data Sources", remove).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
            .view()
            .params(r#"{"list": "saved"|"favourites"|"recent", "kind": text, "address": text}"#),
    ]
}

/// How a source of each kind is added.
fn adds_with(kind: &str) -> &'static str {
    match kind {
        "file" => "layer.addData {path}",
        "url" => "layer.addUrl {url}",
        "tiles" => "map.addTiles {url}",
        "service" => "service.layers {url}, then service.add {url, layer}",
        "database" => "info.databaseTables {database}, then layer.addDatabase {database, layer?}",
        "zarr" => "raster.zarrInfo, then layer.addZarr {url or path, variable}",
        "stac" => "stac.collections {url} and stac.search {url, collections}",
        "sample" => "layer.addSample {name}",
        "s3" => "s3.list, then layer.addUrl {url: s3://…}",
        _ => "",
    }
}

/// How this source is added: [`adds_with`] its kind, with the flags a `url` source's add had.
fn add_with(s: &Source) -> String {
    let mut keys = vec!["url".to_string()];
    if s.kind == "url" {
        keys.extend(URL_FLAGS.iter().filter(|f| s.flag(f)).map(|f| format!("{f}: true")));
        if s.flag("coverage") && s.extra.get("coverageCrs").is_some() {
            keys.push("coverageCrs".into());
        }
    }
    if keys.len() == 1 { adds_with(&s.kind).to_string() } else { format!("layer.addUrl {{{}}}", keys.join(", ")) }
}

fn shown(s: &Source) -> Value {
    let mut v = serde_json::to_value(s).unwrap_or(Value::Null);
    v["addWith"] = json!(add_with(s));
    v
}

fn list(s: &mut Session, _p: &Value) -> CmdResult {
    let src = &s.sources;
    Ok(json!({
        "favourites": src.favourites.iter().map(shown).collect::<Vec<_>>(),
        "recent": src.recent.iter().map(shown).collect::<Vec<_>>(),
        "saved": src.saved.iter().map(shown).collect::<Vec<_>>(),
        "library": library().iter().map(|(group, s)| { let mut v = shown(s); v["group"] = json!(group); v }).collect::<Vec<_>>(),
    }))
}

fn source(p: &Value) -> Result<Source, String> {
    let kind = ps(p, "kind").ok_or_else(|| format!("kind is required ({})", KINDS.join(", ")))?;
    let address = ps(p, "address").ok_or("address is required")?;
    Ok(Source {
        kind: kind.trim().to_string(),
        name: ps(p, "name").unwrap_or_default().to_string(),
        address: address.to_string(),
        extra: p.get("extra").cloned().unwrap_or(Value::Null),
    })
}

fn keep(s: &mut Session, p: &Value, list: &str) -> CmdResult {
    let src = source(p)?;
    let before = s.sources.secrets_left_out();
    let replaced = s.sources.replaced_details();
    let given = src.extra.clone();
    let kept = s.sources.keep(list, src)?;
    say_details_dropped(s, &given, &kept.extra, s.sources.replaced_details().saturating_sub(replaced));
    let left_out = s.sources.secrets_left_out().saturating_sub(before);
    if left_out > 0 {
        s.notify(crate::sources::secrets_notice(left_out), false);
    }
    Ok(shown(&kept))
}

/// Says in one notice which of the `given` details the source doesn't hold as `kept`, and whether
/// saving it also removed `replaced` stored ones.
fn say_details_dropped(s: &mut Session, given: &Value, kept: &Value, replaced: usize) {
    let Some(mut text) = details_not_kept(given, kept) else {
        s.say_replaced_source_details(replaced);
        return;
    };
    if replaced > 0 {
        text = NoticeText::format(
            "{message} Unsupported details saved for it before were removed too, because this session replaced its configuration.",
            [("message", text)],
        );
    }
    s.notify_loss(rustgis_data::loss::LossCode::DroppedSourceDetails, text);
}

/// Which of the `given` details aren't among those `kept`, by name only: a value may be a secret.
fn details_not_kept(given: &Value, kept: &Value) -> Option<NoticeText> {
    const NAMED: usize = 8;
    let text = match given {
        Value::Null => return None,
        Value::Object(o) => {
            let mut lost: Vec<String> = o
                .keys()
                .filter(|k| kept.get(k.as_str()).is_none())
                .map(|k| {
                    let mut chars = k.chars().filter(|c| !c.is_control());
                    let mut name: String = chars.by_ref().take(32).collect();
                    if chars.next().is_some() {
                        name.push('…');
                    }
                    name
                })
                .collect();
            if lost.is_empty() {
                return None;
            }
            lost.sort();
            let count = lost.len();
            let more = count.saturating_sub(NAMED);
            lost.truncate(NAMED);
            let mut names = NoticeText::from(lost.join(", "));
            if more > 0 {
                names = NoticeText::format("{list}; {count} more", [("list", names), ("count", more.to_string().into())]);
            }
            NoticeText::format(
                if count == 1 {
                    "1 detail of the data source was not kept: {names}. A detail is short text under a short name, never a password, key or token, and at most 8 are kept."
                } else {
                    "{count} details of the data source were not kept: {names}. A detail is short text under a short name, never a password, key or token, and at most 8 are kept."
                },
                [("count", count.to_string().into()), ("names", names)],
            )
        }
        _ => NoticeText::term("The data source's details were not kept: \"extra\" is an object of text values."),
    };
    Some(text)
}

fn favourite(s: &mut Session, p: &Value) -> CmdResult {
    if p.get("on").and_then(Value::as_bool) == Some(false) {
        let src = crate::sources::clean(source(p)?)?;
        let gone = s.sources.forget("favourites", &src.kind, &src.address)?;
        return Ok(json!({"removed": gone}));
    }
    keep(s, p, "favourites")
}

fn remove(s: &mut Session, p: &Value) -> CmdResult {
    let list = ps(p, "list").ok_or("list is required (saved, favourites or recent)")?;
    let src = crate::sources::clean(source(p)?)?;
    let gone = s.sources.forget(list, &src.kind, &src.address)?;
    if !gone {
        return Err(format!("no {} source at {} in {list}", src.kind, src.address));
    }
    Ok(json!({"removed": true}))
}
