//! Workbooks: `<locale>.json` holds every English key with its translation, `<locale>.<list>.json` every phrase list
//! section with [English, translation] pairs. The formats match docs/tools/translations.py byte for byte.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::project::{with_locale, PhraseList, Project, Shape};
use crate::sources::Sources;
use crate::zip;

/// Fallback characters listed per font before the list is cut.
const FALLBACK_SHOWN: usize = 40;

// Phrase lists are not keyed: each section (a lines part, an entry of a named part, a group of a matched part by its
// ids) is matched by its id, and lines within it by their English text.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Section {
    Lines(String),
    /// (part key, entry name)
    Named(String, String),
    /// (part key, match ids serialized)
    Matched(String, String),
}

impl Section {
    fn describe(&self) -> String {
        match self {
            Section::Lines(key) => key.clone(),
            Section::Named(key, name) | Section::Matched(key, name) => format!("{key} {name}"),
        }
    }
}

type Sections<'a> = Vec<(Section, Vec<&'a Value>)>;

/// Section -> lines, in file order; matched groups with the same ids merge.
fn sections<'a>(book: &'a Value, list: &PhraseList, file: &str) -> Result<Sections<'a>, String> {
    let broken = |what: &str| format!("{file}: broken structure, {what}");
    let book = book.as_object().ok_or_else(|| broken("the whole file should be one { ... } object"))?;
    let lines = |value: &'a Value, what: &str| value.as_array().map(|items| items.iter().collect::<Vec<_>>()).ok_or_else(|| broken(&format!("{what} should be a [ ... ] list")));
    let mut sections: Sections = Vec::new();
    for part in &list.parts {
        let Some(value) = book.get(&part.key) else { continue };
        let key = &part.key;
        match &part.shape {
            Shape::Lines => sections.push((Section::Lines(key.clone()), lines(value, &format!("\"{key}\""))?)),
            Shape::Named => {
                let entries = value.as_object().ok_or_else(|| broken(&format!("\"{key}\" should be a {{ ... }} object")))?;
                for (name, value) in entries {
                    sections.push((Section::Named(key.clone(), name.clone()), lines(value, &format!("{key} {name}"))?));
                }
            }
            Shape::Matched { match_key, lines_key } => {
                for (position, group) in lines(value, &format!("\"{key}\""))?.into_iter().enumerate() {
                    let what = format!("{key} group {}", position + 1);
                    let (Some(ids), Some(group_lines)) = (group.get(match_key), group.get(lines_key)) else {
                        return Err(broken(&format!("{what} needs both \"{match_key}\" and \"{lines_key}\"")));
                    };
                    let section = Section::Matched(key.clone(), ids.to_string());
                    let group_lines = lines(group_lines, &what)?;
                    match sections.iter_mut().find(|(known, _)| *known == section) {
                        Some((_, known)) => known.extend(group_lines),
                        None => sections.push((section, group_lines)),
                    }
                }
            }
        }
    }
    Ok(sections)
}

fn find<'s, T>(sections: &'s [(Section, T)], section: &Section) -> Option<&'s T> {
    sections.iter().find(|(known, _)| known == section).map(|(_, lines)| lines)
}

/// [english, translation] pair, or None when the value is anything else.
fn pair(value: &Value) -> Option<(&str, &str)> {
    match value.as_array()?.as_slice() {
        [english, translation] => Some((english.as_str()?, translation.as_str()?)),
        _ => None,
    }
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64() != Some(0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(entries) => !entries.is_empty(),
    }
}

