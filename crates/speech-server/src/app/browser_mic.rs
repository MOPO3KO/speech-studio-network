//! Микрофон удалённого клиента: звук, который приходит из браузера.
//!
//! Зачем. Студия пишет звук с устройства самой машины (`cpal`/`ALSA`). На сервере без звуковой
//! карты это даёт тишину, а смысл клиент-серверного решения — работать с микрофоном того
//! компьютера, где открыт браузер. Поэтому страница отправляет звук сюда, а студия берёт его
//! отсюда же, не зная разницы: для неё это такой же микрофон, как локальный.
//!
//! Как устроено. Браузер присылает короткие порции звука — один канал, 16 000 отсчётов в секунду,
//! целые числа по два байта. Порции идут в очередь; читатель (тот, кто пишет файл записи и
//! одновременно отдаёт звук распознаванию) **ждёт** очередную порцию и пишет её сразу.
//!
//! Почему так, а не «взять что успело прийти». Первый вариант забирал из очереди сколько было и
//! дополнял остаток нулями — в звуке появлялись провалы каждые 20 мс, и распознавание на таком
//! звуке не работало. Ожидание порции даёт непрерывный поток: страница присылает по 50 мс, а
//! читатель берёт по 20 мс из пришедшего.
//!
//! Если браузер действительно замолчал (закрыл вкладку, потерял сеть), читатель получает тишину,
//! чтобы запись не зависла, а через несколько секунд источник считается пропавшим — студия тогда
//! завершает запись, как при выключенном микрофоне.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Частота, к которой браузер приводит звук. Одна на весь приёмник: распознавание работает на ней.
pub const RATE: u32 = 16_000;

/// Сколько отсчётов отдаём читателю за один раз. 20 мс — обычный шаг для звука.
pub const CHUNK: usize = (RATE as usize) / 50;

/// Сколько ждём следующую порцию, прежде чем отдать тишину. Чуть больше шага, чтобы обычная
/// задержка сети не превращалась в провал.
const WAIT_FOR_DATA: Duration = Duration::from_millis(120);

/// Через сколько после последней порции считаем, что микрофон потерян.
pub const LOST_AFTER: Duration = Duration::from_secs(4);

struct Feed {
    /// Куда приходят порции звука от страницы.
    tx: Sender<Vec<f32>>,
    /// Когда пришла последняя порция.
    last: Instant,
    /// Громкость последней порции, 0..1 — для метра уровня.
    peak: f32,
    /// Сколько всего отсчётов принято: по этому счётчику видно, что звук идёт.
    total: u64,
}

fn feed() -> &'static Mutex<Option<Feed>> {
    static F: OnceLock<Mutex<Option<Feed>>> = OnceLock::new();
    F.get_or_init(|| Mutex::new(None))
}

/// Приёмник, ещё не взятый читателем. Читатель забирает его один раз при старте записи.
fn receiver_cell() -> &'static Mutex<Option<Receiver<Vec<f32>>>> {
    static R: OnceLock<Mutex<Option<Receiver<Vec<f32>>>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(None))
}

static ACTIVE: AtomicBool = AtomicBool::new(false);
static TOTAL: AtomicU64 = AtomicU64::new(0);

/// Открыт ли приёмник: страница начала присылать звук.
pub fn open() -> bool {
    feed().lock().map(|g| g.is_some()).unwrap_or(false)
}

/// Включён ли приёмник звука из браузера.
pub fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

/// Отметить приёмник включённым или выключенным.
pub fn set_active(on: bool) {
    ACTIVE.store(on, Ordering::Relaxed);
}

/// Открыть приёмник. Вызывается, когда страница начинает запись.
pub fn begin() {
    let (tx, rx) = channel::<Vec<f32>>();
    let mut g = feed().lock().unwrap_or_else(|p| p.into_inner());
    *g = Some(Feed { tx, last: Instant::now(), peak: 0.0, total: 0 });
    *receiver_cell().lock().unwrap_or_else(|p| p.into_inner()) = Some(rx);
}

