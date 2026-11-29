//! HTTP steps: one request, sent from the OpSkills server, and what came back.

use std::io::Read;
use std::time::{Duration, Instant};

/// How much of an answer is read. The rest is neither shown nor kept.
pub const MAX_RESPONSE: usize = 64 * 1024;

/// A request with every reference already filled in.
pub struct Request {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
    pub follow_redirects: bool,
    pub timeout: Duration,
}

pub struct Response {
    pub status: u16,
    /// The standard words for the status, like "OK" or "Not Found"; empty when unknown.
    pub reason: String,
    /// At most `MAX_RESPONSE` bytes.
    pub body: Vec<u8>,
    /// The answer was longer than what was read.
    pub truncated: bool,
    pub took: Duration,
}

impl Response {
    /// "200 OK" or "599".
    pub fn status_line(&self) -> String {
        if self.reason.is_empty() { self.status.to_string() } else { format!("{} {}", self.status, self.reason) }
    }

    /// The answer as JSON, when all of it was read and it is JSON.
    pub fn json(&self) -> Option<serde_json::Value> {
        if self.truncated || self.body.is_empty() {
            return None;
        }
        serde_json::from_slice(&self.body).ok()
    }
}

/// The type a body is sent as when the step names none: JSON when it looks like JSON.
fn content_type(body: &str) -> &'static str {
    match body.trim_start().chars().next() {
        Some('{') | Some('[') => "application/json",
        _ => "text/plain; charset=utf-8",
    }
}

/// Why a request brought no answer.
#[derive(Debug, PartialEq)]
pub enum SendError {
    /// Nothing came back within the step's timeout.
    TimedOut,
    Failed(String),
}

/// Send the request and read the start of the answer. Blocks for up to `timeout`.
pub fn send(req: &Request) -> Result<Response, SendError> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(req.timeout))
        .http_status_as_error(false)
        .max_redirects(if req.follow_redirects { 5 } else { 0 })
        .user_agent(format!("OpSkills/{}", crate::VERSION))
        .build()
        .into();
    let mut builder = ureq::http::Request::builder().method(req.method.as_str()).uri(req.url.as_str());
    for (name, value) in &req.headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    let bad = |e: ureq::http::Error| SendError::Failed(format!("The request couldn't be built: {e}."));
    let started = Instant::now();
    let result = match &req.body {
        Some(body) => {
            if !req.headers.iter().any(|(name, _)| name.eq_ignore_ascii_case("content-type")) {
                builder = builder.header("Content-Type", content_type(body));
            }
            agent.run(builder.body(body.as_str()).map_err(bad)?)
        }
        None => agent.run(builder.body(()).map_err(bad)?),
    };
    let mut res = result.map_err(|e| match e {
        ureq::Error::Timeout(_) => SendError::TimedOut,
        ureq::Error::TooManyRedirects => SendError::Failed("The request was redirected more than 5 times.".to_string()),
        other => SendError::Failed(format!("The request failed: {other}.")),
    })?;
    let status = res.status();
    let mut body = Vec::new();
    res.body_mut().as_reader().take(MAX_RESPONSE as u64 + 1).read_to_end(&mut body).map_err(|e| SendError::Failed(format!("Reading the answer failed: {e}.")))?;
    let truncated = body.len() > MAX_RESPONSE;
    body.truncate(MAX_RESPONSE);
    Ok(Response { status: status.as_u16(), reason: status.canonical_reason().unwrap_or("").to_string(), body, truncated, took: started.elapsed() })
}

/// The value at `path` (the part after `json.`) in an answer, as text: a string as it
/// is, a number or boolean as written, null as nothing, and a list or object as JSON.
pub fn json_at(doc: &serde_json::Value, path: &str) -> Option<String> {
    let mut at = doc;
    for part in path.split('.') {
        at = match at {
            serde_json::Value::Object(map) => map.get(part)?,
            serde_json::Value::Array(items) => items.get(part.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(match at {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Null => String::new(),
        other => other.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_paths_walk_objects_and_lists() {
        let doc = serde_json::json!({"id": 7, "ok": true, "none": null, "name": "web-1", "items": [{"id": "a"}, {"id": "b"}], "meta": {"tags": ["x", "y"]}});
        assert_eq!(json_at(&doc, "id").as_deref(), Some("7"));
        assert_eq!(json_at(&doc, "ok").as_deref(), Some("true"));
        assert_eq!(json_at(&doc, "none").as_deref(), Some(""));
        assert_eq!(json_at(&doc, "name").as_deref(), Some("web-1"));
        assert_eq!(json_at(&doc, "items.1.id").as_deref(), Some("b"));
        assert_eq!(json_at(&doc, "meta.tags").as_deref(), Some(r#"["x","y"]"#));
        assert_eq!(json_at(&doc, "items.2.id"), None);
        assert_eq!(json_at(&doc, "name.first"), None);
        assert_eq!(json_at(&doc, "missing"), None);
    }

    #[test]
    fn a_body_is_sent_as_json_when_it_looks_like_json() {
        assert_eq!(content_type(r#" {"a": 1}"#), "application/json");
        assert_eq!(content_type("[1]"), "application/json");
        assert_eq!(content_type("name=web"), "text/plain; charset=utf-8");
    }
}
