//! Model providers: building the HTTP request for a conversation and reading the reply, for the
//! wire formats the assistant speaks (Bedrock Converse, OpenAI Chat Completions, which OpenRouter, Ollama and
//! most local servers also speak; OpenAI Responses, which the ChatGPT sign-in uses; Anthropic
//! Messages; Gemini `generateContent`).
//!
//! Nothing here does I/O: a request is plain data ([`HttpRequest`]) that the desktop sends on a
//! thread and the browser sends with its `fetch`.

use crate::Error;
use crate::attach::Picture;
use rustgis_engine::data::secrets::{Secret, SecretError, SecretStore};
use serde_json::{Map, Value, json};

/// A wire format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Api {
    /// `POST {base}/chat/completions`.
    OpenAi,
    /// Bedrock Runtime. Only Converse can replay its signed content blocks.
    Converse,
    /// Bedrock Mantle Chat Completions, with strict function arguments.
    Mantle,
    /// `POST {base}/responses` (streamed): the OpenAI Responses API, as a ChatGPT plan's sign-in uses it.
    Responses,
    /// `POST {base}/v1/messages`.
    Anthropic,
    /// `POST {base}/models/{model}:generateContent`.
    Gemini,
}

/// A provider the settings offer, with its defaults.
pub struct Preset {
    pub id: &'static str,
    /// Who operates the service and the privacy considerations for its default account.
    pub description: &'static str,
    pub label: &'static str,
    pub api: Api,
    pub base_url: &'static str,
    pub model: &'static str,
    /// Environment variables an API key is read from (desktop and command line), in order.
    pub key_env: &'static [&'static str],
    /// An environment variable that overrides the base URL.
    pub url_env: &'static str,
    /// Whether it works without a key.
    pub keyless: bool,
    /// Where to get a key.
    pub key_url: &'static str,
    /// Signs in with an account (see [`crate::chatgpt`]) instead of taking a key: the key is the
    /// account's access token, kept by the sign-in, never typed or saved with the preferences.
    pub login: bool,
}

pub const PRESETS: &[Preset] = &[
    Preset {
        id: "anthropic",
        description: "Anthropic's own API, from the makers of Claude. API requests aren't used for training; content may be kept for safety checks, with exceptions to the standard 30-day deletion period.",
        label: "Anthropic",
        api: Api::Anthropic,
        base_url: "https://api.anthropic.com",
        model: "claude-opus-5-5",
        key_env: &["ANTHROPIC_API_KEY"],
        url_env: "",
        keyless: false,
        key_url: "https://console.anthropic.com/settings/keys",
        login: false,
    },
    Preset {
        id: "openai",
        description: "OpenAI's own API, from the makers of GPT. API requests aren't used for training by default; abuse monitoring logs may be kept up to 30 days, with legal and safety exceptions.",
        label: "OpenAI",
        api: Api::OpenAi,
        base_url: "https://api.openai.com/v1",
        model: "gpt-5.5",
        key_env: &["OPENAI_API_KEY"],
        url_env: "",
        keyless: false,
        key_url: "https://platform.openai.com/api-keys",
        login: false,
    },
    Preset {
        id: "chatgpt",
        description: "OpenAI's models, billed to your ChatGPT plan. On a personal plan, ChatGPT's \"Improve the model\" setting decides whether requests are used for training; Business, Enterprise and Edu plans aren't trained on by default.",
        label: "ChatGPT (sign in)",
        api: Api::Responses,
        base_url: crate::chatgpt::API,
        // OpenAI's example model; the automatically loaded account catalog says
        // which it may use.
        model: "gpt-6.1-sol",
        key_env: &[],
        url_env: "",
        keyless: false,
        key_url: crate::chatgpt::USAGE_URL,
        login: true,
    },
    Preset {
        id: "gemini",
        description: "Google's own API. With a free key, Google may use requests to improve its products and people may read them; a Cloud project with billing turns that off. In the EEA, Switzerland and the UK, paid-service data terms also cover free use.",
        label: "Google Gemini",
        api: Api::Gemini,
        base_url: "https://generativelanguage.googleapis.com/v1beta",
        model: "gemini-3.8-flash",
        key_env: &["GEMINI_API_KEY", "GOOGLE_API_KEY"],
        url_env: "",
        keyless: false,
        key_url: "https://aistudio.google.com/apikey",
        login: false,
    },
    Preset {
        id: "openrouter",
        description: "A US gateway to hundreds of models. OpenRouter doesn't keep request content by default. With Private routing on (the default), RustGIS asks it to skip endpoints that may train on requests.",
        label: "OpenRouter",
        api: Api::OpenAi,
        base_url: "https://openrouter.ai/api/v1",
        model: "openrouter/auto",
        key_env: &["OPENROUTER_API_KEY"],
        url_env: "",
        keyless: false,
        key_url: "https://openrouter.ai/keys",
        login: false,
    },
    Preset {
        id: "ollama",
        description: "Models you run with Ollama on this computer or a server of your own. Requests go to the server at the chosen address; its models and configuration determine any onward use.",
        label: "Ollama (local)",
        api: Api::OpenAi,
        base_url: "http://localhost:11434/v1",
        model: "qwen3",
        key_env: &[],
        url_env: "OLLAMA_BASE_URL",
        keyless: true,
        key_url: "https://ollama.com/download",
        login: false,
    },
    Preset {
        id: "custom",
        description: "Any service or local server that speaks OpenAI's API. What happens to requests is up to the service at the chosen address.",
        label: "OpenAI-compatible",
        api: Api::OpenAi,
        base_url: "http://localhost:1234/v1",
        model: "",
        key_env: &["OPENAI_COMPATIBLE_API_KEY"],
        url_env: "OPENAI_COMPATIBLE_BASE_URL",
        keyless: true,
        key_url: "",
        login: false,
    },
    Preset {
        id: "requesty",
        description: "A UK gateway to hundreds of models, which can move to another service when one fails. It logs requests up to 30 days by default; you can turn that off for each key. Some upstreams train on requests on paid plans too; Requesty may also train on free-plan requests.",
        label: "Requesty",
        api: Api::OpenAi,
        base_url: "https://router.requesty.ai/v1",
        model: "anthropic/claude-sonnet-5-5",
        key_env: &["REQUESTY_API_KEY"],
        url_env: "",
        keyless: false,
        key_url: "https://app.requesty.ai/api-keys",
        login: false,
    },
    Preset {
        id: "trustedrouter",
        description: "A US gateway to models from many services, run on servers whose software can be checked independently. The gateway doesn't keep request content; each service behind it follows its own policy and may keep or train on requests.",
        label: "TrustedRouter",
        api: Api::OpenAi,
        base_url: "https://api.trustedrouter.com/v1",
        model: "trustedrouter/auto",
        key_env: &["TRUSTEDROUTER_API_KEY"],
        url_env: "",
        keyless: false,
        key_url: "https://trustedrouter.com",
        login: false,
    },
    Preset {
        id: "opper",
        description: "A Swedish gateway to hundreds of models, built for keeping data in the EU. It doesn't store request content by default, but a model name without a route prefix may run outside the EU.",
        label: "Opper",
        api: Api::OpenAi,
        base_url: "https://api.opper.ai/v3/compat",
        model: "claude-sonnet-5-5",
        key_env: &["OPPER_API_KEY"],
        url_env: "",
        keyless: false,
        key_url: "https://platform.opper.ai",
        login: false,
    },
    Preset {
        id: "mistral",
        description: "Mistral AI's own API, from France. Paid API requests aren't used for training by default; on a free account, turn training off under Privacy in the admin panel. Labs and Preview models may train regardless of that setting.",
        label: "Mistral",
        api: Api::OpenAi,
        base_url: "https://api.mistral.ai/v1",
        // Small 4 is generally available; Large 4 is a preview with different training terms.
        model: "mistral-small-2603",
        key_env: &["MISTRAL_API_KEY"],
        url_env: "",
        keyless: false,
        key_url: "https://console.mistral.ai/api-keys",
        login: false,
    },
    Preset {
        id: "ollama-cloud",
        description: "Open models that Ollama runs in its cloud, mainly in the United States and at times in Europe. Ollama says it doesn't store or log prompts and responses and doesn't train on them; it keeps usage metadata.",
        label: "Ollama Cloud",
        api: Api::OpenAi,
        base_url: "https://ollama.com/v1",
        // In the cloud catalog with tools; direct requests use the catalog's names, without `-cloud`.
        model: "gpt-oss:120b",
        key_env: &["OLLAMA_API_KEY"],
        url_env: "",
        keyless: false,
        key_url: "https://ollama.com/settings/keys",
        login: false,
    },
    Preset {
        id: "bedrock",
        description: crate::bedrock::PRIVACY,
        label: "Amazon Bedrock Runtime",
        api: Api::Converse,
        base_url: "https://bedrock-runtime.us-east-1.amazonaws.com",
        model: "us.amazon.nova-lite-v1:0",
        key_env: &["AWS_BEARER_TOKEN_BEDROCK"],
        url_env: "RUSTGIS_BEDROCK_URL",
        keyless: false,
        key_url: "https://console.aws.amazon.com/bedrock/home#/api-keys",
        login: false,
    },
    Preset {
        id: "bedrock-mantle",
        description: crate::bedrock::PRIVACY,
        label: "Amazon Bedrock Mantle",
        api: Api::Mantle,
        base_url: "https://bedrock-mantle.us-east-1.api.aws/v1",
        model: "openai.gpt-oss-20b",
        key_env: &["AWS_BEARER_TOKEN_BEDROCK"],
        url_env: "RUSTGIS_BEDROCK_MANTLE_URL",
        keyless: false,
        key_url: "https://console.aws.amazon.com/bedrock/home#/api-keys",
        login: false,
    },
];

/// The preset with this id.
pub fn preset(id: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.id == id)
}

/// Which model to call, where and with what key.
#[derive(Clone, PartialEq)]
pub struct Config {
    /// A [`Preset`] id.
    pub provider: String,
    pub base_url: String,
    pub model: String,
    /// The API key, or the access token of a signed-in account.
    pub key: String,
    /// The signed-in ChatGPT account (its id token's subject); empty for other providers.
    pub account: String,
    /// The selected registration, including when signed out.
    pub client_id: String,
    /// The sign-in session of a signed-in account.
    pub session: String,
    /// Whether the catalog offers reasoning for the selected model (`Some(false)` also turns it off
    /// for a Chat Completions model that refused it alongside tools: see [`refuses_reasoning_with_tools`]).
    pub reasoning: Option<bool>,
    /// How hard the model thinks, as the ChatGPT catalog names it; empty for [`DEFAULT_EFFORT`].
    pub effort: String,
    /// The efforts the catalog offers for the selected model; empty when it doesn't say.
    pub efforts: Vec<String>,
    /// OpenRouter routing excludes endpoints that collect request data by default.
    pub openrouter_private: bool,
    /// Requested tool output token estimate (default 10,000); the 24,000-token hard limit still applies.
    pub tool_output_token_limit: usize,
    /// When a run pauses to ask whether to go on ([`Config::pause_after`]).
    pub pause: Pause,
}

/// The steps (replies that call tools) after which a run pauses when each request is billed.
pub const METERED_STEPS: u32 = 50;

/// The environment variable that sets when runs pause.
pub const PAUSE_ENV: &str = "RUSTGIS_ASSISTANT_PAUSE_AFTER";

/// The most steps a pause may be set to.
pub const MAX_PAUSE: u32 = 10_000;

/// When a run pauses to ask whether to go on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pause {
    /// After [`METERED_STEPS`] where requests are billed, never on a plan or a local model.
    #[default]
    ByBilling,
    Never,
    /// After this many steps.
    After(u32),
}

impl Pause {
    /// The choice as the preferences keep it, and as `RUSTGIS_ASSISTANT_PAUSE_AFTER` gives it: a
    /// number of steps, `off` or `default`. Anything else is the default too.
    pub fn from_pref(text: Option<&str>) -> Pause {
        match text.map(str::trim) {
            Some("off") => Pause::Never,
            Some(n) => n.parse().ok().filter(|n| (1..=MAX_PAUSE).contains(n)).map_or(Pause::ByBilling, Pause::After),
            None => Pause::ByBilling,
        }
    }

