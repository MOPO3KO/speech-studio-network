//! Приём звука из браузера по сети.
//!
//! Страница сама берёт микрофон компьютера, на котором её открыли, и присылает звук сюда. Студия
//! дальше работает с этим звуком так же, как с микрофоном самой машины: пишет файл голоса,
//! распознаёт речь, показывает уровень. Поэтому серверу не нужна звуковая карта — нужен только
//! браузер на стороне человека.
//!
//! Три обращения, все по одному адресу:
//!
//! - звук: короткая порция, целые числа по два байта, младший байт впереди, один канал, 16 000 в секунду;
//! - «страница жива»: маленькая метка раз в две секунды, чтобы сервер знал, что связь есть;
//! - «страница закончила»: страница закрыла микрофон.
//!
//! Ответ на любую порцию — сколько звука принято всего и потерян ли микрофон. Страница по этому
//! счётчику может показать, что связь есть.

use axum::body::Bytes;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::Json;
use serde_json::{json, Value};

use crate::app::browser_mic;

/// Сколько звука принимаем за одну порцию. Полсекунды при 16 000 в секунду — с запасом:
/// страница присылает по 50 мс, а медленная сеть может собрать больше.
const MAX_BYTES: usize = (browser_mic::RATE as usize / 2) * 2 * 2;

/// Что пришло: звук, метка жизни или прощание.
fn kind(headers: &HeaderMap) -> &str {
    headers.get("x-speech-mic").and_then(|v| v.to_str().ok()).unwrap_or("pcm16")
}

/// POST /record/mic/feed и POST /speech/listen/feed — приём звука из браузера.
///
/// Один обработчик на оба адреса: разговор Live и обычная запись (голос, Listening) берут звук из
/// одного места, поэтому и присылать его можно на любой из адресов. Если разговор идёт, звук
/// попадает и в распознавание, и в файл записи — так же, как было с локальным микрофоном.
pub async fn feed(headers: HeaderMap, body: Bytes) -> impl IntoResponse {
    match kind(&headers) {
        "ping" => {
            // Метка жизни: звука нет, но страница на связи. Открываем приёмник, если ещё не открыт.
            if !browser_mic::open() {
                browser_mic::begin();
                browser_mic::set_active(true);
            }
            touch();
            Json(json!({ "ok": true, "accepted": browser_mic::accepted(), "lost": false })).into_response()
        }
        "stop" => {
            browser_mic::mark_stopped();
            Json(json!({ "ok": true, "accepted": browser_mic::accepted() })).into_response()
        }
        _ => {
            if body.len() > MAX_BYTES {
                return (
                    StatusCode::PAYLOAD_TOO_LARGE,
                    Json(json!({ "error": "mic_portion_too_large", "limit": MAX_BYTES, "got": body.len() })),
                )
                    .into_response();
            }
            if !browser_mic::open() {
                // Первая порция и есть начало записи: страница открыла микрофон раньше, чем студия
                // успела начать запись, поэтому приёмник заводим здесь.
                browser_mic::begin();
                browser_mic::set_active(true);
            }
            let taken = browser_mic::push(&body);
            if taken == 0 {
                return (
                    StatusCode::CONFLICT,
                    Json(json!({ "error": "mic_not_open", "detail": "запись не начата: сначала начните запись в студии" })),
                )
                    .into_response();
            }
            Json(json!({
                "ok": true,
                "samples": taken,
                "accepted": browser_mic::accepted(),
                "level": browser_mic::level(),
            }))
            .into_response()
        }
    }
}

/// Отметить, что страница на связи: `push` делает это сам, а метка жизни — здесь.
fn touch() {
    // У `push` своя отметка времени; для метки жизни достаточно принять нулевую порцию нельзя
    // (она бы добавила тишину в запись), поэтому время обновляет отдельная функция.
    browser_mic::seen_now();
}

/// GET /record/mic/state — что сервер знает о микрофоне из браузера: открыт ли, потерян ли, сколько принято.
pub async fn state() -> Json<Value> {
    Json(json!({
        "open": browser_mic::open(),
        "active": browser_mic::active(),
        "lost": browser_mic::lost(),
        "accepted": browser_mic::accepted(),
        "level": browser_mic::level(),
        "rate": browser_mic::RATE,
        "lost_after_secs": browser_mic::LOST_AFTER.as_secs(),
    }))
}
