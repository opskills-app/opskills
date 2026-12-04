//! Notifications about runs: email through the configured SMTP server, a JSON POST to a
//! webhook URL, or a plugin's program. Sending never holds up a run, and each result is
//! recorded on the run so people can see whether a message went out.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::config::{Config, Email};
use crate::executor::{human_duration, run_number};
use crate::model::{HeaderPart, Notification, NotifyEvent, Piece, PluginNotify, Provides, Run, SettingKind, Status, WebhookAuth, check_webhook_url, header_parts, now_ms, placeholders, webhook_parts};
use crate::store::Store;
use crate::vault::Vault;

type Headers = Vec<(String, String)>;

/// Output lines included when a run fails.
const TAIL_LINES: usize = 20;
/// Waits between webhook attempts when the receiver is down or answers 5xx or 429.
#[cfg(not(test))]
const RETRY_DELAYS: [Duration; 2] = [Duration::from_secs(2), Duration::from_secs(10)];
#[cfg(test)]
const RETRY_DELAYS: [Duration; 2] = [Duration::from_millis(20), Duration::from_millis(40)];
/// How long a plugin's program has to send a notification.
#[cfg(not(test))]
pub const PLUGIN_TIMEOUT: Duration = Duration::from_secs(60);
#[cfg(test)]
pub const PLUGIN_TIMEOUT: Duration = Duration::from_secs(3);
/// The longest `::notice` text kept, and the longest error kept from a plugin.
const NOTICE_CHARS: usize = 300;
const ERROR_CHARS: usize = 400;

/// The outcome of one notification, kept with the run.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Notice {
    pub at: u64,
    pub event: NotifyEvent,
    pub target: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// What a plugin said it did, from its `::notice` line, like "Created ACME-123".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// What gets sent: a subject and text for email, and a JSON body for webhooks. A plugin
/// gets the JSON body with the run's hosts and how each fared.
pub struct Message {
    pub event: &'static str,
    pub subject: String,
    pub body: String,
    pub json: serde_json::Value,
    pub hosts: serde_json::Value,
}

pub struct Notifier {
    /// From the config file; wins over the Settings page when set.
    email: Email,
    public_url: Option<String>,
    store: Arc<Store>,
    vault: Arc<Vault>,
    metrics: Arc<crate::metrics::Metrics>,
    /// Where plugins are, for notifications that plugins send.
    plugin_dirs: crate::plugins::PluginDirs,
    /// Where a plugin's program gets an empty folder to work in.
    work_root: PathBuf,
    /// The wall around plugins' notifications.
    isolation: Arc<crate::isolation::Isolation>,
}

/// Where the SMTP settings come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum EmailSource {
    Config,
    Settings,
    Off,
}

/// SMTP settings ready to use, with the password in hand.
struct Smtp {
    host: String,
    port: u16,
    security: String,
    credentials: Option<(String, String)>,
    from: String,
}

/// Slow-run timers for one run; dropping it (when the run ends) cancels them.
pub struct SlowTimers(Vec<tokio::task::JoinHandle<()>>);

impl Drop for SlowTimers {
    fn drop(&mut self) {
        for t in &self.0 {
            t.abort();
        }
    }
}

impl Notifier {
    pub fn new(cfg: &Config, store: Arc<Store>, vault: Arc<Vault>, metrics: Arc<crate::metrics::Metrics>, isolation: Arc<crate::isolation::Isolation>) -> Arc<Self> {
        let public_url = cfg.server.public_url.as_deref().map(|u| u.trim_end_matches('/').to_string());
        Arc::new(Notifier {
            email: cfg.email.clone(),
            public_url,
            store,
            vault,
            metrics,
            plugin_dirs: crate::plugins::PluginDirs::of(cfg),
            work_root: cfg.data.dir.join("work"),
            isolation,
        })
    }

