use super::*;
use crate::provider::{self, StreamPreview, ToolCall, ToolDef, ToolResult, Turn, chat_request, parse_reply};
use serde_json::{Value, json};

fn config(id: &str) -> Config {
    let mut cfg = Config::from_env(id);
    cfg.base_url =
        if id == "bedrock" { "https://bedrock-runtime.us-east-1.amazonaws.com" } else { "https://bedrock-mantle.us-east-1.api.aws/v1" }
            .into();
    cfg.key = "fixture".into();
    cfg
}

fn example_tool() -> ToolDef {
    ToolDef {
        name: "locate",
        description: "Locate a city",
        schema: json!({"type":"object","properties":{"city":{"type":"string"}},"required":["city"]}),
    }
}

#[test]
fn only_regional_origins_receive_credentials() {
    for id in ["bedrock", "bedrock-mantle"] {
        assert!(!provider::usable_choice(id, true));
        let mut cfg = config(id);
        for url in [
            "https://bedrock-mantle.us-east-1.api.aws.evil.test/v1",
            "https://bedrock-runtime.foo@evil.amazonaws.com",
            "http://bedrock-mantle.us-east-1.api.aws/v1",
            "https://bedrock-runtime.us-east-1.amazonaws.com?x=.amazonaws.com",
            if id == "bedrock" { "https://bedrock-mantle.us-east-1.api.aws/v1" } else { "https://bedrock-runtime.us-east-1.amazonaws.com" },
        ] {
            cfg.base_url = url.into();
            assert!(cfg.missing().is_some());
            assert_eq!(cfg.models_missing(), Some("Enter the regional AWS address for this Bedrock service."));
            for req in [provider::models_request(&cfg), chat_request(&cfg, "", &[], &[])] {
                assert!(req.headers.is_empty() && req.url.is_empty());
            }
        }
    }
}

#[test]
fn catalog_needs_credentials_but_no_model() {
    let mut cfg = config("bedrock");
    cfg.model.clear();
    assert_eq!(cfg.models_missing(), None);
    assert!(!provider::models_request(&cfg).url.is_empty());
    cfg.key.clear();
    if !iam_enabled() {
        assert!(cfg.models_missing().unwrap().contains("Bedrock API key"));
        assert!(provider::models_request(&cfg).url.is_empty());
    }
}

#[test]
fn mantle_uses_the_chat_completions_transport_and_bearer_key() {
    let mut cfg = config("bedrock-mantle");
    for base_url in ["https://bedrock-mantle.us-east-1.api.aws/v1", "https://bedrock-mantle.us-east-1.api.aws/openai/v1"] {
        cfg.base_url = base_url.into();
        assert_eq!(provider::models_request(&cfg).url, "https://bedrock-mantle.us-east-1.api.aws/v1/models");
        for (id, path) in [("openai.gpt-oss-20b", "/v1"), ("openai.gpt-5.4", "/openai/v1"), ("google.gemma-4-e2b", "/openai/v1")] {
            cfg.model = id.into();
            let req = chat_request(&cfg, "system", &[Turn::User("Hello".into(), vec![])], &[example_tool()]);
            assert_eq!(req.url, format!("https://bedrock-mantle.us-east-1.api.aws{path}/chat/completions"));
            assert!(!is_converse(&req));
            assert!(sign::headers(&req, web_time::Instant::now() + std::time::Duration::from_secs(5)).unwrap().is_none());
            assert!(req.headers.contains(&("Authorization".into(), "Bearer fixture".into())));
            let body: Value = serde_json::from_str(req.body.as_deref().unwrap()).unwrap();
            assert_eq!(body["model"], id);
            assert_eq!(body["tools"][0]["function"]["name"], "locate");
        }
    }
    cfg.base_url = "https://bedrock-mantle.us-east-1.api.aws/openai/v1".into();
    cfg.model = "future.custom-model".into();
    let req = chat_request(&cfg, "system", &[Turn::User("Hello".into(), vec![])], &[]);
    assert_eq!(req.url, "https://bedrock-mantle.us-east-1.api.aws/openai/v1/chat/completions");
}