    /// Whether `text` is a choice [`Pause::from_pref`] reads, not one it falls back from.
    pub fn understood(text: &str) -> bool {
        matches!(text.trim(), "off" | "default") || Pause::from_pref(Some(text)) != Pause::ByBilling
    }

    /// The choice in the form the preferences keep.
    pub fn to_pref(self) -> String {
        match self {
            // Not empty: an empty preference counts as unset, so the environment's would win.
            Pause::ByBilling => "default".into(),
            Pause::Never => "off".into(),
            Pause::After(n) => n.to_string(),
        }
    }
}

/// The reasoning effort on a ChatGPT plan unless another is chosen.
pub const DEFAULT_EFFORT: &str = "medium";

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config").field("provider", &self.provider).field("model", &self.model).finish_non_exhaustive()
    }
}

impl Config {
    /// The effort requests ask for: the one chosen where the model takes it, else the default, else
    /// the first it takes.
    pub fn effort_sent(&self) -> &str {
        // A catalog that doesn't say takes the default alone: another might be refused.
        let takes = |e: &str| (self.efforts.is_empty() && e == DEFAULT_EFFORT) || self.efforts.iter().any(|x| x == e);
        match self.effort.trim() {
            chosen if takes(chosen) => chosen,
            _ if takes(DEFAULT_EFFORT) => DEFAULT_EFFORT,
            _ => self.efforts.first().map_or(DEFAULT_EFFORT, String::as_str),
        }
    }

    /// Whether an effort was asked for that isn't sent, because the model doesn't list it.
    pub fn effort_dropped(&self) -> bool {
        self.login() && self.reasoning != Some(false) && !self.effort.trim().is_empty() && self.effort.trim() != self.effort_sent()
    }

    /// The preset's defaults, with a key and base URL from the environment where set. A sign-in
    /// provider's account is not read here: its tokens are in the system keychain, which may block
    /// (`chatgpt::load_any`, then [`Config::sign_in`]).
    pub fn from_env(provider: &str) -> Config {
        let p = preset(provider).unwrap_or(&PRESETS[0]);
        let env = |name: &str| std::env::var(name).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let key = p.key_env.iter().find_map(|k| env(k)).unwrap_or_default();
        let mut base_url = if p.url_env.is_empty() { None } else { env(p.url_env) }.unwrap_or_else(|| p.base_url.to_string());
        if crate::bedrock::selected(p.id)
            && env(p.url_env).is_none()
            && let Some(region) = env("AWS_REGION").or_else(|| env("AWS_DEFAULT_REGION"))
        {
            base_url = p.base_url.replace("us-east-1", &region);
        }
        // `OLLAMA_BASE_URL` names the server, not its OpenAI-compatible API.
        if p.id == "ollama" && !base_url.trim_end_matches('/').ends_with("/v1") {
            base_url = format!("{}/v1", base_url.trim_end_matches('/'));
        }
        Config {
            provider: p.id.to_string(),
            base_url,
            model: p.model.to_string(),
            key,
            account: String::new(),
            client_id: String::new(),
            session: String::new(),
            reasoning: None,
            effort: env("RUSTGIS_ASSISTANT_EFFORT").unwrap_or_default(),
            efforts: Vec::new(),
            openrouter_private: env("RUSTGIS_OPENROUTER_DATA_COLLECTION").as_deref() != Some("allow"),
            tool_output_token_limit: env("RUSTGIS_ASSISTANT_TOOL_OUTPUT_TOKEN_LIMIT")
                .and_then(|s| s.parse().ok())
                .filter(|n| *n > 0)
                .unwrap_or(crate::tools::DEFAULT_OUTPUT_TOKENS),
            pause: Pause::from_pref(env(PAUSE_ENV).as_deref()),
        }
    }

    /// Whether each request is billed: not those on a ChatGPT plan, nor to a server on this
    /// computer or its network.
    pub fn metered(&self) -> bool {
        !self.login() && !local_url(&self.base_url)
    }

    /// The steps after which a run pauses to ask whether to go on; `None` for never.
    pub fn pause_after(&self) -> Option<u32> {
        match self.pause {
            Pause::ByBilling => self.metered().then_some(METERED_STEPS),
            Pause::Never => None,
            Pause::After(n) => Some(n.max(1)),
        }
    }

    /// Uses a signed-in account. The key only says that it is signed in, never a token:
    /// `chatgpt::send` puts the current access token on each request.
    pub fn sign_in(&mut self, c: &crate::chatgpt::Credentials) {
        self.key = if c.plan_allowed() && c.signed_in() { crate::chatgpt::SIGNED_IN.to_string() } else { String::new() };
        self.client_id = c.client_id.clone();
        self.account = c.subject.clone();
        self.session = c.session.clone();
    }

    /// The ChatGPT registration this configuration's requests are for.
    pub fn binding(&self) -> crate::chatgpt::Binding {
        crate::chatgpt::Binding { client_id: self.client_id.clone(), subject: self.account.clone(), session: self.session.clone() }
    }

    /// The provider wire format.
    pub fn api(&self) -> Api {
        preset(&self.provider).map_or(Api::OpenAi, |p| p.api)
    }

    /// Whether the provider signs in with an account rather than a key.
    pub fn login(&self) -> bool {
        preset(&self.provider).is_some_and(|p| p.login)
    }

    /// Bedrock model discovery needs a trusted address and credentials even
    /// while the user is still choosing a model.
    pub fn models_missing(&self) -> Option<&'static str> {
        if crate::bedrock::selected(&self.provider) { crate::bedrock::checked_endpoint(self, false).err() } else { None }
    }

    /// Why this configuration can't be used yet, if it can't.
    pub fn missing(&self) -> Option<&'static str> {
        let keyless = preset(&self.provider).is_some_and(|p| p.keyless);
        if self.model.trim().is_empty() {
            Some("Choose a model.")
        } else if self.base_url.trim().is_empty() {
            Some("Enter the provider's address.")
        } else if self.key.trim().is_empty() && self.login() {
            Some("Sign in with your ChatGPT account.")
        } else if crate::bedrock::selected(&self.provider) {
            crate::bedrock::checked_endpoint(self, true).err()
        } else if self.key.trim().is_empty() && !keyless {
            Some("Enter an API key.")
        } else {
            None
        }
    }

    fn base(&self) -> &str {
        self.base_url.trim().trim_end_matches('/')
    }
}

/// OpenRouter-only routing preference; missing values keep the privacy filter enabled.
pub const OPENROUTER_PRIVATE_PREF: &str = "assistant_openrouter_private";

/// The desktop preference naming the provider it uses (`prefs.json`).
pub const PROVIDER_PREF: &str = "assistant_provider";

/// The desktop preference that is "on" when it keeps API keys in the system keychain.
pub const REMEMBER_KEY_PREF: &str = "assistant_remember_key";

/// The desktop preference holding a provider's address, when it isn't the default.
pub fn url_pref(provider: &str) -> String {
    format!("assistant_url_{provider}")
}

/// The value [`REMEMBER_KEY_PREF`] is saved with.
pub fn remember_key_value(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}

/// Whether a saved [`REMEMBER_KEY_PREF`] value asks to keep keys in the keychain.
pub fn remembers_keys(value: Option<&str>) -> bool {
    value == Some("on")
}

/// The provider the desktop app chose (its [`PROVIDER_PREF`]), when it is one that exists.
pub fn saved_provider(prefs: &Map<String, Value>) -> Option<&'static str> {
    prefs.get(PROVIDER_PREF).and_then(Value::as_str).and_then(preset).map(|p| p.id)
}

/// The first key-using provider whose API key `config` finds (the environment's, for
/// `Config::from_env`). A sign-in is chosen, not assumed, and so is Ollama Cloud: its
/// `OLLAMA_API_KEY` is often set where only a local Ollama server runs, and alone it must not send
/// requests to ollama.com instead. Likewise, a Bedrock key shared by two
/// services never chooses either of them on its own.
pub fn first_keyed(config: impl Fn(&str) -> Config) -> Option<&'static str> {
    PRESETS
        .iter()
        .find(|p| !p.login && p.id != "ollama-cloud" && !crate::bedrock::selected(p.id) && !config(p.id).key.is_empty())
        .map(|p| p.id)
}

/// Whether the web app can use the provider: a sign-in needs a server on this computer,
/// ollama.com refuses requests from web pages (its CORS preflight), and the native Bedrock
/// transport is unavailable here.
pub fn works_in_browser(p: &Preset) -> bool {
    !p.login && p.id != "ollama-cloud" && !crate::bedrock::selected(p.id)
}

/// Whether a saved or environment choice of provider can be used: one that exists and, in the web
/// app (`web`), [`works_in_browser`]. A choice that can't falls back to the default.
pub fn usable_choice(id: &str, web: bool) -> bool {
    preset(id).is_some_and(|p| !web || works_in_browser(p))
}

/// The provider a command-line run uses: the explicit choice, then the environment's choice, then
/// the first provider with an environment key, then (only when `saved` has the desktop's
/// preferences) the one the desktop app uses, else `ollama`. Environment credentials win over the
/// desktop's saved choice, as every environment setting wins over a saved one.
pub fn choose(explicit: Option<&str>, environment: Option<&str>, keyed: Option<&str>, saved: Option<&Map<String, Value>>) -> String {
    explicit.or(environment).or(keyed).or_else(|| saved.and_then(saved_provider)).unwrap_or("ollama").to_string()
}

/// The keychain account of a provider's API key (the desktop's Remember).
pub fn key_account(provider: &str) -> String {
    format!("assistant/{provider}")
}

/// Reads the desktop's remembered API key only for its provider and address, when no key was
/// supplied by the environment. Sign-in providers never use API-key accounts.
pub fn saved_key(cfg: &Config, prefs: &Map<String, Value>, store: &dyn SecretStore) -> Result<Option<Secret>, SecretError> {
    if cfg.login() || !cfg.key.is_empty() || !remembers_keys(prefs.get(REMEMBER_KEY_PREF).and_then(Value::as_str)) {
        return Ok(None);
    }
    let desktop = prefs
        .get(&url_pref(&cfg.provider))
        .and_then(Value::as_str)
        .filter(|url| !url.trim().is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| Config::from_env(&cfg.provider).base_url);
    if desktop.trim().trim_end_matches('/') != cfg.base_url.trim().trim_end_matches('/') {
        return Ok(None);
    }
    store.load(&key_account(&cfg.provider)).map(|key| key.filter(|key| !key.expose().trim().is_empty()))
}

/// An HTTP request to make.
#[derive(Clone, PartialEq)]
pub struct HttpRequest {
    /// The HTTP method.
    pub method: &'static str,
    /// The destination; may contain secrets.
    pub url: String,
    /// Request headers; may contain credentials.
    pub headers: Vec<(String, String)>,
    /// The request payload; never logged by Debug.
    pub body: Option<String>,
}

/// The response headers the assistant reads and keeps: retry hints and request ids. No others
/// are stored (cookies and the like never are).
pub const KEPT_HEADERS: [&str; 7] =
    ["retry-after", "retry-after-ms", "x-request-id", "openai-request-id", "x-oai-request-id", "request-id", "x-amzn-requestid"];

/// What came back.
#[derive(Clone, PartialEq)]
pub struct HttpResponse {
    /// The HTTP status.
    pub status: u16,
    /// The response payload; may contain credentials.
    pub body: Vec<u8>,
    /// The response headers in [`KEPT_HEADERS`] (names in lower case).
    pub headers: Vec<(String, String)>,
}

impl HttpResponse {
    /// A header's value (`name` in lower case).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    /// The provider's id for this request, for support requests.
    pub fn request_id(&self) -> Option<&str> {
        ["x-request-id", "openai-request-id", "x-oai-request-id", "request-id", "x-amzn-requestid"].into_iter().find_map(|h| self.header(h))
    }
}

impl std::fmt::Debug for HttpRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpRequest").field("method", &self.method).finish_non_exhaustive()
    }
}

impl std::fmt::Debug for HttpResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpResponse").field("status", &self.status).field("request_id", &self.request_id()).finish_non_exhaustive()
    }
}