/// Matches of `%(?:(\d+)\$)?[-#+ 0,(]*\d*(?:\.\d+)?([a-zA-Z%])` as (start, end, argument index, conversion).
fn placeholder_matches(text: &str) -> Vec<(usize, usize, Option<u64>, u8)> {
    let bytes = text.as_bytes();
    let digits_end = |from: usize| from + bytes[from.min(bytes.len())..].iter().take_while(|byte| byte.is_ascii_digit()).count();
    let mut matches = Vec::new();
    let mut start = 0;
    while start < bytes.len() {
        if bytes[start] != b'%' {
            start += 1;
            continue;
        }
        let mut at = start + 1;
        let mut index = None;
        let end = digits_end(at);
        if end > at && bytes.get(end) == Some(&b'$') {
            index = Some(text[at..end].parse().unwrap_or(u64::MAX));
            at = end + 1;
        }
        while matches!(bytes.get(at), Some(b'-' | b'#' | b'+' | b' ' | b'0' | b',' | b'(')) {
            at += 1;
        }
        at = digits_end(at);
        if bytes.get(at) == Some(&b'.') && digits_end(at + 1) > at + 1 {
            at = digits_end(at + 1);
        }
        match bytes.get(at) {
            Some(&conversion) if conversion.is_ascii_alphabetic() || conversion == b'%' => {
                matches.push((start, at + 1, index, conversion));
                start = at + 1;
            }
            _ => start += 1,
        }
    }
    matches
}

/// Sorted (argument index, conversion) pairs; `%s` takes the next index, `%2$s` names one, `%%` and `%n` take none.
fn placeholders(text: &str) -> Vec<(u64, char)> {
    let mut implicit = 0;
    let mut tokens: Vec<(u64, char)> = placeholder_matches(text).into_iter().filter(|&(_, _, _, conversion)| conversion != b'%' && conversion != b'n').map(|(_, _, index, conversion)| {
        let index = index.unwrap_or_else(|| {
            implicit += 1;
            implicit
        });
        (index, (conversion as char).to_ascii_lowercase())
    }).collect();
    tokens.sort();
    tokens
}

/// Whether the text has no letters outside its placeholders, like `%s × %s` or `°`.
fn format_only(text: &str) -> bool {
    let mut rest = String::with_capacity(text.len());
    let mut from = 0;
    for (start, end, _, _) in placeholder_matches(text) {
        rest.push_str(&text[from..start]);
        from = end;
    }
    rest.push_str(&text[from..]);
    !rest.chars().any(|char| (char.is_alphabetic() || char.is_numeric()) && !char.is_ascii_digit())
}

pub fn parse(text: &str, file: &str) -> Result<Value, String> {
    serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(text)).map_err(|error| format!("{file}: not valid JSON, {error}. A missing comma or quote is the usual cause."))
}

/// Like json.dumps(indent=2, ensure_ascii=False) plus the trailing newline translations.py writes.
pub fn json_text(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default() + "\n"
}

/// json_text with each two-string list kept on one line, as translations.py writes notes workbooks.
fn list_workbook_text(value: &Value) -> String {
    let text = serde_json::to_string_pretty(value).unwrap_or_default();
    let lines: Vec<&str> = text.split('\n').collect();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        if line.ends_with('[') && index + 3 < lines.len() {
            let (first, second, close) = (lines[index + 1].trim_start(), lines[index + 2].trim_start(), lines[index + 3].trim_start());
            // A string line inside a list is one string plus its comma, so these four lines are exactly ["a", "b"].
            if first.starts_with('"') && first.ends_with("\",") && second.starts_with('"') && second.ends_with('"') && close.starts_with(']') {
                out.push_str(line);
                out.push_str(&first[..first.len() - 1]);
                out.push_str(", ");
                out.push_str(second);
                out.push_str(close);
                out.push('\n');
                index += 4;
                continue;
            }
        }
        out.push_str(line);
        out.push('\n');
        index += 1;
    }
    out
}

/// A reason the workbooks cannot be built, with the lang key it is about when there is one.
pub struct Problem {
    pub key: Option<String>,
    pub text: String,
}

