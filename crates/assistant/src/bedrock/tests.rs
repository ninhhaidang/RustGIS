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
    let (message, field) = if kind.ends_with("Exception") { ("exception", ":exception-type") } else { ("event", ":event-type") };
    for (name, value) in [(":message-type", message), (field, kind), (":content-type", "application/json")] {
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
        assert!(decode(&corrupt).unwrap_err().detail.contains("checksum"));
    }
    for len in 0..stop.len() {
        assert!(decode(&stop[..len]).is_err());
    }
    assert!(decode(&[stop, vec![0]].concat()).is_err());
    assert_eq!(decode(&frame("validationException", json!({"message":"Bad input"}))).unwrap_err().detail, "Bad input");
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

fn response(body: Vec<u8>) -> crate::HttpResponse {
    crate::HttpResponse { status: 200, headers: vec![], body }
}

fn text_frame(index: u32, text: &str) -> Vec<u8> {
    frame("contentBlockDelta", json!({"contentBlockIndex":index,"delta":{"text":text}}))
}

#[test]
fn nova_thinking_never_reaches_the_preview_answer_or_summary() {
    let raw = " \n<thinking>private</thinking>\n<reasoning>second</reasoning>OK <thinking>literal</thinking>";
    let answer = "OK <thinking>literal</thinking>";
    let full = json!({"output":{"message":{"content":[{"text":raw}]}},"stopReason":"end_turn"});
    let complete = reply::completion(full.to_string().as_bytes()).unwrap();
    let parsed = parse_reply(crate::Api::Converse, &response(complete.clone())).unwrap();
    assert_eq!(parsed.text, answer);
    assert!(parsed.native.is_null());
    for split in 0..=raw.len() {
        let bytes = [
            text_frame(0, &raw[..split]),
            text_frame(0, &raw[split..]),
            frame("contentBlockStop", json!({"contentBlockIndex":0})),
            frame("messageStop", json!({"stopReason":"end_turn"})),
        ]
        .concat();
        let mut preview = StreamPreview::new(crate::Api::Converse);
        let body = reply::stream(bytes.as_slice(), |chunk| {
            preview.feed(chunk);
            assert!(answer.starts_with(preview.text()));
        })
        .unwrap();
        assert_eq!(preview.text(), answer);
        assert_eq!(body, complete);
    }
    let mut s = rustgis_engine::Session::new(rustgis_engine::Project::default());
    let mut a = crate::Agent::new(config("bedrock"), &s);
    let crate::Step::Send(req) = a.ask("name the first layer", &s) else { panic!() };
    assert!(req.body.unwrap().contains("list_layers"));
    assert_eq!(a.receive(a.generation(), Ok(response(complete)), &mut s), crate::Step::Done);
    assert!(!crate::compact::as_text(a.turns(), 2).contains("private"));
}

#[test]
fn unfinished_thinking_obeys_stop_reason() {
    let hidden = text_frame(0, "<reasoning>private");
    assert!(reply::stream(hidden.as_slice(), |_| {}).is_err());
    for reason in ["end_turn", "max_tokens"] {
        let stream = [hidden.clone(), frame("messageStop", json!({"stopReason":reason}))].concat();
        let result = reply::stream(stream.as_slice(), |_| panic!("private preview"));
        if reason == "max_tokens" {
            let reply = parse_reply(crate::Api::Converse, &response(result.unwrap())).unwrap();
            assert!(reply.text.is_empty() && reply.cut.is_some());
        } else {
            assert!(result.is_err());
        }
    }
}

