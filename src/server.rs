//! The editor: a page on 127.0.0.1 with a JSON API. Every request carries the random token from the URL the program
//! opens (`?t=` or the `X-Token` header), so other local pages cannot read or write the work.

use std::collections::hash_map::RandomState;
use std::collections::BTreeMap;
use std::fs;
use std::hash::{BuildHasher, Hasher};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{json, Map, Value};

use crate::project::Project;
use crate::sources::Sources;
use crate::workbook::{Kit, Problem};

const PAGE: &str = include_str!("../web/editor.html");
const SETTINGS: &str = "settings.json";
/// Largest request body: the workbooks of a big mod are well under this.
const MAX_BODY: usize = 32 << 20;

struct App {
    kit: PathBuf,
    project: Project,
    sources: Sources,
    settings: Map<String, Value>,
}

struct Request {
    method: String,
    path: String,
    query: String,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

struct Response {
    status: u16,
    content_type: &'static str,
    body: Vec<u8>,
}

impl Response {
    fn json(value: Value) -> Response {
        Response { status: 200, content_type: "application/json; charset=utf-8", body: value.to_string().into_bytes() }
    }

    fn error(status: u16, message: &str) -> Response {
        Response { status, content_type: "application/json; charset=utf-8", body: json!({ "error": message }).to_string().into_bytes() }
    }
}

pub fn serve(kit: PathBuf, project: Project, sources: Sources, open_browser: bool) -> Result<(), String> {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|error| format!("Cannot start the editor: {error}"))?;
    let port = listener.local_addr().map_err(|error| error.to_string())?.port();
    let token = token();
    let url = format!("http://127.0.0.1:{port}/?t={token}");
    let settings = fs::read_to_string(kit.join(SETTINGS)).ok().and_then(|text| serde_json::from_str::<Value>(&text).ok()).and_then(|value| value.as_object().cloned()).unwrap_or_default();
    let app = Arc::new(Mutex::new(App { kit, project, sources, settings }));
    println!("The editor is open in the browser: {url}");
    println!("Keep this window open while translating; closing it stops the editor.");
    if open_browser {
        open(&url);
    }
    let allowed_hosts = [format!("127.0.0.1:{port}"), format!("localhost:{port}")];
    for stream in listener.incoming().flatten() {
        let app = Arc::clone(&app);
        let token = token.clone();
        let allowed_hosts = allowed_hosts.clone();
        thread::spawn(move || connection(stream, &app, &token, &allowed_hosts));
    }
    Ok(())
}

/// Opens a URL or folder with the desktop's default program.
pub fn open(target: &str) {
    let program = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    if let Err(error) = std::process::Command::new(program).arg(target).spawn() {
        println!("Cannot open {target}: {error}. Open it by hand.");
    }
}

fn token() -> String {
    (0..2).map(|_| format!("{:016x}", RandomState::new().build_hasher().finish())).collect()
}

fn connection(mut stream: TcpStream, app: &Mutex<App>, token: &str, allowed_hosts: &[String]) {
    stream.set_read_timeout(Some(Duration::from_secs(30))).ok();
    let Some(request) = read_request(&stream) else { return };
    let host_allowed = request.headers.get("host").is_some_and(|host| allowed_hosts.contains(host));
    let token_given = request.headers.get("x-token").map(String::as_str).or_else(|| query_value(&request.query, "t"));
    let response = if !host_allowed || token_given != Some(token) {
        Response::error(403, "This page needs the address the program printed.")
    } else {
        let mut app = app.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        route(&mut app, &request)
    };
    let quit = request.path == "/api/quit" && response.status == 200;
    let head = format!("HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n", response.status, if response.status == 200 { "OK" } else { "Error" }, response.content_type, response.body.len());
    stream.write_all(head.as_bytes()).and_then(|_| stream.write_all(&response.body)).and_then(|_| stream.flush()).ok();
    if quit {
        println!("The editor was closed from the page.");
        std::process::exit(0);
    }
}