/// Workbooks as they would be saved now: every current English key and line, filled values kept.
pub struct Workbooks {
    pub lang: Map<String, Value>,
    /// List id -> workbook.
    pub lists: BTreeMap<String, Value>,
    /// Filled keys the English no longer has, with their value.
    pub dropped: Vec<(String, Value)>,
}

/// Result of a pack build.
pub struct Built {
    pub name: String,
    pub path: PathBuf,
    pub keys: usize,
    pub lines: usize,
}

/// What the editor opens with.
pub struct Opened {
    pub workbooks: Workbooks,
    pub problems: Vec<Problem>,
    /// Filled keys translated from English that has changed since: key -> that old English.
    pub changed: Map<String, Value>,
}

/// Translated lines of one part of the work, the way translations.py status counts them.
pub struct Progress {
    pub done: usize,
    pub total: usize,
}

pub struct Kit<'a> {
    pub project: &'a Project,
    pub sources: &'a Sources,
    pub dir: PathBuf,
    pub locale: String,
}

impl<'a> Kit<'a> {
    pub fn lang_name(&self) -> String {
        format!("{}.json", self.locale)
    }

    pub fn list_name(&self, list: &PhraseList) -> String {
        format!("{}.{}.json", self.locale, list.id)
    }

    /// Sidecar with the English each filled key was translated from: `{"lang": {key: english}}`.
    fn base_name(&self) -> String {
        format!("{}.base.json", self.locale)
    }

    pub fn pack_name(&self) -> String {
        with_locale(&self.project.pack.file_name, &self.locale)
    }

    fn load(&self, name: &str) -> Result<Option<Value>, String> {
        let path = self.dir.join(name);
        if !path.exists() {
            return Ok(None);
        }
        let text = fs::read_to_string(&path).map_err(|error| format!("{name}: cannot read it, {error}"))?;
        parse(&text, name).map(Some)
    }

    fn write(&self, name: &str, content: &[u8]) -> Result<(), String> {
        fs::create_dir_all(&self.dir).and_then(|_| fs::write(self.dir.join(name), content)).map_err(|error| format!("{name}: cannot write it, {error}"))
    }

    fn english_list(&self, list: &PhraseList) -> &Value {
        &self.sources.english_lists[&list.id]
    }

    /// The repo's own translation into this locale, which a new workbook starts from.
    fn shipped(&self) -> Option<&crate::sources::Translation> {
        self.sources.translations.get(&self.locale)
    }

    /// Workbooks with every current English key and line, keeping filled values; new ones start from the repo's own
    /// translation when it has one.
    pub fn template(&self) -> Result<Workbooks, String> {
        let english = &self.sources.english_lang;
        let shipped = self.shipped();
        let current = shipped.and_then(|translation| translation.lang.as_ref());
        let lang_name = self.lang_name();
        let previous = match self.load(&lang_name)? {
            Some(Value::Object(previous)) => previous,
            Some(_) => return Err(format!("{lang_name}: broken structure, the whole file should be one {{ ... }} object")),
            None => Map::new(),
        };
        let empty = Value::String(String::new());
        let lang: Map<String, Value> = english.keys().map(|key| {
            let value = [previous.get(key), current.and_then(|current| current.get(key))].into_iter().flatten().find(|value| truthy(value)).unwrap_or(&empty);
            (key.clone(), value.clone())
        }).collect();
        let dropped = previous.into_iter().filter(|(key, value)| !english.contains_key(key) && truthy(value)).collect();
        let mut lists = BTreeMap::new();
        for list in &self.project.phrase_lists {
            let shipped_book = shipped.and_then(|translation| translation.lists.get(&list.id));
            lists.insert(list.id.clone(), self.list_template(list, shipped_book)?);
        }
        Ok(Workbooks { lang, lists, dropped })
    }