#[test]
fn mantle_rejects_a_whole_batch_before_any_tool_runs() {
    let call = |index: usize, args: &str| json!({"index":index,"type":"function","id":format!("c{index}"),"function":{"name":"list_layers","arguments":args}});
    for streamed in [false, true] {
        for args in ["", " ", "{", "null", "42", "[]", "{}"] {
            let calls = json!([call(0, "{}"), call(1, args)]);
            let body = if streamed {
                let chunk = json!({"choices":[{"delta":{"tool_calls":calls},"finish_reason":"tool_calls"}]});
                format!("data: {chunk}\n\ndata: [DONE]\n\n")
            } else {
                json!({"choices":[{"message":{"role":"assistant","tool_calls":calls},"finish_reason":"tool_calls"}]}).to_string()
            };
            let mut s = rustgis_engine::Session::new(rustgis_engine::Project::default());
            let mut agent = crate::Agent::new(config("bedrock-mantle"), &s);
            let _ = agent.ask("list layers", &s);
            let step = agent.receive(agent.generation(), Ok(response(body.into_bytes())), &mut s);
            if args == "{}" {
                assert!(matches!(step, crate::Step::Send(_)));
            } else {
                assert_eq!(step, crate::Step::Done);
                assert!(!agent.transcript.iter().any(|e| matches!(e, crate::Entry::Tool { .. })));
                assert!(matches!(agent.transcript.last(), Some(crate::Entry::Error(_))));
            }
        }
    }
}

#[test]
fn mantle_empty_first_fragment_is_not_the_end_of_the_arguments() {
    let first = json!({"index":0,"id":"call","function":{"name":"list_layers","arguments":""}});
    let last = json!({"index":0,"function":{"arguments":"{}"}});
    let chunk = |call: Value| {
        let data = json!({"choices":[{"delta":{"tool_calls":[call]}}]});
        format!("data: {data}\n\n")
    };
    let end = json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}]});
    let body = format!("{}{}data: {end}\n\ndata: [DONE]\n\n", chunk(first), chunk(last));
    let reply = parse_reply(crate::Api::Mantle, &response(body.into_bytes())).unwrap();
    assert_eq!(reply.calls[0].args, json!({}));
}

#[test]
fn converse_rejects_replays_and_keeps_interleaved_calls_in_index_order() {
    let tool = |id: &str| json!({"toolUseId":id,"name":"list_layers"});
    let start = |i: u32, id: &str| frame("contentBlockStart", json!({"contentBlockIndex":i,"start":{"toolUse":tool(id)}}));
    let end = |i: u32| frame("contentBlockStop", json!({"contentBlockIndex":i}));
    let stop = frame("messageStop", json!({"stopReason":"tool_use"}));
    let call = json!({"toolUse":{"toolUseId":"same","name":"list_layers","input":{}}});
    let full = json!({"output":{"message":{"content":[call,call]}},"stopReason":"tool_use"});
    assert!(reply::completion(full.to_string().as_bytes()).is_err());
    for (i, id) in [(0, "other"), (1, "same")] {
        let stream = [start(0, "same"), end(0), start(i, id), end(i), stop.clone()].concat();
        assert!(reply::stream(stream.as_slice(), |_| {}).is_err());
    }
    let stream = [start(0, "first"), start(1, "second"), end(1), end(0), stop].concat();
    let body = reply::stream(stream.as_slice(), |_| {}).unwrap();
    let parsed = parse_reply(crate::Api::Converse, &response(body)).unwrap();
    assert_eq!(parsed.calls.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["first", "second"]);
}

