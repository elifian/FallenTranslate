# Fallen Translate

<img src="https://img.shields.io/badge/English-737373?style=for-the-badge" alt="English"/> <a href="README.ru.md"><img src="https://img.shields.io/badge/%D0%A0%D1%83%D1%81%D1%81%D0%BA%D0%B8%D0%B9-262626?style=for-the-badge" alt="Русский"/></a>

A translation kit for Minecraft mods. A translator downloads one archive, starts the program and translates in a browser editor; the program builds a resource pack with the translation and keeps workbooks the mod author can merge.

![The editor translating Wanderer's Journal into German, with Russian to compare](docs/images/interface_en.png)

The program is generic. Everything about a mod (its GitHub repo, text files, fonts, resource pack) comes from the mod's `project.json`, shipped next to the binary.

## What the translator gets

An archive `<archive>-<os>-<arch>.zip` for Windows, macOS and Linux on x64 and arm64:

```
<archive>/
  fallen-translate(.exe)   the program
  project.json             the mod's description, see below
  icon.png                 the mod icon
  fonts/                   the mod's bitmap fonts with their sheets, and the title font
  ui/en.json, ui/ru.json   interface texts of the editor
  README.txt               short instructions in English and Russian
```

Started without arguments, the program:

1. downloads the current texts of the mod from GitHub (lang files and phrase lists, every language) and keeps them in `cache/`; without a connection it works from that copy;
2. serves the editor on `127.0.0.1` at a random port, with a random token in the address, and opens it in the browser; the program stops 10 seconds after the last editor tab closes, but keeps running when the browser unloads a tab hidden for a while to save memory. A hidden editor tab saves the unsaved work;
3. asks for the target language on the first start, then shows every line with English, an optional comparison language, live checks (placeholders, glyphs the mod fonts cannot draw, lines whose English changed) and a preview in the mod's own fonts.

Files it writes next to itself:

| File | Contents |
| --- | --- |
| `settings.json` | chosen language, interface language, theme and other editor choices |
| `cache/` | the downloaded texts and `sources.json` (repo, sync time, file list) |
| `<workFolder>/<locale>.json` | lang workbook: every English key with its translation, `""` when not translated |
| `<workFolder>/<locale>.<listId>.json` | phrase list workbook: `["English", "translation"]` pairs in the shape of the English file |
| `<workFolder>/<locale>.base.json` | the English each lang line was translated from; lines whose English changed since are flagged |
| `<workFolder>/<pack fileName>` | the built resource pack |

The workbooks are the result of the work: the translator sends them to the author or opens a pull request with them.

### Command line

```
fallen-translate [--kit path] [--no-browser]
fallen-translate template|apply|status <locale> [--dir path] [--kit path]
```

- `template` creates or updates the workbooks, keeping what is filled. A new workbook starts from the translation the repo already has.
- `apply` checks the workbooks and builds the resource pack.
- `status` prints the progress, the problems and the characters the mod fonts do not draw.
- `--kit` is the folder with `project.json`, `fonts/` and `ui/` (default: the program's folder); `--dir` the workbook folder (default: `<kit>/<workFolder>`).

## Editor

On the first start the editor asks for the language code; the languages already in the mod are one click away.

![The language picker on the first start](docs/images/picker_en.png)

Each line shows the English in the mod font, the comparison language and the translation with its own preview. Phrase lists get their own tab with the same preview.

![The Map notes tab of Wanderer's Journal, previewed in the journal's handwriting font](docs/images/notes_en.png)

The Problems filter collects what blocks the build or needs a look: placeholders that differ from English, lines left in English, characters the mod fonts cannot draw.

![The Problems filter: a missing %s placeholder, a line left in English and an arrow the mod font cannot draw](docs/images/problems_en.png)

![The light theme](docs/images/interface_light_en.png)

## project.json

All paths with `{locale}` take a Minecraft language code like `de_de`. Texts shown in the editor (`label`, `title`, rules) are objects by interface language, `{"en": "...", "ru": "..."}`; a missing language falls back to `en`.

| Field | Meaning |
| --- | --- |
| `name` | Mod name by interface language; the editor title and the archive README. |
| `modId` | Mod id; lang keys like `category.<modId>.group.rest` are grouped by `category` and `group`. |
| `icon` | Kit path of the mod icon shown in the editor. |
| `repo.owner`, `repo.name`, `repo.branch` | GitHub repository and branch the texts are downloaded from. |
| `source` | Locale of the original text, usually `en_us`. |
| `compareDefault` | Locale of the comparison column on the first start; `""` for none. |
| `workFolder` | Folder next to the binary for the workbooks and the built pack. |
| `titleFont` | Id from `fonts` used for the mod name in the editor. |
| `fonts` | Optional. Fonts by id. `label` is the name in the editor, `file` the kit path: a Minecraft font provider JSON (bitmap and space providers are read, sheets are looked up next to it by file name) or a TTF/OTF outline font. |
| `lang.files[]` | The mod's keyed lang files, usually one. All of them make one set of keys, one workbook `<locale>.json`; a key in two English files is an error at load. |
| `lang.files[].path` | Repo path of the lang file, with `{locale}`. |
| `lang.files[].packPath` | Path of the lang file inside the resource pack, with `{locale}`; the built pack writes each key into the file of the English file that holds it. |
| `lang.fonts` | Font ids that draw these texts; the glyph check uses the characters all of them draw, the preview offers each. Optional: without it the mod uses the game's regular font, and the editor has no glyph check, preview, Mod font button or typeface select. |
| `lang.sameAsEnglish` | Keys whose value is fine to keep in English (units, names); they are not flagged as untranslated copies. |
| `lang.groups` | Labels of key categories in the sidebar, by the first segment of the key. |
| `phraseLists[]` | Optional, may be empty. Files of unkeyed phrases. The tool handles every list; the editor shows the first one. Without lists the editor has no second tab and no second progress bar. |
| `phraseLists[].id` | Short id, part of the workbook name `<locale>.<id>.json`. |
| `phraseLists[].label` | Tab name in the editor. |
| `phraseLists[].path`, `packPath`, `fonts` | As in `lang.files[]` and `lang.fonts`. |
| `phraseLists[].parts[]` | The top-level keys of the file, in any order. |
| `parts[].key` | The key in the file. |
| `parts[].shape` | `lines`: `[lines]`. `named`: `{id: [lines]}`. `matched`: `[{<matchKey>: [ids], <linesKey>: [lines]}]`; groups with the same ids merge. |
| `parts[].matchKey`, `linesKey` | For `matched`: the keys of the id list and of the lines in each group. |
| `parts[].label` | Sidebar label of the part. |
| `parts[].idLabel` | For `named`: how the id is labelled in a section head, like `dimension`. |
| `parts[].title` | For `named`: section title with `{id}`; without it the title is the id made readable. |
| `phraseLists[].emptyRule`, `emptyRuleGeneral` | What happens to empty lines, shown in the head of each group; `emptyRuleGeneral` for `lines` parts, `emptyRule` for the rest. |
| `pack.minFormat`, `pack.maxFormat` | Resource pack formats; `pack.mcmeta` gets `pack_format`, `supported_formats` and `min_format`/`max_format`, so old and new games accept it. |
| `pack.description` | `pack.mcmeta` description, with `{locale}`. |
| `pack.fileName` | Name of the built pack, with `{locale}`. |
| `package` | Read by `package.py` only; paths are relative to `project.json`. |
| `package.archive` | Archive name prefix and the folder inside each archive. |
| `package.output` | Folder the archives are written to. |
| `package.icon` | Image copied to the kit as `icon`. |
| `package.fonts` | Source of each font id: a provider JSON in the mod resources (its sheets are copied too) or an `https://` URL, downloaded once into `<output>/.cache`. |

## Building the archives

Needs Rust with the six targets, [zig](https://ziglang.org) and [cargo-zigbuild](https://github.com/rust-cross/cargo-zigbuild).

```
rustup target add x86_64-pc-windows-gnu aarch64-pc-windows-gnullvm x86_64-apple-darwin aarch64-apple-darwin x86_64-unknown-linux-musl aarch64-unknown-linux-musl
python3 package.py <mod>/docs/translation-kit/project.json
```

`--only linux-x64` (repeatable) builds some targets; `--unpacked DIR` also writes the first one unzipped, ready to run.

## Interface languages

`ui/<code>.json` holds `name`, `code` and `strings`; keys a file lacks fall back to `ui/en.json`. A new file in `ui/` appears in the editor's language menu.