/// How long to wait before sending a failed request again, if it is worth retrying: rate limits
/// and overloaded or failing servers (429, 408, 5xx, 529) and connections that failed, never a
/// usage limit or an exhausted quota (those wait for the user). The server's `retry-after` is
/// honoured up to two minutes; otherwise 2, 4, 8… seconds after `attempt` earlier retries.
pub fn retry_delay(resp: &Result<HttpResponse, crate::Error>, attempt: u32) -> Option<core::time::Duration> {
    use core::time::Duration;
    let backoff = Duration::from_secs(2u64.saturating_pow(attempt.saturating_add(1)).min(30));
    let r = match resp {
        Ok(r) => r,
        // The diagnostic text is independent of transport classification.
        Err(e) => {
            let transient = e.shape == "bedrock_stream_start"
                && matches!(e.code.as_deref(), Some("throttlingException" | "serviceUnavailableException" | "internalServerException"));
            return (transient || e.transport == Some(crate::error::TransportFailure::Connection)).then_some(backoff);
        }
    };
    if !matches!(r.status, 408 | 429 | 500 | 502 | 503 | 504 | 529) {
        return None;
    }
    let body: Value = serde_json::from_slice(&r.body).unwrap_or(Value::Null);
    let code = body.pointer("/error/code").or_else(|| body.pointer("/error/type")).and_then(Value::as_str).unwrap_or("");
    if matches!(
        code,
        "insufficient_quota"
            | "billing_hard_limit_reached"
            | "subscription_sharing_usage_limit_exceeded"
            | "subscription_sharing_user_not_eligible"
            | "usage_limit_reached"
    ) {
        return None;
    }
    // Seconds past the cap mean "not soon": no retry. Converted only once known to fit, so a
    // hostile value (1e30) can't overflow a Duration.
    let cap = Duration::from_secs(120);
    let seconds = |s: f64| if s > cap.as_secs_f64() { cap + Duration::from_secs(1) } else { Duration::from_secs_f64(s) };
    let told = r.header("retry-after-ms").and_then(|v| v.trim().parse::<u64>().ok()).map(Duration::from_millis).or_else(|| {
        let v = r.header("retry-after")?.trim();
        match v.parse::<f64>() {
            Ok(s) if s.is_finite() && s >= 0.0 => Some(seconds(s)),
            Ok(_) => None,
            // An HTTP date (`Wed, 21 Oct 2015 07:28:00 GMT`): the wait until then.
            Err(_) => http_date_wait(v).map(seconds),
        }
    });
    match told {
        Some(d) if d > cap => None,
        Some(d) => Some(d),
        None => Some(backoff),
    }
}

/// HTTP-200 streams can report overload too. No tools from this failed response have run;
/// discard the response and its preview before replaying the same request. Unknown interruptions
/// and quota/authentication errors are deliberately not replayed.
pub fn retry_delay_for(
    resp: &Result<HttpResponse, crate::Error>,
    parsed: &Result<Reply, crate::Error>,
    attempt: u32,
) -> Option<core::time::Duration> {
    if let Some(delay) = retry_delay(resp, attempt) {
        return Some(delay);
    }
    let r = resp.as_ref().ok().filter(|r| (200..300).contains(&r.status))?;
    let error = match parsed {
        Err(e) => e,
        Ok(reply) => reply.failure.as_ref()?,
    };
    if !matches!(error.code.as_deref(), Some("overloaded_error" | "rate_limit_error" | "rate_limit_exceeded" | "server_error")) {
        return None;
    }
    retry_delay(&Ok(HttpResponse { status: 503, body: Vec::new(), headers: r.headers.clone() }), attempt)
}

/// Seconds from now until an HTTP date (IMF-fixdate, `Wed, 21 Oct 2015 07:28:00 GMT`), 0 when it
/// has passed. In the browser, which has no clock here, a date counts as "not soon".
fn http_date_wait(v: &str) -> Option<f64> {
    Some(date_delay(rustgis_engine::data::date::http_date(v)?, now_unix()))
}

fn date_delay(at: i64, now: Option<i64>) -> f64 {
    // A valid server date cannot safely become a short retry when no clock is available.
    now.map_or(f64::INFINITY, |now| at.saturating_sub(now).max(0) as f64)
}

/// Seconds since 1970 now, where there is a clock to read (not in the browser).
fn now_unix() -> Option<i64> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok().and_then(|d| i64::try_from(d.as_secs()).ok())
    }
    #[cfg(target_arch = "wasm32")]
    {
        None
    }
}

/// The largest reply read.
pub const MAX_RESPONSE: usize = 8 << 20;

/// The largest streamed reply read (an event stream repeats the reply in its deltas and, for a
/// ChatGPT plan, carries the encrypted reasoning too).
pub const MAX_STREAM: usize = 64 << 20;

/// The largest reply to read for `req`: [`MAX_STREAM`] when it asks for an event stream.
pub fn reply_limit(req: &HttpRequest) -> usize {
    let stream = req.headers.iter().any(|(k, v)| {
        k.eq_ignore_ascii_case("accept") && (v.contains("text/event-stream") || v.contains("application/vnd.amazon.eventstream"))
    });
    if stream { MAX_STREAM } else { MAX_RESPONSE }
}

/// Whether the assistant may send a request (with an API key) to `url`: HTTPS anywhere, plain
/// HTTP only to this computer or the local network (Ollama, LM Studio).
pub fn allowed_url(url: &str) -> bool {
    let url = url.trim();
    let (https, rest) = match (url.strip_prefix("https://"), url.strip_prefix("http://")) {
        (Some(r), _) => (true, r),
        (None, Some(r)) => (false, r),
        _ => return false,
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    // No credentials in the address (they would be echoed in errors), and
    // `http://localhost@evil.example` is not local.
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    https || local_authority(authority)
}

/// Whether `url` is a server on this computer or the local network.
fn local_url(url: &str) -> bool {
    let url = url.trim();
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"));
    rest.and_then(|r| r.split(['/', '?', '#']).next()).is_some_and(|a| !a.contains('@') && local_authority(a))
}

/// Whether an address's host (and port) is this computer or the local network.
fn local_authority(authority: &str) -> bool {
    let host = if let Some(v6) = authority.strip_prefix('[') {
        v6.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    }
    .to_ascii_lowercase();
    if host == "localhost" || host.ends_with(".localhost") || host.ends_with(".local") || host == "::1" {
        return true;
    }
    // `010.0.0.1` is octal to the system's resolver (8.0.0.1), not 10.0.0.1.
    if host.split('.').any(|p| p.len() > 1 && p.starts_with('0')) {
        return false;
    }
    let octets: Vec<u8> = host.split('.').filter_map(|p| p.parse().ok()).collect();
    if octets.len() != 4 || host.split('.').count() != 4 {
        return false;
    }
    match (octets.first(), octets.get(1)) {
        (Some(127), _) | (Some(10), _) => true,
        (Some(192), Some(168)) => true,
        (Some(172), Some(b)) => (16..=31).contains(b),
        _ => false,
    }
}

/// A tool the model may call.
#[derive(Clone, Debug)]
pub struct ToolDef {
    pub name: &'static str,
    pub description: &'static str,
    /// A JSON Schema object (`{"type": "object", "properties": …}`).
    pub schema: Value,
}

/// A call the model made.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub args: Value,
}

/// What a call gave back.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolResult {
    pub id: String,
    pub name: String,
    pub content: String,
    pub error: bool,
    /// Pictures the call gave back (`view_map`), sent after its text.
    pub images: Vec<ToolImage>,
}

/// A PNG a tool gave back, with its size in pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolImage {
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

impl ToolImage {
    /// What stands in its place once it's no longer sent.
    pub fn caption(&self) -> String {
        format!("map image, {} × {}, no longer attached", self.width, self.height)
    }

    pub(crate) fn base64(&self) -> String {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.encode(&self.png)
    }

    fn data_url(&self) -> String {
        format!("data:image/png;base64,{}", self.base64())
    }
}

/// The images of `rs`, as one user message's content: a line naming each call, then its image.
/// Chat Completions and Responses take images only from the user.
fn images_message(rs: &[ToolResult], text: &str, image: impl Fn(&ToolImage) -> Value) -> Option<Value> {
    let parts: Vec<Value> = rs
        .iter()
        .flat_map(|r| r.images.iter().map(move |i| (r, i)))
        .flat_map(|(r, i)| [json!({"type": text, "text": format!("Image from {} (call {}):", r.name, r.id)}), image(i)])
        .collect();
    (!parts.is_empty()).then(|| json!({"role": "user", "content": parts}))
}

/// A user turn's content in a provider's parts: each picture after a line naming it, then the
/// text (left out when empty and there are pictures: providers refuse an empty text part).
pub(crate) fn user_parts(
    text: &str,
    pictures: &[Picture],
    text_part: impl Fn(&str) -> Value,
    image_part: impl Fn(&Picture) -> Value,
) -> Vec<Value> {
    let mut parts = Vec::new();
    for (i, p) in pictures.iter().enumerate() {
        let name = crate::compact::escape_user(&p.name);
        parts.push(text_part(&format!("Picture {} the user attached: {name} ({} × {})", i + 1, p.width, p.height)));
        parts.push(image_part(p));
    }
    if !text.is_empty() || parts.is_empty() {
        parts.push(text_part(text));
    }
    parts
}

/// One turn of the conversation, in no provider's format.
#[derive(Clone, Debug)]
pub enum Turn {
    /// The user's message, and the pictures they attached to it ([`crate::attach`]).
    User(String, Vec<Picture>),
    Assistant {
        text: String,
        calls: Vec<ToolCall>,
        /// The reply as the provider sent it, sent back unchanged to the same provider: it may carry
        /// what the model needs to see again (Claude's thinking blocks, Gemini's thought signatures).
        native: Option<(Api, Value)>,
    },
    /// The results of the calls in the assistant turn before.
    Results(Vec<ToolResult>),
}

/// A message from RustGIS in the transcript (a stop, a retry, a compaction): an English template
/// naming its values in braces, which the interface translates before filling them in
/// (`i18n::fmt`); its `Display` is the English text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    pub template: &'static str,
    pub args: Vec<(&'static str, String)>,
}

impl Note {
    pub fn new(template: &'static str) -> Self {
        Note { template, args: Vec::new() }
    }

    /// A template with values, e.g. `Note::with("The reply stopped early ({reason}).", [("reason", why)])`.
    pub fn with<const N: usize>(template: &'static str, args: [(&'static str, String); N]) -> Self {
        Note { template, args: args.into() }
    }

    /// Text RustGIS doesn't write itself (a diagnostic), shown as it is.
    pub fn text(text: String) -> Self {
        Note::with("{text}", [("text", text)])
    }
}

/// Every [`Note`] template RustGIS writes (the interface's catalogs translate each).
pub const NOTE_TEMPLATES: &[&str] = &[
    "An export finished after its run ended: {result}",
    "The reply contains {count} content parts of type {kind} that aren't displayed.",
    "The reply contains {count} content parts of {types} further type(s) that aren't displayed.",
    "OpenRouter found no endpoint matching your data policy. Check Private routing in the Assistant's OpenRouter settings (under Advanced on the desktop) or your OpenRouter privacy settings.",
    "The reply reached its length limit.",
    "The provider's content filter stopped the reply.",
    "The reply stopped early ({reason}).",
    "The model declined this request.",
    "The model declined this request: {why}",
    "The reply stopped before completion; no actions were run.",
    "Gemini stopped the reply ({reason}).",
    "Summarising the earlier conversation to keep it within the model's context…",
    "Compacted the earlier conversation.",
    "The provider returned HTTP {status}; trying again in {seconds} s.",
    "The connection failed; trying again in {seconds} s.",
    "The model sent an empty reply; ask again, or try another model.",
    "The model doesn't read images: the map's pictures go to it as their captions, and view_map is off for it.",
    "This Bedrock model receives captions for earlier map pictures. You can still attach user pictures on compatible models.",
    "This model doesn't read images: the pictures go to it as their names only. Pick a model that reads images to show them.",
    "A message takes at most {most} pictures: {names} left out.",
    "Attached {name}, sent at {size} (from {from}).",
    "Attached {name} ({size}).",
    "{name}: a picture can be at most {limit} MiB",
    "{name}: a picture must be a PNG, JPEG or WebP file",
    "{name}: a picture can be at most {limit} pixels a side",
    "{name}: the picture can't be read ({why})",
    "{name}: the picture's pixels don't match its size",
    "{name}: the picture is empty",
    "{name}: the picture can't be read: its decoder failed",
    "{name}: the picture wasn't read: the system refused a thread to read it on; attach it again",
    "{name}: the picture needs more than {limit} MiB to read",
    "Pictures you attached don't go to a subagent: it gets the task's text only.",
    "Pictures you attached don't go to {agent}: it gets the task's text only.",
    "{name}: the picture can't be encoded ({why})",
    "{name}: the picture is too heavy to send, even drawn small",
    "Paused after {steps} steps.",
    "Paused: the same action failed {n} times ({action}).",
    "Stopped.",
];