#[test]
fn runtime_catalog_joins_active_profiles_and_keeps_manual_entry() {
    let mut cfg = config("bedrock");
    let req = provider::models_request(&cfg);
    let model = |id: &str, kind: &str, status: &str, input: &str| {
        json!({"modelId":id,"inputModalities":[input],"outputModalities":["TEXT"],
        "modelLifecycle":{"status":status},"inferenceTypesSupported":[kind]})
    };
    let foundation = response(
        json!({"modelSummaries":[model("direct","ON_DEMAND","ACTIVE","TEXT"),
        model("profile","INFERENCE_PROFILE","ACTIVE","TEXT"),model("old","ON_DEMAND","LEGACY","TEXT"),
        model("audio","ON_DEMAND","ACTIVE","AUDIO")]})
        .to_string()
        .into_bytes(),
    );
    let profile = |id: &str, base: &str, status: &str| {
        json!({"inferenceProfileId":id,"status":status,
        "models":[{"modelArn":format!("arn:aws:bedrock:us-west-2::foundation-model/{base}")}]})
    };
    let mut pages = 0;
    let result = catalog::merge(&req, foundation.clone(), |page| {
        pages += 1;
        assert_eq!(page.headers, req.headers);
        let url = "https://bedrock.us-east-1.amazonaws.com/inference-profiles?maxResults=1000";
        let body = if pages == 1 {
            assert_eq!(page.url, url);
            let first = [profile("us.profile", "profile", "ACTIVE"), profile("us.old", "old", "ACTIVE")];
            json!({"inferenceProfileSummaries": first, "nextToken": "a+b/="})
        } else {
            assert_eq!(page.url, format!("{url}&nextToken=a%2Bb%2F%3D"));
            let second = [
                profile("us.profile", "profile", "ACTIVE"),
                profile("global.profile", "profile", "ACTIVE"),
                profile("gone", "profile", "INACTIVE"),
            ];
            json!({"inferenceProfileSummaries": second})
        };
        Ok(response(body.to_string().into_bytes()))
    })
    .unwrap();
    let (ids, notice) = provider::parse_models_with_notice(cfg.api(), &result).unwrap();
    assert!(notice.is_none());
    assert_eq!(ids, ["direct", "global.profile", "us.profile"]);
    cfg.model = ids[2].clone();
    assert!(chat_request(&cfg, "", &[], &[]).url.contains("/model/us.profile/converse"));

    for status in [400, 403, 429, 503] {
        let failed = catalog::merge(&req, foundation.clone(), |_| {
            Ok(crate::HttpResponse { status, headers: vec![("x-amzn-requestid".into(), "aws-id".into())], body: vec![] })
        })
        .unwrap();
        let (ids, notice) = provider::parse_models_with_notice(cfg.api(), &failed).unwrap();
        assert_eq!(ids, ["direct"]);
        let notice = notice.unwrap();
        assert!(notice.contains(&format!("HTTP {status}")) && notice.contains("aws-id"));
        assert!(cfg.missing().is_none());
    }
    let first = json!({"inferenceProfileSummaries":[profile("us.profile","profile","ACTIVE")],"nextToken":"more"});
    for failure in [Err(crate::Error::from("timeout")), Ok(response(b"malformed".to_vec())), Ok(response(first.to_string().into_bytes()))] {
        let mut pages = [Ok(response(first.to_string().into_bytes())), failure].into_iter();
        let partial = catalog::merge(&req, foundation.clone(), |_| pages.next().unwrap()).unwrap();
        let (ids, notice) = provider::parse_models_with_notice(cfg.api(), &partial).unwrap();
        assert_eq!(ids, ["direct", "us.profile"]);
        assert!(notice.is_some());
    }
}

#[test]
fn full_catalog_accepts_a_duplicate_without_warning() {
    let cfg = config("bedrock");
    let models: Vec<_> = (0..provider::MAX_MODELS)
        .map(|n| {
            json!({
                "modelId":format!("model-{n}"),"modelLifecycle":{"status":"ACTIVE"},"inputModalities":["TEXT"],
                "outputModalities":["TEXT"],"inferenceTypesSupported":["ON_DEMAND"]
            })
        })
        .collect();
    let foundation = response(json!({"modelSummaries":models}).to_string().into_bytes());
    for (id, partial) in [("model-1", false), ("new-model", true)] {
        let page = json!({"inferenceProfileSummaries":[{"status":"ACTIVE","inferenceProfileId":id,
            "models":[{"modelArn":"arn:aws:bedrock:us-east-1::foundation-model/model-1"}]}]});
        let merged =
            catalog::merge(&provider::models_request(&cfg), foundation.clone(), |_| Ok(response(page.to_string().into_bytes()))).unwrap();
        let (ids, notice) = provider::parse_models_with_notice(cfg.api(), &merged).unwrap();
        assert_eq!(ids.len(), provider::MAX_MODELS);
        assert_eq!(notice.is_some(), partial);
    }
}

#[test]
fn unique_tokens_cannot_keep_profile_discovery_running() {
    let cfg = config("bedrock");
    let foundation = response(json!({"modelSummaries":[]}).to_string().into_bytes());
    let mut count = 0;
    let partial = catalog::merge(&provider::models_request(&cfg), foundation, |_| {
        count += 1;
        assert!(count <= catalog::MAX_PAGES);
        let page = json!({"inferenceProfileSummaries":[], "nextToken":count.to_string()});
        Ok(response(page.to_string().into_bytes()))
    })
    .unwrap();
    assert_eq!(count, catalog::MAX_PAGES);
    assert!(provider::parse_models_with_notice(cfg.api(), &partial).unwrap().1.is_some());
}

