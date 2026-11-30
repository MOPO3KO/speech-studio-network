/**
 * Микрофон компьютера, на котором открыт браузер.
 *
 * Зачем это нужно. Серверная студия — это обычная студия без окна, и по умолчанию она пишет звук
 * на самой машине, где запущена. Если запускать её на сервере без звуковой карты, запись даёт
 * тишину. Смысл клиент-серверного решения в том, чтобы звук приходил с того компьютера, с
 * которого вы работаете, а обрабатывала его студия на сервере.
 *
 * Как это устроено. Страница берёт микрофон браузера, приводит звук к одному каналу и частоте
 * 16 000 раз в секунду — это то, что нужно распознаванию речи, — и отправляет его небольшими
 * порциями на сервер. Сервер складывает порции в свой приёмник, а студия дальше работает с ним
 * так же, как раньше работала с локальным микрофоном: уровень, запись голоса, распознавание
 * в реальном времени, тест микрофона — всё это получает звук отсюда.
 *
 * Если говорить совсем просто: страница стала «микрофоном» для сервера.
 */

/** Сколько раз в секунду отправляем звук. 20 порций по 50 мс — незаметная задержка, немного трафика. */
const CHUNK_PER_SECOND = 20;

/** Одно сообщение серверу: короткая метка, чтобы сервер отличал свои записи. */
type Ping = { kind: "ping" };

export type MicSource = {
  /** Начать запись. Возвращает имя выбранного микрофона (для проверок и журнала). */
  start: (deviceId?: string) => Promise<string>;
  /** Остановить запись и освободить микрофон. */
  stop: () => void;
  /** Пишет ли страница звук прямо сейчас. */
  live: () => boolean;
  /** Громкость, которую страница слышит: 0..1, для местного вида. */
  level: () => number;
  /** Список микрофонов этого компьютера с понятными названиями. */
  devices: () => Promise<{ id: string; label: string }[]>;
  /** Куда сообщать о сбоях: раздел, который сейчас работает с микрофоном. */
  onError: (fn: (e: string) => void) => void;
};

/**
 * Открывает микрофон и подаёт звук на сервер по адресу `"${path}"`
 * (`/record/mic/feed` — запись голоса и Listening, `/speech/listen/feed` — разговор Live).
 *
 * На всю страницу один источник на адрес: разные части интерфейса (свой раздел, настройки,
 * уровень) обращаются к одному микрофону, иначе браузер открывал бы его несколько раз и
 * устройства конфликтовали.
 */
const SOURCES = new Map<string, MicSource>();

export function openMicSource(path: string, opts: { onError?: (e: string) => void } = {}): MicSource {
  const known = SOURCES.get(path);
  if (known) {
    if (opts.onError) known.onError(opts.onError);
    return known;
  }
  const made = makeMicSource(path);
  if (opts.onError) made.onError(opts.onError);
  SOURCES.set(path, made);
  return made;
}