/// The note of a refused reply, with the model's explanation if it gave one.
fn declined(why: String) -> Note {
    if why.trim().is_empty() {
        Note::new("The model declined this request.")
    } else {
        Note::with("The model declined this request: {why}", [("why", why)])
    }
}

impl std::fmt::Display for Note {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut rest = self.template;
        while let Some((before, tail)) = rest.split_once('{') {
            f.write_str(before)?;
            let Some((key, after)) = tail.split_once('}') else {
                f.write_str("{")?;
                return f.write_str(tail);
            };
            if let Some((_, value)) = self.args.iter().find(|(name, _)| *name == key) {
                f.write_str(value)?;
            } else {
                write!(f, "{{{key}}}")?;
            }
            rest = after;
        }
        f.write_str(rest)
    }
}

/// Set by [`gemini_assembled`] on counts that output came after: they leave that output out.
const STALE_USAGE: &str = "rustgisStale";

/// The tokens a request took, as the provider counts them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    /// What was sent, cached or not.
    pub input: u64,
    /// What came back, reasoning included.
    pub output: u64,
    /// Some of the requests counted didn't say what they took: the counts are less than it was.
    pub partial: bool,
}

impl Usage {
    /// The counts in a reply, in whichever API's form it has them. `None` when it has none.
    fn of(reply: &Value) -> Option<Usage> {
        // A count given but unreadable makes the total short, as one not given does.
        let mut unread = false;
        // Gemini counts that output came after leave it out.
        let stale = reply.get("usageMetadata").and_then(|u| u.get(STALE_USAGE)) == Some(&Value::Bool(true));
        let mut count = |v: &Value, key: &str| match v.get(key) {
            None | Some(Value::Null) => None,
            Some(n) => {
                let n = n.as_u64();
                unread |= n.is_none();
                n
            }
        };
        let (input, output) = match (reply.get("usage"), reply.get("usageMetadata")) {
            (Some(u), _) if u.is_object() => {
                // One spelling a side, never two added: Anthropic's input_tokens leaves out what
                // the cache read and wrote, which are added to it; else OpenAI's prompt_tokens.
                let input = match count(u, "input_tokens") {
                    Some(n) => Some(
                        ["cache_read_input_tokens", "cache_creation_input_tokens"]
                            .iter()
                            .filter_map(|k| count(u, k))
                            .fold(n, u64::saturating_add),
                    ),
                    None => count(u, "prompt_tokens"),
                };
                let output = count(u, "output_tokens").or_else(|| count(u, "completion_tokens"));
                (input, output)
            }
            (_, Some(u)) => {
                let input = count(u, "promptTokenCount");
                let output = match (count(u, "candidatesTokenCount"), count(u, "thoughtsTokenCount")) {
                    (None, None) => None,
                    (a, b) => Some(a.unwrap_or(0).saturating_add(b.unwrap_or(0))),
                };
                (input, output)
            }
            _ => return None,
        };
        // One count without the other is a total that is short, not a zero.
        (input.is_some() || output.is_some()).then(|| Usage {
            input: input.unwrap_or(0),
            output: output.unwrap_or(0),
            partial: input.is_none() || output.is_none() || unread || stale,
        })
    }

    pub(crate) fn add(&mut self, more: Usage) {
        self.input = self.input.saturating_add(more.input);
        self.output = self.output.saturating_add(more.output);
        self.partial |= more.partial;
    }
}

/// A reply read from the provider.
#[derive(Clone, Debug)]
pub struct Reply {
    pub text: String,
    pub calls: Vec<ToolCall>,
    pub native: Value,
    /// Nonfatal diagnostics about content the interface cannot display.
    pub notes: Vec<Note>,
    /// Why the reply stopped early (length limit, a refusal), if it did.
    pub cut: Option<Note>,
    /// A failed terminal response accompanying partial text.
    pub failure: Option<Error>,
    /// The tokens it took, if the provider says.
    pub usage: Option<Usage>,
}

/// Replies may be long (tables, explanations) but are never documents.
const MAX_TOKENS: u32 = 16_000;

/// The request asking the model for its next turn.
pub fn chat_request(cfg: &Config, system: &str, turns: &[Turn], tools: &[ToolDef]) -> HttpRequest {
    match cfg.api() {
        Api::Converse => crate::bedrock::converse(cfg, system, turns, tools),
        Api::OpenAi | Api::Mantle => openai_request(cfg, system, turns, tools),
        Api::Responses => responses_request(cfg, system, turns, tools),
        Api::Anthropic => anthropic_request(cfg, system, turns, tools),
        Api::Gemini => gemini_request(cfg, system, turns, tools),
    }
}

/// Reads a chat reply (any status).
pub fn parse_reply(api: Api, resp: &HttpResponse) -> Result<Reply, Error> {
    parse_reply_inner(api, resp).map_err(|mut e| {
        e.status = Some(resp.status);
        e.request_id = e.request_id.or_else(|| resp.request_id().map(str::to_string));
        if let Some(detail) = e.detail.strip_prefix(&format!("HTTP {}: ", resp.status)) {
            e.detail = detail.to_string();
        }
        e
    })
}

fn parse_reply_inner(api: Api, resp: &HttpResponse) -> Result<Reply, Error> {
    let parse = match api {
        Api::Responses => return responses_reply(resp),
        Api::OpenAi | Api::Converse => |v: &Value| openai_reply(v, false),
        Api::Mantle => |v: &Value| openai_reply(v, true),
        Api::Anthropic => anthropic_reply,
        Api::Gemini => gemini_reply,
    };
    let v = assembled(api, &resp.body).ok_or_else(|| http_error(resp))?;
    if !(200..300).contains(&resp.status) || v.get("error").is_some_and(|e| !e.is_null()) {
        let mut e = Error::from(error_message(&v).unwrap_or_else(|| http_error(resp)));
        // The provider's code (context_length_exceeded, overloaded_error…) and request id stay.
        e.code =
            ["/error/code", "/error/type", "/error/status"].iter().find_map(|p| v.pointer(p).and_then(Value::as_str)).map(str::to_string);
        e.param = v.pointer("/error/param").and_then(Value::as_str).map(str::to_string);
        e.status = Some(resp.status);
        e.request_id = resp.request_id().map(str::to_string);
        return Err(e);
    }
    let usage = Usage::of(&v);
    let mut reply = parse(&v)?;
    if api == Api::Converse {
        reply.native = v["converseContent"].clone();
    }
    Ok(Reply { usage, ..reply })
}

// ---------------------------------------------------------------------------------------------
// Streaming: replies come as server-sent events. The whole stream is read before its calls run
// (approval needs complete calls); meanwhile [`StreamPreview`] shows the text as it arrives.

/// A streamed reply reassembled into the JSON the API sends without streaming, so one parser
/// reads both; a plain JSON body (a server that didn't stream) is read as it is.
fn assembled(api: Api, body: &[u8]) -> Option<Value> {
    let text = String::from_utf8_lossy(body);
    let trimmed = text.trim_start();
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        return serde_json::from_str(trimmed).ok();
    }
    let events = sse_events(&text, api == Api::Mantle);
    if events.is_empty() {
        return None;
    }
    // `"error": null` (some compatible servers send it in every chunk) is no error.
    if let Some(e) = events.iter().find_map(|e| e.get("error").filter(|e| !e.is_null())) {
        return Some(json!({"error": e}));
    }
    // A connection closed mid-reply still reads cleanly: without its end the reply is partial, and
    // its calls may be missing or cut short. Not replayed (the code isn't a retryable one).
    if !stream_ended(api, &text, &events) {
        return Some(
            json!({"error": {"code": "incomplete_stream", "message": "The reply stopped before it finished, so nothing in it was run."}}),
        );
    }
    Some(match api {
        Api::OpenAi | Api::Mantle | Api::Converse => openai_assembled(&events, api == Api::Mantle),
        Api::Anthropic => anthropic_assembled(&events),
        Api::Gemini => gemini_assembled(&events),
        // Read event by event by its own parser.
        Api::Responses => return None,
    })
}

/// Whether a stream reached its end: `[DONE]` or a finish reason (Chat Completions), the
/// message's stop (Anthropic), a finish reason (Gemini). Responses streams are checked by their
/// own parser.
fn stream_ended(api: Api, text: &str, events: &[Value]) -> bool {
    let set = |v: Option<&Value>| v.is_some_and(|v| !v.is_null());
    match api {
        Api::OpenAi | Api::Mantle | Api::Converse => {
            text.lines().any(|l| l.strip_prefix("data:").map(str::trim) == Some("[DONE]"))
                || events
                    .iter()
                    .any(|e| e.get("choices").and_then(Value::as_array).into_iter().flatten().any(|c| set(c.get("finish_reason"))))
        }
        Api::Anthropic => {
            events.iter().any(|e| e.get("type").and_then(Value::as_str) == Some("message_stop") || set(e.pointer("/delta/stop_reason")))
        }
        Api::Gemini => {
            events.iter().any(|e| e.get("candidates").and_then(Value::as_array).into_iter().flatten().any(|c| set(c.get("finishReason"))))
        }
        Api::Responses => true,
    }
}

/// Chat Completions chunks: content and reasoning deltas, and calls whose arguments come in
/// pieces, by index. `strict` (Bedrock Mantle) answers a stream error instead of clamping an index
/// past the 256 slots or skipping an arguments piece that isn't a string.
fn openai_assembled(events: &[Value], strict: bool) -> Value {
    let (mut content, mut reasoning, mut finish) = (Value::Null, String::new(), Value::Null);
    let mut calls: Vec<(String, String, String, bool)> = Vec::new();
    // The last chunk's, which has no choices.
    let usage = events.iter().rev().find_map(|e| e.get("usage").filter(|u| u.is_object()));
    for e in events {
        for choice in e.get("choices").and_then(Value::as_array).into_iter().flatten() {
            let delta = choice.get("delta").unwrap_or(&Value::Null);
            if let Some(next) = delta.get("content").filter(|v| !v.is_null() && v.as_str() != Some("")) {
                match (&mut content, next) {
                    (Value::String(text), Value::String(more)) => text.push_str(more),
                    (Value::Array(parts), Value::Array(more)) => parts.extend(more.iter().cloned()),
                    (Value::Array(parts), Value::String(text)) => parts.push(json!({"type":"text", "text":text})),
                    (Value::String(text), Value::Array(parts)) => {
                        let mut all = vec![json!({"type":"text", "text":text})];
                        all.extend(parts.iter().cloned());
                        content = json!(all);
                    }
                    (Value::Null, Value::String(_) | Value::Array(_)) => content = next.clone(),
                    _ => {}
                }
            }
            reasoning.push_str(delta.get("reasoning_content").and_then(Value::as_str).unwrap_or(""));
            for tc in delta.get("tool_calls").and_then(Value::as_array).into_iter().flatten() {
                let id = tc.get("id").and_then(Value::as_str).filter(|id| !id.is_empty());
                // By its index; without one (some local servers), a new id starts a new call.
                let index = tc.get("index").and_then(Value::as_u64);
                // Strict: an index past the 256 slots, or one that isn't a JSON integer from 0 up
                // (`1.0` neither), fails the reply instead of sharing slot 255 or the last call
                // (`null` counts as no index).
                if strict
                    && tc.get("index").is_some_and(|v| !v.is_null())
                    && !matches!(index.and_then(|i| usize::try_from(i).ok()), Some(i) if i < 256)
                {
                    return json!({"error":{"message":"Invalid Bedrock Mantle stream event."}});
                }
                let i = match index {
                    Some(i) => usize::try_from(i).unwrap_or(0).min(255),
                    None => match (id, calls.last()) {
                        // A call whose id comes after its first piece is still that call.
                        (Some(id), Some(last)) if !last.0.is_empty() && last.0 != id => calls.len(),
                        (_, Some(_)) => calls.len() - 1,
                        (_, None) => 0,
                    },
                };
                while calls.len() <= i {
                    calls.push(Default::default());
                }
                if let Some(c) = calls.get_mut(i) {
                    c.3 = true;
                    if let Some(id) = id {
                        c.0 = id.to_string();
                    }
                    // The name comes once (some servers repeat it in every piece).
                    if let Some(name) = tc.pointer("/function/name").and_then(Value::as_str).filter(|_| c.1.is_empty()) {
                        c.1.push_str(name);
                    }
                    match tc.pointer("/function/arguments") {
                        Some(Value::String(piece)) => c.2.push_str(piece),
                        Some(_) if strict => return json!({"error":{"message":"Invalid Bedrock Mantle stream event."}}),
                        // Not a string: read as an empty piece, as before.
                        Some(_) | None => {}
                    }
                }
            }
            if let Some(f) = choice.get("finish_reason").filter(|f| !f.is_null()) {
                finish = f.clone();
            }
        }
    }
    // Empty-text deltas are never stored, but an all-empty array (`"content": []`) is: it is no
    // content, and replayed as `[]` it would ride along in every later request.
    if content.as_str() == Some("") || content.as_array().is_some_and(Vec::is_empty) {
        content = Value::Null;
    }
    let mut message = json!({"role": "assistant", "content": content});
    // Slots no piece named (a stray index) are no call; Mantle keeps touched slots so
    // incomplete calls fail batch validation instead of being dropped silently.
    calls.retain(|c| if strict { c.3 } else { !c.1.is_empty() });
    if !calls.is_empty() {
        message["tool_calls"] = calls
            .into_iter()
            .map(|(id, name, args, _)| json!({"id": id, "type": "function", "function": {"name": name, "arguments": args}}))
            .collect();
    }
    if !reasoning.is_empty() {
        message["reasoning_content"] = json!(reasoning);
    }
    json!({"choices": [{"finish_reason": finish, "message": message}], "usage": usage})
}

