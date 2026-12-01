/**
 * Скачивание файлов, сделанных на сервере, в браузер.
 *
 * Зачем это нужно. Готовая стенограмма или озвучка создаётся на сервере и лежит в его рабочем
 * каталоге. Раньше интерфейс предлагал только «Сохранить как» и «сохранить в папку» — оба
 * открывают системный диалог **на сервере**. На машине без графического экрана такого диалога
 * нет, и сохранить результат было нечем.
 *
 * Что делает эта функция: забирает файл с сервера обычным запросом и отдаёт его браузеру, который
 * кладёт файл в папку загрузок того компьютера, где вы работаете. Серверный диск при этом не нужен.
 */

/** Один файл: адрес на сервере и имя, под которым он сохранится у человека. */
export type DownFile = { url: string; name: string };

/**
 * Скачать файлы по очереди. Браузер может спросить разрешение на несколько загрузок сразу —
 * это нормально, он спрашивает один раз для сайта.
 *
 * Возвращает число скачанных файлов и текст первой ошибки, если что-то не получилось:
 * остальные файлы всё равно скачиваются, ошибка не прерывает пачку.
 */
export async function downloadFiles(files: DownFile[]): Promise<{ done: number; failed: string | null }> {
  let done = 0;
  let failed: string | null = null;
  for (const f of files) {
    try {
      const r = await fetch(f.url, { credentials: "same-origin" });
      if (!r.ok) throw new Error(`${r.status} ${r.statusText}`);
      const blob = await r.blob();
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = f.name;
      document.body.appendChild(a);
      a.click();
      a.remove();
      // Ссылку на объект освобождаем после того, как браузер забрал файл: иначе память остаётся занятой.
      setTimeout(() => URL.revokeObjectURL(url), 2000);
      done += 1;
      // Небольшая пауза между файлами: браузер не любит десятки загрузок в одну миллисекунду.
      await new Promise((r) => setTimeout(r, 120));
    } catch (e) {
      if (!failed) failed = e instanceof Error ? e.message : String(e);
    }
  }
  return { done, failed };
}
