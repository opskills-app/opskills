//! OpSkills server: serves the web app and the HTTP API from a single binary. Installed
//! as `opskills-agent`, the same binary is the agent for enrolled hosts.

pub mod agent;
pub mod api;
pub mod archive;
pub mod audit;
pub mod bridge;
pub mod auth;
pub mod config;
pub mod connections;
pub mod executor;
pub mod filter;
pub mod firststart;
pub mod history;
pub mod metrics;
pub mod http_step;
pub mod git;
pub mod git_sync;
pub mod hub;
pub mod inventory;
pub mod isolation;
pub mod ssh;
pub mod plugins;
pub mod runbook_file;
pub mod model;
pub mod notify;
pub mod output;
pub mod pause;
pub mod oidc;
pub mod schedule;
pub mod secret_refs;
pub mod sigv4;
pub mod s3;
pub mod store;
pub mod template;
pub mod templates;
pub mod tls;
pub mod uploads;
pub mod vault;
pub mod web;
pub mod workspace_file;
pub mod yaml;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Where people using this server can get its source code (AGPL-3.0, section 13).
/// If you run a modified version for others, point this at your own source.
pub const SOURCE_URL: &str = "https://github.com/opskills-app/opskills";

#[cfg(test)]
mod tests;