    fn list_template(&self, list: &PhraseList, shipped_book: Option<&Value>) -> Result<Value, String> {
        let list_name = self.list_name(list);
        let current_sections = match shipped_book {
            Some(book) => sections(book, list, &self.locale).unwrap_or_default(),
            None => Vec::new(),
        };
        let previous_book = self.load(&list_name)?;
        let previous_sections = match &previous_book {
            Some(book) => sections(book, list, &list_name)?,
            None => Vec::new(),
        };
        let mut previous_pairs: Vec<(Section, Vec<(&str, &str)>)> = Vec::new();
        for (section, lines) in &previous_sections {
            let pairs = lines.iter().map(|line| pair(line).ok_or_else(|| format!("{list_name} {}: {line} is not an [\"English\", \"translation\"] pair", section.describe()))).collect::<Result<_, _>>()?;
            previous_pairs.push((section.clone(), pairs));
        }
        let pairs = |section: Section, english_lines: &Value| -> Value {
            let english_lines: Vec<&str> = english_lines.as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            let rows: Vec<(String, String)> = match find(&previous_pairs, &section) {
                Some(known) => {
                    let translated: HashMap<&str, &str> = known.iter().filter(|(english, _)| !english.is_empty()).copied().collect();
                    let extra = known.iter().filter(|(english, line)| english.is_empty() && !line.is_empty()).map(|(_, line)| (String::new(), line.to_string()));
                    english_lines.iter().map(|line| (line.to_string(), translated.get(line).copied().unwrap_or_default().to_string())).chain(extra).collect()
                }
                None => {
                    let own: Vec<String> = find(&current_sections, &section).map(|lines| lines.iter().map(|line| line.as_str().unwrap_or_default().to_string()).collect()).unwrap_or_default();
                    let mut rows: Vec<(String, String)> = english_lines.iter().enumerate().map(|(index, line)| (line.to_string(), own.get(index).cloned().unwrap_or_default())).collect();
                    rows.extend(own.iter().skip(english_lines.len()).map(|line| (String::new(), line.clone())));
                    rows
                }
            };
            Value::Array(rows.into_iter().map(|(english, line)| Value::Array(vec![Value::String(english), Value::String(line)])).collect())
        };
        let english_book = self.english_list(list).as_object().ok_or_else(|| format!("{}: not a {{ ... }} object", list.id))?;
        let mut workbook = Map::new();
        for (key, value) in english_book {
            let part = list.parts.iter().find(|part| part.key == *key).ok_or_else(|| format!("project.json: the English {} file has \"{key}\", which the phrase list does not declare", list.id))?;
            let entry = match &part.shape {
                Shape::Lines => pairs(Section::Lines(key.clone()), value),
                Shape::Matched { match_key, lines_key } => Value::Array(value.as_array().into_iter().flatten().map(|group| {
                    let ids = &group[match_key];
                    let mut entry = Map::new();
                    entry.insert(match_key.clone(), ids.clone());
                    entry.insert(lines_key.clone(), pairs(Section::Matched(key.clone(), ids.to_string()), &group[lines_key]));
                    Value::Object(entry)
                }).collect()),
                Shape::Named => Value::Object(value.as_object().into_iter().flatten().map(|(name, lines)| (name.clone(), pairs(Section::Named(key.clone(), name.clone()), lines))).collect()),
            };
            workbook.insert(key.clone(), entry);
        }
        Ok(Value::Object(workbook))
    }

    /// Writes the workbooks and returns them; keys the English dropped go with a line each.
    pub fn write_template(&self) -> Result<(), String> {
        let workbooks = self.template()?;
        let lang_name = self.lang_name();
        let filled = workbooks.lang.values().filter(|value| truthy(value)).count();
        let total = workbooks.lang.len();
        self.write(&lang_name, json_text(&Value::Object(workbooks.lang)).as_bytes())?;
        println!("{lang_name}: {filled}/{total} keys filled");
        for (key, value) in &workbooks.dropped {
            println!("  dropped stale key {key}: {value}");
        }
        for list in &self.project.phrase_lists {
            let list_name = self.list_name(list);
            let workbook = &workbooks.lists[&list.id];
            self.write(&list_name, list_workbook_text(workbook).as_bytes())?;
            let rows: Vec<(&str, &str)> = sections(workbook, list, &list_name)?.into_iter().flat_map(|(_, lines)| lines).filter_map(pair).collect();
            println!("{list_name}: {}/{} lines filled", rows.iter().filter(|(_, line)| !line.is_empty()).count(), rows.iter().filter(|(english, _)| !english.is_empty()).count());
        }
        Ok(())
    }

