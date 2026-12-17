//! Bedrock Runtime Converse and ConverseStream use the same body.
use crate::provider::{Config, HttpRequest, ToolDef, Turn, user_parts};
use serde_json::{Value, json};

pub(crate) fn converse(cfg: &Config, system: &str, turns: &[Turn], tools: &[ToolDef]) -> HttpRequest {
    let image = |format: &str, bytes: String| json!({"image":{"format":format,"source":{"bytes":bytes}}});
    let mut messages: Vec<Value> = Vec::new();
    for turn in turns {
        let (role, blocks) = match turn {
            Turn::User(text, pictures) => {
                ("user", user_parts(text, pictures, |s| json!({"text":s}), |p| image(p.mime.trim_start_matches("image/"), p.base64())))
            }
            Turn::Assistant { text, calls, .. } => {
                let mut parts = Vec::new();
                if !text.trim().is_empty() {
                    parts.push(json!({"text":text}));
                }
                for call in calls {
                    parts.push(json!({"toolUse":{"toolUseId":call.id,"name":call.name,"input":call.args}}));
                }
                ("assistant", parts)
            }
            Turn::Results(results) => {
                let mut parts = Vec::new();
                for result in results {
                    let text = if result.content.trim().is_empty() { "(no output)" } else { &result.content };
                    let mut content = vec![json!({"text":text})];
                    content.extend(result.images.iter().map(|i| image("png", i.base64())));
                    let mut block = json!({"toolUseId":result.id,"content":content});
                    if result.error {
                        block["status"] = json!("error");
                    }
                    parts.push(json!({"toolResult":block}));
                }
                ("user", parts)
            }
        };
        if let Some(last) = messages.last_mut().filter(|m| m["role"] == role)
            && let Some(parts) = last["content"].as_array_mut()
        {
            parts.extend(blocks);
        } else if !blocks.is_empty() {
            messages.push(json!({"role":role,"content":blocks}));
        }
    }
    let mut body = json!({"messages":messages});
    if !system.is_empty() {
        body["system"] = json!([{"text":system}]);
    }
    if !tools.is_empty() {
        let specs: Vec<_> =
            tools.iter().map(|t| json!({"toolSpec":{"name":t.name,"description":t.description,"inputSchema":{"json":t.schema}}})).collect();
        body["toolConfig"] = json!({"tools":specs});
    }
    super::request(cfg, Some(body.to_string()))
}
