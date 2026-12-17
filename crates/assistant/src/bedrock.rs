//! Native Amazon Bedrock presets. Mantle speaks Chat Completions directly.
//! Converse uses the same reply parser and preview after decoding on the HTTP worker.
use crate::provider::{Config, HttpRequest};
use rustgis_engine::render::rustgis_tiles::s3;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod reply;
mod request;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod sign;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

pub(crate) use request::converse;

pub(crate) const PRIVACY: &str = "Amazon Web Services (US) runs the models. Prompts and replies aren't used to train them. AWS may retain them for abuse checks depending on model and account settings.";
const SIGV4: &str = "AWS4-HMAC-SHA256";

pub(crate) fn selected(id: &str) -> bool {
    matches!(id, "bedrock" | "bedrock-mantle")
}

/// Match the entire host before attaching a key or looking up credentials.
/// The Runtime catalog is on the Bedrock control plane.
fn region<'a>(host: &'a str, service: &str) -> Option<&'a str> {
    let (prefix, suffix) = match service {
        "bedrock" => ("bedrock-runtime.", ".amazonaws.com"),
        "bedrock-mantle" => ("bedrock-mantle.", ".api.aws"),
        "catalog" => ("bedrock.", ".amazonaws.com"),
        _ => return None,
    };
    host.strip_prefix(prefix)?.strip_suffix(suffix).filter(|s| s3::valid_aws_region(s))
}

fn endpoint(cfg: &Config) -> Option<(&str, &str)> {
    let base = cfg.base_url.trim().trim_end_matches('/');
    let address = base.strip_prefix("https://")?;
    let host = if cfg.provider == "bedrock-mantle" {
        address.strip_suffix("/openai/v1").or_else(|| address.strip_suffix("/v1"))?
    } else {
        address
    };
    Some((base, region(host, &cfg.provider)?))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum IamMode {
    Static,
    Cli,
}

pub(crate) fn iam_mode() -> Option<IamMode> {
    match std::env::var("RUSTGIS_BEDROCK_USE_AWS_CREDENTIALS").as_deref() {
        Ok("true" | "1") => Some(IamMode::Static),
        Ok("cli") => Some(IamMode::Cli),
        _ => None,
    }
}

fn iam_enabled() -> bool {
    matches!(iam_mode(), Some(IamMode::Static | IamMode::Cli))
}

pub(crate) fn checked_endpoint(cfg: &Config, chat: bool) -> Result<(&str, &str), &'static str> {
    let target =
        endpoint(cfg).filter(|_| !cfg!(target_arch = "wasm32")).ok_or("Enter the regional AWS address for this Bedrock service.")?;
    if cfg.key.trim().is_empty() && !iam_enabled() {
        return Err("Enter a Bedrock API key or set RUSTGIS_BEDROCK_USE_AWS_CREDENTIALS=1.");
    }
    if chat && matches!(cfg.model.trim(), "" | "." | "..") {
        return Err("Enter a Bedrock model or inference profile ID.");
    }
    Ok(target)
}

pub(crate) fn streaming() -> bool {
    std::env::var("RUSTGIS_BEDROCK_STREAM").as_deref() != Ok("0")
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn is_converse(req: &HttpRequest) -> bool {
    req.method == "POST"
        && req.url.trim().strip_prefix("https://").and_then(|url| url.split_once("/model/")).is_some_and(|(host, path)| {
            region(host, "bedrock").is_some() && (path.ends_with("/converse") || path.ends_with("/converse-stream"))
        })
}

/// Model refresh can run while the address is being edited. Never return a
/// usable destination or credentials until the selected preset matches it.
pub(crate) fn request(cfg: &Config, body: Option<String>) -> HttpRequest {
    let method = if body.is_some() { "POST" } else { "GET" };
    let Ok((base, region)) = checked_endpoint(cfg, body.is_some()) else {
        return HttpRequest { method, url: String::new(), headers: vec![], body: None };
    };
    let runtime = cfg.provider == "bedrock";
    let origin = if runtime { base } else { base.strip_suffix("/openai/v1").or_else(|| base.strip_suffix("/v1")).unwrap_or(base) };
    let mut headers = Vec::new();
    let url = if body.is_none() {
        if runtime {
            format!("https://bedrock.{region}.amazonaws.com/foundation-models?byOutputModality=TEXT")
        } else {
            format!("{origin}/v1/models")
        }
    } else {
        headers.push(("Content-Type".into(), "application/json".into()));
        let stream = streaming();
        if stream {
            let accept = if runtime { "application/vnd.amazon.eventstream" } else { "text/event-stream" };
            headers.push(("Accept".into(), accept.into()));
        }
        let model = cfg.model.trim();
        if runtime {
            let action = if stream { "converse-stream" } else { "converse" };
            format!("{base}/model/{}/{action}", s3::encode(model, true))
        } else {
            // Hosted GPT and Gemma 4 models use /openai/v1; GPT-OSS uses /v1.
            let openai_path =
                model.strip_prefix("openai.gpt-").is_some_and(|s| matches!(s.split(['.', '-']).next(), Some("5" | "6" | "daybreak")))
                    || model.starts_with("google.gemma-4");
            let gpt_oss = model.starts_with("openai.gpt-oss");
            let root = if openai_path {
                format!("{origin}/openai/v1")
            } else if gpt_oss {
                format!("{origin}/v1")
            } else {
                base.to_owned()
            };
            format!("{root}/chat/completions")
        }
    };
    // Only the native worker replaces this scheme with a signature, on each attempt.
    let key = cfg.key.trim();
    headers.push(("Authorization".into(), if key.is_empty() { SIGV4.into() } else { format!("Bearer {key}") }));
    HttpRequest { method, url, headers, body }
}