/// Anthropic events: content blocks started, extended by deltas (text, tool input JSON,
/// thinking and its signature) and stopped; the stop reason comes last.
fn anthropic_assembled(events: &[Value]) -> Value {
    let mut blocks: Vec<Value> = Vec::new();
    let mut inputs: Vec<String> = Vec::new();
    let mut message = json!({});
    let index = |e: &Value| e.get("index").and_then(Value::as_u64).and_then(|i| usize::try_from(i).ok()).filter(|i| *i < 256);
    for e in events {
        match e.get("type").and_then(Value::as_str) {
            // Hostile input: a message or block that isn't an object is ignored (indexing a
            // non-object would panic).
            Some("message_start") => message = e.get("message").filter(|m| m.is_object()).cloned().unwrap_or_else(|| json!({})),
            Some("content_block_start") => {
                if let (Some(i), Some(b)) = (index(e), e.get("content_block").filter(|b| b.is_object())) {
                    while blocks.len() <= i {
                        blocks.push(Value::Null);
                        inputs.push(String::new());
                    }
                    if let Some(slot) = blocks.get_mut(i) {
                        *slot = b.clone();
                    }
                }
            }
            Some("content_block_delta") => {
                let (Some(i), Some(d)) = (index(e), e.get("delta")) else { continue };
                let Some(b) = blocks.get_mut(i).and_then(Value::as_object_mut) else { continue };
                let s = |k: &str| d.get(k).and_then(Value::as_str).unwrap_or("").to_string();
                match d.get("type").and_then(Value::as_str) {
                    Some("text_delta") => append(b, "text", &s("text")),
                    Some("thinking_delta") => append(b, "thinking", &s("thinking")),
                    Some("signature_delta") => {
                        b.insert("signature".into(), json!(s("signature")));
                    }
                    Some("input_json_delta") => {
                        if let Some(input) = inputs.get_mut(i) {
                            input.push_str(&s("partial_json"));
                        }
                    }
                    _ => {}
                }
            }
            Some("message_delta") => {
                for (k, v) in e.get("delta").and_then(Value::as_object).into_iter().flatten() {
                    message[k] = v.clone();
                }
                // The counts at the end replace those of the start, kind by kind.
                // Unreadable ones too, so the reading of them says the total is short.
                for (k, v) in e.get("usage").and_then(Value::as_object).into_iter().flatten() {
                    if !message["usage"].is_object() {
                        message["usage"] = json!({});
                    }
                    message["usage"][k] = v.clone();
                }
            }
            _ => {}
        }
    }
    for (b, input) in blocks.iter_mut().zip(&inputs) {
        if let Some(b) = b.as_object_mut().filter(|_| !input.is_empty()) {
            b.insert("input".into(), serde_json::from_str(input).unwrap_or_else(|_| json!({"_unparsed": input})));
        }
    }
    blocks.retain(|b| !b.is_null());
    message["content"] = Value::Array(blocks);
    message
}

fn append(o: &mut Map<String, Value>, key: &str, more: &str) {
    match o.get_mut(key) {
        Some(Value::String(text)) => text.push_str(more),
        _ => {
            o.insert(key.into(), json!(more));
        }
    }
}

/// Gemini chunks: each a response with the next parts; the finish reason comes last.
fn gemini_assembled(events: &[Value]) -> Value {
    let mut parts: Vec<Value> = Vec::new();
    let mut finish = Value::Null;
    let mut feedback = Value::Null;
    // The last counts given; a chunk without a count (null, `{}`, only nulls) doesn't hide them.
    // Output that comes after them isn't in them, and a later count that can't be read is missing
    // from them, so the total is then short.
    let counted =
        events.iter().rposition(|e| e.get("usageMetadata").and_then(Value::as_object).is_some_and(|u| u.values().any(Value::is_u64)));
    let usage = counted.and_then(|i| events.get(i)).and_then(|e| e.get("usageMetadata")).cloned().map(|mut u| {
        let later = events.get(counted.map_or(0, |i| i + 1)..).unwrap_or_default();
        let more = later.iter().any(|e| e.pointer("/candidates/0/content/parts").and_then(Value::as_array).is_some_and(|p| !p.is_empty()));
        // A later count given but unreadable makes the total short too, as it would in that chunk.
        let unreadable = later.iter().any(|e| {
            ["promptTokenCount", "candidatesTokenCount", "thoughtsTokenCount"]
                .iter()
                .any(|k| e.pointer(&format!("/usageMetadata/{k}")).is_some_and(|v| !v.is_null() && !v.is_u64()))
        });
        let more = more || unreadable;
        if let (true, Some(o)) = (more, u.as_object_mut()) {
            o.insert(STALE_USAGE.into(), Value::Bool(true));
        }
        u
    });
    for e in events {
        if let Some(f) = e.get("promptFeedback") {
            feedback = f.clone();
        }
        let Some(c) = e.get("candidates").and_then(|c| c.get(0)) else { continue };
        parts.extend(c.pointer("/content/parts").and_then(Value::as_array).cloned().unwrap_or_default());
        if let Some(f) = c.get("finishReason") {
            finish = f.clone();
        }
    }
    if parts.is_empty() && finish.is_null() {
        return json!({"promptFeedback": feedback});
    }
    json!({"candidates": [{"content": {"role": "model", "parts": parts}, "finishReason": finish}], "usageMetadata": usage})
}

/// A streamed reply's text so far, for showing while it arrives (what runs is read from the
/// whole reply). Fed the body as it comes, in pieces of any size.
#[derive(Debug, Clone)]
pub struct StreamPreview {
    api: Api,
    pending: Vec<u8>,
    scanned: usize,
    text: String,
}

impl StreamPreview {
    pub fn new(api: Api) -> Self {
        StreamPreview { api, pending: Vec::new(), scanned: 0, text: String::new() }
    }

    /// The text so far.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Takes the next piece of the body; says whether the text grew.
    pub fn feed(&mut self, chunk: &[u8]) -> bool {
        let before = self.text.len();
        self.pending.extend_from_slice(chunk);
        let mut consumed = 0;
        let mut scan = self.scanned.min(self.pending.len());
        while let Some(offset) = self.pending.get(scan..).and_then(|p| p.iter().position(|b| *b == b'\n')) {
            let end = scan + offset;
            let line = String::from_utf8_lossy(self.pending.get(consumed..end).unwrap_or_default());
            consumed = end + 1;
            scan = consumed;
            let Some(data) = line.trim_end().strip_prefix("data:") else { continue };
            let Ok(v) = serde_json::from_str::<Value>(data.trim_start()) else { continue };
            self.text.push_str(&self.delta(&v));
            // Previews stay small: the whole reply is read separately.
            if self.text.len() > MAX_RESPONSE {
                let cut = self.text.floor_char_boundary(MAX_RESPONSE);
                self.text.truncate(cut);
            }
        }
        if consumed > 0 {
            self.pending.drain(..consumed);
        }
        self.scanned = self.pending.len();
        // A line without its end yet waits; a body that isn't events doesn't grow without bound.
        if self.pending.len() > MAX_RESPONSE {
            self.pending.clear();
            self.scanned = 0;
        }
        self.text.len() > before
    }

    /// Extracts visible text from one event. Native thinking and signatures are assembled by
    /// the completed-response parser rather than streamed into the answer.
    fn delta(&self, v: &Value) -> String {
        let s = |p: &str| v.pointer(p).and_then(Value::as_str).unwrap_or("").to_string();
        match self.api {
            Api::Responses if v.get("type").and_then(Value::as_str) == Some("response.output_text.delta") => s("/delta"),
            Api::OpenAi | Api::Mantle | Api::Converse => openai_content_text(v.pointer("/choices/0/delta/content")),
            Api::Anthropic if s("/delta/type") == "text_delta" => s("/delta/text"),
            Api::Gemini => v
                .pointer("/candidates/0/content/parts")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|p| p.get("thought").and_then(Value::as_bool) != Some(true))
                .filter_map(|p| p.get("text").and_then(Value::as_str))
                .collect(),
            _ => String::new(),
        }
    }
}

fn http_error(resp: &HttpResponse) -> String {
    let text: String = String::from_utf8_lossy(&resp.body).chars().take(300).collect();
    if (200..300).contains(&resp.status) {
        format!("the provider sent something that isn't JSON: {text}")
    } else {
        format!("HTTP {}: {}", resp.status, text.trim())
    }
}

/// The message of an error body (the providers nest it under `error`; the ChatGPT plan's
/// admission check sometimes says `detail`).
fn error_message(v: &Value) -> Option<String> {
    let msg = match v.get("error") {
        Some(e) => e.get("message").and_then(Value::as_str).or_else(|| e.as_str())?,
        None => v.get("detail").and_then(|d| d.as_str().or_else(|| d.get("message").and_then(Value::as_str)))?,
    };
    Some(msg.chars().take(500).collect())
}

fn json_body(v: &Value) -> Option<String> {
    Some(v.to_string())
}

fn header(k: &str, v: &str) -> (String, String) {
    (k.to_string(), v.to_string())
}

// ---------------------------------------------------------------------------------------------
// OpenAI Chat Completions