#[test]
fn gpt_user_pictures_survive_without_unsupported_map_results() {
    let mut cfg = config("bedrock");
    let picture =
        crate::attach::Picture { name: "test.png".into(), data: vec![1], mime: "image/png", width: 1, height: 1, original: (1, 1) };
    let turns = [
        Turn::User("look".into(), vec![picture]),
        Turn::Assistant {
            text: String::new(),
            calls: vec![ToolCall { id: "map".into(), name: "view_map".into(), args: json!({}) }],
            native: None,
        },
        Turn::Results(vec![ToolResult {
            id: "map".into(),
            name: "view_map".into(),
            content: "map".into(),
            error: true,
            images: vec![provider::ToolImage { png: vec![2], width: 1, height: 1 }],
        }]),
    ];
    for (model, rich) in
        [("us.openai.gpt-5.4", false), ("us.amazon.nova-lite-v1:0", true), ("global.anthropic.claude-sonnet-4-5-v1:0", true)]
    {
        cfg.model = model.into();
        let req = chat_request(&cfg, "", &turns, &crate::tools::defs());
        let body: Value = serde_json::from_str(req.body.as_deref().unwrap()).unwrap();
        assert!(body["messages"][0]["content"][1]["image"].is_object());
        let result = &body["messages"][2]["content"][0]["toolResult"];
        assert_eq!(result["content"][1]["image"].is_object(), rich);
        assert_eq!(result.get("status").is_some(), rich);
        assert_eq!(body["toolConfig"]["tools"].as_array().unwrap().iter().any(|t| t["toolSpec"]["name"] == "view_map"), rich);
        if !rich {
            assert!(result["content"][0]["text"].as_str().unwrap().contains("failed"));
        }
    }
    // Mantle Chat sends the picture in a separate user message, never in the tool result.
    let mut mantle = config("bedrock-mantle");
    mantle.model = "openai.gpt-5.4".into();
    let req = chat_request(&mantle, "", &turns, &crate::tools::defs());
    let body: Value = serde_json::from_str(req.body.as_deref().unwrap()).unwrap();
    let messages = &body["messages"];
    assert_eq!(messages[3]["role"], "tool");
    assert_eq!(messages[3]["tool_call_id"], "map");
    assert_eq!(messages[3]["content"], "map");
    assert_eq!(messages[4]["role"], "user");
    assert_eq!(messages[4]["content"][1]["image_url"]["url"], "data:image/png;base64,Ag==");
}

#[test]
fn switching_to_text_tool_results_explains_captions_and_keeps_the_map() {
    let mut s = rustgis_engine::Session::new(rustgis_engine::Project::default());
    let mut a = crate::Agent::new(config("bedrock"), &s);
    let _ = a.ask("look at the map", &s);
    let tool = json!({"toolUse":{"toolUseId":"v","name":"view_map","input":{"width":64,"height":64}}});
    let answer = |block: Value, reason: &str| {
        let full = json!({"output":{"message":{"content":[block]}},"stopReason":reason});
        Ok(response(reply::completion(full.to_string().as_bytes()).unwrap()))
    };
    assert!(matches!(a.receive(a.generation(), answer(tool, "tool_use"), &mut s), crate::Step::Send(_)));
    assert_eq!(a.receive(a.generation(), answer(json!({"text":"OK"}), "end_turn"), &mut s), crate::Step::Done);
    a.config.model = "us.openai.gpt-5.4".into();
    let crate::Step::Send(req) = a.ask("now?", &s) else { panic!() };
    assert!(req.body.unwrap().contains("this model does not support tool images"));
    assert!(matches!(a.transcript.last(),Some(crate::Entry::Note(note)) if note.template.contains("captions")));
    assert!(crate::compact::has_tool_images(a.turns()));
}

