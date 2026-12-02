//! Runbook templates: runbook files that come with the signed plugin catalog, offered
//! under New runbook > Start from a template.
//!
//! The catalog names one archive per version of the templates, with its checksum. The
//! archive holds `index.json` (the categories, and which file is which template) and
//! the runbook files. It is somebody else's file: read into memory within limits, never
//! written to disk, and each runbook goes through the same reader as an import. A
//! template that this OpSkills can't read is left out, not an error.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::model::{InputDef, RunbookInput, Step};
use crate::web::AppState;

/// The largest templates archive taken, packed, and the most templates read from one.
const MAX_ARCHIVE: u64 = 4_000_000;
const MAX_TEMPLATES: usize = 500;
/// The largest runbook file among them.
const MAX_FILE: usize = 64 * 1024;
const INDEX: &str = "index.json";

#[derive(Deserialize)]
struct Index {
    format: u32,
    #[serde(default)]
    categories: Vec<Category>,
    #[serde(default)]
    templates: Vec<IndexEntry>,
}

#[derive(Deserialize)]
struct IndexEntry {
    id: String,
    category: String,
    file: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Category {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
}

/// One template: what the gallery shows of it, and its file.
#[derive(Clone, Debug, Serialize)]
pub struct Template {
    pub id: String,
    pub category: String,
    pub name: String,
    pub description: String,
    pub tags: Vec<String>,
    pub inputs: Vec<InputDef>,
    pub steps: Vec<Step>,
    /// The runbook file, as it is in the archive.
    #[serde(skip)]
    pub file: String,
}

/// A version of the templates, read.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Bundle {
    pub version: String,
    /// Where its release notes are.
    pub notes: String,
    pub categories: Vec<Category>,
    pub templates: Vec<Template>,
}

/// What the gallery gets: the templates, and why they may be old or missing.
#[derive(Clone, Debug, Default)]
pub struct Offered {
    pub bundle: Arc<Bundle>,
    /// The catalog or the archive couldn't be fetched or read; what is offered, if
    /// anything, is what was fetched before.
    pub problem: Option<String>,
}

fn id_ok(id: &str) -> bool {
    !id.is_empty() && id.len() <= 63 && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// A template's runbook: one document that reads as a runbook file and names nothing
/// that only a workspace has (hosts, other runbooks, schedules, notifications).
fn read_template(text: &str) -> Option<RunbookInput> {
    let mut documents = crate::runbook_file::read(text);
    if documents.len() != 1 {
        return None;
    }
    let input = documents.pop()?.ok()?;
    let plain = input.targets.is_server() && input.schedules.is_empty() && input.notifications.is_empty() && input.steps.iter().all(|s| s.call.is_none() && s.plugin.as_ref().is_none_or(|p| p.on.is_none()));
    plain.then_some(input)
}

/// Read a templates archive. Templates this OpSkills can't read are left out.
pub fn read_bundle(archive: &[u8], version: &str, notes: &str) -> Result<Bundle, String> {
    let files = crate::archive::files(archive).map_err(|e| e.replace("The archive", "The templates archive"))?;
    let files = crate::archive::under_the_folder_of(files, INDEX).map_err(|_| format!("The templates archive has no {INDEX}."))?;
    let index: Index = serde_json::from_slice(&files[INDEX]).map_err(|e| format!("The templates archive's {INDEX} isn't readable: {e}"))?;
    if index.format != 1 {
        return Err(format!("The templates have format {}; this OpSkills reads format 1. Upgrade OpSkills.", index.format));
    }
    let categories: Vec<Category> = index.categories.into_iter().filter(|c| id_ok(&c.id) && !c.title.trim().is_empty()).collect();
    let mut templates: Vec<Template> = Vec::new();
    for entry in index.templates.into_iter().take(MAX_TEMPLATES) {
        if !id_ok(&entry.id) || templates.iter().any(|t| t.id == entry.id) || !categories.iter().any(|c| c.id == entry.category) {
            continue;
        }
        let Some(text) = files.get(&entry.file).filter(|f| f.len() <= MAX_FILE).and_then(|f| std::str::from_utf8(f).ok()) else { continue };
        let Some(input) = read_template(text) else { continue };
        templates.push(Template {
            id: entry.id,
            category: entry.category,
            name: input.name.trim().to_string(),
            description: input.description.trim().to_string(),
            tags: input.tags,
            inputs: input.inputs,
            steps: input.steps,
            file: text.to_string(),
        });
    }
    // Categories in the archive's order, without the ones that ended up empty.
    let categories = categories.into_iter().filter(|c| templates.iter().any(|t| t.category == c.id)).collect();
    Ok(Bundle { version: version.to_string(), notes: notes.to_string(), categories, templates })
}

/// The templates the catalog offers this OpSkills, fetched when the catalog names a
/// version that isn't here yet and kept in memory by its checksum. Blocking.
pub fn offered(st: &AppState, fresh: bool) -> Offered {
    // By catalog address: the checksum of the archive that was read, and what it held.
    type Kept = HashMap<String, (String, Arc<Bundle>)>;
    static KEPT: OnceLock<Mutex<Kept>> = OnceLock::new();
    let kept = KEPT.get_or_init(Mutex::default);
    let url = st.cfg.plugins.catalog_url.clone();
    let last = || kept.lock().unwrap().get(&url).map(|(_, b)| b.clone()).unwrap_or_default();
    let catalog = match crate::plugins::catalog(st, fresh) {
        Ok(c) => c,
        Err(why) => return Offered { bundle: last(), problem: Some(why) },
    };
    let Some(version) = catalog.templates.as_ref().and_then(|t| t.best(crate::VERSION)) else {
        return Offered::default();
    };
    if let Some((sum, bundle)) = kept.lock().unwrap().get(&url)
        && sum.eq_ignore_ascii_case(&version.sha256)
    {
        return Offered { bundle: bundle.clone(), problem: None };
    }
    let read = crate::plugins::get(&version.url, MAX_ARCHIVE, Duration::from_secs(60)).and_then(|archive| {
        if !crate::plugins::sha256_hex(&archive).eq_ignore_ascii_case(&version.sha256) {
            return Err(format!("The download of the templates {} doesn't match the catalog's checksum, so they weren't taken.", version.version));
        }
        read_bundle(&archive, &version.version, &version.notes)
    });
    match read {
        Ok(bundle) => {
            let bundle = Arc::new(bundle);
            kept.lock().unwrap().insert(url, (version.sha256.clone(), bundle.clone()));
            Offered { bundle, problem: None }
        }
        Err(why) => Offered { bundle: last(), problem: Some(why) },
    }
}