/// Builds streamed Chat Completions with OpenRouter privacy filtering and Mistral call identifiers.
fn openai_request(cfg: &Config, system: &str, turns: &[Turn], tools: &[ToolDef]) -> HttpRequest {
    let mut messages = vec![json!({"role": "system", "content": system})];
    for t in turns {
        match t {
            Turn::User(text, pictures) if pictures.is_empty() => messages.push(json!({"role": "user", "content": text})),
            Turn::User(text, pictures) => messages.push(json!({"role": "user", "content": user_parts(
                text,
                pictures,
                |t| json!({"type": "text", "text": t}),
                |p| json!({"type": "image_url", "image_url": {"url": p.data_url()}}),
            )})),
            Turn::Assistant { native: Some((api @ (Api::OpenAi | Api::Mantle), m)), .. } if *api == cfg.api() => {
                let mut message = m.clone();
                // Mistral thinking/signature blocks are not valid assistant content for other
                // compatible APIs. Keep the original turn; send only its visible text there.
                if cfg.provider != "mistral" && message.get("content").is_some_and(Value::is_array) {
                    let text = openai_content_text(message.get("content"));
                    message["content"] = if text.is_empty() { Value::Null } else { json!(text) };
                }
                messages.push(message);
            }
            Turn::Assistant { text, calls, .. } => {
                let mut m = json!({"role": "assistant", "content": if text.is_empty() { Value::Null } else { json!(text) }});
                if !calls.is_empty() {
                    m["tool_calls"] = calls
                        .iter()
                        .map(|c| json!({"id": c.id, "type": "function", "function": {"name": c.name, "arguments": c.args.to_string()}}))
                        .collect();
                }
                messages.push(m);
            }
            Turn::Results(rs) => {
                for r in rs {
                    messages.push(json!({"role": "tool", "tool_call_id": r.id, "content": r.content}));
                }
                messages.extend(images_message(rs, "text", |i| json!({"type": "image_url", "image_url": {"url": i.data_url()}})));
            }
        }
    }
    if cfg.provider == "mistral" {
        mistral_call_ids(&mut messages);
    }
    let tools: Vec<Value> = tools
        .iter()
        .map(|t| json!({"type": "function", "function": {"name": t.name, "description": t.description, "parameters": t.schema}}))
        .collect();
    let mut body = json!({"model": cfg.model.trim(), "messages": messages, "stream": true});
    // OpenAI counts a stream's tokens only when asked. Other servers aren't: some refuse fields
    // they don't know.
    if cfg.provider == "openai" && preset("openai").is_some_and(|p| cfg.base() == p.base_url) {
        body["stream_options"] = json!({"include_usage": true});
    }
    if cfg.provider == "openrouter" && cfg.openrouter_private {
        body["provider"] = json!({"data_collection": "deny"});
    }
    // Some servers refuse an empty tool list.
    if !tools.is_empty() {
        body["tools"] = json!(tools);
        // Left unset, the model's default effort; some models take tools only without reasoning.
        if cfg.reasoning == Some(false) {
            body["reasoning_effort"] = json!("none");
        }
    }
    if cfg.provider == "bedrock-mantle" {
        body["stream"] = json!(crate::bedrock::streaming());
        if body["stream"] == true {
            body["stream_options"] = json!({"include_usage":true});
        }
        return crate::bedrock::request(cfg, json_body(&body));
    }
    let mut headers = vec![header("Content-Type", "application/json"), header("Accept", "text/event-stream")];
    if !cfg.key.trim().is_empty() {
        headers.push(header("Authorization", &format!("Bearer {}", cfg.key.trim())));
    }
    HttpRequest { method: "POST", url: format!("{}/chat/completions", cfg.base()), headers, body: json_body(&body) }
}

/// Whether OpenAI refused a Chat Completions request for reasoning alongside function tools (some
/// models take tools there only with `reasoning_effort` set to `none`). Requests leave
/// `reasoning_effort` unset, so a 400 about it can only be about the model's default.
pub fn refuses_reasoning_with_tools(e: &Error) -> bool {
    e.status == Some(400) && (e.param.as_deref() == Some("reasoning_effort") || e.detail.to_lowercase().contains("reasoning_effort"))
}

/// Mistral requires nine alphanumeric characters for call ids. Rewrite both sides only on the
/// outgoing copy, including native messages from another OpenAI-compatible provider. Picture
/// captions keep original ids as provenance; API call/result references use the mapped ids. Ordinals
/// avoid truncation/hash collisions; a request cannot hold 16^9 distinct calls in memory.
/// Format requirement: <https://huggingface.co/mistralai/Mistral-Large-Instruct-2407>.
fn mistral_call_ids(messages: &mut [Value]) {
    let mut ids = std::collections::BTreeMap::<String, String>::new();
    for message in messages {
        for call in message.get_mut("tool_calls").and_then(Value::as_array_mut).into_iter().flatten() {
            if let Some(id) = call.get_mut("id").filter(|id| id.is_string()) {
                let next = format!("{:09x}", ids.len());
                let mapped = ids.entry(id.as_str().unwrap_or_default().to_string()).or_insert(next);
                *id = json!(mapped);
            }
        }
        if let Some(id) = message.get_mut("tool_call_id").filter(|id| id.is_string()) {
            let next = format!("{:09x}", ids.len());
            let mapped = ids.entry(id.as_str().unwrap_or_default().to_string()).or_insert(next);
            *id = json!(mapped);
        }
    }
}

/// Whether the provider refused a request for the images in it (a model or server that doesn't
/// read them). Asked only of a request that carried images. The error names images as a word
/// (not "vision" in "revision") and says they aren't taken: not supported, or no image input
/// (Ollama's "missing data required for image input", vLLM's "not a multimodal model" and, for a
/// server started with `--limit-mm-per-prompt` at 0 images, "At most 0 image(s) may be provided in
/// one prompt", OpenAI's "image_url is only supported by certain models", "Images are not
/// supported by this model").
/// An error about one image, its format, decoding, size or fetching, or one that asks to retry
/// ("Error processing image_url; please retry", "image decoder does not support WebP") is not
/// a refusal: the model reads images, and the picture is what failed.
pub fn refuses_images(e: &Error) -> bool {
    let detail = e.detail.to_lowercase();
    let words: Vec<&str> = detail.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-')).collect();
    let names_images = words.iter().any(|w| matches!(*w, "image" | "images" | "image_url" | "vision" | "multimodal" | "multi-modal"));
    let refused = [
        "not supported",
        "does not support",
        "doesn't support",
        "is only supported by",
        "unknown variant",
        "image input",
        "not a multimodal",
        "not multimodal",
        "at most 0 image",
    ]
    .iter()
    .any(|p| detail.contains(p));
    let about_one_image = ["format", "decod", "corrupt", "invalid image", "too large", "size", "dimension", "retry", "download", "fetch"]
        .iter()
        .any(|p| detail.contains(p));
    matches!(e.status, Some(400 | 404 | 415 | 422 | 500)) && names_images && refused && !about_one_image
}

/// Visible text from Chat Completions string content or typed blocks. Thinking/signatures stay
/// in the native message for replay; they never become the displayed answer or stream preview.
fn openai_content_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter(|p| p.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect(),
        _ => String::new(),
    }
}

/// Counts unsupported display parts once per type. Thinking is native replay metadata;
/// other non-text parts remain native too, but their omission from the answer must be visible.
fn openai_content_notes(content: Option<&Value>) -> Vec<Note> {
    let mut counts = std::collections::BTreeMap::<String, usize>::new();
    for part in content.and_then(Value::as_array).into_iter().flatten() {
        let kind = part.get("type").and_then(Value::as_str).unwrap_or("unknown");
        if kind == "thinking" || (kind == "text" && part.get("text").is_some_and(Value::is_string)) {
            continue;
        }
        *counts.entry(kind.to_string()).or_default() += 1;
    }
    // The server names the type: shown with control characters as spaces, and cut when long, so
    // a note stays a line. Types are counted as sent, so two that look alike stay two.
    let shown = |kind: &str| {
        let kind: String = kind.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
        if kind.chars().nth(MAX_KIND_CHARS).is_some() {
            format!("{}…", kind.chars().take(MAX_KIND_CHARS).collect::<String>())
        } else {
            kind
        }
    };
    let mut notes: Vec<Note> = counts
        .iter()
        .take(MAX_KIND_NOTES)
        .map(|(kind, count)| {
            Note::with(
                "The reply contains {count} content parts of type {kind} that aren't displayed.",
                [("count", count.to_string()), ("kind", shown(kind))],
            )
        })
        .collect();
    // Past a few types, the rest share one note, so a server can't fill the transcript.
    let others: Vec<usize> = counts.values().skip(MAX_KIND_NOTES).copied().collect();
    if !others.is_empty() {
        notes.push(Note::with(
            "The reply contains {count} content parts of {types} further type(s) that aren't displayed.",
            [("count", others.iter().sum::<usize>().to_string()), ("types", others.len().to_string())],
        ));
    }
    notes
}

/// The most characters of a server's content-part type a note names.
const MAX_KIND_CHARS: usize = 40;
/// The most content-part types named in a note each; the rest share one note.
const MAX_KIND_NOTES: usize = 5;

/// Reads Chat Completions, retaining native typed content for the next request.
fn openai_reply(v: &Value, mantle: bool) -> Result<Reply, String> {
    let choice = v.get("choices").and_then(|c| c.get(0)).ok_or("the reply has no choices")?;
    let msg = choice.get("message").ok_or("the reply has no message")?;
    let text = openai_content_text(msg.get("content"));
    let notes = openai_content_notes(msg.get("content"));
    let mut calls = Vec::new();
    let mut ids = std::collections::HashSet::new();
    for c in msg["tool_calls"].as_array().into_iter().flatten() {
        let id = c["id"].as_str();
        let f = &c["function"];
        let name = f["name"].as_str().unwrap_or_default();
        let args = match f.get("arguments") {
            Some(Value::String(s)) => match serde_json::from_str(s) {
                Ok(value) => value,
                Err(_) if mantle => return Err("Malformed Bedrock Mantle tool arguments.".into()),
                Err(_) => json!({"_unparsed":s}),
            },
            Some(other) => other.clone(),
            None if mantle => return Err("Missing Bedrock Mantle tool arguments.".into()),
            None => json!({}),
        };
        if mantle
            && (choice["finish_reason"] != "tool_calls"
                || !id.is_some_and(|id| !id.trim().is_empty() && ids.insert(id))
                || name.trim().is_empty()
                || !args.is_object())
        {
            return Err("Invalid or incomplete Bedrock Mantle tool call.".into());
        }
        calls.push(ToolCall { id: id.map_or_else(|| format!("call_{}", calls.len()), str::to_string), name: name.to_string(), args });
    }
    let cut = match choice.get("finish_reason").and_then(Value::as_str) {
        Some("length") => Some(Note::new("The reply reached its length limit.")),
        Some("content_filter") => Some(Note::new("The provider's content filter stopped the reply.")),
        _ => None,
    };
    // Replayed as sent, minus fields some servers refuse in requests.
    let mut native = msg.clone();
    if let Some(o) = native.as_object_mut() {
        o.retain(|k, _| matches!(k.as_str(), "role" | "content" | "tool_calls" | "reasoning_content"));
    }
    Ok(Reply { text, calls, native, notes, cut, failure: None, usage: None })
}

// ---------------------------------------------------------------------------------------------
// OpenAI Responses (a ChatGPT plan's sign-in)

/// The namespace the assistant's tools are grouped in (a ChatGPT plan takes namespaced tools).
pub const TOOL_NAMESPACE: &str = "rustgis";

fn responses_headers(cfg: &Config) -> Vec<(String, String)> {
    vec![header("Authorization", &format!("Bearer {}", cfg.key.trim()))]
}

fn responses_request(cfg: &Config, system: &str, turns: &[Turn], tools: &[ToolDef]) -> HttpRequest {
    let mut input = Vec::new();
    for t in turns {
        match t {
            Turn::User(text, pictures) => input.push(json!({"type": "message", "role": "user", "content": user_parts(
                text,
                pictures,
                |t| json!({"type": "input_text", "text": t}),
                |p| json!({"type": "input_image", "image_url": p.data_url()}),
            )})),
            Turn::Assistant { native: Some((Api::Responses, items)), .. } => {
                input.extend(items.as_array().cloned().unwrap_or_default());
            }
            Turn::Assistant { text, calls, .. } => {
                if !text.trim().is_empty() {
                    input.push(json!({"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": text}]}));
                }
                for c in calls {
                    input.push(json!({"type": "function_call", "call_id": c.id, "name": c.name, "arguments": c.args.to_string()}));
                }
            }
            Turn::Results(rs) => {
                for r in rs {
                    input.push(json!({"type": "function_call_output", "call_id": r.id, "output": r.content}));
                }
                if let Some(mut m) = images_message(rs, "input_text", |i| json!({"type": "input_image", "image_url": i.data_url()})) {
                    m["type"] = json!("message");
                    input.push(m);
                }
            }
        }
    }
    let functions: Vec<Value> = tools
        .iter()
        .map(|t| json!({"type": "function", "name": t.name, "description": t.description, "parameters": t.schema, "strict": false}))
        .collect();
    let mut body = json!({
        "model": cfg.model.trim(),
        "instructions": system,
        "input": input,
        // A plan's requests stream and keep nothing server-side: the reasoning comes back
        // encrypted and is replayed with the conversation (`native`). The length of the reply
        // is the plan's to limit (`max_output_tokens` isn't accepted).
        "stream": true,
        "store": false,
    });
    // Older catalogs omit the capability; keep the existing behavior in that case.
    if cfg.reasoning != Some(false) {
        body["reasoning"] = json!({"effort": cfg.effort_sent()});
        body["include"] = json!(["reasoning.encrypted_content"]);
    }
    if !functions.is_empty() {
        body["tools"] = json!([{
            "type": "namespace",
            "name": TOOL_NAMESPACE,
            "description": "RustGIS: read and change the map, run commands and geoprocessing tools.",
            "tools": functions,
        }]);
        body["tool_choice"] = json!("auto");
        body["parallel_tool_calls"] = json!(true);
    }
    let mut headers = vec![header("Content-Type", "application/json"), header("Accept", "text/event-stream")];
    headers.extend(responses_headers(cfg));
    HttpRequest { method: "POST", url: format!("{}/responses", cfg.base()), headers, body: json_body(&body) }
}

