//! Assemble Converse content in block order before releasing any tool calls.
//! The live preview receives only visible text.
use super::visible::Visible;
use crate::{Error, provider::MAX_STREAM};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::io::{BufRead, BufReader, Read};

pub(crate) fn completion(raw: &[u8]) -> Result<Vec<u8>, String> {
    let v: Value = serde_json::from_slice(raw).map_err(|e| e.to_string())?;
    let blocks = v["output"]["message"]["content"].as_array().ok_or("Missing Converse output.")?;
    finish(blocks, &v["stopReason"], &v["usage"])
}

fn finish(blocks: &[Value], stop: &Value, usage: &Value) -> Result<Vec<u8>, String> {
    let mut ids = HashSet::new();
    let mut calls = Vec::new();
    let mut visible = Visible::default();
    let mut text = String::new();
    for block in blocks {
        if let Some(part) = block["text"].as_str() {
            text.push_str(&visible.push(part));
        } else if let Some(tool) = block.get("toolUse") {
            let id = tool["toolUseId"].as_str().filter(|s| !s.trim().is_empty()).ok_or("Missing Bedrock tool ID.")?;
            let name = tool["name"].as_str().filter(|s| !s.trim().is_empty()).ok_or("Missing Bedrock tool name.")?;
            if !ids.insert(id) {
                return Err("Duplicate Bedrock tool ID.".into());
            }
            if !tool["input"].is_object() {
                return Err("Expected a JSON object as Bedrock tool input.".into());
            }
            calls.push(json!({"id":id,"type":"function","function":{"name":name,"arguments":tool["input"].to_string()}}));
        }
    }
    let reason = match stop.as_str() {
        Some("end_turn" | "stop_sequence") if calls.is_empty() => "stop",
        Some("tool_use") if !calls.is_empty() => "tool_calls",
        Some("max_tokens" | "model_context_window_exceeded") if calls.is_empty() => "length",
        Some("content_filtered" | "guardrail_intervened") if calls.is_empty() => "content_filter",
        _ => return Err("Bedrock did not complete the reply or its tool calls.".into()),
    };
    text.push_str(&visible.finish(matches!(reason, "length" | "content_filter"))?);
    let mut message = json!({"role":"assistant","content":text});
    if !calls.is_empty() {
        message["tool_calls"] = Value::Array(calls);
    }
    let mut out = json!({"choices":[{"message":message,"finish_reason":reason}]});
    // Retain signed and opaque blocks in their original positions, never as display text.
    if blocks.iter().any(|b| b.get("reasoningContent").is_some()) {
        out["converseContent"] = json!(blocks);
    }
    if usage.is_object() {
        out["usage"] = json!({"prompt_tokens":usage["inputTokens"],"completion_tokens":usage["outputTokens"]});
    }
    serde_json::to_vec(&out).map_err(|e| e.to_string())
}

#[derive(Default)]
enum Block {
    #[default]
    Empty,
    Text(String),
    Tool(Value, String),
    Reasoning(String, String),
    Redacted(Vec<u8>),
}

impl Block {
    fn extend(&mut self, delta: &Value) -> Result<(), Error> {
        if let Some(piece) = delta["text"].as_str() {
            if matches!(self, Self::Empty) {
                *self = Self::Text(String::new());
            }
            if let Self::Text(text) = self {
                text.push_str(piece);
                return Ok(());
            }
        } else if let Some(input) = delta["toolUse"]["input"].as_str() {
            if let Self::Tool(_, args) = self {
                args.push_str(input);
                return Ok(());
            }
        } else if let Some(r) = delta.get("reasoningContent") {
            if let Some(data) = r["redactedContent"].as_str() {
                if matches!(self, Self::Empty) {
                    *self = Self::Redacted(Vec::new());
                }
                if let Self::Redacted(bytes) = self {
                    bytes.extend(STANDARD.decode(data).map_err(|_| "Invalid Bedrock redacted content.")?);
                    return Ok(());
                }
            } else {
                if matches!(self, Self::Empty) {
                    *self = Self::Reasoning(String::new(), String::new());
                }
                if let Self::Reasoning(text, signature) = self {
                    if let Some(piece) = r["text"].as_str() {
                        text.push_str(piece);
                        return Ok(());
                    }
                    if let Some(piece) = r["signature"].as_str() {
                        signature.push_str(piece);
                        return Ok(());
                    }
                }
            }
        }
        Err("Invalid Bedrock content block delta.".into())
    }

    fn finish(self) -> Result<Value, Error> {
        Ok(match self {
            Self::Empty => return Err("Empty Bedrock stream block.".into()),
            Self::Text(text) => json!({"text":text}),
            Self::Tool(mut tool, args) => {
                tool["input"] =
                    if args.is_empty() { json!({}) } else { serde_json::from_str(&args).map_err(|_| "Invalid Bedrock tool input.")? };
                json!({"toolUse":tool})
            }
            Self::Reasoning(text, signature) => {
                let mut value = json!({"text":text});
                if !signature.is_empty() {
                    value["signature"] = json!(signature);
                }
                json!({"reasoningContent":{"reasoningText":value}})
            }
            Self::Redacted(bytes) => json!({"reasoningContent":{"redactedContent":STANDARD.encode(bytes)}}),
        })
    }
}