#[test]
fn converse_preserves_the_profile_images_and_tool_history() {
    let mut cfg = config("bedrock");
    cfg.model = "arn:aws:bedrock:us-east-1:123456789012:inference-profile/test:0".into();
    let picture =
        crate::attach::Picture { name: "test.png".into(), data: b"abc".to_vec(), mime: "image/png", width: 1, height: 1, original: (1, 1) };
    let turns = [
        Turn::User("question".into(), vec![picture]),
        Turn::Assistant {
            text: String::new(),
            calls: vec![ToolCall { id: "c".into(), name: "locate".into(), args: json!({"city":"Paris"}) }],
            native: None,
        },
        Turn::Results(vec![ToolResult { id: "c".into(), name: "locate".into(), content: "result".into(), error: false, images: vec![] }]),
    ];
    let req = chat_request(&cfg, "prompt", &turns, &[example_tool()]);
    assert!(is_converse(&req));
    assert!(req.url.contains("/model/arn%3Aaws%3Abedrock%3Aus-east-1%3A123456789012%3Ainference-profile%2Ftest%3A0/converse"));
    let body: Value = serde_json::from_str(req.body.as_deref().unwrap()).unwrap();
    assert_eq!(body["system"][0]["text"], "prompt");
    assert_eq!(body["messages"][0]["content"][1]["image"]["source"]["bytes"], "YWJj");
    assert_eq!(body["messages"][1]["content"][0]["toolUse"]["input"]["city"], "Paris");
    assert_eq!(body["messages"][2]["content"][0]["toolResult"]["toolUseId"], "c");
    assert_eq!(body["toolConfig"]["tools"][0]["toolSpec"]["name"], "locate");
    assert_eq!(provider::models_request(&cfg).url, "https://bedrock.us-east-1.amazonaws.com/foundation-models?byOutputModality=TEXT");
}

fn frame(kind: &str, event: Value) -> Vec<u8> {
    let mut headers = Vec::new();
    let message = if kind == "validationException" { "exception" } else { "event" };
    for (name, value) in [(":message-type", message), (":event-type", kind), (":content-type", "application/json")] {
        headers.push(name.len() as u8);
        headers.extend(name.as_bytes());
        headers.push(7);
        headers.extend((value.len() as u16).to_be_bytes());
        headers.extend(value.as_bytes());
    }
    let payload = event.to_string();
    let mut bytes = ((16 + headers.len() + payload.len()) as u32).to_be_bytes().to_vec();
    bytes.extend((headers.len() as u32).to_be_bytes());
    bytes.extend(crc32fast::hash(&bytes).to_be_bytes());
    bytes.extend(headers);
    bytes.extend(payload.as_bytes());
    bytes.extend(crc32fast::hash(&bytes).to_be_bytes());
    bytes
}

#[test]
fn converse_stream_matches_a_complete_reply_including_late_usage() {
    let tool = json!({"toolUseId":"call-1","name":"locate"});
    let counts = json!({"inputTokens":4,"outputTokens":7});
    let bytes = [
        frame("contentBlockDelta", json!({"contentBlockIndex":0,"delta":{"text":"Café"}})),
        frame("contentBlockStart", json!({"contentBlockIndex":1,"start":{"toolUse":tool}})),
        frame("contentBlockDelta", json!({"contentBlockIndex":1,"delta":{"toolUse":{"input":"{\"city\":"}}})),
        frame("contentBlockDelta", json!({"contentBlockIndex":1,"delta":{"toolUse":{"input":"\"Paris\"}"}}})),
        frame("contentBlockStop", json!({"contentBlockIndex":1})),
        frame("messageStop", json!({"stopReason":"tool_use"})),
        frame("metadata", json!({"usage":counts})),
    ]
    .concat();
    let mut preview = StreamPreview::new(crate::Api::OpenAi);
    let split = std::io::Read::chain(&bytes[..9], &bytes[9..]);
    let body = reply::stream(split, |piece| {
        preview.feed(piece);
    })
    .unwrap();
    assert_eq!(preview.text(), "Café");
    let full = json!({
        "output":{"message":{"content":[{"text":"Café"},{"toolUse":{"toolUseId":"call-1","name":"locate","input":{"city":"Paris"}}}]}},
        "stopReason":"tool_use","usage":counts
    });
    assert_eq!(body, reply::completion(full.to_string().as_bytes()).unwrap());
    let parsed = parse_reply(crate::Api::OpenAi, &crate::HttpResponse { status: 200, headers: vec![], body }).unwrap();
    assert_eq!(parsed.calls[0].args["city"], "Paris");
    assert_eq!(parsed.usage.unwrap().output, 7);
}

