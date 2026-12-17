//! Sign the final HTTP request on the worker. Never put IAM secrets in settings.
use super::{IamMode, SIGV4, iam_mode, region, s3};
use crate::provider::HttpRequest;
use crate::{Error, error::TransportFailure};
use serde_json::Value;
use std::process::{Command, Stdio};
use std::time::Duration;
use web_time::Instant;

type Headers = Vec<(String, String)>;
const EXPORT_LIMIT: u64 = 64 << 10;

fn exported(bytes: &[u8]) -> Result<s3::Credentials, Error> {
    let error = "The AWS CLI did not return valid process credentials.";
    let v: Value = serde_json::from_slice(bytes).map_err(|_| error)?;
    if v["Version"] != 1 {
        return Err(error.into());
    }
    Ok(s3::Credentials {
        access_key_id: v["AccessKeyId"].as_str().ok_or(error)?.into(),
        secret_access_key: v["SecretAccessKey"].as_str().ok_or(error)?.into(),
        session_token: v["SessionToken"].as_str().map(String::from),
    })
}

/// Runs `cmd` until `deadline`, draining stdout within [`EXPORT_LIMIT`] and reaping on timeout.
fn run_command_until(mut cmd: Command, deadline: Instant) -> Result<Vec<u8>, Error> {
    if Instant::now() >= deadline {
        return Err(Error::transport(TransportFailure::Timeout, "Timed out waiting for aws configure export-credentials."));
    }
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "Cannot run aws configure export-credentials. Install the AWS CLI v2.")?;
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Err("The AWS CLI could not export credentials. Check AWS_PROFILE and your sign-in.".into());
    };
    let reader = match rustgis_engine::data::process::drain_bounded(stdout, EXPORT_LIMIT) {
        Ok(reader) => reader,
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err("The AWS CLI could not export credentials. Check AWS_PROFILE and your sign-in.".into());
        }
    };
    let mut status = None;
    let status = loop {
        if status.is_none() {
            match child.try_wait() {
                Ok(Some(done)) => status = Some(done),
                Ok(None) => {}
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("The AWS CLI could not export credentials. Check AWS_PROFILE and your sign-in.".into());
                }
            }
        }
        if let Some(done) = status
            && reader.is_finished()
        {
            break done;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            if status.is_none() {
                let _ = child.kill();
                let _ = child.wait();
            }
            return Err(Error::transport(TransportFailure::Timeout, "Timed out waiting for aws configure export-credentials."));
        }
        std::thread::sleep(Duration::from_millis(20).min(left));
    };
    let (stdout, cut) = reader.join().map_err(|_| "The AWS CLI could not export credentials. Check AWS_PROFILE and your sign-in.")?;
    if !status.success() {
        return Err("The AWS CLI could not export credentials. Check AWS_PROFILE and your sign-in.".into());
    }
    if cut {
        return Err("The AWS CLI did not return valid process credentials.".into());
    }
    Ok(stdout)
}

fn credentials(deadline: Instant) -> Result<s3::Credentials, Error> {
    let env = |key: &str| std::env::var(key).ok().filter(|s| !s.is_empty());
    let profile = env("AWS_PROFILE").unwrap_or_else(|| "default".into());
    match iam_mode() {
        Some(IamMode::Cli) => {
            let mut cmd = Command::new("aws");
            cmd.args(["configure", "export-credentials", "--format", "process", "--profile", &profile]);
            exported(&run_command_until(cmd, deadline)?)
        }
        Some(IamMode::Static) => match (env("AWS_ACCESS_KEY_ID"), env("AWS_SECRET_ACCESS_KEY")) {
            (Some(access_key_id), Some(secret_access_key)) => {
                Ok(s3::Credentials { access_key_id, secret_access_key, session_token: env("AWS_SESSION_TOKEN") })
            }
            (None, None) => s3::load_profile(&profile).credentials.ok_or_else(|| {
                "No static keys in this AWS profile. For SSO or AssumeRole set RUSTGIS_BEDROCK_USE_AWS_CREDENTIALS=cli.".into()
            }),
            _ => Err("Set both AWS_ACCESS_KEY_ID and AWS_SECRET_ACCESS_KEY.".into()),
        },
        None => Err("AWS credentials are disabled for Bedrock.".into()),
    }
}

/// The only requests that use the machine's identity have the explicit preset's
/// signing marker and an AWS destination. A bearer key never triggers discovery.
pub(crate) fn headers(req: &HttpRequest, deadline: Instant) -> Result<Option<Headers>, Error> {
    if !req.headers.iter().any(|(k, v)| k == "Authorization" && v == SIGV4) {
        return Ok(None);
    }
    sign(req, || credentials(deadline), s3::signing_date).map(Some)
}