pub(crate) fn stream(reader: impl Read, mut preview: impl FnMut(&[u8])) -> Result<Vec<u8>, Error> {
    let mut reader = BufReader::new(reader);
    let mut visible = Visible::default();
    let mut blocks = BTreeMap::<u64, Block>::new();
    let mut closed = HashSet::new();
    let mut stop = Value::Null;
    let mut usage = Value::Null;
    while !reader.fill_buf().map_err(|e| e.to_string())?.is_empty() {
        let (kind, event) = frame(&mut reader, blocks.is_empty() && stop.is_null())?;
        if !stop.is_null() && kind != "metadata" {
            return Err("Unexpected Bedrock event after messageStop.".into());
        }
        let index = || event["contentBlockIndex"].as_u64().ok_or("Missing Bedrock content block index.");
        match kind.as_str() {
            "contentBlockStart" => {
                let start = &event["start"]["toolUse"];
                let block = if start.is_object() { Block::Tool(start.clone(), String::new()) } else { Block::Empty };
                if blocks.insert(index()?, block).is_some() {
                    return Err("Duplicate Bedrock content block.".into());
                }
            }
            "contentBlockDelta" => {
                let i = index()?;
                if closed.contains(&i) {
                    return Err("Bedrock input after content block stop.".into());
                }
                let delta = &event["delta"];
                blocks.entry(i).or_default().extend(delta)?;
                if let Some(piece) = delta["text"].as_str() {
                    let text = visible.push(piece);
                    if !text.is_empty() {
                        let chunk = json!({"choices":[{"delta":{"content":text}}]});
                        preview(format!("data: {chunk}\n\n").as_bytes());
                    }
                }
            }
            "contentBlockStop" => {
                let i = index()?;
                if !blocks.contains_key(&i) || !closed.insert(i) {
                    return Err("Unexpected Bedrock content block stop.".into());
                }
            }
            "messageStop" => stop = event["stopReason"].clone(),
            "metadata" => usage = event["usage"].clone(),
            "messageStart" => {}
            _ => return Err("Unrecognized Bedrock stream event.".into()),
        }
    }
    let mut content = Vec::new();
    for (i, block) in blocks {
        if !closed.contains(&i) && !matches!(block, Block::Text(_)) {
            return Err("Bedrock stopped during a content block.".into());
        }
        content.push(block.finish()?);
    }
    Ok(finish(&content, &stop, &usage)?)
}

// https://smithy.io/2.0/aws/amazon-eventstream.html#message-format
fn frame(reader: &mut impl Read, before_content: bool) -> Result<(String, Value), Error> {
    let mut prelude = [0; 12];
    reader.read_exact(&mut prelude).map_err(|_| "Truncated Bedrock event prelude.")?;
    let (lengths, checksum) = prelude.split_at(8);
    if crc32fast::hash(lengths).to_be_bytes() != checksum {
        return Err("Invalid Bedrock prelude checksum.".into());
    }
    let (total, headers) = lengths.split_at(4);
    let invalid = "Invalid Bedrock event length.";
    let total = u32::from_be_bytes(total.try_into().map_err(|_| invalid)?) as usize;
    let headers = u32::from_be_bytes(headers.try_into().map_err(|_| invalid)?) as usize;
    if !(16..=MAX_STREAM).contains(&total) || headers > total - 16 {
        return Err(invalid.into());
    }
    let mut bytes = Vec::from(prelude);
    reader.take((total - 12) as u64).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() != total {
        return Err("Truncated Bedrock event.".into());
    }
    let (checked, checksum) = bytes.split_at(total - 4);
    if crc32fast::hash(checked).to_be_bytes() != checksum {
        return Err("Invalid Bedrock event checksum.".into());
    }
    let (fields, payload) = checked[12..].split_at(headers);
    let event: Value = serde_json::from_slice(payload).map_err(|e| e.to_string())?;
    let (message, kind) = event_headers(fields).ok_or("Malformed Bedrock event headers.")?;
    if message != "event" {
        let detail: String = event["message"].as_str().unwrap_or("Bedrock stream failed.").chars().take(400).collect();
        return Err(Error {
            code: (!kind.is_empty()).then(|| kind.chars().take(100).collect()),
            shape: if before_content { "bedrock_stream_start" } else { "bedrock_stream_partial" },
            status: Some(200),
            ..Error::from(detail)
        });
    }
    Ok((kind.to_owned(), event))
}

/// Converse uses string headers (type 7) with a byte length for names and a u16 for values.
fn event_headers(mut fields: &[u8]) -> Option<(&str, &str)> {
    let (mut message, mut kind) = (None, None);
    while !fields.is_empty() {
        let (&size, rest) = fields.split_first()?;
        let (name, rest) = rest.split_at_checked(size.into())?;
        let [7, hi, lo, rest @ ..] = rest else { return None };
        let (value, rest) = rest.split_at_checked(u16::from_be_bytes([*hi, *lo]).into())?;
        let value = std::str::from_utf8(value).ok()?;
        match name {
            b":message-type" => message = Some(value),
            b":event-type" | b":exception-type" => kind = Some(value),
            _ => {}
        }
        fields = rest;
    }
    Some((message?, kind.unwrap_or_default()))
}