#[test]
fn corrupt_truncated_and_exception_frames_fail_the_whole_reply() {
    let stop = frame("messageStop", json!({"stopReason":"end_turn"}));
    let decode = |bytes: &[u8]| reply::stream(bytes, |_| {});
    for pos in [8, stop.len() - 1] {
        let mut corrupt = stop.clone();
        corrupt[pos] ^= 1;
        assert!(decode(&corrupt).unwrap_err().contains("checksum"));
    }
    for len in 0..stop.len() {
        assert!(decode(&stop[..len]).is_err());
    }
    assert!(decode(&[stop, vec![0]].concat()).is_err());
    assert_eq!(decode(&frame("validationException", json!({"message":"Bad input"}))).unwrap_err(), "Bad input");
    assert!(decode(&frame("contentBlockDelta", json!({"delta":{"text":"unfinished"}}))).is_err());
}

#[test]
fn absent_arguments_mean_an_empty_object_but_malformed_arguments_fail() {
    let tool = json!({"toolUseId":"c","name":"list_layers"});
    let decode = |input: Option<Value>| {
        let mut bytes = frame("contentBlockStart", json!({"contentBlockIndex":0,"start":{"toolUse":tool}}));
        if let Some(input) = input {
            bytes.extend(frame("contentBlockDelta", json!({"contentBlockIndex":0,"delta":{"toolUse":{"input":input}}})));
        }
        bytes.extend(frame("contentBlockStop", json!({"contentBlockIndex":0})));
        bytes.extend(frame("messageStop", json!({"stopReason":"tool_use"})));
        reply::stream(bytes.as_slice(), |_| {})
    };
    let body: Value = serde_json::from_slice(&decode(None).unwrap()).unwrap();
    assert_eq!(body["choices"][0]["message"]["tool_calls"][0]["function"]["arguments"], "{}");
    assert!(decode(Some(json!("{"))).is_err());
    assert!(decode(Some(json!(42))).is_err());
}

#[test]
fn truncated_or_filtered_replies_with_tool_calls_fail_instead_of_dropping_them() {
    let tool = json!({"toolUseId":"call-1","name":"locate"});
    for stop_reason in ["max_tokens", "model_context_window_exceeded", "content_filtered", "guardrail_intervened"] {
        let full = json!({
            "output":{"message":{"content":[{"text":"Partial"},{"toolUse":{"toolUseId":"call-1","name":"locate","input":{"city":"Paris"}}}]}},
            "stopReason":stop_reason
        });
        assert!(reply::completion(full.to_string().as_bytes()).is_err(), "{stop_reason}");

        let streamed = [
            frame("contentBlockStart", json!({"contentBlockIndex":0,"start":{"toolUse":tool}})),
            frame("contentBlockDelta", json!({"contentBlockIndex":0,"delta":{"toolUse":{"input":"{\"city\":\"Paris\"}"}}})),
            frame("contentBlockStop", json!({"contentBlockIndex":0})),
            frame("messageStop", json!({"stopReason":stop_reason})),
        ]
        .concat();
        assert!(reply::stream(streamed.as_slice(), |_| {}).is_err(), "{stop_reason}");

        let text_only = json!({
            "output":{"message":{"content":[{"text":"Partial"}]}},
            "stopReason":stop_reason
        });
        assert!(reply::completion(text_only.to_string().as_bytes()).is_ok(), "{stop_reason}");
    }
}

