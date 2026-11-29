//! A small client for S3-compatible object storage: put, get and delete one object,
//! signed with AWS Signature Version 4. Works with AWS S3, MinIO, Cloudflare R2,
//! Backblaze B2 and others that speak the S3 API.

use std::time::Duration;

use crate::model::S3Settings;
use crate::sigv4::{self, Credentials, Request};

/// The largest object read back: far more than a run's output, compressed.
const MAX_OBJECT: u64 = 256 * 1024 * 1024;

pub struct S3 {
    settings: S3Settings,
    creds: Credentials,
    agent: ureq::Agent,
}

impl S3 {
    pub fn new(settings: S3Settings, access_key_id: String, secret_access_key: String) -> S3 {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(120)))
            .timeout_connect(Some(Duration::from_secs(10)))
            .http_status_as_error(false)
            .max_redirects(0)
            .build()
            .into();
        S3 { settings, creds: Credentials { access_key_id, secret_access_key, session_token: None }, agent }
    }

    /// A client for `settings`, with its keys read from the vault.
    pub fn open(store: &crate::store::Store, vault: &crate::vault::Vault, settings: &S3Settings) -> Result<S3, String> {
        let id = crate::secret_refs::server_value(store, vault, &settings.access_key_secret).map_err(|e| format!("the access key id can't be read: {e}"))?;
        let secret = crate::secret_refs::server_value(store, vault, &settings.secret_key_secret).map_err(|e| format!("the secret access key can't be read: {e}"))?;
        Ok(S3::new(settings.clone(), id.trim().to_string(), secret.trim().to_string()))
    }

    pub fn settings(&self) -> &S3Settings {
        &self.settings
    }

    /// The URL, `Host` header and path to sign for an object.
    fn locate(&self, key: &str) -> (String, String, String) {
        let s = &self.settings;
        let (scheme, host) = s.endpoint.split_once("://").unwrap_or(("https", &s.endpoint));
        let (host, path) = if s.path_style { (host.to_string(), format!("/{}/{key}", s.bucket)) } else { (format!("{}.{host}", s.bucket), format!("/{key}")) };
        (format!("{scheme}://{host}{path}"), host, path)
    }

    /// Send a signed request; the status and body, or why it couldn't be sent.
    fn send(&self, method: &str, key: &str, body: &[u8]) -> Result<(u16, Vec<u8>), String> {
        let (url, host, path) = self.locate(key);
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let amz_date = sigv4::amz_date(now);
        let payload = sigv4::sha256_hex(body);
        let headers = [("host", host.clone()), ("x-amz-content-sha256", payload.clone()), ("x-amz-date", amz_date.clone())];
        let req = Request { method, path: &path, query: "", headers: &headers, body };
        let auth = sigv4::authorization(&self.creds, &self.settings.region, "s3", &amz_date, &req);
        let sent = match method {
            "PUT" => self.agent.put(&url).header("authorization", &auth).header("x-amz-content-sha256", &payload).header("x-amz-date", &amz_date).header("content-type", "application/gzip").send(body),
            "GET" => self.agent.get(&url).header("authorization", &auth).header("x-amz-content-sha256", &payload).header("x-amz-date", &amz_date).call(),
            "DELETE" => self.agent.delete(&url).header("authorization", &auth).header("x-amz-content-sha256", &payload).header("x-amz-date", &amz_date).call(),
            _ => return Err(format!("unsupported method {method}")),
        };
        let mut res = sent.map_err(|e| format!("couldn't reach {host}: {e}"))?;
        let status = res.status().as_u16();
        let body = res.body_mut().with_config().limit(MAX_OBJECT).read_to_vec().map_err(|e| format!("reading the answer from {host}: {e}"))?;
        Ok((status, body))
    }

    fn failure(&self, what: &str, status: u16, body: &[u8]) -> String {
        let text = String::from_utf8_lossy(body);
        let tag = |name: &str| text.split(&format!("<{name}>")).nth(1).and_then(|rest| rest.split(&format!("</{name}>")).next()).map(str::to_string);
        let why = match (tag("Code"), tag("Message")) {
            (Some(code), Some(msg)) => format!("{code}: {msg}"),
            (Some(code), None) => code,
            _ => format!("HTTP {status}"),
        };
        format!("{what} in bucket {} failed ({why})", self.settings.bucket)
    }

    pub fn put(&self, key: &str, body: &[u8]) -> Result<(), String> {
        match self.send("PUT", key, body)? {
            (200..=299, _) => Ok(()),
            (status, b) => Err(self.failure("storing an object", status, &b)),
        }
    }

    /// An object's bytes; `Ok(None)` when it isn't there.
    pub fn get(&self, key: &str) -> Result<Option<Vec<u8>>, String> {
        match self.send("GET", key, b"")? {
            (200..=299, b) => Ok(Some(b)),
            (404, _) => Ok(None),
            (status, b) => Err(self.failure("reading an object", status, &b)),
        }
    }

    pub fn delete(&self, key: &str) -> Result<(), String> {
        match self.send("DELETE", key, b"")? {
            (200..=299 | 404, _) => Ok(()),
            (status, b) => Err(self.failure("deleting an object", status, &b)),
        }
    }

    /// Store, read back and delete a small object, to check the settings work.
    pub fn check(&self) -> Result<String, String> {
        let key = format!("{}opskills-check-{}.txt", self.settings.prefix, uuid::Uuid::now_v7());
        let body = b"OpSkills checks it can store run output here.\n";
        self.put(&key, body)?;
        let back = self.get(&key)?.ok_or("the object stored a moment ago can't be read back")?;
        if back != body {
            return Err("the object read back differs from the one stored".into());
        }
        self.delete(&key)?;
        Ok(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(path_style: bool) -> S3Settings {
        S3Settings {
            endpoint: "http://minio.internal:9000".into(),
            region: "us-east-1".into(),
            bucket: "acme-runs".into(),
            prefix: "opskills/".into(),
            path_style,
            access_key_secret: "a".into(),
            secret_key_secret: "b".into(),
        }
    }

    #[test]
    fn objects_are_addressed_by_host_or_path() {
        let s = S3::new(settings(false), "id".into(), "secret".into());
        assert_eq!(s.locate("opskills/r1.jsonl.gz"), ("http://acme-runs.minio.internal:9000/opskills/r1.jsonl.gz".into(), "acme-runs.minio.internal:9000".into(), "/opskills/r1.jsonl.gz".into()));
        let s = S3::new(settings(true), "id".into(), "secret".into());
        assert_eq!(s.locate("opskills/r1.jsonl.gz").0, "http://minio.internal:9000/acme-runs/opskills/r1.jsonl.gz");
        assert_eq!(s.failure("x", 403, b"<Error><Code>AccessDenied</Code><Message>Access Denied</Message></Error>"), "x in bucket acme-runs failed (AccessDenied: Access Denied)");
    }
}