function makeMicSource(path: string): MicSource {
  let stream: MediaStream | null = null;
  let ctx: AudioContext | null = null;
  let timer: number | null = null;
  let running = false;
  let peak = 0;
  let deviceName = "";
  let processorRef: ScriptProcessorNode | null = null;
  let silenceRef: GainNode | null = null;
  let sourceRef: MediaStreamAudioSourceNode | null = null;
  const listeners = new Set<(e: string) => void>();

  const say = (e: unknown) => {
    const text = e instanceof Error ? e.message : String(e);
    for (const fn of listeners) fn(text);
  };

  /** Микрофоны этого компьютера. Названия видны только после того, как браузер разрешил микрофон. */
  const devices = async () => {
    const all = await navigator.mediaDevices.enumerateDevices();
    return all
      .filter((d) => d.kind === "audioinput")
      .map((d, i) => ({ id: d.deviceId, label: d.label || `Микрофон ${i + 1}` }));
  };

  /**
   * Сборка порции звука. Браузер пишет со своей частотой и, бывает, в двух каналах. Приводим к
   * моно и к 16 000 в секунду простым усреднением по соседним отсчётам — распознаванию так и надо,
   * а на слух это неотличимо.
   */
  const resample = (frames: Float32Array, rate: number, channels: number) => {
    const mono = new Float32Array(frames.length / channels);
    for (let i = 0; i < mono.length; i++) {
      let sum = 0;
      for (let c = 0; c < channels; c++) sum += frames[i * channels + c];
      mono[i] = sum / channels;
    }
    if (rate === TARGET_RATE) return mono;
    const step = rate / TARGET_RATE;
    const out = new Float32Array(Math.floor(mono.length / step));
    for (let i = 0; i < out.length; i++) out[i] = mono[Math.floor(i * step)] ?? 0;
    return out;
  };

  /** Отправка порции серверу. Заголовок `X-Speech-Mic` говорит серверу, что это звук микрофона. */
  const push = async (samples: Float32Array) => {
    if (!running || samples.length === 0) return;
    let loudest = 0;
    for (let i = 0; i < samples.length; i++) {
      const v = Math.abs(samples[i]);
      if (v > loudest) loudest = v;
    }
    peak = Math.max(peak * 0.6, Math.min(1, loudest));
    const body = new Uint8Array(samples.length * 2);
    const view = new DataView(body.buffer);
    for (let i = 0; i < samples.length; i++) {
      const v = Math.max(-1, Math.min(1, samples[i]));
      view.setInt16(i * 2, v < 0 ? v * 0x8000 : v * 0x7fff, true);
    }
    try {
      await fetch(path, {
        method: "POST",
        headers: { "Content-Type": "application/octet-stream", "X-Speech-Mic": "pcm16" },
        body,
        credentials: "same-origin",
      });
    } catch (e) {
      say(e);
    }
  };

  const start = async (deviceId?: string) => {
    if (running) return deviceName;
    if (!navigator.mediaDevices?.getUserMedia) {
      throw new Error("Браузер не даёт доступ к микрофону: страница должна быть открыта по HTTPS.");
    }
    // Открываем выбранный микрофон. Если не выбран — тот, что в системе считается основным.
    stream = await navigator.mediaDevices.getUserMedia({
      audio: deviceId ? { deviceId: { exact: deviceId } } : true,
    });
    const track = stream.getAudioTracks()[0];
    deviceName = track?.label || "";
    const nativeRate = track?.getSettings().sampleRate ?? TARGET_RATE;
    const channels = track?.getSettings().channelCount ?? 1;

    ctx = new AudioContext({ sampleRate: nativeRate });
    const source = ctx.createMediaStreamSource(stream);
    const processor = ctx.createScriptProcessor(2048, channels, 1);
    processor.onaudioprocess = (event) => {
      const frames = event.inputBuffer.getChannelData(0);
      void push(resample(frames, ctx?.sampleRate ?? nativeRate, channels));
    };
    // Узел обязан быть подключён к выходу, иначе браузер не вызывает его. Усиление нулевое:
    // человек не должен слышать сам себя через колонки.
    const silence = ctx.createGain();
    silence.gain.value = 0;
    source.connect(processor).connect(silence).connect(ctx.destination);
    processorRef = processor;
    silenceRef = silence;
    sourceRef = source;

    running = true;
    // Метка жизни: сервер по ней понимает, что страница ещё на связи.
    timer = window.setInterval(() => {
      if (!running) return;
      void fetch(path, {
        method: "POST",
        headers: { "Content-Type": "application/json", "X-Speech-Mic": "ping" },
        body: JSON.stringify({ kind: "ping" } satisfies Ping),
        credentials: "same-origin",
      }).catch(say);
    }, 2000);
    return deviceName;
  };

  const stop = () => {
    running = false;
    if (timer !== null) {
      window.clearInterval(timer);
      timer = null;
    }
    processorRef?.disconnect();
    silenceRef?.disconnect();
    sourceRef?.disconnect();
    processorRef = null;
    silenceRef = null;
    sourceRef = null;
    if (ctx) {
      void ctx.close();
      ctx = null;
    }
    if (stream) {
      for (const t of stream.getTracks()) t.stop();
      stream = null;
    }
    peak = 0;
    // Сообщаем серверу, что страница закончила: он перестаёт ждать звук.
    void fetch(path, {
      method: "POST",
      headers: { "Content-Type": "application/json", "X-Speech-Mic": "stop" },
      body: JSON.stringify({ kind: "stop" }),
      credentials: "same-origin",
    }).catch(() => undefined);
  };

  return {
    start,
    stop,
    live: () => running,
    level: () => peak,
    devices,
    onError: (fn: (e: string) => void) => { listeners.add(fn); },
  };
}

/** Частота, к которой приводим звук: распознавание речи работает на ней. */
export const TARGET_RATE = 16000;

/** Сколько звука страница присылает за раз (мс) — для серверного тайм-аута. */
export const CHUNK_MS = Math.round(1000 / CHUNK_PER_SECOND);