    /// Workbooks as written by the translator, or an error when the lang workbook is missing or a file is not JSON.
    fn workbooks(&self) -> Result<(Value, BTreeMap<String, Option<Value>>), String> {
        let lang_name = self.lang_name();
        let lang = self.load(&lang_name)?.ok_or_else(|| format!("{lang_name} does not exist yet, run: fallen-translate template {}", self.locale))?;
        let mut lists = BTreeMap::new();
        for list in &self.project.phrase_lists {
            lists.insert(list.id.clone(), self.load(&self.list_name(list))?);
        }
        Ok((lang, lists))
    }

    /// Every reason the workbooks cannot be built, in plain words with the key or section.
    pub fn problems(&self, lang: &Value, lists: &BTreeMap<String, Option<Value>>) -> Vec<Problem> {
        let english = &self.sources.english_lang;
        let source = &self.project.source;
        let lang_name = self.lang_name();
        let mut problems = Vec::new();
        let mut add = |key: Option<&String>, text: String| problems.push(Problem { key: key.cloned(), text });
        match lang.as_object() {
            None => add(None, format!("{lang_name}: broken structure, the whole file should be one {{ ... }} object")),
            Some(lang) => {
                for (key, value) in lang {
                    let Some(english) = english.get(key).and_then(Value::as_str) else {
                        add(Some(key), format!("{lang_name}: \"{key}\" is not an English key ({source}), remove that line"));
                        continue;
                    };
                    match value.as_str() {
                        None => add(Some(key), format!("{lang_name}: \"{key}\" should be text in quotes, found {value}")),
                        Some(text) if !text.is_empty() && placeholders(text) != placeholders(english) => add(Some(key), format!("{lang_name}: \"{key}\" has other placeholders (%s, %d, %1$s...) than English\n      English: {english}\n      Yours:   {text}")),
                        Some(_) => {}
                    }
                }
            }
        }
        for list in &self.project.phrase_lists {
            let Some(Some(book)) = lists.get(&list.id) else { continue };
            let list_name = self.list_name(list);
            let english_book = self.english_list(list);
            let english_sections = sections(english_book, list, source).unwrap_or_default();
            if let Some(book) = book.as_object() {
                for key in book.keys().filter(|key| !list.parts.iter().any(|part| part.key == **key)) {
                    add(None, format!("{list_name}: \"{key}\" is not a part of the {source} file, remove it"));
                }
            }
            match sections(book, list, &list_name) {
                Err(problem) => add(None, problem),
                Ok(found) => {
                    for (section, lines) in found {
                        let place = format!("{list_name} {}", section.describe());
                        if find(&english_sections, &section).is_none() {
                            add(None, format!("{place}: this section is not in the {source} file; its ids must stay as they were"));
                        }
                        for line in lines.into_iter().filter(|line| pair(line).is_none()) {
                            add(None, format!("{place}: {line} is not an [\"English\", \"translation\"] pair"));
                        }
                    }
                }
            }
        }
        problems
    }

    /// Filled lang values only, in English key order; malformed entries are skipped.
    fn translated_lang(&self, lang: &Value) -> Map<String, Value> {
        let workbook = lang.as_object();
        self.sources.english_lang.keys().filter_map(|key| workbook?.get(key).filter(|value| truthy(value)).map(|value| (key.clone(), value.clone()))).collect()
    }