#[test]
fn overflow_keeps_the_signed_run_and_offers_explicit_compaction() {
    let mut s = rustgis_engine::Session::new(rustgis_engine::Project::default());
    let mut a = crate::Agent::new(config("bedrock"), &s);
    let _ = a.ask("list layers", &s);
    let blocks = json!([
        {"reasoningContent":{"reasoningText":{"text":"private","signature":"opaque"}}},
        {"toolUse":{"toolUseId":"t","name":"list_layers","input":{}}}
    ]);
    let full = json!({"output":{"message":{"content":blocks}},"stopReason":"tool_use"});
    let body = reply::completion(full.to_string().as_bytes()).unwrap();
    assert!(matches!(a.receive(a.generation(), Ok(response(body)), &mut s), crate::Step::Send(_)));
    assert_eq!(a.receive(a.generation(), Err("input is too long".into()), &mut s), crate::Step::Done);
    assert!(matches!(a.transcript.last(), Some(crate::Entry::Error(e)) if e.detail.contains("Compact")));
    assert!(matches!(&a.turns()[1], Turn::Assistant {native: Some((crate::Api::Converse, replay)),..} if replay == &blocks));
    let crate::Step::Send(summary) = a.compact() else { panic!() };
    assert!(!summary.body.unwrap().contains("opaque"));
}

#[test]
fn reasoning_is_replayed_in_order_only_to_converse() {
    let tool = json!({"toolUseId":"t","name":"list_layers"});
    let blocks = json!([{"reasoningContent":{"reasoningText":{"text":"hidden","signature":"signature"}}},
        {"reasoningContent":{"redactedContent":"AQI="}},{"text":"Checking"},{"toolUse":{"toolUseId":"t","name":"list_layers","input":{}}}]);
    let full = json!({"output":{"message":{"content":blocks}},"stopReason":"tool_use"});
    let delta = |i: u32, r: Value| frame("contentBlockDelta", json!({"contentBlockIndex":i,"delta":{"reasoningContent":r}}));
    let end = |i: u32| frame("contentBlockStop", json!({"contentBlockIndex":i}));
    let stream = [
        delta(0, json!({"text":"hid"})),
        delta(0, json!({"text":"den"})),
        delta(0, json!({"signature":"signature"})),
        end(0),
        delta(1, json!({"redactedContent":"AQ=="})),
        delta(1, json!({"redactedContent":"Ag=="})),
        end(1),
        text_frame(2, "Checking"),
        end(2),
        frame("contentBlockStart", json!({"contentBlockIndex":3,"start":{"toolUse":tool}})),
        end(3),
        frame("messageStop", json!({"stopReason":"tool_use"})),
    ]
    .concat();
    let mut preview = StreamPreview::new(crate::Api::Converse);
    let body = reply::stream(stream.as_slice(), |bytes| {
        preview.feed(bytes);
    })
    .unwrap();
    assert_eq!(preview.text(), "Checking");
    assert_eq!(body, reply::completion(full.to_string().as_bytes()).unwrap());
    let mut s = rustgis_engine::Session::new(rustgis_engine::Project::default());
    let mut a = crate::Agent::new(config("bedrock"), &s);
    let _ = a.ask("list layers", &s);
    let crate::Step::Send(req) = a.receive(a.generation(), Ok(response(body)), &mut s) else { panic!() };
    let next: Value = serde_json::from_str(req.body.as_deref().unwrap()).unwrap();
    assert_eq!(next["messages"][1]["content"], blocks);
    assert_eq!(next["messages"][2]["content"][0]["toolResult"]["toolUseId"], "t");
    assert!(!crate::compact::as_text(a.turns(), 3).contains("hidden"));
    assert!(!chat_request(&config("bedrock-mantle"), "", a.turns(), &[]).body.unwrap().contains("signature"));
    let done = json!({"output":{"message":{"content":[{"text":"Done"}]}},"stopReason":"end_turn"});
    let completed = reply::completion(done.to_string().as_bytes()).unwrap();
    assert_eq!(a.receive(a.generation(), Ok(response(completed)), &mut s), crate::Step::Done);
    a.config.model = "another.model".into();
    assert_eq!(a.ask("next", &s), crate::Step::Done);
    assert!(matches!(a.transcript.last(), Some(crate::Entry::Error(e)) if e.detail.contains("Compact")));
    let crate::Step::Send(summary) = a.compact() else { panic!() };
    assert!(!summary.body.unwrap().contains("hidden"));
}