#[test]
fn empty_tool_result_uses_a_non_empty_placeholder() {
    let mut cfg = config("bedrock");
    cfg.model = "us.amazon.nova-lite-v1:0".into();
    let turns = [
        Turn::User("run".into(), vec![]),
        Turn::Assistant {
            text: "  \n".into(),
            calls: vec![ToolCall { id: "c1".into(), name: "list_layers".into(), args: json!({}) }],
            native: None,
        },
        Turn::Results(vec![ToolResult {
            id: "c1".into(),
            name: "list_layers".into(),
            content: String::new(),
            error: false,
            images: vec![],
        }]),
    ];
    let req = chat_request(&cfg, "prompt", &turns, &[example_tool()]);
    let body: Value = serde_json::from_str(req.body.as_deref().unwrap()).unwrap();
    let assistant_blocks = body["messages"][1]["content"].as_array().unwrap();
    assert_eq!(assistant_blocks.len(), 1);
    assert!(assistant_blocks[0].get("toolUse").is_some());
    assert_eq!(body["messages"][2]["content"][0]["toolResult"]["content"][0]["text"], "(no output)");
}

#[test]
#[ignore = "one billable request to the selected Bedrock API"]
fn live_bedrock() {
    let provider = std::env::var("RUSTGIS_ASSISTANT_PROVIDER").unwrap();
    assert!(selected(&provider));
    let mut cfg = Config::from_env(&provider);
    cfg.model = std::env::var("RUSTGIS_ASSISTANT_MODEL").unwrap();
    assert!(cfg.missing().is_none());
    let mode = std::env::var("RUSTGIS_BEDROCK_TEST").unwrap_or_default();
    if mode == "list" {
        let response = crate::http::send(&provider::models_request(&cfg)).unwrap();
        assert!(!provider::parse_models(cfg.api(), &response).unwrap().is_empty());
        return;
    }
    let mut pictures = Vec::new();
    let mut tools = Vec::new();
    let question = match mode.as_str() {
        "tool" => {
            tools.push(example_tool());
            "Call locate with city Paris. Use the tool now."
        }
        "image" => {
            let img = image::RgbImage::from_pixel(64, 64, image::Rgb([255, 0, 0]));
            let mut data = std::io::Cursor::new(Vec::new());
            img.write_to(&mut data, image::ImageFormat::Png).unwrap();
            pictures.push(crate::attach::Picture {
                name: "test.png".into(),
                data: data.into_inner(),
                mime: "image/png",
                width: 64,
                height: 64,
                original: (64, 64),
            });
            "Reply in one word with the main color shown."
        }
        _ => "Reply only OK.",
    };
    let mut req = chat_request(&cfg, "Answer briefly.", &[Turn::User(question.into(), pictures)], &tools);
    let mut body: Value = serde_json::from_str(req.body.as_deref().unwrap()).unwrap();
    let budget = json!(if mode == "tool" { 512 } else { 128 });
    if provider == "bedrock" {
        body["inferenceConfig"]["maxTokens"] = budget;
    } else {
        body["max_completion_tokens"] = budget;
    }
    req.body = Some(body.to_string());
    let response = crate::http::send(&req).unwrap();
    let reply = parse_reply(cfg.api(), &response).unwrap();
    match mode.as_str() {
        "tool" => assert!(reply.calls.iter().any(|c| c.name == "locate" && c.args["city"] == "Paris")),
        "image" => assert!(reply.text.to_lowercase().contains("red")),
        _ => assert!(reply.text.to_uppercase().contains("OK") && !reply.text.contains("<reasoning>")),
    }
}
