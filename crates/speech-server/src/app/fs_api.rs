//! Работа с папками и файлами в сетевом режиме: две разные стороны — сервер и компьютер человека.
//!
//! Зачем это нужно. Раньше интерфейс всюду опирался на системный диалог выбора папки на той машине,
//! где запущена студия. Пока студия стояла на том же компьютере, это работало. У сервера без экрана
//! такого диалога нет, и там, где человеку нужно было указать **папку на сервере** (куда складывать
//! модели, откуда брать записи для наблюдения за папкой, куда копировать готовые файлы), интерфейс
//! просто отказывал. Обратная беда — места, где нужна папка **на компьютере человека**: их браузер
//! получает только своим окном выбора, а интерфейс звал серверный диалог.
//!
//! Как устроено теперь. Есть один список папок, и он спрашивает, **чью** сторону показывать:
//!
//! - `side=server` — папки сервера. Человек ходит по ним в браузере: список каталогов, переход
//!   вглубь, возврат наверх, создание новой папки. Скрывать нечего: это тот же сервер, на котором
//!   он и так работает, и всё, что там можно выбрать, он выбирает для самого сервера.
//! - `side=browser` — папки компьютера человека. Список отдаёт **сам браузер** через File System
//!   Access (`showDirectoryPicker`), его страница и присылает ответ; сервер здесь ничего не знает
//!   и не должен знать. Если браузер такого не умеет, интерфейс объясняет это и предлагает
//!   загрузку файлов окном выбора — она работает всегда.
//!
//! Отдельно стоят «недавние папки» сервера: их полезно предлагать в списке первыми, чтобы человек
//! не искал один и тот же путь заново. Список хранится рядом с настройками сервера и чистится
//! вместе с ними.

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// Сколько недавних папок сервера помнить.
const RECENT_MAX: usize = 12;
/// Предел выдачи одного каталога: больше всё равно не просмотреть, а ответ станет огромным.
const LIST_MAX: usize = 4000;
/// Сколько символов пути принимать из запроса.
const PATH_MAX: usize = 4096;

/// Что человек выбирает: папку или один файл.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Want {
    Folder,
    File,
}

/// Сторона, чьи папки показывать.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Server,
    Browser,
}

fn parse_side(raw: &str) -> Side {
    if raw.eq_ignore_ascii_case("browser") {
        Side::Browser
    } else {
        Side::Server
    }
}

fn parse_want(raw: &str) -> Want {
    if raw.eq_ignore_ascii_case("file") {
        Want::File
    } else {
        Want::Folder
    }
}

/// Начальные места сервера: домашний каталог, корень данных и корень моделей.
fn server_places(st: &crate::AppState) -> Vec<Value> {
    let home = home_dir();
    let mut places = Vec::new();
    if let Some(h) = &home {
        places.push(json!({ "name": short_name(h), "path": h.display().to_string(), "kind": "home" }));
    }
    for (kind, path) in [("data", &st.repo_root), ("models", &st.models_root)] {
        if path.is_dir() {
            let dup = places.iter().any(|p| p["path"] == json!(path.display().to_string()));
            if !dup {
                places.push(json!({ "name": short_name(path), "path": path.display().to_string(), "kind": kind }));
            }
        }
    }
    places.push(json!({ "name": "/", "path": "/", "kind": "root" }));
    places
}

/// Имя каталога для показа: последний кусок пути, а не весь путь.
fn short_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string())
}

/// Домашний каталог процесса. Без дополнительных библиотек: `HOME` на Unix, `USERPROFILE` на Windows.
fn home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    let key = "USERPROFILE";
    #[cfg(not(windows))]
    let key = "HOME";
    std::env::var_os(key).map(PathBuf::from).filter(|p| p.is_dir())
}

/// Путь, приведённый к виду, по которому можно ходить: без перевода строки, без пустоты, с «~».
fn clean_path(raw: &str) -> Result<PathBuf, String> {
    if raw.chars().count() > PATH_MAX {
        return Err("путь слишком длинный".to_string());
    }
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("путь не задан".to_string());
    }
    let expanded = if raw == "~" || raw.starts_with("~/") {
        match home_dir() {
            Some(home) => home.join(raw.trim_start_matches("~/").trim_start_matches('~')),
            None => PathBuf::from(raw),
        }
    } else {
        PathBuf::from(raw)
    };
    Ok(expanded)
}

/// Отказ с понятным текстом и кодом: интерфейс показывает текст человеку как есть.
fn refuse(status: StatusCode, code: &str, detail: impl Into<String>) -> Response {
    (status, Json(json!({ "code": code, "error": code, "detail": detail.into() }))).into_response()
}