fn read_request(stream: &TcpStream) -> Option<Request> {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut parts = line.split_whitespace();
    let method = parts.next()?.to_string();
    let target = parts.next()?.to_string();
    let (path, query) = target.split_once('?').map(|(path, query)| (path.to_string(), query.to_string())).unwrap_or((target.clone(), String::new()));
    let mut headers = BTreeMap::new();
    loop {
        line.clear();
        reader.read_line(&mut line).ok()?;
        let header = line.trim_end();
        if header.is_empty() {
            break;
        }
        let (name, value) = header.split_once(':')?;
        headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
    }
    let length: usize = headers.get("content-length").and_then(|length| length.parse().ok()).unwrap_or(0);
    if length > MAX_BODY {
        return None;
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
    Some(Request { method, path, query, headers, body })
}

fn query_value<'q>(query: &'q str, name: &str) -> Option<&'q str> {
    query.split('&').find_map(|pair| pair.strip_prefix(name)?.strip_prefix('='))
}

fn route(app: &mut App, request: &Request) -> Response {
    let body = || serde_json::from_slice::<Value>(&request.body).map_err(|error| error.to_string());
    let result = match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/") => return page(app),
        ("GET", path) if path.starts_with("/kit/") => return kit_file(app, &path["/kit/".len()..]),
        ("GET", "/api/state") => app.state(),
        ("POST", "/api/locale") => body().and_then(|body| app.set_locale(&body)),
        ("POST", "/api/settings") => body().and_then(|body| app.set_settings(body)),
        ("POST", "/api/save") => body().and_then(|body| app.save(&body)),
        ("POST", "/api/build") => app.build(),
        ("POST", "/api/refresh") => app.refresh(),
        ("POST", "/api/open-folder") => app.open_folder(),
        ("POST", "/api/quit") => Ok(json!({})),
        _ => return Response::error(404, "Not found"),
    };
    match result {
        Ok(value) => Response::json(value),
        Err(message) => Response::error(500, &message),
    }
}

/// The page, with the saved theme set before the first paint.
fn page(app: &App) -> Response {
    let theme = if app.settings.get("theme").and_then(Value::as_str) == Some("light") { "light" } else { "dark" };
    Response { status: 200, content_type: "text/html; charset=utf-8", body: PAGE.replacen("data-theme=\"dark\"", &format!("data-theme=\"{theme}\""), 1).into_bytes() }
}

/// Fonts and the icon the page draws with; nothing else in the kit folder is served.
fn kit_file(app: &App, path: &str) -> Response {
    let declared = path == app.project.raw["icon"].as_str().unwrap_or_default() || (path.starts_with("fonts/") && !path.contains("..") && !path.contains('\\'));
    let content_type = match Path::new(path).extension().and_then(|extension| extension.to_str()) {
        Some("png") => "image/png",
        Some("ttf") => "font/ttf",
        Some("otf") => "font/otf",
        Some("json") => "application/json",
        _ => return Response::error(404, "Not found"),
    };
    match fs::read(app.kit.join(path)) {
        Ok(body) if declared => Response { status: 200, content_type, body },
        _ => Response::error(404, "Not found"),
    }
}

fn problems_json(problems: &[Problem]) -> Value {
    Value::Array(problems.iter().map(|problem| json!({ "key": problem.key, "text": problem.text })).collect())
}

impl App {
    fn locale(&self) -> Option<&str> {
        self.settings.get("locale").and_then(Value::as_str)
    }