    pub fn email_source(&self) -> EmailSource {
        if self.email.enabled() {
            EmailSource::Config
        } else if matches!(self.store.email_settings(), Ok(Some(_))) {
            EmailSource::Settings
        } else {
            EmailSource::Off
        }
    }

    /// The config file's SMTP settings (never the password), when they're in use.
    pub fn config_email(&self) -> Option<serde_json::Value> {
        let e = &self.email;
        e.enabled().then(|| json!({ "smtp_host": e.smtp_host, "smtp_port": e.smtp_port, "security": e.security, "username": e.username, "from": e.from }))
    }

    pub fn email_enabled(&self) -> bool {
        self.email_source() != EmailSource::Off
    }

    pub fn email_from(&self) -> Option<String> {
        match self.email_source() {
            EmailSource::Config => self.email.from.clone(),
            EmailSource::Settings => self.store.email_settings().ok().flatten().map(|s| s.from),
            EmailSource::Off => None,
        }
    }

    /// The value of a secret that runbooks of `workspace` can use.
    pub fn secret_value(&self, workspace: &str, reference: &str) -> Result<String, String> {
        crate::secret_refs::value(&self.store, &self.vault, workspace, reference)
    }

    fn smtp(&self) -> Result<Smtp, String> {
        let e = &self.email;
        if e.enabled() {
            return Ok(Smtp {
                host: e.smtp_host.clone().unwrap_or_default(),
                port: e.smtp_port,
                security: e.security.clone(),
                credentials: e.username.clone().zip(e.password.clone()),
                from: e.from.clone().unwrap_or_default(),
            });
        }
        let s = self.store.email_settings().map_err(|e| e.to_string())?.ok_or("Email isn't set up on this server. Set it up under Settings > Server > Email.")?;
        let credentials = match (&s.username, &s.password_secret) {
            (Some(u), Some(secret)) => Some((u.clone(), crate::secret_refs::server_value(&self.store, &self.vault, secret).map_err(|e| format!("SMTP password: {e}"))?)),
            _ => None,
        };
        Ok(Smtp { host: s.smtp_host, port: s.smtp_port, security: s.security, credentials, from: s.from })
    }

    /// A webhook's URL with its secrets filled in; their values join `secrets`, to keep
    /// out of errors.
    fn webhook_url(&self, written: &str, workspace: &str, secrets: &mut Vec<String>) -> Result<String, String> {
        let mut url = String::new();
        let mut filled = false;
        for part in webhook_parts(written)? {
            match part {
                HeaderPart::Text(t) => url.push_str(&t),
                HeaderPart::Secret(name) => {
                    let v = self.secret_value(workspace, &name).map_err(|e| format!("webhook URL: {e}"))?;
                    url.push_str(v.trim());
                    secrets.push(v.trim().to_string());
                    filled = true;
                }
            }
        }
        if filled {
            // Its value is a secret: say only that it isn't an address.
            check_webhook_url(&url).map_err(|_| "the webhook URL, with its secrets filled in, isn't an http:// or https:// address.".to_string())?;
        }
        Ok(url)
    }

    /// The extra headers of a webhook notification, with secrets filled in.
    /// Returns the headers, and the secret values in them (to keep out of errors).
    fn webhook_headers(&self, n: &Notification, workspace: &str) -> Result<(Headers, Vec<String>), String> {
        let mut out = Vec::new();
        let mut secrets = Vec::new();
        for h in &n.headers {
            let mut value = String::new();
            for part in header_parts(&h.value)? {
                match part {
                    HeaderPart::Text(t) => value.push_str(&t),
                    HeaderPart::Secret(name) => {
                        let v = self.secret_value(workspace, &name).map_err(|e| format!("header {}: {e}", h.name))?;
                        value.push_str(&v);
                        secrets.push(v);
                    }
                }
            }
            out.push((h.name.clone(), value));
        }
        if let Some(auth) = &n.auth {
            let secret = self.secret_value(workspace, auth.secret()).map_err(|e| format!("sign-in: {e}"))?;
            let value = match auth {
                WebhookAuth::Bearer { .. } => format!("Bearer {secret}"),
                WebhookAuth::Basic { username, .. } => format!("Basic {}", base64(format!("{username}:{secret}").as_bytes())),
            };
            secrets.push(secret);
            out.push(("Authorization".into(), value));
        }
        Ok((out, secrets))
    }

