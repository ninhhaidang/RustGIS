//! A pasted layer address can supply one reusable login. Preview and `connection.login` use
//! the same checks; the command never relies on a preview, or picks a connection by origin.

use super::{CmdResult, Connection, Reopened, Session, Value, arcgis_token, finished_login, insecure_flag, remember_flag, web};
use crate::connections::{Connections, login_origin};
use crate::render::rustgis_tiles::logins;
use rustgis_data::address::{NameClass, Public, QueryNames, form_decode, name_class, normalized_name, percent_decode, public_web_address};
use rustgis_data::secrets::Secret;

/// The public parts of an offer. Never print the input or pass it to the layer command.
pub struct TokenOffer {
    pub address: String,
    pub origin: String,
    pub name: String,
    value: Secret,
}

impl TokenOffer {
    /// A configured login is off limits even if logged out, expired or missing its secret.
    pub fn matches(&self, s: &Session, c: &Connection) -> bool {
        c.auth.is_empty()
            && !c.remembered
            && web::is_service(c)
            && !s.database_logins.has_session_password(&c.id)
            && !web::logged_in(s, c)
            && login_origin(c).as_deref() == Some(self.origin.as_str())
            && (!self.arcgis(c) || arcgis_token::valid_token(self.value.expose()))
    }

    pub fn arcgis(&self, c: &Connection) -> bool {
        c.kind == "arcgis" && self.name == "token"
    }
}

/// Recognize only reusable parameter names, not every name the redactor withholds. Never
/// turn a signature, a second credential or an expiry into a general-purpose login. Bound
/// the work on a pasted address (this preview runs while typing); longer ones still add as is.
pub fn token_offer(url: &str) -> Option<TokenOffer> {
    if url.len() > 16 * 1024 || !url.contains('?') || url.contains('#') || rustgis_data::login_address::is_wrapper(url) {
        return None;
    }
    let origin = logins::origin(url)?;
    let (_, query) = url.split_once('?')?;
    if query.contains(';') {
        return None;
    }
    let context = QueryNames::of(query);
    let mut found = None;
    for pair in query.split('&') {
        let (raw, value) = pair.split_once('=').unwrap_or((pair, ""));
        let key = normalized_name(raw)?;
        match name_class(raw, &context) {
            NameClass::Plain => {
                if key.starts_with("expir")
                    || matches!(
                        key.as_str(),
                        "exp" | "ttl" | "se" | "sv" | "policy" | "keypairid" | "signed" | "hmac" | "awsaccesskeyid" | "googleaccessid"
                    )
                {
                    return None;
                }
            }
            NameClass::Credential
                if found.is_none()
                    && matches!(key.as_str(), "token" | "accesstoken" | "apikey" | "key" | "appid" | "clientkey" | "subscriptionkey") =>
            {
                let name = form_decode(raw);
                // A raw plus may be literal or a form space. Do not guess, repair escapes or
                // turn a template variable or a self-contained JWT into a reusable API key.
                if !logins::valid_query_name(&name)
                    || value.contains(['+', '{', '}'])
                    || value.split('%').skip(1).any(|s| !s.as_bytes().get(..2).is_some_and(|p| p.iter().all(u8::is_ascii_hexdigit)))
                {
                    return None;
                }
                let decoded = form_decode(value);
                if !logins::valid_value(&decoded)
                    || decoded.contains(['\u{fffd}', '{', '}'])
                    || decoded.trim() != decoded
                    || (decoded.starts_with("eyJ") && decoded.split('.').count() >= 3)
                    // A CDN edge token can carry its own expiry, path and signature
                    // inside one query parameter, including encoded separators.
                    || decoded.split('~').any(|field| {
                        field.split_once('=').is_some_and(|(key, _)| {
                            key.eq_ignore_ascii_case("exp") || key.eq_ignore_ascii_case("acl") || key.eq_ignore_ascii_case("hmac")
                        })
                    })
                {
                    return None;
                }
                found = Some((name, value, decoded));
            }
            _ => return None,
        }
    }
    let (name, raw, decoded) = found?;
    // The usual redactor must agree about exactly what is being taken out, and the layer
    // must not carry a second copy under a public name.
    let Public::Changed { address, removed: 1 } = public_web_address(url) else { return None };
    if address != logins::without_query_parameter(url, &name) || leaves_copy(&address, raw, &decoded) {
        return None;
    }
    Some(TokenOffer { address, origin, name, value: Secret::new(decoded) })
}