fn sign(
    req: &HttpRequest,
    resolve: impl FnOnce() -> Result<s3::Credentials, Error>,
    now: impl FnOnce() -> String,
) -> Result<Headers, Error> {
    let invalid = "Invalid AWS destination for Bedrock.";
    let (host, path) = req.url.trim().strip_prefix("https://").and_then(|s| s.split_once('/')).ok_or(invalid)?;
    let (service, region) = ["bedrock", "bedrock-mantle", "catalog"]
        .into_iter()
        .find_map(|service| region(host, service).map(|r| (service, r)))
        .ok_or(invalid)?;
    let service = if service == "catalog" { "bedrock" } else { service };
    let cr = resolve()?;
    s3::check_credentials(&cr)?;
    let date = now();
    let mut headers: Headers = req.headers.iter().filter(|(k, _)| k != "Authorization").cloned().collect();
    headers.push(("x-amz-date".into(), date.clone()));
    if let Some(token) = &cr.session_token {
        headers.push(("x-amz-security-token".into(), token.clone()));
    }
    headers.push(("host".into(), host.into()));
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    // Unlike S3, Bedrock canonicalizes the already escaped wire path again.
    let canonical = s3::Request {
        method: req.method,
        path: &format!("/{}", s3::encode(path, false)),
        query,
        headers: &headers,
        payload_hash: &s3::payload_hash(req.body.as_deref().unwrap_or_default().as_bytes()),
    };
    let authorization = s3::authorization(&canonical, region, service, &date, &cr);
    headers.pop(); // ureq supplies Host.
    headers.push(("Authorization".into(), authorization));
    Ok(headers)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_the_encoded_profile_and_exact_body_with_the_session_token() {
        let mut req = HttpRequest {
            method: "POST",
            url: concat!(
                "https://bedrock-runtime.us-east-1.amazonaws.com/model/",
                "arn%3Aaws%3Abedrock%3Aus-east-1%3A123456789012%3Ainference-profile%2Ftest%3A0/converse"
            )
            .into(),
            headers: vec![("Content-Type".into(), "application/json".into()), ("Authorization".into(), SIGV4.into())],
            body: Some("{}".into()),
        };
        let creds = || exported(br#"{"Version":1,"AccessKeyId":"test-id","SecretAccessKey":"test-secret","SessionToken":"test-token"}"#);
        let date = || "20261217T120000Z".to_string();
        let signed = sign(&req, creds, date).unwrap();
        assert!(signed.contains(&("x-amz-security-token".into(), "test-token".into())));
        // Independently computed with OpenSSL, including %253A and %252F in the canonical path.
        assert!(signed.iter().any(
            |(k, v)| k == "Authorization" && v.ends_with("Signature=084abeaf93a9423f71b192c1764165974254bd745a6c7b1f3c9a8910b55249d4")
        ));
        req.body = Some("{ }".into());
        assert_ne!(signed, sign(&req, creds, date).unwrap());
        req.url = "https://bedrock-mantle.us-east-1.api.aws/v1/chat/completions".into();
        assert!(sign(&req, creds, date).unwrap().iter().any(|(_, v)| v.contains("/us-east-1/bedrock-mantle/aws4_request")));
        req.url = "https://bedrock-runtime.us-east-1.amazonaws.com.example.org/model/x/converse".into();
        assert!(sign(&req, || panic!("unexpected credential lookup"), date).is_err());
    }

    #[test]
    fn signing_date_is_read_after_credentials_resolve() {
        let req = HttpRequest {
            method: "POST",
            url: "https://bedrock-mantle.us-east-1.api.aws/v1/chat/completions".into(),
            headers: vec![("Authorization".into(), SIGV4.into())],
            body: Some("{}".into()),
        };
        let resolved = std::cell::Cell::new(false);
        let signed = sign(
            &req,
            || {
                resolved.set(true);
                exported(br#"{"Version":1,"AccessKeyId":"test-id","SecretAccessKey":"test-secret"}"#)
            },
            || {
                assert!(resolved.get(), "signing date read before credentials resolved");
                "20261217T120000Z".into()
            },
        )
        .unwrap();
        assert!(signed.contains(&("x-amz-date".into(), "20261217T120000Z".into())));
    }

    #[cfg(unix)]
    #[test]
    fn credential_export_stops_at_the_request_deadline() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "sleep 10"]);
        let err = run_command_until(cmd, Instant::now() + Duration::from_millis(50)).unwrap_err();
        assert_eq!(err.transport, Some(TransportFailure::Timeout));
    }

    #[cfg(unix)]
    #[test]
    fn credential_export_stops_at_deadline_when_grandchild_holds_stdout() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "(sleep 2) &"]);
        let started = Instant::now();
        let err = run_command_until(cmd, started + Duration::from_millis(50)).unwrap_err();
        assert_eq!(err.transport, Some(TransportFailure::Timeout));
        assert!(started.elapsed() < Duration::from_secs(1));
    }
}