    fn kit_for(&self, locale: &str) -> Kit<'_> {
        Kit { project: &self.project, sources: &self.sources, dir: self.kit.join(&self.project.work_folder), locale: locale.to_string() }
    }

    fn state(&self) -> Result<Value, String> {
        let ui = ui_files(&self.kit)?;
        let translations: Map<String, Value> = self.sources.translations.iter().map(|(locale, translation)| (locale.clone(), json!({ "lang": translation.lang, "lists": translation.lists }))).collect();
        let mut state = json!({
            "project": self.project.raw,
            "ui": ui,
            "settings": self.settings,
            "sources": self.sources.status_json(&self.project),
            "english": { "lang": self.sources.english_lang, "lists": self.sources.english_lists },
            "translations": translations,
            "workFolder": self.kit.join(&self.project.work_folder).display().to_string(),
            "locale": Value::Null,
        });
        let Some(locale) = self.locale() else { return Ok(state) };
        let kit = self.kit_for(locale);
        let opened = kit.open()?;
        state["locale"] = json!(locale);
        state["packName"] = json!(kit.pack_name());
        state["workbook"] = json!({ "lang": opened.workbooks.lang, "lists": opened.workbooks.lists });
        state["dropped"] = json!(opened.workbooks.dropped);
        state["changed"] = Value::Object(opened.changed);
        state["problems"] = problems_json(&opened.problems);
        Ok(state)
    }

    fn write_settings(&self) -> Result<(), String> {
        fs::write(self.kit.join(SETTINGS), serde_json::to_string_pretty(&self.settings).unwrap_or_default() + "\n").map_err(|error| format!("{SETTINGS}: cannot write it, {error}"))
    }

    fn set_locale(&mut self, body: &Value) -> Result<Value, String> {
        let locale = crate::locale_code(body["locale"].as_str().unwrap_or_default())?;
        if locale == self.project.source {
            return Err(format!("{locale} is the original text, there is nothing to translate."));
        }
        self.settings.insert("locale".to_string(), json!(locale));
        self.write_settings()?;
        self.state()
    }

    /// Replaces the page settings; the locale is chosen through /api/locale only.
    fn set_settings(&mut self, body: Value) -> Result<Value, String> {
        let Value::Object(mut settings) = body else { return Err("settings should be an object".to_string()) };
        match self.settings.get("locale") {
            Some(locale) => settings.insert("locale".to_string(), locale.clone()),
            None => settings.remove("locale"),
        };
        self.settings = settings;
        self.write_settings().map(|_| json!({}))
    }

    fn save(&self, body: &Value) -> Result<Value, String> {
        let locale = self.locale().ok_or("No language is chosen yet")?;
        let stale: Vec<String> = body["stale"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
        let lists = body["lists"].as_object().ok_or("lists should be an object")?;
        self.kit_for(locale).save(&body["lang"], lists, &stale)?;
        Ok(json!({}))
    }

    fn build(&self) -> Result<Value, String> {
        let locale = self.locale().ok_or("No language is chosen yet")?;
        Ok(match self.kit_for(locale).build()? {
            Err(problems) => json!({ "problems": problems_json(&problems) }),
            Ok(None) => json!({ "empty": true }),
            Ok(Some(built)) => json!({ "name": built.name, "path": built.path.display().to_string(), "keys": built.keys, "lines": built.lines }),
        })
    }

    /// Downloads the sources again; when that fails the cached copy stays, marked offline.
    fn refresh(&mut self) -> Result<Value, String> {
        self.sources = Sources::sync(&self.project, &self.kit)?;
        self.state()
    }

    fn open_folder(&self) -> Result<Value, String> {
        let dir = self.kit.join(&self.project.work_folder);
        fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
        open(&dir.display().to_string());
        Ok(json!({}))
    }
}

/// Every `ui/<code>.json` next to the binary, by code.
fn ui_files(kit: &Path) -> Result<Map<String, Value>, String> {
    let dir = kit.join("ui");
    let entries = fs::read_dir(&dir).map_err(|error| format!("{}: cannot read it, {error}", dir.display()))?;
    let mut files = Map::new();
    for path in entries.flatten().map(|entry| entry.path()).filter(|path| path.extension().is_some_and(|extension| extension == "json")) {
        let text = fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        let file: Value = serde_json::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))?;
        let code = path.file_stem().and_then(|stem| stem.to_str()).unwrap_or_default().to_string();
        files.insert(code, file);
    }
    if !files.contains_key("en") {
        return Err(format!("{}: en.json is missing", dir.display()));
    }
    Ok(files)
}