/// A whole host label can coincide with the key (#6258): the chosen connection already
/// names that host. `origin` has ruled out user info and escaped hosts. Only label characters
/// can take this exception, so a match can't straddle a delimiter or hide in the port.
fn leaves_copy(address: &str, raw: &str, decoded: &str) -> bool {
    let mut check = address;
    if decoded.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && let Some((scheme, rest)) = address.split_once("://")
        && let Some(host) = rest.split([':', '/', '?']).next()
        && host.split('.').any(|label| label == decoded)
    {
        if scheme.contains(decoded) || host.split('.').any(|label| label != decoded && label.contains(decoded)) {
            return true;
        }
        check = rest.strip_prefix(host).unwrap_or(address);
    }
    check.contains(raw)
        || form_decode(check).contains(decoded)
        // A literal plus in a path is not a form space.
        || (decoded.contains('+') && check.contains('+') && percent_decode(check).contains(decoded))
}

const INVALID: &str = "Give a layer address with one reusable token and choose a saved connection without a login at the same origin.";

/// Configure and log in together: a failed activation (including a full redaction registry)
/// leaves no edit behind. Unlike editing a login, this never deletes or replaces a store entry.
pub(super) fn move_token(s: &mut Session, p: &Value, mut c: Connection, url: &Value) -> CmdResult {
    if ["password", "apiKey", "token", "expiresAt", "accessKeyId", "secretAccessKey", "sessionToken"].iter().any(|key| p.get(key).is_some())
    {
        return Err("moveToken is used instead of other credentials".into());
    }
    let offer = url.as_str().and_then(token_offer).filter(|o| o.matches(s, &c)).ok_or(INVALID)?;
    let remember = remember_flag(p)?;
    let insecure = insecure_flag(p)?;
    if offer.origin.starts_with("http://") && !insecure {
        return Err(web::INSECURE.into());
    }
    let secret = if offer.arcgis(&c) {
        c.auth = "arcgis".into();
        arcgis_token::Credential::new(offer.value.expose(), None)?.payload()
    } else {
        c.auth = "query".into();
        c.key_name = offer.name;
        offer.value
    };
    let id = c.id.clone();
    let (mut prepared, stripped) = s.connections.prepare_update(&id, c)?;
    if stripped || login_origin(&prepared) != Some(offer.origin) {
        return Err(INVALID.into());
    }
    web::check_login_secret(&prepared, secret.expose())?;
    // Activation registers the query name before it sends anything. It cannot change the
    // saved definitions. Don't treat this move as an answer to a missing project connection.
    web::activate(s, &prepared, Some(&secret), insecure)?;
    let slot = s.connections.connections.iter_mut().find(|row| row.id == id).ok_or(INVALID)?;
    let mut result = Reopened::default();
    if remember {
        prepared.remembered = web::save_new(s.database_logins.secret_store(), &prepared, secret.expose());
        if !prepared.remembered {
            result.warning = Some(web::NOT_REMEMBERED);
        }
    }
    let saved = Connections::commit_update(slot, &mut s.connections.generation, prepared);
    if saved.auth == "query" {
        let before = s.connections.redaction_counts();
        s.connections.refresh_redaction();
        for notice in s.connections.redaction_notices_since(before) {
            s.warn(notice);
        }
    }
    finished_login(s, saved, false, result)
}
