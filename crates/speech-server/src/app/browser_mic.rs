//! Микрофон удалённого клиента: звук, который приходит из браузера.
//!
//! Зачем. Студия пишет звук с устройства самой машины (`cpal`/`ALSA`). На сервере без звуковой
//! карты это даёт тишину, а смысл клиент-серверного решения — работать с микрофоном того
//! компьютера, где открыт браузер. Поэтому страница отправляет звук сюда, а студия берёт его
//! отсюда же, не зная разницы: для неё это такой же микрофон, как локальный.
//!
//! Как устроено. Браузер присылает короткие порции звука — один канал, 16 000 отсчётов в секунду,
//! целые числа по два байта. Мы складываем их в очередь и отдаём читателю (движку распознавания,
//! пишущему WAV). Уровень считаем здесь же, чтобы браузер не присылал его отдельно.
//!
//! Что важно: если браузер замолчал (закрыл вкладку, потерял сеть), очередь начинает отдавать
//! тишину, чтобы запись не зависла навсегда, и через несколько секунд источник считается
//! пропавшим — студия тогда останавливает запись так же, как при выключенном микрофоне.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Частота, к которой браузер приводит звук. Одна на весь приёмник: распознавание работает на ней.
pub const RATE: u32 = 16_000;

/// Сколько звука держим в запасе, если читатель отстаёт. Полсекунды: больше — лишняя задержка.
const QUEUE_LIMIT: usize = (RATE as usize) / 2;

/// Сколько тишины отдаём, когда браузер молчит: иначе читатель зависнет и запись не завершится.
const SILENCE_WHEN_QUIET: Duration = Duration::from_millis(20);

/// Через сколько после последней порции считаем, что микрофон потерян.
pub const LOST_AFTER: Duration = Duration::from_secs(4);

struct Feed {
    /// Порции звука, ещё не прочитанные.
    queue: Vec<f32>,
    /// Когда пришла последняя порция.
    last: Instant,
    /// Громкость последней порции, 0..1 — для метра уровня.
    peak: f32,
    /// Сколько всего звука принято: по этому счётчику видно, что звук идёт.
    total: u64,
    /// Страница сказала «закончила».
    stopped: bool,
}

fn feed() -> &'static Mutex<Option<Feed>> {
    static F: OnceLock<Mutex<Option<Feed>>> = OnceLock::new();
    F.get_or_init(|| Mutex::new(None))
}

/// Открыт ли приёмник: страница начала присылать звук.
pub fn open() -> bool {
    feed().lock().map(|g| g.is_some()).unwrap_or(false)
}

/// Когда пришла последняя порция — для проверки, что браузер на связи.
pub fn last_seen() -> Option<Instant> {
    feed().lock().ok()?.as_ref().map(|f| f.last)
}

/// Громкость последней порции 0..1.
pub fn level() -> f32 {
    feed().lock().ok().and_then(|g| g.as_ref().map(|f| f.peak)).unwrap_or(0.0)
}

/// Сколько всего звука принято от страницы.
pub fn accepted() -> u64 {
    feed().lock().ok().and_then(|g| g.as_ref().map(|f| f.total)).unwrap_or(0)
}

/// Потерян ли микрофон: страница молчит дольше `LOST_AFTER`.
pub fn lost() -> bool {
    match last_seen() {
        Some(at) => at.elapsed() > LOST_AFTER,
        None => true,
    }
}

/// Открыть приёмник. Вызывается, когда страница начинает запись.
pub fn begin() {
    let mut g = feed().lock().unwrap_or_else(|p| p.into_inner());
    *g = Some(Feed { queue: Vec::with_capacity(QUEUE_LIMIT), last: Instant::now(), peak: 0.0, total: 0, stopped: false });
}

/// Закрыть приёмник: страница закончила или студия остановила запись.
pub fn end() {
    let mut g = feed().lock().unwrap_or_else(|p| p.into_inner());
    *g = None;
}

/// Принять порцию звука из браузера: целые числа по два байта, младший байт впереди.
pub fn push(pcm: &[u8]) -> usize {
    let samples: Vec<f32> = pcm
        .chunks_exact(2)
        .map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / i16::MAX as f32)
        .collect();
    if samples.is_empty() {
        return 0;
    }
    let peak = samples.iter().fold(0f32, |m, v| m.max(v.abs())).min(1.0);
    let mut g = feed().lock().unwrap_or_else(|p| p.into_inner());
    let Some(f) = g.as_mut() else { return 0 };
    f.last = Instant::now();
    f.peak = peak;
    f.total += samples.len() as u64;
    f.queue.extend_from_slice(&samples);
    // Держим не больше QUEUE_LIMIT: если читатель отстал, старое отбрасываем, чтобы не росла задержка.
    if f.queue.len() > QUEUE_LIMIT {
        let excess = f.queue.len() - QUEUE_LIMIT;
        f.queue.drain(0..excess);
    }
    samples.len()
}

/// Страница сообщила, что закончила присылать звук.
pub fn mark_stopped() {
    if let Ok(mut g) = feed().lock() {
        if let Some(f) = g.as_mut() {
            f.stopped = true;
        }
    }
}

/// Отметить, что страница на связи, не добавляя звука: для метки жизни.
pub fn seen_now() {
    if let Ok(mut g) = feed().lock() {
        if let Some(f) = g.as_mut() {
            f.last = Instant::now();
        }
    }
}

/// Взять до `want` отсчётов для читателя. Если звука нет, отдаём тишину нужной длины —
/// так читатель не блокируется и запись всегда завершается.
pub fn take(want: usize) -> Vec<f32> {
    let mut out = Vec::with_capacity(want);
    if let Ok(mut g) = feed().lock() {
        if let Some(f) = g.as_mut() {
            let n = want.min(f.queue.len());
            out.extend(f.queue.drain(0..n));
        }
    }
    if out.is_empty() {
        // Пусто: отдаём короткую тишину, чтобы читатель шёл дальше и мог проверить, не пора ли кончать.
        std::thread::sleep(SILENCE_WHEN_QUIET);
        out.resize(1 + RATE as usize * SILENCE_WHEN_QUIET.as_millis() as usize / 1000, 0.0);
    } else if out.len() < want {
        out.resize(want, 0.0);
    }
    out
}

/// Сколько отсчётов ждать за один раз, чтобы порции были ровные.
pub fn chunk() -> usize {
    (RATE as usize) / 50
}

// Ниже — то, что нужно вызывающему коду, чтобы отличить приёмник от локального микрофона.
static ACTIVE: AtomicBool = AtomicBool::new(false);
static RATE_CELL: AtomicU32 = AtomicU32::new(RATE);
static TOTAL: AtomicU64 = AtomicU64::new(0);

/// Включён ли приёмник звука из браузера.
pub fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

/// Отметить приёмник включённым или выключенным.
pub fn set_active(on: bool) {
    ACTIVE.store(on, Ordering::Relaxed);
    TOTAL.store(accepted(), Ordering::Relaxed);
}

/// Частота, на которой работает приёмник.
pub fn rate() -> u32 {
    RATE_CELL.load(Ordering::Relaxed)
}
