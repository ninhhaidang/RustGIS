//! Decode Converse into the Assistant's Chat Completions reply. Preview only
//! text. No tool call leaves this worker until the entire stream is valid.
use crate::provider::MAX_STREAM;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read};

pub(crate) fn completion(raw: &[u8]) -> Result<Vec<u8>, String> {
    let v: Value = serde_json::from_slice(raw).map_err(|e| e.to_string())?;
    let blocks = v["output"]["message"]["content"].as_array().ok_or("Missing Converse output.")?;
    let mut reply = Reply::default();
    for block in blocks {
        if let Some(text) = block["text"].as_str() {
            reply.text.push_str(text);
        } else if let Some(tool) = block.get("toolUse") {
            reply.call(tool, &tool["input"])?;
        }
    }
    reply.finish(&v["stopReason"], &v["usage"])
}

#[derive(Default)]
struct Reply {
    text: String,
    calls: Vec<Value>,
}

impl Reply {
    fn call(&mut self, tool: &Value, input: &Value) -> Result<(), String> {
        let id = tool["toolUseId"].as_str().filter(|s| !s.is_empty()).ok_or("Missing Bedrock tool ID.")?;
        let name = tool["name"].as_str().filter(|s| !s.is_empty()).ok_or("Missing Bedrock tool name.")?;
        if !input.is_object() {
            return Err("Expected a JSON object as Bedrock tool input.".into());
        }
        self.calls.push(json!({"id":id,"type":"function","function":{"name":name,"arguments":input.to_string()}}));
        Ok(())
    }

    fn finish(self, stop: &Value, usage: &Value) -> Result<Vec<u8>, String> {
        let reason = match stop.as_str() {
            Some("end_turn" | "stop_sequence") if self.calls.is_empty() => "stop",
            Some("tool_use") if !self.calls.is_empty() => "tool_calls",
            Some("max_tokens" | "model_context_window_exceeded") if self.calls.is_empty() => "length",
            Some("content_filtered" | "guardrail_intervened") if self.calls.is_empty() => "content_filter",
            _ => return Err("Bedrock did not complete the reply or its tool calls.".into()),
        };
        let mut message = json!({"role":"assistant","content":self.text});
        if reason == "tool_calls" {
            message["tool_calls"] = Value::Array(self.calls);
        }
        let mut out = json!({"choices":[{"message":message,"finish_reason":reason}]});
        if usage.is_object() {
            out["usage"] = json!({"prompt_tokens":usage["inputTokens"],"completion_tokens":usage["outputTokens"]});
        }
        serde_json::to_vec(&out).map_err(|e| e.to_string())
    }
}

pub(crate) fn stream(reader: impl Read, mut preview: impl FnMut(&[u8])) -> Result<Vec<u8>, String> {
    let mut reader = BufReader::new(reader);
    let mut reply = Reply::default();
    let mut calls = BTreeMap::new();
    let mut stop = Value::Null;
    let mut usage = Value::Null;
    while !reader.fill_buf().map_err(|e| e.to_string())?.is_empty() {
        let (kind, event) = frame(&mut reader)?;
        if !stop.is_null() && kind != "metadata" {
            return Err("Unexpected Bedrock event after messageStop.".into());
        }
        let index = || event["contentBlockIndex"].as_u64().ok_or("Missing Bedrock content block index.");
        match kind.as_str() {
            "contentBlockStart" if event["start"]["toolUse"].is_object() => {
                let tool = event["start"]["toolUse"].clone();
                if calls.insert(index()?, (tool, String::new())).is_some() {
                    return Err("Duplicate Bedrock tool start.".into());
                }
            }
            "contentBlockDelta" => {
                let delta = &event["delta"];
                if let Some(text) = delta["text"].as_str() {
                    reply.text.push_str(text);
                    let chunk = json!({"choices":[{"delta":{"content":text}}]});
                    preview(format!("data: {chunk}\n\n").as_bytes());
                } else if let Some(tool) = delta.get("toolUse") {
                    let input = tool["input"].as_str().ok_or("Invalid Bedrock tool input.")?;
                    let (_, args) = calls.get_mut(&index()?).ok_or("Bedrock tool input before its start.")?;
                    args.push_str(input);
                }
            }
            "contentBlockStop" => {
                if let Some((tool, args)) = calls.remove(&index()?) {
                    let input =
                        if args.is_empty() { json!({}) } else { serde_json::from_str(&args).map_err(|_| "Invalid Bedrock tool input.")? };
                    reply.call(&tool, &input)?;
                }
            }
            "messageStop" => stop = event["stopReason"].clone(),
            "metadata" => usage = event["usage"].clone(),
            "messageStart" | "contentBlockStart" => {}
            _ => return Err("Unrecognized Bedrock stream event.".into()),
        }
    }
    if !calls.is_empty() {
        return Err("Bedrock stopped during a tool call.".into());
    }
    reply.finish(&stop, &usage)
}

// https://smithy.io/2.0/aws/amazon-eventstream.html#message-format
fn frame(reader: &mut impl Read) -> Result<(String, Value), String> {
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
        return Err(event["message"].as_str().unwrap_or("Bedrock stream failed.").chars().take(400).collect());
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
            b":event-type" => kind = Some(value),
            _ => {}
        }
        fields = rest;
    }
    Some((message?, kind.unwrap_or_default()))
}