/// The `data:` payloads of a server-sent event stream, parsed.
fn sse_events(body: &str, strict: bool) -> Vec<Value> {
    let mut events = Vec::new();
    let normalized = body.replace("\r\n", "\n");
    for block in normalized.split("\n\n") {
        let data: Vec<&str> = block.lines().filter_map(|l| l.strip_prefix("data:")).map(str::trim_start).collect();
        if data.is_empty() {
            continue;
        }
        let data = data.join("\n");
        if let Ok(v) = serde_json::from_str::<Value>(&data) {
            events.push(v);
        } else if strict && data.trim() != "[DONE]" {
            return vec![json!({"error":{"message":"Invalid Bedrock Mantle stream event."}})];
        }
    }
    events
}

/// Whether an output item can be replayed once its turn's calls are dropped: calls have no
/// outputs to pair with, and reasoning items are refused without the item that followed them.
fn replayable_without_calls(item: &Value) -> bool {
    !matches!(item.get("type").and_then(Value::as_str), Some("function_call" | "reasoning"))
}

/// Reads a streamed Responses reply, read to its end: the reply counts only once the stream says
/// `response.completed`. Incomplete replies retain text but cannot run tools. The output items are those
/// of the final `response`, or those the stream finished (`response.output_item.done`). A plain
/// JSON reply (a server that didn't stream) is read the same way.
fn responses_reply(resp: &HttpResponse) -> Result<Reply, Error> {
    let text = String::from_utf8_lossy(&resp.body);
    if !(200..300).contains(&resp.status) {
        let v = serde_json::from_str::<Value>(&text).unwrap_or(Value::Null);
        return Err(Error::response(&v, resp));
    }
    let mut indexed_items: Vec<(u64, Value)> = Vec::new();
    let mut last: Option<Value> = None;
    let mut error: Option<Error> = None;
    let mut completed = false;
    let events = if text.trim_start().starts_with('{') {
        serde_json::from_str::<Value>(&text).ok().map(|v| vec![json!({"type": if v.get("status").and_then(Value::as_str) == Some("completed") { "response.completed" } else { "response.incomplete" }, "response": v})]).unwrap_or_default()
    } else {
        sse_events(&text, false)
    };
    for e in &events {
        match e.get("type").and_then(Value::as_str) {
            Some("response.output_item.done") => {
                if let Some(item) = e.get("item") {
                    let index = e.get("output_index").and_then(Value::as_u64).unwrap_or(indexed_items.len() as u64);
                    indexed_items.push((index, item.clone()));
                }
            }
            Some(kind @ ("response.completed" | "response.incomplete")) => {
                completed =
                    kind == "response.completed" && e.pointer("/response/status").and_then(Value::as_str).is_none_or(|s| s == "completed");
                last = e.get("response").cloned();
            }
            Some("response.failed") => {
                error = Some(Error::response(e, resp));
            }
            Some("error") => error = Some(Error::response(e, resp)),
            _ => {}
        }
    }
    if let Some(e) = error {
        return Err(e);
    }
    let last = last
        .ok_or_else(|| if events.is_empty() { http_error(resp) } else { "the stream ended before the reply was complete".to_string() })?;
    indexed_items.sort_by_key(|(index, _)| *index);
    let mut items: Vec<Value> = indexed_items.into_iter().map(|(_, item)| item).collect();
    if let Some(output) = last.get("output").and_then(Value::as_array).filter(|output| !output.is_empty()) {
        // The terminal response is authoritative and already ordered.
        items = output.clone();
    }
    let mut text = String::new();
    let mut calls = Vec::new();
    let mut refused = None;
    for (i, item) in items.iter_mut().enumerate() {
        match item.get("type").and_then(Value::as_str) {
            Some("message") => {
                for c in item.get("content").and_then(Value::as_array).into_iter().flatten() {
                    match c.get("type").and_then(Value::as_str) {
                        Some("output_text") => text.push_str(c.get("text").and_then(Value::as_str).unwrap_or("")),
                        Some("refusal") => refused = Some(c.get("refusal").and_then(Value::as_str).unwrap_or("").to_string()),
                        _ => {}
                    }
                }
            }
            Some("function_call") => {
                // A call without an id gets one, kept on the replayed item so its output pairs.
                let id = match item.get("call_id").and_then(Value::as_str) {
                    Some(id) => id.to_string(),
                    None => {
                        let id = format!("call_{i}");
                        if let Some(o) = item.as_object_mut() {
                            o.insert("call_id".into(), json!(id));
                        }
                        id
                    }
                };
                let name = item.get("name").and_then(Value::as_str).unwrap_or("");
                calls.push(ToolCall {
                    id,
                    // Some models name a namespaced tool with its namespace.
                    name: name.strip_prefix(TOOL_NAMESPACE).and_then(|n| n.strip_prefix('.')).unwrap_or(name).to_string(),
                    args: match item.get("arguments") {
                        Some(Value::String(s)) => serde_json::from_str(s).unwrap_or_else(|_| json!({"_unparsed": s})),
                        Some(other) => other.clone(),
                        None => json!({}),
                    },
                });
            }
            _ => {}
        }
    }
    let mut cut = match last.pointer("/incomplete_details/reason").and_then(Value::as_str) {
        Some("max_output_tokens") => Some(Note::new("The reply reached its length limit.")),
        Some("content_filter") => Some(Note::new("The provider's content filter stopped the reply.")),
        Some(r) => Some(Note::with("The reply stopped early ({reason}).", [("reason", r.to_string())])),
        None => None,
    };
    if let Some(r) = refused {
        cut = Some(declined(r));
        calls.clear();
        items.retain(replayable_without_calls);
    }
    if !completed {
        calls.clear();
        items.retain(replayable_without_calls);
        if cut.is_none() {
            cut = Some(Note::new("The reply stopped before completion; no actions were run."));
        }
    }
    // Replayed as sent, minus the server's item ids (the conversation isn't stored there).
    let native: Vec<Value> = items
        .into_iter()
        .map(|mut item| {
            if let Some(o) = item.as_object_mut() {
                o.remove("id");
            }
            item
        })
        .collect();
    let failure = (!completed && last.get("error").is_some_and(Value::is_object)).then(|| Error::response(&last, resp));
    Ok(Reply { text, calls, native: Value::Array(native), notes: Vec::new(), cut, failure, usage: Usage::of(&last) })
}

// ---------------------------------------------------------------------------------------------
// Anthropic Messages

/// Models that take the server-side refusal fallback (Claude API only).
fn takes_fallback(model: &str) -> bool {
    ["claude-opus-5", "claude-fable-5-1", "claude-sonnet-5-5"].iter().any(|m| model.starts_with(m))
}

fn anthropic_request(cfg: &Config, system: &str, turns: &[Turn], tools: &[ToolDef]) -> HttpRequest {
    let mut messages: Vec<Value> = Vec::new();
    // Consecutive turns of one role are merged into one message.
    let mut push = |role: &str, blocks: Vec<Value>| {
        if blocks.is_empty() {
            return;
        }
        if let Some(last) = messages.last_mut()
            && last["role"] == role
            && let Some(c) = last.get_mut("content").and_then(Value::as_array_mut)
        {
            c.extend(blocks);
            return;
        }
        messages.push(json!({"role": role, "content": blocks}));
    };
    for t in turns {
        match t {
            Turn::User(text, pictures) => push(
                "user",
                user_parts(
                    text,
                    pictures,
                    |t| json!({"type": "text", "text": t}),
                    |p| json!({"type": "image", "source": {"type": "base64", "media_type": p.mime, "data": p.base64()}}),
                ),
            ),
            Turn::Assistant { native: Some((Api::Anthropic, content)), .. } => {
                push("assistant", content.as_array().cloned().unwrap_or_default());
            }
            Turn::Assistant { text, calls, .. } => {
                let mut blocks = Vec::new();
                if !text.trim().is_empty() {
                    blocks.push(json!({"type": "text", "text": text}));
                }
                for c in calls {
                    blocks.push(json!({"type": "tool_use", "id": c.id, "name": c.name, "input": object(&c.args)}));
                }
                push("assistant", blocks);
            }
            Turn::Results(rs) => push(
                "user",
                rs.iter()
                    .map(|r| {
                        let content = if r.images.is_empty() {
                            json!(r.content)
                        } else {
                            let images = r.images.iter().map(
                                |i| json!({"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": i.base64()}}),
                            );
                            std::iter::once(json!({"type": "text", "text": r.content})).chain(images).collect()
                        };
                        json!({"type": "tool_result", "tool_use_id": r.id, "content": content, "is_error": r.error})
                    })
                    .collect(),
            ),
        }
    }
    let tools: Vec<Value> = tools.iter().map(|t| json!({"name": t.name, "description": t.description, "input_schema": t.schema})).collect();
    let model = cfg.model.trim();
    let mut body = json!({
        "model": model,
        "max_tokens": MAX_TOKENS,
        "system": system,
        "messages": messages,
        // Caches the system prompt, tools and history between turns.
        "cache_control": {"type": "ephemeral"},
        "stream": true,
    });
    let mut headers = vec![
        header("Content-Type", "application/json"),
        header("Accept", "text/event-stream"),
        header("x-api-key", cfg.key.trim()),
        header("anthropic-version", "2023-06-01"),
        // Lets the browser app call the API directly (with the user's own key).
        header("anthropic-dangerous-direct-browser-access", "true"),
    ];
    if !tools.is_empty() {
        body["tools"] = json!(tools);
    }
    // A request a model declines is retried on another (Claude API only).
    if cfg.base() == "https://api.anthropic.com" && takes_fallback(model) {
        body["fallbacks"] = json!("default");
        headers.push(header("anthropic-beta", "server-side-fallback-2026-07-01"));
    }
    HttpRequest { method: "POST", url: format!("{}/v1/messages", cfg.base()), headers, body: json_body(&body) }
}

fn anthropic_reply(v: &Value) -> Result<Reply, String> {
    let content = v.get("content").and_then(Value::as_array).ok_or("the reply has no content")?;
    let mut text = String::new();
    let mut calls = Vec::new();
    for b in content {
        match b.get("type").and_then(Value::as_str) {
            Some("text") => text.push_str(b.get("text").and_then(Value::as_str).unwrap_or("")),
            Some("tool_use") => calls.push(ToolCall {
                id: b.get("id").and_then(Value::as_str).unwrap_or("").to_string(),
                name: b.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
                args: b.get("input").cloned().unwrap_or_else(|| json!({})),
            }),
            _ => {}
        }
    }
    let cut = match v.get("stop_reason").and_then(Value::as_str) {
        Some("max_tokens") => Some(Note::new("The reply reached its length limit.")),
        Some("refusal") => Some(
            v.pointer("/stop_details/explanation")
                .and_then(Value::as_str)
                .map_or_else(|| declined(String::new()), |e| declined(e.to_string())),
        ),
        _ => None,
    };
    // A refused reply's partial calls must not run.
    if v.get("stop_reason").and_then(Value::as_str) == Some("refusal") {
        calls.clear();
    }
    Ok(Reply { text, calls, native: Value::Array(content.clone()), notes: Vec::new(), cut, failure: None, usage: None })
}