    /// The runbook's notification rules, read once when a run starts. Runs started by
    /// a call step don't notify; the run that called them does.
    pub fn rules_for(&self, run: &Run) -> Vec<Notification> {
        if run.parent.is_some() {
            return vec![];
        }
        match self.store.runbook(&run.runbook_id) {
            Ok(Some(rb)) => rb.notifications.into_iter().filter(|n| n.enabled).collect(),
            _ => vec![],
        }
    }

    /// Send `event` for `run` to every rule that wants it, in the background.
    pub fn emit(self: &Arc<Self>, rules: &[Notification], run: &Run, event: NotifyEvent) {
        let wanted: Vec<Notification> = rules.iter().filter(|n| n.on.contains(&event)).cloned().collect();
        if wanted.is_empty() {
            return;
        }
        let (me, run) = (self.clone(), run.clone());
        tokio::task::spawn_blocking(move || {
            let msg = me.compose(&run, event, None);
            for n in &wanted {
                let result = me.deliver(n, &run.workspace, &msg);
                me.record(&run.id, n, event, result);
            }
        });
    }

    /// Start a timer for each rule that wants to hear about slow runs.
    pub fn slow_timers(self: &Arc<Self>, rules: &[Notification], run: &Run) -> SlowTimers {
        let timers = rules
            .iter()
            .filter(|n| n.on.contains(&NotifyEvent::Slow))
            .filter_map(|n| n.slow_after_seconds.map(|s| (n.clone(), s)))
            .map(|(n, secs)| {
                let (me, run_id) = (self.clone(), run.id.clone());
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_secs(secs)).await;
                    let _ = tokio::task::spawn_blocking(move || {
                        // Only if it's really still running.
                        let Ok(Some(run)) = me.store.run(&run_id) else { return };
                        if run.status != Status::Running {
                            return;
                        }
                        let msg = me.compose(&run, NotifyEvent::Slow, Some(secs));
                        let result = me.deliver(&n, &run.workspace, &msg);
                        me.record(&run.id, &n, NotifyEvent::Slow, result);
                    })
                    .await;
                })
            })
            .collect();
        SlowTimers(timers)
    }

    fn record(&self, run_id: &str, n: &Notification, event: NotifyEvent, result: Result<Option<String>, String>) {
        let target = n.target_label();
        match &result {
            Ok(_) => tracing::info!(run_id, event = event.as_str(), %target, "notification sent"),
            Err(e) => tracing::warn!(run_id, event = event.as_str(), %target, error = %e, "notification failed"),
        }
        self.metrics.notification(n.kind(), result.is_ok());
        let (ok, message, error) = match result {
            Ok(message) => (true, message, None),
            Err(e) => (false, None, Some(e)),
        };
        let notice = Notice { at: now_ms(), event, target, ok, error, message };
        if let Err(e) = self.store.add_notice(run_id, &notice) {
            tracing::error!(run_id, error = %e, "saving notification result failed");
        }
    }

    /// A test message to check a target before saving the runbook. What a plugin said it
    /// did, if it is a plugin's.
    pub fn send_test(&self, n: &Notification, workspace: &str, inputs: BTreeMap<String, String>) -> Result<Option<String>, String> {
        let text = "This is a test notification from OpSkills. If you can read this, notifications for this runbook will reach you.".to_string();
        let msg = Message {
            event: "test",
            subject: "[OpSkills] Test notification".into(),
            body: format!("{text}\n{}", self.public_url.as_deref().map(|u| format!("\n{u}")).unwrap_or_default()),
            // Example values, so a custom body can be checked with the test too.
            json: json!({
                "event": "test",
                "text": text,
                "content": text,
                "runbook": { "id": "example", "name": "Example runbook" },
                "run": {
                    "id": "00000000-0000-0000-0000-000000000000",
                    "number": "000000",
                    "status": "failed",
                    "trigger": "manual",
                    "started_by": "admin",
                    "started_at": now_ms(),
                    "finished_at": now_ms(),
                    "duration_seconds": 0,
                    "url": self.public_url.as_ref().map(|u| format!("{u}/#/runs")),
                    "failed_step": { "name": "example step", "host": "OpSkills server", "exit_code": 1 },
                    "error": null,
                    "inputs": inputs,
                    "shared": {},
                },
                "output_tail": ["This is a test notification."],
            }),
            hosts: json!([{ "id": "example", "name": "web-1", "status": "failed" }]),
        };
        self.deliver(n, workspace, &msg)
    }

    /// Send one notification; its secrets come from `workspace`. What a plugin said it did,
    /// if it is a plugin's.
    pub fn deliver(&self, n: &Notification, workspace: &str, msg: &Message) -> Result<Option<String>, String> {
        if let Some(p) = &n.plugin {
            return self.send_plugin(p, workspace, msg);
        }
        match &n.webhook {
            Some(url) => {
                let (headers, mut secrets) = self.webhook_headers(n, workspace)?;
                let url = &self.webhook_url(url, workspace, &mut secrets)?;
                let body = match &n.body {
                    Some(template) => self.render_body(template, &msg.json, workspace, &mut secrets)?,
                    None => msg.json.to_string(),
                };
                // Keep secret values out of anything recorded.
                post_webhook(url, msg.event, &body, &headers).map(|()| None).map_err(|e| secrets.iter().filter(|s| !s.is_empty()).fold(e, |e, s| e.replace(s.as_str(), "***")))
            }
            None => self.send_email(&n.email, msg).map(|()| None),
        }
    }

    /// Send one of a plugin's notifications: its program runs on this server, in an empty
    /// folder, with the event's document on its input (the default webhook body, plus the
    /// run's hosts and the settings), and its settings and its connection's as
    /// `OPSKILLS_CONFIG_<KEY>`. Exit 0 means sent; otherwise its last line says why. A line
    /// `::notice <text>` says what it did. Nothing is tried twice: a plugin knows what is
    /// safe to repeat. Blocking; called on a blocking thread of the runtime.
    fn send_plugin(&self, p: &PluginNotify, workspace: &str, msg: &Message) -> Result<Option<String>, String> {
        let installed = crate::plugins::installed_in(&self.store, &self.plugin_dirs)
            .map_err(|e| format!("Could not read the installed plugins: {e}"))?
            .into_iter()
            .find(|i| i.manifest.name == p.name)
            .ok_or_else(|| format!("The plugin {} isn't installed. A server admin can install it in Settings > Plugins.", p.name))?;
        let manifest = &installed.manifest;
        let item = manifest
            .notification(&p.notify)
            .ok_or_else(|| format!("{} {} has no notification called {}. Edit the runbook's notification.", manifest.title, manifest.version, p.notify))?;
        // The plugin may have been updated since the runbook was saved.
        let mut settings = p.settings.clone();
        item.check_settings(&manifest.title, &mut settings, true).map_err(|e| format!("{e} Edit the runbook's notification."))?;
        let (connection, connection_values, mut hidden) = crate::connections::given(&self.store, &self.vault, workspace, manifest, p.connection.as_deref())?;
        let mut filled: BTreeMap<String, String> = BTreeMap::new();
        for s in &item.settings {
            let value = match (s.kind, settings.get(&s.key)) {
                (SettingKind::Secret, Some(reference)) => {
                    let v = self.secret_value(workspace, reference).map_err(|e| format!("{}: {e}", s.label))?;
                    hidden.push(v.clone());
                    Some(v)
                }
                (kind, Some(v)) if Provides::takes_references(kind) => Some(fill_text(v, &msg.json)?),
                (_, Some(v)) => Some(v.clone()),
                (_, None) => s.default.clone(),
            };
            if let Some(v) = value {
                filled.insert(s.key.clone(), v);
            }
        }
        filled.extend(connection_values);
        let scrub = |mut text: String| {
            for v in hidden.iter().filter(|v| !v.is_empty()) {
                text = text.replace(v.as_str(), "••••••");
            }
            text
        };

        let mut doc = msg.json.clone();
        doc["format"] = 1.into();
        doc["workspace"] = workspace.into();
        doc["hosts"] = msg.hosts.clone();
        doc["notification"] = json!({ "plugin": manifest.name, "version": manifest.version, "notify": item.name });
        doc["settings"] = json!(filled);
        if let Some(c) = &connection {
            doc["connection"] = c.clone().into();
        }
        let work = self.work_root.join(format!("notify-{}", hex::encode(crate::firststart::random_bytes::<6>())));
        std::fs::create_dir_all(&work).map_err(|e| format!("Could not make a folder for {} to work in: {e}", manifest.title))?;
        let mut cmd = tokio::process::Command::new(installed.executable());
        cmd.args(&item.args).current_dir(&work).env_clear();
        for k in ["PATH", "LANG", "TMPDIR"] {
            if let Ok(v) = std::env::var(k) {
                cmd.env(k, v);
            }
        }
        cmd.env("HOME", &work);
        cmd.envs(std::env::vars().filter(|(k, _)| manifest.allows_env(k)));
        cmd.env("OPSKILLS_WORKSPACE", workspace);
        cmd.env("OPSKILLS_EVENT", msg.event);
        cmd.env("OPSKILLS_NOTIFICATION", &item.name);
        if let Some(id) = msg.json["run"]["id"].as_str() {
            cmd.env("OPSKILLS_RUN_ID", id);
        }
        if let Some(c) = &connection {
            cmd.env("OPSKILLS_CONNECTION", c);
        }
        cmd.envs(filled.iter().map(|(k, v)| (format!("OPSKILLS_CONFIG_{k}"), v)));
        self.isolation.wall(&mut cmd, &[&work], &[&installed.dir])?;
        let input = serde_json::to_vec(&doc).unwrap_or_default();

        let (mut notice, mut last_out, mut last_err): (Option<String>, Option<String>, Option<String>) = (None, None, None);
        // Nothing cancels a notification but its time limit.
        let (_keep, mut never) = tokio::sync::watch::channel(false);
        let end = tokio::runtime::Handle::current().block_on(crate::executor::run_process(cmd, Some(input), PLUGIN_TIMEOUT, &mut never, |stream, line| {
            let line = line.trim_end();
            if stream == "stdout"
                && let Some(text) = line.strip_prefix("::notice ")
            {
                notice = Some(text.trim().chars().take(NOTICE_CHARS).collect());
            } else if !line.trim().is_empty() {
                let keep = Some(line.trim().chars().take(ERROR_CHARS).collect());
                if stream == "stderr" { last_err = keep } else { last_out = keep }
            }
        }));
        let _ = std::fs::remove_dir_all(&work);
        let who = format!("{} {}", manifest.title, manifest.version);
        match end.end {
            crate::hub::End::Exited if end.exit_code == Some(0) => Ok(notice.map(scrub)),
            crate::hub::End::TimedOut => Err(format!("{who} was still going after {} seconds, so it was stopped.", PLUGIN_TIMEOUT.as_secs())),
            crate::hub::End::NotRun => Err(scrub(format!("{who}: {}", end.error.unwrap_or_default()))),
            _ => Err(scrub(match (last_err.or(last_out), end.exit_code) {
                (Some(said), _) => said,
                (None, Some(code)) => format!("{who} ended with exit code {code} and said nothing."),
                (None, None) => format!("{who} was stopped."),
            })),
        }
    }

    /// Fill in a custom body. A string that is just one placeholder takes the value
    /// as it is (a number stays a number); otherwise values are written into the text.
    fn render_body(&self, template: &str, data: &serde_json::Value, workspace: &str, secrets: &mut Vec<String>) -> Result<String, String> {
        let mut doc: serde_json::Value = serde_json::from_str(template).map_err(|e| format!("the body isn't JSON: {e}"))?;
        self.fill(&mut doc, data, workspace, secrets)?;
        Ok(doc.to_string())
    }

    fn fill(&self, v: &mut serde_json::Value, data: &serde_json::Value, workspace: &str, secrets: &mut Vec<String>) -> Result<(), String> {
        use serde_json::Value;
        match v {
            Value::String(s) => {
                let pieces = placeholders(s)?;
                if !pieces.iter().any(|p| matches!(p, Piece::Var(_))) {
                    return Ok(());
                }
                let mut lookup = |var: &str| -> Result<Value, String> {
                    if let Some(name) = var.strip_prefix("secrets.") {
                        let value = self.secret_value(workspace, name).map_err(|e| format!("body: {e}"))?;
                        secrets.push(value.clone());
                        return Ok(Value::String(value));
                    }
                    Ok(value_at(data, var))
                };
                if let [Piece::Var(var)] = pieces.as_slice() {
                    *v = lookup(var)?;
                    return Ok(());
                }
                let mut out = String::new();
                for p in pieces {
                    match p {
                        Piece::Text(t) => out.push_str(&t),
                        Piece::Var(var) => out.push_str(&as_text(lookup(&var)?)),
                    }
                }
                *v = Value::String(out);
            }
            Value::Array(a) => {
                for x in a {
                    self.fill(x, data, workspace, secrets)?;
                }
            }
            Value::Object(m) => {
                for x in m.values_mut() {
                    self.fill(x, data, workspace, secrets)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn send_email(&self, to: &[String], msg: &Message) -> Result<(), String> {
        use lettre::message::{Mailbox, header::ContentType};
        use lettre::transport::smtp::authentication::Credentials;
        use lettre::{SmtpTransport, Transport};
        let e = self.smtp()?;
        let host = e.host.as_str();
        let from: Mailbox = e.from.parse().map_err(|err| format!("sender {:?}: {err}", e.from))?;
        let builder = match e.security.as_str() {
            "tls" => SmtpTransport::relay(host),
            "starttls" => SmtpTransport::starttls_relay(host),
            _ => Ok(SmtpTransport::builder_dangerous(host)),
        }
        .map_err(|err| format!("SMTP: {err}"))?;
        let mut builder = builder.port(e.port).timeout(Some(Duration::from_secs(20)));
        if let Some((user, pass)) = e.credentials.clone() {
            builder = builder.credentials(Credentials::new(user, pass));
        }
        let mut mail = lettre::Message::builder().from(from).subject(msg.subject.as_str());
        for addr in to {
            mail = mail.to(addr.parse::<Mailbox>().map_err(|err| format!("{addr}: {err}"))?);
        }
        let mail = mail.header(ContentType::TEXT_PLAIN).body(msg.body.clone()).map_err(|err| format!("building the email: {err}"))?;
        builder.build().send(&mail).map(|_| ()).map_err(|err| format!("SMTP {host}:{}: {err}", e.port))
    }

    /// The message for one event of a run.
    pub fn compose(&self, run: &Run, event: NotifyEvent, slow_after: Option<u64>) -> Message {
        let n = run_number(&run.id);
        let name = &run.runbook_name;
        let url = self.public_url.as_ref().map(|u| format!("{u}/#/runs/{}", run.id));
        let took = match (run.started_at, run.finished_at) {
            (Some(s), Some(f)) if f.saturating_sub(s) < 1000 => Some("less than a second".to_string()),
            (Some(s), Some(f)) => Some(human_duration(f.saturating_sub(s) / 1000)),
            _ => None,
        };
        let failed_step = run.steps.iter().find(|s| s.status == Status::Failed);
        let place = if run.hosts.is_empty() {
            "on the OpSkills server".to_string()
        } else if run.hosts.len() == 1 {
            format!("on {}", run.hosts[0].name)
        } else {
            format!("on {} hosts", run.hosts.len())
        };
        let mut text = match event {
            NotifyEvent::Started => format!("{name} started: run #{n}, started by {}, {place}.", run.started_by),
            NotifyEvent::Succeeded => format!("{name} succeeded: run #{n} took {}.", took.as_deref().unwrap_or("a moment")),
            NotifyEvent::Failed => match failed_step {
                Some(s) => format!("{name} failed: run #{n}, step \"{}\" on {}, after {}.", s.name, s.host_name, took.as_deref().unwrap_or("a moment")),
                None => format!("{name} failed: run #{n}{}.", run.error.as_deref().map(|e| format!(": {e}")).unwrap_or_default()),
            },
            NotifyEvent::Slow => format!(
                "{name} is still running after {}: run #{n}, started by {}.",
                human_duration(slow_after.unwrap_or(0)),
                run.started_by
            ),
            NotifyEvent::Waiting => match run.approvals.iter().rev().find(|a| a.outcome.is_none()) {
                Some(a) => {
                    let message = if a.message.is_empty() { String::new() } else { format!(" {}", a.message) };
                    let count = if a.required > 1 { format!(" It needs {} approvals.", a.required) } else { String::new() };
                    format!("{name} is waiting for approval: run #{n}, step \"{}\", started by {}.{message}{count}", a.name, run.started_by)
                }
                None => format!("{name} is waiting for approval: run #{n}, started by {}.", run.started_by),
            },
        };
        if let Some(u) = &url {
            text.push(' ');
            text.push_str(u);
        }
        let tail: Vec<String> = if event == NotifyEvent::Failed {
            self.store
                .logs(&run.id, run.log_lines.saturating_sub(TAIL_LINES as u64), TAIL_LINES)
                .unwrap_or_default()
                .into_iter()
                // Name the host only when there are several.
                .map(|l| if run.hosts.len() > 1 { format!("[{}] {}", l.host, l.line) } else { l.line })
                .collect()
        } else {
            vec![]
        };
        let status_word = match event {
            NotifyEvent::Slow => "still running",
            NotifyEvent::Waiting => "waiting for approval",
            e => e.as_str(),
        };
        let subject = format!("[OpSkills] {name} {status_word} (run #{n})");
        let mut body = format!("{text}\n\nRunbook:    {name}\nRun:        #{n}\nStarted by: {}\nTrigger:    {}\n", run.started_by, run.trigger);
        if let Some(t) = &took {
            body.push_str(&format!("Took:       {t}\n"));
        }
        if !run.inputs.is_empty() {
            body.push_str("\nInputs:\n");
            for (k, v) in &run.inputs {
                body.push_str(&format!("  {k} = {v}\n"));
            }
        }
        if !tail.is_empty() {
            body.push_str("\nLast output:\n");
            for l in &tail {
                body.push_str(&format!("  {l}\n"));
            }
        }
        let json = json!({
            "event": event.as_str(),
            "text": text,
            "content": text,
            "runbook": { "id": run.runbook_id, "name": name },
            "run": {
                "id": run.id,
                "number": n,
                "status": run.status,
                "trigger": run.trigger,
                "started_by": run.started_by,
                "started_at": run.started_at,
                "finished_at": run.finished_at,
                "duration_seconds": run.started_at.zip(run.finished_at).map(|(s, f)| f.saturating_sub(s) / 1000),
                "url": url,
                "failed_step": failed_step.map(|s| json!({ "name": s.name, "host": s.host_name, "exit_code": s.exit_code })),
                "error": run.error,
                "inputs": run.inputs,
                "shared": run.shared,
            },
            "output_tail": tail,
        });
        // How each host fared so far, for plugins. A run on the OpSkills server alone has
        // the server as its host.
        let server = [crate::model::RunHost { id: crate::model::LOCAL_HOST_ID.into(), name: crate::model::LOCAL_HOST_NAME.into(), attributes: Default::default(), tags: vec![], ssh: None }];
        let hosts: Vec<serde_json::Value> = if run.hosts.is_empty() { &server[..] } else { &run.hosts[..] }
            .iter()
            .map(|h| {
                let mine: Vec<Status> = run.steps.iter().filter(|s| s.host_id == h.id).map(|s| s.status).collect();
                let status = if mine.contains(&Status::Failed) {
                    "failed"
                } else if mine.contains(&Status::Cancelled) {
                    "cancelled"
                } else if !mine.is_empty() && mine.iter().all(|s| matches!(s, Status::Succeeded | Status::Skipped)) {
                    "succeeded"
                } else {
                    "unfinished"
                };
                json!({ "id": h.id, "name": h.name, "status": status })
            })
            .collect();
        Message { event: event.as_str(), subject, body, json, hosts: hosts.into() }
    }
}

/// The value of a placeholder like `run.status` in the event's document; null when it has
/// none.
fn value_at(data: &serde_json::Value, var: &str) -> serde_json::Value {
    data.pointer(&format!("/{}", var.replace('.', "/"))).cloned().unwrap_or(serde_json::Value::Null)
}

/// A value written into text: a string as it is, nothing for null, a list one item a line.
fn as_text(v: serde_json::Value) -> String {
    use serde_json::Value;
    match v {
        Value::String(s) => s,
        Value::Null => String::new(),
        Value::Array(a) => a.iter().map(|x| x.as_str().map(str::to_string).unwrap_or_else(|| x.to_string())).collect::<Vec<_>>().join("\n"),
        other => other.to_string(),
    }
}

/// A plugin's text setting with its placeholders filled in from the event's document.
fn fill_text(template: &str, data: &serde_json::Value) -> Result<String, String> {
    Ok(placeholders(template)?
        .into_iter()
        .map(|p| match p {
            Piece::Text(t) => t,
            Piece::Var(var) => as_text(value_at(data, &var)),
        })
        .collect())
}

/// Standard base64 with padding, for basic sign-in.
fn base64(data: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ABC[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// POST the JSON body, retrying when the receiver is down or busy.
fn post_webhook(url: &str, event: &str, body: &str, headers: &[(String, String)]) -> Result<(), String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(10)))
        .http_status_as_error(false)
        .max_redirects(0)
        .user_agent(format!("OpSkills/{}", crate::VERSION))
        .build()
        .into();
    let mut last = String::new();
    for attempt in 0..=RETRY_DELAYS.len() {
        if attempt > 0 {
            std::thread::sleep(RETRY_DELAYS[attempt - 1]);
        }
        let mut req = agent.post(url).header("Content-Type", "application/json").header("X-OpSkills-Event", event);
        for (k, v) in headers {
            req = req.header(k.as_str(), v.as_str());
        }
        match req.send(body) {
            Ok(res) if res.status().is_success() => return Ok(()),
            Ok(res) => {
                let code = res.status();
                last = format!("the webhook answered {code}");
                if !(code.is_server_error() || code.as_u16() == 429) {
                    break;
                }
            }
            // The URL itself can be the secret (as with Slack), so keep it out of errors.
            Err(e) => last = format!("calling the webhook failed: {}", e.to_string().replace(url, "<url>")),
        }
    }
    Err(last)
}

#[cfg(test)]
mod tests {
    #[test]
    fn base64_matches_the_standard() {
        for (input, want) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("ops:s3cret!", "b3BzOnMzY3JldCE=")] {
            assert_eq!(super::base64(input.as_bytes()), want, "{input}");
        }
    }
}