/// GET /fs/list?side=server|browser&path=…&want=folder|file&hidden=1
///
/// Ответ для сервера: {side, path, parent, places, recent, entries[], truncated}.
/// Каждая запись: {name, path, dir, size, modified, hidden}. Файлов выдаём только нужные — когда
/// человек выбирает файл: иначе каталог с тысячами записей читался бы ради двух имён.
/// Для браузера сервер отвечает `{side:"browser", supported:false}`: список папок компьютера
/// человека знает только его браузер, и страница сама показывает окно выбора.
pub(super) async fn fs_list(State(st): State<crate::AppState>, Query(q): Query<std::collections::HashMap<String, String>>) -> Response {
    let side = parse_side(q.get("side").map(String::as_str).unwrap_or("server"));
    if side == Side::Browser {
        return Json(json!({ "side": "browser", "supported": false })).into_response();
    }
    let want = parse_want(q.get("want").map(String::as_str).unwrap_or("folder"));
    let show_hidden = matches!(q.get("hidden").map(String::as_str), Some("1") | Some("true"));

    // Путь не назван — начинаем с самого полезного места сервера: корня данных.
    let raw = q.get("path").cloned().unwrap_or_else(|| st.repo_root.display().to_string());
    let path = match clean_path(&raw) {
        Ok(p) => p,
        Err(e) => return refuse(StatusCode::BAD_REQUEST, "bad_path", e),
    };
    let meta = match tokio::fs::metadata(&path).await {
        Ok(m) => m,
        Err(e) => return refuse(StatusCode::NOT_FOUND, "no_folder", format!("{}: {e}", path.display())),
    };
    if !meta.is_dir() {
        return refuse(StatusCode::BAD_REQUEST, "not_folder", format!("{} — это не папка", path.display()));
    }
    remember(&st, &path);

    let mut entries: Vec<Value> = Vec::new();
    let mut truncated = false;
    let mut dir = match tokio::fs::read_dir(&path).await {
        Ok(d) => d,
        Err(e) => return refuse(StatusCode::FORBIDDEN, "cannot_read", format!("{}: {e}", path.display())),
    };
    while let Ok(Some(entry)) = dir.next_entry().await {
        let Ok(md) = entry.metadata().await else { continue };
        let name = entry.file_name().to_string_lossy().into_owned();
        let hidden = name.starts_with('.');
        if hidden && !show_hidden {
            continue;
        }
        let is_dir = md.is_dir();
        // Файлы нужны только когда их выбирают; папки — всегда: по ним ходят.
        if !is_dir && want == Want::Folder {
            continue;
        }
        entries.push(json!({
            "name": name,
            "path": entry.path().display().to_string(),
            "dir": is_dir,
            "size": if is_dir { 0 } else { md.len() },
            "modified": modified_secs(&md),
            "hidden": hidden,
        }));
        if entries.len() >= LIST_MAX {
            truncated = true;
            break;
        }
    }
    // Папки сначала и по алфавиту: так человек находит нужную глазами, не читая весь список.
    entries.sort_by(|a, b| {
        let (da, db) = (a["dir"].as_bool().unwrap_or(false), b["dir"].as_bool().unwrap_or(false));
        db.cmp(&da).then_with(|| {
            a["name"].as_str().unwrap_or("").to_lowercase().cmp(&b["name"].as_str().unwrap_or("").to_lowercase())
        })
    });

    let parent = path.parent().filter(|p| p.is_dir()).map(|p| p.display().to_string());
    Json(json!({
        "side": "server",
        "path": path.display().to_string(),
        "parent": parent,
        "places": server_places(&st),
        "recent": recent(&st),
        "entries": entries,
        "truncated": truncated,
    }))
    .into_response()
}

/// Время изменения файла в секундах от начала эпохи: 0, если узнать не удалось.
fn modified_secs(md: &std::fs::Metadata) -> u64 {
    md.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// POST /fs/mkdir {path} — завести папку на сервере, чтобы было куда сохранять.
pub(super) async fn fs_mkdir(State(st): State<crate::AppState>, Json(body): Json<Value>) -> Response {
    let raw = body.get("path").and_then(Value::as_str).unwrap_or_default();
    let path = match clean_path(raw) {
        Ok(p) => p,
        Err(e) => return refuse(StatusCode::BAD_REQUEST, "bad_path", e),
    };
    if path.exists() {
        return refuse(StatusCode::CONFLICT, "exists", format!("{} уже есть", path.display()));
    }
    match tokio::fs::create_dir_all(&path).await {
        Ok(()) => {
            remember(&st, &path);
            Json(json!({ "path": path.display().to_string() })).into_response()
        }
        Err(e) => refuse(StatusCode::BAD_REQUEST, "mkdir_failed", format!("{}: {e}", path.display())),
    }
}

/// POST /fs/forget {path} — убрать папку из недавних, если человек её больше не хочет видеть.
pub(super) async fn fs_forget(State(st): State<crate::AppState>, Json(body): Json<Value>) -> Response {
    let raw = body.get("path").and_then(Value::as_str).unwrap_or_default();
    let mut list = read_recent(&st);
    list.retain(|p| p != raw);
    write_recent(&st, &list);
    Json(json!({ "recent": list })).into_response()
}

/// Файл недавних папок: рядом с настройками сервера, чтобы пережить перезапуск.
fn recent_file(st: &crate::AppState) -> PathBuf {
    st.repo_root.join("fs-recent.json")
}

fn read_recent(st: &crate::AppState) -> Vec<String> {
    std::fs::read_to_string(recent_file(st))
        .ok()
        .and_then(|text| serde_json::from_str::<Vec<String>>(&text).ok())
        .unwrap_or_default()
}

fn write_recent(st: &crate::AppState, list: &[String]) {
    if let Ok(text) = serde_json::to_string(list) {
        let _ = std::fs::write(recent_file(st), text);
    }
}

fn recent(st: &crate::AppState) -> Vec<Value> {
    read_recent(st)
        .into_iter()
        .filter(|p| Path::new(p).is_dir())
        .map(|p| {
            let path = PathBuf::from(&p);
            json!({ "name": short_name(&path), "path": p })
        })
        .collect()
}

/// Запомнить папку в недавних: последняя — первой, повторы не копятся.
fn remember(st: &crate::AppState, path: &Path) {
    let text = path.display().to_string();
    let mut list = read_recent(st);
    if list.first() == Some(&text) {
        return;
    }
    list.retain(|p| p != &text);
    list.insert(0, text);
    list.truncate(RECENT_MAX);
    write_recent(st, &list);
}