    /// Filled lines only, the way translations.py apply writes the mod's files; malformed entries are skipped.
    fn translated_list(list: &PhraseList, workbook: Option<&Value>) -> Map<String, Value> {
        let lines = |pairs: &Value| -> Vec<Value> { pairs.as_array().map(|pairs| pairs.iter().filter_map(pair).filter(|(_, line)| !line.is_empty()).map(|(_, line)| Value::String(line.to_string())).collect()).unwrap_or_default() };
        let mut book = Map::new();
        for (key, value) in workbook.and_then(Value::as_object).into_iter().flatten() {
            let Some(part) = list.parts.iter().find(|part| part.key == *key) else { continue };
            let entry = match &part.shape {
                Shape::Lines => Value::Array(lines(value)),
                Shape::Matched { match_key, lines_key } => Value::Array(value.as_array().into_iter().flatten().filter_map(|group| {
                    let group_lines = lines(group.get(lines_key)?);
                    if group_lines.is_empty() {
                        return None;
                    }
                    let mut entry = Map::new();
                    entry.insert(match_key.clone(), group.get(match_key)?.clone());
                    entry.insert(lines_key.clone(), Value::Array(group_lines));
                    Some(Value::Object(entry))
                }).collect()),
                Shape::Named => Value::Object(value.as_object().into_iter().flatten().map(|(name, pairs)| (name.clone(), Value::Array(lines(pairs)))).filter(|(_, lines)| truthy(lines)).collect()),
            };
            if truthy(&entry) {
                book.insert(key.clone(), entry);
            }
        }
        book
    }

    /// Checks the saved workbooks and, when they are clean, writes the resource pack. Problems come back as Err.
    pub fn build(&self) -> Result<Result<Option<Built>, Vec<Problem>>, String> {
        let (lang, lists) = self.workbooks()?;
        let problems = self.problems(&lang, &lists);
        if !problems.is_empty() {
            return Ok(Err(problems));
        }
        let lang = self.translated_lang(&lang);
        let mut entries = vec![("pack.mcmeta".to_string(), self.pack_meta().into_bytes())];
        let keys = lang.len();
        for (file, english) in self.project.lang.files.iter().zip(&self.sources.english_files) {
            let part: Map<String, Value> = lang.iter().filter(|(key, _)| english.contains_key(*key)).map(|(key, value)| (key.clone(), value.clone())).collect();
            if !part.is_empty() {
                entries.push((with_locale(&file.pack_path, &self.locale), json_text(&Value::Object(part)).into_bytes()));
            }
        }
        let mut lines = 0;
        for list in &self.project.phrase_lists {
            let book = Value::Object(Self::translated_list(list, lists[&list.id].as_ref()));
            if !truthy(&book) {
                continue;
            }
            lines += sections(&book, list, &list.id).map(|found| found.iter().map(|(_, lines)| lines.len()).sum::<usize>()).unwrap_or_default();
            entries.push((with_locale(&list.pack_path, &self.locale), json_text(&book).into_bytes()));
        }
        if entries.len() == 1 {
            return Ok(Ok(None));
        }
        let name = self.pack_name();
        self.write(&name, &zip::archive(&entries))?;
        Ok(Ok(Some(Built { path: self.dir.join(&name), name, keys, lines })))
    }

    fn pack_meta(&self) -> String {
        let pack = &self.project.pack;
        json_text(&serde_json::json!({
            "pack": {
                "description": with_locale(&pack.description, &self.locale),
                "pack_format": pack.min_format,
                "supported_formats": [pack.min_format, pack.max_format],
                "min_format": pack.min_format,
                "max_format": pack.max_format,
            }
        }))
    }