#[test]
fn missing_required_arguments_and_destination_changes_stop_execution() {
    let mut s = rustgis_engine::Session::new(rustgis_engine::Project::default());
    for switch in [false, true] {
        let mut a = crate::Agent::new(config("bedrock-mantle"), &s);
        let _ = a.ask("search", &s);
        if switch {
            let prior = json!({
                "choices":[{"message":{"tool_calls":[{"id":"prior","function":{"name":"list_layers","arguments":"{}"}}]},"finish_reason":"tool_calls"}],
                "usage":{"prompt_tokens":10,"completion_tokens":5}
            });
            assert!(matches!(a.receive(a.generation(), Ok(response(prior.to_string().into_bytes())), &mut s), crate::Step::Send(_)));
            assert!(!a.usage().unwrap().partial);
            a.config.model = "another.model".into();
        }
        let tools_before = a.transcript.iter().filter(|e| matches!(e, crate::Entry::Tool { .. })).count();
        let name = if switch { "list_layers" } else { "run_command" };
        let body = json!({"choices":[{"message":{"tool_calls":[{"id":"one","function":{"name":name,"arguments":"{}"}}]},"finish_reason":"tool_calls"}]});
        assert_eq!(a.receive(a.generation(), Ok(response(body.to_string().into_bytes())), &mut s), crate::Step::Done);
        assert!(matches!(a.transcript.last(), Some(crate::Entry::Error(_))));
        assert_eq!(a.transcript.iter().filter(|e| matches!(e, crate::Entry::Tool { .. })).count(), tools_before);
        if switch {
            assert!(a.usage().unwrap().partial);
        }
    }
}

#[test]
fn mantle_stream_keeps_populated_incomplete_calls_and_sparse_valid_calls() {
    let chunk = |calls: Value| format!("data: {}\n\n", json!({"choices":[{"delta":{"tool_calls":calls}}]}));
    let end = format!("data: {}\n\ndata: [DONE]\n\n", json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}]}));

    // A valid call plus an unnamed populated slot must reject the entire batch on SSE.
    for bad_args in ["{", "{}"] {
        let body = format!(
            "{}{}{end}",
            chunk(json!([{"index":0,"id":"c0","function":{"name":"list_layers","arguments":"{}"}}])),
            chunk(json!([{"index":1,"id":"c1","function":{"arguments":bad_args}}])),
        );
        let mut s = rustgis_engine::Session::new(rustgis_engine::Project::default());
        let mut a = crate::Agent::new(config("bedrock-mantle"), &s);
        let _ = a.ask("list layers", &s);
        assert_eq!(a.receive(a.generation(), Ok(response(body.into_bytes())), &mut s), crate::Step::Done);
        assert!(!a.transcript.iter().any(|e| matches!(e, crate::Entry::Tool { .. })));
        assert!(matches!(a.transcript.last(), Some(crate::Entry::Error(_))));
    }

    // Untouched sparse slots (e.g. index 0 absent) still allow a valid split-argument call at index 1.
    let sparse = format!(
        "{}{}{end}",
        chunk(json!([{"index":1,"id":"call","function":{"name":"list_layers","arguments":""}}])),
        chunk(json!([{"index":1,"function":{"arguments":"{}"}}])),
    );
    let reply = parse_reply(crate::Api::Mantle, &response(sparse.into_bytes())).unwrap();
    assert_eq!(reply.calls.len(), 1);
    assert_eq!(reply.calls[0].id, "call");
    assert_eq!(reply.calls[0].args, json!({}));
}

