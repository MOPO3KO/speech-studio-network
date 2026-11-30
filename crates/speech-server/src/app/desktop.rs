//! Графический сеанс у сервера и системные диалоги. Сервер без экрана — обычный режим для сетевой установки:
//! окна там некому показать, и вместо зависшего вызова нативный диалог должен сразу ответить понятной ошибкой.
//!
//! Признак отсутствия экрана: явная переменная `SPEECH_STUDIO_NO_GUI=1` либо Linux без `DISPLAY` и без
//! `WAYLAND_DISPLAY` (X11-сервер по сокету или Wayland-композитор). На Windows и macOS сеанс есть всегда.

use std::env;

pub const NO_GUI_ENV: &str = "SPEECH_STUDIO_NO_GUI";

/// Нет графического сеанса: диалоги невозможны.
pub fn no_gui() -> bool {
    if env::var(NO_GUI_ENV).is_ok_and(|value| matches!(value.trim(), "1" | "true" | "yes" | "on")) {
        return true;
    }
    cfg!(target_os = "linux") && env::var_os("DISPLAY").is_none() && env::var_os("WAYLAND_DISPLAY").is_none()
}

/// Отказ ручке, которой нужен системный диалог на сервере без экрана: 501 и понятный текст.
pub(crate) fn dialog_unavailable() -> axum::response::Response {
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    use axum::Json;
    use serde_json::json;

    (
        StatusCode::NOT_IMPLEMENTED,
        Json(json!({ "error": "no_gui", "detail": t!("no-gui-dialog") })),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_explicit_variable_marks_a_server_without_a_screen() {
        // Переменная общая для процесса: ставим, проверяем, возвращаем как было.
        let previous = env::var_os(NO_GUI_ENV);
        env::set_var(NO_GUI_ENV, "1");
        assert!(no_gui(), "SPEECH_STUDIO_NO_GUI=1 — сервер без экрана");
        env::set_var(NO_GUI_ENV, "0");
        let by_environment = cfg!(target_os = "linux") && env::var_os("DISPLAY").is_none() && env::var_os("WAYLAND_DISPLAY").is_none();
        assert_eq!(no_gui(), by_environment, "нулю переменная не верит: решает сеанс");
        match previous {
            Some(value) => env::set_var(NO_GUI_ENV, value),
            None => env::remove_var(NO_GUI_ENV),
        }
    }
}
