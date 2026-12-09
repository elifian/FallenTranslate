//! `project.json`: what a mod's translation kit declares about its repo, files, fonts and resource pack. The tool reads
//! the fields below; the editor page reads the whole file, labels included.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::Path;

use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub repo: Repo,
    /// Locale of the original text, like `en_us`.
    pub source: String,
    /// Folder next to the binary that holds the workbooks and the built pack.
    pub work_folder: String,
    #[serde(default)]
    pub fonts: BTreeMap<String, Font>,
    pub lang: Lang,
    #[serde(default)]
    pub phrase_lists: Vec<PhraseList>,
    pub pack: Pack,
    /// The file as written, for the editor page.
    #[serde(skip)]
    pub raw: Value,
}

#[derive(Deserialize)]
pub struct Repo {
    pub owner: String,
    pub name: String,
    pub branch: String,
}

#[derive(Deserialize)]
pub struct Font {
    /// Kit path: a bitmap provider JSON or an outline font.
    pub file: String,
}

/// One keyed lang file. Paths hold `{locale}`: `path` in the repo, `pack_path` inside the resource pack.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LangFile {
    pub path: String,
    pub pack_path: String,
}

/// The keyed lang files of the mod, worked on as one set of keys.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Lang {
    pub files: Vec<LangFile>,
    /// Fonts that draw these texts; none means the game's regular font: no glyph check and no preview.
    #[serde(default)]
    pub fonts: Vec<String>,
    /// Keys whose value is the same word in most languages.
    #[serde(default)]
    pub same_as_english: Vec<String>,
}

/// A file of unkeyed phrases, matched by section and English text.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PhraseList {
    pub id: String,
    pub path: String,
    pub pack_path: String,
    pub fonts: Vec<String>,
    pub parts: Vec<Part>,
}

/// A top-level key of a phrase list file and the shape of its value.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Part {
    pub key: String,
    #[serde(flatten)]
    pub shape: Shape,
}

#[derive(Deserialize)]
#[serde(tag = "shape", rename_all = "camelCase")]
pub enum Shape {
    /// `[lines]`
    Lines,
    /// `{name: [lines]}`
    Named,
    /// `[{<match_key>: ids, <lines_key>: [lines]}]`, groups with the same ids merge.
    #[serde(rename_all = "camelCase")]
    Matched { match_key: String, lines_key: String },
}

/// Resource pack formats: games up to format 64 read pack_format and supported_formats, later ones min_format and
/// max_format, and they require supported_formats to agree with the min/max pair.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pack {
    pub min_format: u32,
    pub max_format: u32,
    /// Holds `{locale}`.
    pub description: String,
    /// Holds `{locale}`.
    pub file_name: String,
}

pub fn with_locale(pattern: &str, locale: &str) -> String {
    pattern.replace("{locale}", locale)
}

impl Project {
    pub fn load(kit: &Path) -> Result<Project, String> {
        let path = kit.join("project.json");
        let text = fs::read_to_string(&path).map_err(|error| format!("{}: cannot read it, {error}. The program needs the files it came with next to it.", path.display()))?;
        let raw: Value = serde_json::from_str(&text).map_err(|error| format!("project.json: {error}"))?;
        let mut project: Project = serde_json::from_value(raw.clone()).map_err(|error| format!("project.json: {error}"))?;
        project.raw = raw;
        Ok(project)
    }

    /// Characters every font of the list draws, read from the provider files in the kit.
    pub fn glyphs(&self, kit: &Path, fonts: &[String]) -> Result<HashSet<char>, String> {
        let mut shared: Option<HashSet<char>> = None;
        for id in fonts {
            let font = self.fonts.get(id).ok_or_else(|| format!("project.json: font {id} is not declared"))?;
            let text = fs::read_to_string(kit.join(&font.file)).map_err(|error| format!("{}: cannot read it, {error}", font.file))?;
            let definition: Value = serde_json::from_str(&text).map_err(|error| format!("{}: {error}", font.file))?;
            let chars = font_chars(&definition);
            shared = Some(match shared {
                Some(known) => known.intersection(&chars).copied().collect(),
                None => chars,
            });
        }
        Ok(shared.unwrap_or_default())
    }
}

/// Characters a font's own sheets and space provider draw.
fn font_chars(definition: &Value) -> HashSet<char> {
    let mut chars = HashSet::new();
    for provider in definition["providers"].as_array().into_iter().flatten() {
        chars.extend(provider["chars"].as_array().into_iter().flatten().filter_map(Value::as_str).flat_map(str::chars));
        chars.extend(provider["advances"].as_object().into_iter().flatten().flat_map(|(key, _)| key.chars()));
    }
    chars.remove(&'\0');
    chars
}