    /// Lang progress, then one per phrase list, counted from the saved workbooks.
    fn progress(&self, lang: &Value, lists: &BTreeMap<String, Option<Value>>) -> Result<Vec<Progress>, String> {
        let english = &self.sources.english_lang;
        let same_as_english = &self.project.lang.same_as_english;
        let translated = self.translated_lang(lang);
        let lang_done = english.iter().filter(|(key, value)| {
            let english = value.as_str().unwrap_or_default();
            match translated.get(*key).and_then(Value::as_str) {
                None => english.is_empty() && !translated.is_empty(),
                Some(value) => value != english || same_as_english.contains(key) || format_only(english),
            }
        }).count();
        let mut progress = vec![Progress { done: lang_done, total: english.len() }];
        for list in &self.project.phrase_lists {
            let english_sections = sections(self.english_list(list), list, &self.project.source)?;
            let book = Value::Object(Self::translated_list(list, lists[&list.id].as_ref()));
            let book_sections = sections(&book, list, &self.locale)?;
            let mut done = 0;
            let mut total = 0;
            for (section, english_lines) in &english_sections {
                let english_set: HashSet<&str> = english_lines.iter().filter_map(|line| line.as_str()).collect();
                let own: HashSet<&str> = find(&book_sections, section).into_iter().flatten().filter_map(|line| line.as_str()).filter(|line| !line.is_empty() && !english_set.contains(line)).collect();
                done += own.len().min(english_set.len());
                total += english_set.len();
            }
            progress.push(Progress { done, total });
        }
        Ok(progress)
    }

    /// Prints progress, font fallback and the problems left; returns whether there are none.
    pub fn status(&self, kit: &Path) -> Result<bool, String> {
        let (lang, lists) = self.workbooks()?;
        let problems = self.problems(&lang, &lists);
        let progress = self.progress(&lang, &lists)?;
        let names = std::iter::once("lang").chain(self.project.phrase_lists.iter().map(|list| list.id.as_str()));
        println!("Progress of {}:", self.locale);
        for (name, part) in names.zip(&progress) {
            println!("  {name:<10} {:>4}  {}/{}", percent(part.done, part.total), part.done, part.total);
        }
        let (done, total) = progress.iter().fold((0, 0), |(done, total), part| (done + part.done, total + part.total));
        println!("  {:<10} {:>4}", "total", percent(done, total));
        self.glyph_report(kit, &lang, &lists)?;
        if !problems.is_empty() {
            println!("\nProblems:");
            for problem in &problems {
                println!("  {}", problem.text);
            }
        }
        Ok(problems.is_empty())
    }

    /// Lists the characters a font has no glyph for; the game draws those with its regular font.
    fn glyph_report(&self, kit: &Path, lang: &Value, lists: &BTreeMap<String, Option<Value>>) -> Result<(), String> {
        let lang_chars = drawn_chars(self.translated_lang(lang).values().filter_map(Value::as_str));
        let mut used_by_font: Vec<(&String, BTreeSet<char>)> = self.project.lang.fonts.iter().map(|font| (font, lang_chars.clone())).collect();
        for list in &self.project.phrase_lists {
            let book = Value::Object(Self::translated_list(list, lists[&list.id].as_ref()));
            let mut texts = Vec::new();
            list_strings(&book, &mut texts);
            let chars = drawn_chars(texts.into_iter());
            used_by_font.extend(list.fonts.iter().map(|font| (font, chars.clone())));
        }
        let mut header = false;
        for (font, used) in used_by_font {
            let own = self.project.glyphs(kit, std::slice::from_ref(font))?;
            let fallback: Vec<char> = used.iter().copied().filter(|char| !own.contains(char)).collect();
            if fallback.is_empty() {
                continue;
            }
            if !header {
                println!("\nCharacters the mod fonts do not draw; the game uses its regular font for them (expected for Chinese, Japanese, Korean):");
                header = true;
            }
            let shown: String = fallback.iter().take(FALLBACK_SHOWN).collect();
            let more = if fallback.len() > FALLBACK_SHOWN { format!(" and {} more", fallback.len() - FALLBACK_SHOWN) } else { String::new() };
            println!("  {font}: {}/{} own, falls back: {shown}{more}", used.len() - fallback.len(), used.len());
        }
        Ok(())
    }