/// Закрыть приёмник: страница закончила или студия остановила запись.
pub fn end() {
    feed().lock().unwrap_or_else(|p| p.into_inner()).take();
    receiver_cell().lock().unwrap_or_else(|p| p.into_inner()).take();
}

/// Забрать приёмник читателем. Возвращает `None`, если приёмник не открыт или уже забран.
pub fn take_receiver() -> Option<Receiver<Vec<f32>>> {
    receiver_cell().lock().ok()?.take()
}

/// Громкость последней порции 0..1.
pub fn level() -> f32 {
    feed().lock().ok().and_then(|g| g.as_ref().map(|f| f.peak)).unwrap_or(0.0)
}

/// Сколько всего отсчётов принято от страницы.
pub fn accepted() -> u64 {
    TOTAL.load(Ordering::Relaxed)
}

/// Когда пришла последняя порция — для проверки, что браузер на связи.
pub fn last_seen() -> Option<Instant> {
    feed().lock().ok()?.as_ref().map(|f| f.last)
}

/// Потерян ли микрофон: страница молчит дольше `LOST_AFTER`.
pub fn lost() -> bool {
    match last_seen() {
        Some(at) => at.elapsed() > LOST_AFTER,
        None => true,
    }
}

/// Принять порцию звука из браузера: целые числа по два байта, младший байт впереди.
/// Возвращает число принятых отсчётов.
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
    let n = samples.len();
    f.last = Instant::now();
    f.peak = peak;
    f.total += n as u64;
    TOTAL.store(f.total, Ordering::Relaxed);
    // Отправляем как есть: страница присылает ровно столько звука, сколько записала.
    let _ = f.tx.send(samples);
    n
}

/// Отметить, что страница на связи, не добавляя звука: для метки жизни.
pub fn seen_now() {
    if let Ok(mut g) = feed().lock() {
        if let Some(f) = g.as_mut() {
            f.last = Instant::now();
        }
    }
}

/// Страница сообщила, что закончила присылать звук.
pub fn mark_stopped() {
    seen_now();
}

/// Взять следующую порцию звука для записи, ровно `CHUNK` отсчётов.
///
/// Порция от страницы может быть короче или длиннее шага, поэтому из пришедшего набираем
/// ровно шаг, а остаток держим до следующего раза. Так поток идёт без провалов.
///
/// В начале записи страница могла ещё не прислать первый звук: здесь ждём его до `WAIT_FOR_DATA`,
/// а не вставляем тишину сразу — иначе первые мгновения записи были бы провалом.
pub struct Taker {
    pending: Vec<f32>,
}

impl Taker {
    pub fn new() -> Self {
        Taker { pending: Vec::with_capacity(CHUNK * 2) }
    }

    /// Следующая порция звука. Второй признак — «браузер молчит» (это тишина из-за паузы).
    pub fn next(&mut self, rx: &Receiver<Vec<f32>>) -> (Vec<f32>, bool) {
        let mut quiet = false;
        while self.pending.len() < CHUNK {
            match rx.recv_timeout(WAIT_FOR_DATA) {
                Ok(data) => self.pending.extend_from_slice(&data),
                Err(RecvTimeoutError::Timeout) | Err(RecvTimeoutError::Disconnected) => {
                    quiet = true;
                    if self.pending.is_empty() {
                        // Совсем ничего не пришло: только теперь отдаём тишину, чтобы запись не стояла.
                        return (vec![0.0; CHUNK], true);
                    }
                    break;
                }
            }
        }
        let have = self.pending.len().min(CHUNK);
        let mut out: Vec<f32> = self.pending.drain(0..have).collect();
        if out.len() < CHUNK {
            out.resize(CHUNK, 0.0);
        }
        (out, quiet)
    }
}

impl Default for Taker {
    fn default() -> Self {
        Self::new()
    }
}
