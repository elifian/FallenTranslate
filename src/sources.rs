//! The texts the tool works from: the English lang file and phrase lists, plus every translation the repo already has.
//! They come from raw.githubusercontent.com and are mirrored under `cache/` next to the binary, which serves when the
//! repo cannot be reached.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Map, Value};
use ureq::Agent;

use crate::project::{with_locale, Project};

const CACHE: &str = "cache";
const CACHE_INDEX: &str = "sources.json";
const USER_AGENT: &str = concat!("fallen-translate/", env!("CARGO_PKG_VERSION"));

pub struct Sources {
    /// The keys of every English lang file, in file order.
    pub english_lang: Map<String, Value>,
    /// The English lang files one by one, parallel to `lang.files` of the project.
    pub english_files: Vec<Map<String, Value>>,
    /// Phrase list id -> English file.
    pub english_lists: BTreeMap<String, Value>,
    /// Locale -> its lang file and phrase lists, for every locale but the source.
    pub translations: BTreeMap<String, Translation>,
    pub status: Status,
}

#[derive(Default)]
pub struct Translation {
    pub lang: Option<Map<String, Value>>,
    pub lists: BTreeMap<String, Value>,
}

pub struct Status {
    /// Whether this copy was downloaded just now; false means it is the cache.
    pub online: bool,
    /// Unix seconds of the download the files come from.
    pub synced_at: u64,
    /// Repo paths of the files.
    pub files: Vec<String>,
    /// Why the download failed, when it did.
    pub error: Option<String>,
}

impl Sources {
    /// Downloads the sources, or falls back to the cache when the repo cannot be reached.
    pub fn sync(project: &Project, kit: &Path) -> Result<Sources, String> {
        match download(project) {
            Ok(files) => {
                let synced_at = SystemTime::now().duration_since(UNIX_EPOCH).map(|elapsed| elapsed.as_secs()).unwrap_or_default();
                write_cache(project, kit, &files, synced_at)?;
                Sources::parse(project, files, Status { online: true, synced_at, files: Vec::new(), error: None })
            }
            Err(error) => {
                let (files, synced_at) = read_cache(project, kit).ok_or_else(|| format!("Cannot download the texts from {} and there is no saved copy yet: {error}", repo_label(project)))?;
                Sources::parse(project, files, Status { online: false, synced_at, files: Vec::new(), error: Some(error) })
            }
        }
    }

    fn parse(project: &Project, files: Vec<(String, String)>, mut status: Status) -> Result<Sources, String> {
        let mut english_files: Vec<Option<Map<String, Value>>> = vec![None; project.lang.files.len()];
        let mut english_lists = BTreeMap::new();
        let mut translations: BTreeMap<String, Translation> = BTreeMap::new();
        for (path, text) in files {
            let Some((kind, locale)) = file_kind(project, &path) else { continue };
            let parsed = serde_json::from_str::<Value>(text.strip_prefix('\u{feff}').unwrap_or(&text));
            status.files.push(path.clone());
            if locale == project.source {
                let value = parsed.map_err(|error| format!("{path}: {error}"))?;
                match kind {
                    Kind::Lang(index) => english_files[index] = Some(value.as_object().cloned().ok_or_else(|| format!("{path}: not a {{ ... }} object"))?),
                    Kind::List(id) => {
                        english_lists.insert(id, value);
                    }
                }
                continue;
            }
            // A broken translation in the repo only loses its Compare column.
            let Ok(value) = parsed else { continue };
            let translation = translations.entry(locale).or_default();
            match kind {
                Kind::Lang(_) => translation.lang.get_or_insert_with(Map::new).extend(value.as_object().cloned().unwrap_or_default()),
                Kind::List(id) => {
                    translation.lists.insert(id, value);
                }
            }
        }
        let mut english_lang = Map::new();
        let mut english_by_file = Vec::new();
        for (file, loaded) in project.lang.files.iter().zip(english_files) {
            let loaded = loaded.ok_or_else(|| format!("{}: the English file is missing", with_locale(&file.path, &project.source)))?;
            for (key, value) in &loaded {
                if english_lang.insert(key.clone(), value.clone()).is_some() {
                    return Err(format!("{}: the key {key} is also in another English lang file", with_locale(&file.path, &project.source)));
                }
            }
            english_by_file.push(loaded);
        }
        for list in &project.phrase_lists {
            if !english_lists.contains_key(&list.id) {
                return Err(format!("{}: the English file is missing", with_locale(&list.path, &project.source)));
            }
        }
        Ok(Sources { english_lang, english_files: english_by_file, english_lists, translations, status })
    }

    pub fn status_json(&self, project: &Project) -> Value {
        json!({
            "repo": repo_label(project),
            "online": self.status.online,
            "syncedAt": self.status.synced_at,
            "files": self.status.files,
            "error": self.status.error,
        })
    }
}

fn repo_label(project: &Project) -> String {
    format!("github.com/{}/{}", project.repo.owner, project.repo.name)
}

