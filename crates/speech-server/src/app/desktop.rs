//! Графический сеанс у сервера и системные диалоги. Сервер без экрана — обычный режим для сетевой установки:
//! окна там некому показать, и вместо зависшего вызова нативный диалог должен сразу ответить понятной ошибкой.
//!
//! Признак отсутствия экрана: явная переменная `SPEECH_STUDIO_NO_GUI=1`, сетевой режим (адрес прослушивания
//! не петля) либо Linux без `DISPLAY` и без `WAYLAND_DISPLAY` (X11-сервер по сокету или Wayland-композитор).
//! На Windows и macOS сеанс есть всегда — кроме сетевого режима.
//!
//! Почему сетевой режим считаем «без экрана». Человек работает из своего браузера на другом компьютере;
//! окно, которое откроет сервер, он не увидит и нажать в нём не сможет. Хуже: при живом X-сервере на
//! серверной машине вызов диалога не отклоняется, а ждёт нажатия, которого не будет, — запрос висит без
//! ответа, и интерфейс замирает. Проверено на живой установке: `/pick-folder` не отвечал вовсе.

use std::env;

pub const NO_GUI_ENV: &str = "SPEECH_STUDIO_NO_GUI";

/// Признак сетевого режима: выставляется при запуске по тем же настройкам, что решают доступ по сети.
static NETWORK_MODE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Запомнить, что сервис работает по сети: диалоги на сервере бесполезны.
pub fn mark_network_mode(network: bool) {
    NETWORK_MODE.store(network, std::sync::atomic::Ordering::Relaxed);
}

/// Нет графического сеанса, годного для диалогов: диалоги невозможны.
pub fn no_gui() -> bool {
    if env::var(NO_GUI_ENV).is_ok_and(|value| matches!(value.trim(), "1" | "true" | "yes" | "on")) {
        return true;
    }
    // Сетевое подключение: окно на сервере никто не увидит и не нажмёт — оно сорвало бы запрос.
    if NETWORK_MODE.load(std::sync::atomic::Ordering::Relaxed) {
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

/// Сколько ждать нажатия в системном диалоге, прежде чем считать, что его никто не увидит и не нажмёт.
/// Без этого предела вызов диалога при живом X-сервере висит вечно, а вместе с ним висит и запрос
/// человека: интерфейс ждёт ответа, которого не будет. 45 секунд хватает человеку, чтобы нажать кнопку.
pub(crate) const DIALOG_WAIT: std::time::Duration = std::time::Duration::from_secs(45);

/// Выполнить вызов системного диалога с пределом ожидания.
///
/// Возвращает `Ok(None)`, если диалог не нажали за отведённое время: это не ошибка, а «человека нет
/// у экрана». Вызывающему тогда надо предложить выбор в браузере. Задача диалога при этом не
/// убивается: она просто перестаёт быть нужной, а окно, если его кто-то закроет, завершится само.
pub(crate) async fn with_dialog_timeout<T, F>(work: F) -> Result<Option<T>, String>
where
    F: FnOnce() -> Option<T> + Send + 'static,
    T: Send + 'static,
{
    match tokio::time::timeout(DIALOG_WAIT, tokio::task::spawn_blocking(work)).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(e)) => Err(format!("системный диалог не выполнился: {e}")),
        Err(_) => Ok(None),
    }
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
