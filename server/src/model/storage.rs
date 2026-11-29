//! Where ended runs' output is kept: the data folder, or an S3-compatible bucket.

use serde::{Deserialize, Serialize};

/// The settings record: S3-compatible storage, or none (the data folder).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct OutputStorage {
    #[serde(default)]
    pub s3: Option<S3Settings>,
}

/// An S3-compatible bucket (AWS S3, MinIO, Cloudflare R2, Backblaze B2 and others).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct S3Settings {
    /// Like `https://s3.us-east-1.amazonaws.com` or `http://minio.internal:9000`.
    pub endpoint: String,
    /// `us-east-1`; `auto` for Cloudflare R2.
    pub region: String,
    pub bucket: String,
    /// Put before each object's name, like `opskills/`.
    #[serde(default)]
    pub prefix: String,
    /// `https://endpoint/bucket/key` instead of `https://bucket.endpoint/key` (MinIO).
    #[serde(default)]
    pub path_style: bool,
    /// The secret holding the access key id: a shared secret like
    /// `shared/s3/ACCESS_KEY_ID`, or a secret of the default workspace.
    pub access_key_secret: String,
    /// The secret holding the secret access key.
    pub secret_key_secret: String,
}

impl S3Settings {
    /// Check and tidy the settings.
    pub fn validate(mut self) -> Result<S3Settings, String> {
        self.endpoint = self.endpoint.trim().trim_end_matches('/').to_string();
        let rest = self.endpoint.strip_prefix("https://").or_else(|| self.endpoint.strip_prefix("http://")).ok_or("The endpoint must start with https:// (or http:// on your own network).")?;
        if rest.is_empty() || rest.contains(['/', '?', '#', '@', ' ']) {
            return Err("The endpoint is a host name and optional port only, like https://s3.us-east-1.amazonaws.com.".into());
        }
        self.region = self.region.trim().to_string();
        if self.region.is_empty() || self.region.len() > 40 || !self.region.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-') {
            return Err("The region is like us-east-1 (auto for Cloudflare R2).".into());
        }
        self.bucket = self.bucket.trim().to_string();
        let b = &self.bucket;
        if !(3..=63).contains(&b.len()) || !b.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '.') || b.starts_with(['-', '.']) || b.ends_with(['-', '.']) {
            return Err("A bucket name is 3 to 63 lowercase letters, digits, dots and dashes.".into());
        }
        self.prefix = self.prefix.trim().trim_start_matches('/').to_string();
        if self.prefix.len() > 200 || !self.prefix.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_' | '.')) || self.prefix.contains("//") || self.prefix.contains("..") {
            return Err("The prefix is up to 200 letters, digits and / - _ ., like opskills/.".into());
        }
        self.access_key_secret = self.access_key_secret.trim().to_string();
        self.secret_key_secret = self.secret_key_secret.trim().to_string();
        if self.access_key_secret.is_empty() || self.secret_key_secret.is_empty() {
            return Err("Choose the secrets holding the access key id and the secret access key.".into());
        }
        Ok(self)
    }

    /// The object name for a run's output.
    pub fn key(&self, run_id: &str) -> String {
        format!("{}{run_id}.jsonl.gz", self.prefix)
    }

    /// Whether `reference` names one of the secrets these settings use.
    pub fn uses_secret(&self, reference: &str) -> bool {
        self.access_key_secret == reference || self.secret_key_secret == reference
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s3() -> S3Settings {
        S3Settings {
            endpoint: "https://s3.us-east-1.amazonaws.com/".into(),
            region: "us-east-1".into(),
            bucket: "acme-runs".into(),
            prefix: "/opskills/".into(),
            path_style: false,
            access_key_secret: "shared/s3/ACCESS_KEY_ID".into(),
            secret_key_secret: "shared/s3/SECRET_ACCESS_KEY".into(),
        }
    }

    #[test]
    fn settings_are_checked_and_tidied() {
        let ok = s3().validate().unwrap();
        assert_eq!((ok.endpoint.as_str(), ok.prefix.as_str()), ("https://s3.us-east-1.amazonaws.com", "opskills/"));
        assert_eq!(ok.key("0193-x"), "opskills/0193-x.jsonl.gz");
        for bad in [
            S3Settings { endpoint: "s3.amazonaws.com".into(), ..s3() },
            S3Settings { endpoint: "https://s3.example/path".into(), ..s3() },
            S3Settings { endpoint: "https://user@s3.example".into(), ..s3() },
            S3Settings { region: "US East".into(), ..s3() },
            S3Settings { bucket: "Acme_Runs".into(), ..s3() },
            S3Settings { bucket: "ab".into(), ..s3() },
            S3Settings { prefix: "a/../b".into(), ..s3() },
            S3Settings { prefix: "runs?x".into(), ..s3() },
            S3Settings { access_key_secret: " ".into(), ..s3() },
        ] {
            assert!(bad.clone().validate().is_err(), "{bad:?}");
        }
    }
}