    /// Workbooks for the editor: the template plus the problems of the files on disk.
    pub fn open(&self) -> Result<Opened, String> {
        let problems = match self.workbooks() {
            Ok((lang, lists)) => self.problems(&lang, &lists),
            Err(_) => Vec::new(),
        };
        let workbooks = self.template()?;
        let base = self.base()?;
        let changed = base.into_iter().filter(|(key, english)| {
            let filled = workbooks.lang.get(key).is_some_and(truthy);
            filled && self.sources.english_lang.get(key).is_some_and(|now| now != english)
        }).collect();
        Ok(Opened { workbooks, problems, changed })
    }

    fn base(&self) -> Result<Map<String, Value>, String> {
        Ok(match self.load(&self.base_name())? {
            Some(Value::Object(mut base)) => match base.remove("lang") {
                Some(Value::Object(lang)) => lang,
                _ => Map::new(),
            },
            _ => Map::new(),
        })
    }

    /// Writes workbooks the editor sent. `stale` keys keep their old English in the sidecar, so they stay flagged.
    pub fn save(&self, lang: &Value, lists: &Map<String, Value>, stale: &[String]) -> Result<(), String> {
        let lang_map = lang.as_object().ok_or("the lang workbook should be an object")?;
        if let Some((key, _)) = lang_map.iter().find(|(_, value)| !value.is_string()) {
            return Err(format!("{key}: should be text"));
        }
        for list in &self.project.phrase_lists {
            let book = lists.get(&list.id).ok_or_else(|| format!("{} workbook is missing", list.id))?;
            sections(book, list, &self.list_name(list))?;
        }
        let old_base = self.base()?;
        let base: Map<String, Value> = lang_map.iter().filter(|(_, value)| truthy(value)).filter_map(|(key, _)| {
            let english = if stale.contains(key) { old_base.get(key).or_else(|| self.sources.english_lang.get(key)) } else { self.sources.english_lang.get(key) };
            english.map(|english| (key.clone(), english.clone()))
        }).collect();
        self.write(&self.lang_name(), json_text(lang).as_bytes())?;
        for list in &self.project.phrase_lists {
            self.write(&self.list_name(list), list_workbook_text(&lists[&list.id]).as_bytes())?;
        }
        self.write(&self.base_name(), json_text(&serde_json::json!({ "lang": base })).as_bytes())
    }
}

fn percent(done: usize, total: usize) -> String {
    format!("{:.0}%", done as f64 * 100.0 / total.max(1) as f64)
}

fn list_strings<'v>(value: &'v Value, out: &mut Vec<&'v str>) {
    match value {
        Value::String(text) => out.push(text),
        Value::Array(items) => items.iter().for_each(|item| list_strings(item, out)),
        // Matched groups keep their ids in an object next to the lines; ids are not drawn text.
        Value::Object(entries) => entries.values().filter(|item| !item.as_array().is_some_and(|ids| ids.iter().all(|id| id.as_str().is_some_and(|id| id.contains(':'))) && !ids.is_empty())).for_each(|item| list_strings(item, out)),
        _ => {}
    }
}

fn drawn_chars<'v>(texts: impl Iterator<Item = &'v str>) -> BTreeSet<char> {
    texts.flat_map(str::chars).filter(|char| !is_unicode_other(*char)).collect()
}

/// Unicode category C (control, format, private use), which the game does not draw as glyphs.
fn is_unicode_other(char: char) -> bool {
    char.is_control() || matches!(char, '\u{ad}' | '\u{600}'..='\u{605}' | '\u{61c}' | '\u{6dd}' | '\u{70f}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{e000}'..='\u{f8ff}' | '\u{e0001}' | '\u{e0020}'..='\u{e007f}' | '\u{f0000}'..)
}