#[test]
fn mantle_stream_rejects_tool_call_indices_above_the_slot_cap() {
    let chunk = |calls: Value| format!("data: {}\n\n", json!({"choices":[{"delta":{"tool_calls":calls}}]}));
    let end = format!("data: {}\n\ndata: [DONE]\n\n", json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}]}));
    let call =
        |index: usize, id: &str, arguments: &str| json!({"index":index,"id":id,"function":{"name":"list_layers","arguments":arguments}});

    for calls in [json!([call(256, "c256", "{}")]), json!([call(256, "c256", "{"), call(300, "c300", "}")])] {
        let body = format!("{}{end}", chunk(calls));
        let error = parse_reply(crate::Api::Mantle, &response(body.into_bytes())).unwrap_err();
        assert_eq!(error.detail, "Invalid Bedrock Mantle stream event.");
    }

    // An index that isn't a JSON integer from 0 up fails too; `null` is no index, as without one.
    for index in [json!(-1), json!(1.5), json!(1.0), json!("0")] {
        let body = format!("{}{end}", chunk(json!([{"index":index,"id":"c","function":{"name":"list_layers","arguments":"{}"}}])));
        let error = parse_reply(crate::Api::Mantle, &response(body.into_bytes())).unwrap_err();
        assert_eq!(error.detail, "Invalid Bedrock Mantle stream event.");
    }
    let no_index = format!("{}{end}", chunk(json!([{"index":null,"id":"c","function":{"name":"list_layers","arguments":"{}"}}])));
    let reply = parse_reply(crate::Api::Mantle, &response(no_index.into_bytes())).unwrap();
    assert_eq!(reply.calls.len(), 1);
    assert_eq!(reply.calls[0].id, "c");

    let valid = format!("{}{end}", chunk(json!([call(255, "c255", "{}")])));
    let reply = parse_reply(crate::Api::Mantle, &response(valid.into_bytes())).unwrap();
    assert_eq!(reply.calls.len(), 1);
    assert_eq!(reply.calls[0].id, "c255");
    assert_eq!(reply.calls[0].args, json!({}));

    let clamped = format!("{}{}{end}", chunk(json!([call(256, "c256", "{")])), chunk(json!([call(300, "c300", "}")])));
    let reply = parse_reply(crate::Api::OpenAi, &response(clamped.into_bytes())).unwrap();
    assert_eq!(reply.calls.len(), 1);
    assert_eq!(reply.calls[0].id, "c300");
    assert_eq!(reply.calls[0].args, json!({}));

    let clamped_one = format!("{}{end}", chunk(json!([call(256, "c256", "{}")])));
    let reply = parse_reply(crate::Api::OpenAi, &response(clamped_one.into_bytes())).unwrap();
    assert_eq!(reply.calls.len(), 1);
    assert_eq!(reply.calls[0].id, "c256");
    assert_eq!(reply.calls[0].args, json!({}));
}

#[test]
fn mantle_stream_rejects_non_string_argument_deltas() {
    let chunk = |arguments: Value| {
        format!(
            "data: {}\n\n",
            json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call","function":{"name":"list_layers","arguments":arguments}}]}}]})
        )
    };
    let suffix = format!(
        "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{}"}}]}}]}),
        json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}]})
    );

    for arguments in [json!(42), Value::Null, json!({"part":"{}"})] {
        let body = format!("{}{suffix}", chunk(arguments));
        let error = parse_reply(crate::Api::Mantle, &response(body.clone().into_bytes())).unwrap_err();
        assert_eq!(error.detail, "Invalid Bedrock Mantle stream event.");

        let reply = parse_reply(crate::Api::OpenAi, &response(body.into_bytes())).unwrap();
        assert_eq!(reply.calls.len(), 1);
        assert_eq!(reply.calls[0].id, "call");
        assert_eq!(reply.calls[0].args, json!({}));
    }
}

#[test]
fn only_transient_exceptions_before_content_can_retry() {
    for (kind, retry) in [("throttlingException", true), ("serviceUnavailableException", true), ("validationException", false)] {
        let error = frame(kind, json!({"message":"test"}));
        for partial in [false, true] {
            let bytes = if partial { [text_frame(0, "a"), error.clone()].concat() } else { error.clone() };
            let e = reply::stream(bytes.as_slice(), |_| {}).unwrap_err();
            assert_eq!(e.status, Some(200));
            assert_eq!(e.code.as_deref(), Some(kind));
            assert_eq!(provider::retry_delay_for(&Err(e.clone()), &Err(e), 0).is_some(), retry && !partial);
        }
    }
    let mut r = response(vec![]);
    r.headers.push(("x-amzn-requestid".into(), "aws-id".into()));
    assert_eq!(r.request_id(), Some("aws-id"));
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
        _ => assert!(reply.text.to_uppercase().contains("OK") && !reply.text.contains("<reasoning>") && !reply.text.contains("<thinking>")),
    }
}