// ---------------------------------------------------------------------------------------------
// Gemini

/// Gemini takes a subset of JSON Schema: an object needs properties, so a free-form object
/// parameter is sent as JSON text instead (the tools accept either).
fn gemini_schema(v: &Value) -> Value {
    match v {
        Value::Object(o) => {
            let is_object = o.get("type").and_then(Value::as_str) == Some("object");
            let has_props = o.get("properties").and_then(Value::as_object).is_some_and(|p| !p.is_empty());
            if is_object && !has_props {
                let desc = o.get("description").and_then(Value::as_str).unwrap_or("A JSON object");
                return json!({"type": "string", "description": format!("{desc} (as JSON text)")});
            }
            let mut out = Map::new();
            for (k, v) in o {
                if k == "additionalProperties" || k == "$schema" {
                    continue;
                }
                let v = if k == "properties" {
                    Value::Object(v.as_object().map(|p| p.iter().map(|(k, v)| (k.clone(), gemini_schema(v))).collect()).unwrap_or_default())
                } else if k == "items" {
                    gemini_schema(v)
                } else {
                    v.clone()
                };
                out.insert(k.clone(), v);
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// The prefix of call ids made up for Gemini calls that came without one.
const MADE_UP: &str = "rustgis-call-";

fn gemini_request(cfg: &Config, system: &str, turns: &[Turn], tools: &[ToolDef]) -> HttpRequest {
    let mut contents = Vec::new();
    for t in turns {
        match t {
            Turn::User(text, pictures) => contents.push(json!({"role": "user", "parts": user_parts(
                text,
                pictures,
                |t| json!({"text": t}),
                |p| json!({"inlineData": {"mimeType": p.mime, "data": p.base64()}}),
            )})),
            Turn::Assistant { native: Some((Api::Gemini, c)), .. } => contents.push(c.clone()),
            Turn::Assistant { text, calls, .. } => {
                let mut parts = Vec::new();
                if !text.trim().is_empty() {
                    parts.push(json!({"text": text}));
                }
                for c in calls {
                    parts.push(json!({"functionCall": {"name": c.name, "args": object(&c.args)}}));
                }
                if !parts.is_empty() {
                    contents.push(json!({"role": "model", "parts": parts}));
                }
            }
            Turn::Results(rs) => {
                let parts: Vec<Value> = rs
                    .iter()
                    .map(|r| {
                        let response = if r.error { json!({"error": r.content}) } else { json!({"result": r.content}) };
                        let mut f = json!({"name": r.name, "response": response});
                        // Ids Gemini gave (not the ones made up for it) go back with the result.
                        if !r.id.starts_with(MADE_UP) {
                            f["id"] = json!(r.id);
                        }
                        json!({"functionResponse": f})
                    })
                    .collect();
                // Pictures follow the responses, in the same content.
                let images =
                    rs.iter().flat_map(|r| &r.images).map(|i| json!({"inlineData": {"mimeType": "image/png", "data": i.base64()}}));
                let parts: Vec<Value> = parts.into_iter().chain(images).collect();
                contents.push(json!({"role": "user", "parts": parts}));
            }
        }
    }
    let decls: Vec<Value> =
        tools.iter().map(|t| json!({"name": t.name, "description": t.description, "parameters": gemini_schema(&t.schema)})).collect();
    let mut body = json!({
        "systemInstruction": {"parts": [{"text": system}]},
        "contents": contents,
    });
    if !decls.is_empty() {
        body["tools"] = json!([{"functionDeclarations": decls}]);
    }
    let model = cfg.model.trim().trim_start_matches("models/");
    HttpRequest {
        method: "POST",
        url: format!("{}/models/{}:streamGenerateContent?alt=sse", cfg.base(), model),
        headers: vec![
            header("Content-Type", "application/json"),
            header("Accept", "text/event-stream"),
            header("x-goog-api-key", cfg.key.trim()),
        ],
        body: json_body(&body),
    }
}

fn gemini_reply(v: &Value) -> Result<Reply, String> {
    let Some(cand) = v.get("candidates").and_then(|c| c.get(0)) else {
        let why = v.pointer("/promptFeedback/blockReason").and_then(Value::as_str).unwrap_or("no reason given");
        return Err(format!("Gemini sent no answer ({why})"));
    };
    let content = cand.get("content").cloned().unwrap_or_else(|| json!({"role": "model", "parts": []}));
    let mut text = String::new();
    let mut calls = Vec::new();
    for (i, p) in content.get("parts").and_then(Value::as_array).into_iter().flatten().enumerate() {
        if p.get("thought").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        if let Some(t) = p.get("text").and_then(Value::as_str) {
            text.push_str(t);
        }
        if let Some(f) = p.get("functionCall") {
            calls.push(ToolCall {
                id: f.get("id").and_then(Value::as_str).map_or_else(|| format!("{MADE_UP}{i}"), str::to_string),
                name: f.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
                args: f.get("args").cloned().unwrap_or_else(|| json!({})),
            });
        }
    }
    let cut = match cand.get("finishReason").and_then(Value::as_str) {
        Some("MAX_TOKENS") => Some(Note::new("The reply reached its length limit.")),
        Some(r @ ("SAFETY" | "RECITATION" | "BLOCKLIST" | "PROHIBITED_CONTENT" | "SPII")) => {
            Some(Note::with("Gemini stopped the reply ({reason}).", [("reason", r.to_string())]))
        }
        _ => None,
    };
    let mut native = content;
    if native.get("role").is_none() {
        native["role"] = json!("model");
    }
    Ok(Reply { text, calls, native, notes: Vec::new(), cut, failure: None, usage: None })
}

/// `v` if it is an object, else an empty one (providers require objects for tool input).
fn object(v: &Value) -> Value {
    if v.is_object() { v.clone() } else { json!({}) }
}

// ---------------------------------------------------------------------------------------------
// Model lists

/// The request listing the provider's models.
pub fn models_request(cfg: &Config) -> HttpRequest {
    let key = cfg.key.trim();
    match cfg.api() {
        Api::Converse | Api::Mantle => crate::bedrock::request(cfg, None),
        Api::OpenAi => {
            let mut headers = Vec::new();
            if !key.is_empty() {
                headers.push(header("Authorization", &format!("Bearer {key}")));
            }
            HttpRequest { method: "GET", url: format!("{}/models", cfg.base()), headers, body: None }
        }
        Api::Responses => HttpRequest { method: "GET", url: format!("{}/models", cfg.base()), headers: responses_headers(cfg), body: None },
        Api::Anthropic => HttpRequest {
            method: "GET",
            url: format!("{}/v1/models?limit=1000", cfg.base()),
            headers: vec![
                header("x-api-key", key),
                header("anthropic-version", "2023-06-01"),
                header("anthropic-dangerous-direct-browser-access", "true"),
            ],
            body: None,
        },
        Api::Gemini => HttpRequest {
            method: "GET",
            url: format!("{}/models?pageSize=1000", cfg.base()),
            headers: vec![header("x-goog-api-key", key)],
            body: None,
        },
    }
}

pub(crate) const MAX_MODELS: usize = 2000;

/// The model ids in a model list, sorted.
pub fn parse_models(api: Api, resp: &HttpResponse) -> Result<Vec<String>, String> {
    parse_models_with_notice(api, resp).map(|(ids, _)| ids)
}

/// A refresh can return usable models even if profile discovery was interrupted.
pub fn parse_models_with_notice(api: Api, resp: &HttpResponse) -> Result<(Vec<String>, Option<String>), String> {
    let v: Value = serde_json::from_slice(&resp.body).map_err(|_| http_error(resp))?;
    if !(200..300).contains(&resp.status) {
        return Err(error_message(&v).unwrap_or_else(|| http_error(resp)));
    }
    let mut ids: Vec<String> = match api {
        Api::OpenAi | Api::Mantle | Api::Converse | Api::Anthropic => v
            .get("data")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|m| m.get("id").and_then(Value::as_str))
            .map(str::to_string)
            .collect(),
        // A ChatGPT plan's catalog lists its models with a slug and whether they are shown.
        Api::Responses => v
            .get("models")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|m| m.get("visibility").and_then(Value::as_str) == Some("list"))
            .filter_map(|m| m.get("slug").and_then(Value::as_str))
            .map(str::to_string)
            .collect(),
        Api::Gemini => v
            .get("models")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|m| {
                m.get("supportedGenerationMethods")
                    .and_then(Value::as_array)
                    .is_some_and(|a| a.iter().any(|x| x.as_str() == Some("generateContent")))
            })
            .filter_map(|m| m.get("name").and_then(Value::as_str))
            .map(|n| n.trim_start_matches("models/").to_string())
            .collect(),
    };
    // An id with control characters could not be sent back, and would garble a terminal.
    ids.retain(|id| !id.chars().any(char::is_control));
    // The ChatGPT catalog comes in its own order (the first is the one to suggest).
    if api != Api::Responses {
        ids.sort();
        ids.dedup();
    }
    ids.truncate(MAX_MODELS);
    let notice = (api == Api::Converse && v["profilesIncomplete"] == true).then(|| {
        let cause = v["profileIssue"].as_str().map_or_else(String::new, |reason| format!("{reason}. "));
        format!("{cause}The Bedrock profile list is incomplete. Refresh again or enter a profile ID or ARN manually.")
    });
    Ok((ids, notice))
}

/// A model offered by the selected ChatGPT registration.
#[derive(Clone, Debug, PartialEq)]
pub struct Model {
    /// The identifier sent to inference.
    pub id: String,
    /// The catalog's display name.
    pub name: String,
    /// Reasoning support, or unknown for older catalogs.
    pub reasoning: Option<bool>,
    /// The reasoning efforts it takes; empty for catalogs that don't say.
    pub efforts: Vec<String>,
}

/// Reads the visible ChatGPT catalog, in server order.
pub fn parse_catalog(resp: &HttpResponse) -> Result<Vec<Model>, Error> {
    let v: Value = serde_json::from_slice(&resp.body).map_err(|_| Error::response(&Value::Null, resp))?;
    if !(200..300).contains(&resp.status) {
        return Err(Error::response(&v, resp));
    }
    Ok(v.get("models")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|m| m.get("visibility").and_then(Value::as_str) == Some("list"))
        .filter_map(|m| {
            let id = m.get("slug")?.as_str()?;
            let reasoning = m
                .get("supports_reasoning")
                .and_then(Value::as_bool)
                .or_else(|| m.get("supported_reasoning_levels").and_then(Value::as_array).map(|a| !a.is_empty()));
            // Each a name, or an object with one.
            let efforts = m.get("supported_reasoning_levels").and_then(Value::as_array).into_iter().flatten();
            let efforts = efforts
                .filter_map(|l| l.as_str().or_else(|| l.get("effort").and_then(Value::as_str)))
                .filter(|l| !l.is_empty() && l.len() <= 32)
                .take(16)
                .map(str::to_string)
                .collect();
            Some(Model { id: id.into(), name: m.get("display_name").and_then(Value::as_str).unwrap_or(id).into(), reasoning, efforts })
        })
        .take(2000)
        .collect())
}

/// Uses the first offered model when the current one is absent, and applies its capabilities.
pub fn use_catalog(cfg: &mut Config, models: &[Model], explicit: bool) {
    let selected = models.iter().find(|m| m.id == cfg.model).or_else(|| if explicit { None } else { models.first() });
    cfg.reasoning = selected.and_then(|m| m.reasoning);
    cfg.efforts = selected.map(|m| m.efforts.clone()).unwrap_or_default();
    if let Some(model) = selected {
        cfg.model = model.id.clone();
    }
}

#[cfg(test)]
mod retry_clock_tests {
    #[test]
    fn a_date_that_does_not_exist_is_not_a_wait() {
        // 31 February once rolled over to 3 March.
        assert_eq!(super::http_date_wait("Sun, 31 Feb 2030 00:00:00 GMT"), None);
    }

    #[test]
    fn missing_clock_never_shortens_a_valid_http_date_wait() {
        assert!(super::date_delay(1000, None).is_infinite());
        assert_eq!(super::date_delay(1000, Some(998)), 2.0);
        assert_eq!(super::date_delay(1000, Some(1002)), 0.0);
        assert!(super::date_delay(1000, Some(1)) > 120.0);
    }
}