#[derive(Clone)]
enum Kind {
    /// Index into `lang.files`.
    Lang(usize),
    /// Phrase list id.
    List(String),
}

/// (kind, locale) of a repo path, read back through the declared patterns.
fn file_kind(project: &Project, path: &str) -> Option<(Kind, String)> {
    let langs = project.lang.files.iter().enumerate().map(|(index, file)| (Kind::Lang(index), file.path.as_str()));
    let patterns = langs.chain(project.phrase_lists.iter().map(|list| (Kind::List(list.id.clone()), list.path.as_str())));
    for (kind, pattern) in patterns {
        let (before, after) = pattern.split_once("{locale}")?;
        if let Some(locale) = path.strip_prefix(before).and_then(|rest| rest.strip_suffix(after)) {
            if !locale.contains('/') {
                return Some((kind, locale.to_string()));
            }
        }
    }
    None
}

fn agent() -> Agent {
    Agent::config_builder().timeout_global(Some(Duration::from_secs(20))).user_agent(USER_AGENT).build().into()
}

/// Every file the declared patterns match in the repo, as (repo path, text). Folders are listed through the GitHub API.
fn download(project: &Project) -> Result<Vec<(String, String)>, String> {
    let agent = agent();
    let repo = &project.repo;
    let mut paths = Vec::new();
    for pattern in project.lang.files.iter().map(|file| &file.path).chain(project.phrase_lists.iter().map(|list| &list.path)) {
        let (folder, name) = pattern.rsplit_once('/').ok_or_else(|| format!("project.json: {pattern} needs a folder"))?;
        let (before, after) = name.split_once("{locale}").ok_or_else(|| format!("project.json: {pattern} needs {{locale}} in the file name"))?;
        let url = format!("https://api.github.com/repos/{}/{}/contents/{folder}?ref={}", repo.owner, repo.name, repo.branch);
        let listing = agent.get(&url).header("Accept", "application/vnd.github+json").call().and_then(|mut response| response.body_mut().read_to_string()).map_err(|error| format!("{url}: {error}"))?;
        let listing: Value = serde_json::from_str(&listing).map_err(|error| format!("{url}: {error}"))?;
        for entry in listing.as_array().into_iter().flatten() {
            let Some(file) = entry["name"].as_str() else { continue };
            if let Some(locale) = file.strip_prefix(before).and_then(|rest| rest.strip_suffix(after)) {
                if crate::locale_code(locale).is_ok() || locale == project.source {
                    paths.push(format!("{folder}/{file}"));
                }
            }
        }
    }
    thread::scope(|scope| {
        let downloads: Vec<_> = paths.iter().map(|path| {
            let agent = &agent;
            scope.spawn(move || {
                let url = format!("https://raw.githubusercontent.com/{}/{}/{}/{path}", repo.owner, repo.name, repo.branch);
                agent.get(&url).call().and_then(|mut response| response.body_mut().read_to_string()).map(|text| (path.clone(), text)).map_err(|error| format!("{url}: {error}"))
            })
        }).collect();
        downloads.into_iter().map(|download| download.join().unwrap_or_else(|_| Err("download thread failed".to_string()))).collect()
    })
}

fn cache_dir(kit: &Path) -> PathBuf {
    kit.join(CACHE)
}

/// Replaces the cache with this download, so files removed from the repo leave it too.
fn write_cache(project: &Project, kit: &Path, files: &[(String, String)], synced_at: u64) -> Result<(), String> {
    let dir = cache_dir(kit);
    let failed = |error: std::io::Error| format!("{}: cannot write the cache, {error}", dir.display());
    if dir.exists() {
        fs::remove_dir_all(&dir).map_err(failed)?;
    }
    for (path, text) in files {
        let target = dir.join(path);
        fs::create_dir_all(target.parent().unwrap_or(&dir)).and_then(|_| fs::write(&target, text)).map_err(failed)?;
    }
    let index = json!({ "repo": cache_key(project), "syncedAt": synced_at, "files": files.iter().map(|(path, _)| path).collect::<Vec<_>>() });
    fs::write(dir.join(CACHE_INDEX), serde_json::to_string_pretty(&index).unwrap_or_default()).map_err(failed)
}

fn read_cache(project: &Project, kit: &Path) -> Option<(Vec<(String, String)>, u64)> {
    let dir = cache_dir(kit);
    let index: Value = serde_json::from_str(&fs::read_to_string(dir.join(CACHE_INDEX)).ok()?).ok()?;
    if index["repo"].as_str() != Some(&cache_key(project)) {
        return None;
    }
    let files = index["files"].as_array()?.iter().filter_map(Value::as_str).map(|path| Some((path.to_string(), fs::read_to_string(dir.join(path)).ok()?))).collect::<Option<Vec<_>>>()?;
    Some((files, index["syncedAt"].as_u64()?))
}

fn cache_key(project: &Project) -> String {
    format!("{}/{}@{}", project.repo.owner, project.repo.name, project.repo.branch)
}
