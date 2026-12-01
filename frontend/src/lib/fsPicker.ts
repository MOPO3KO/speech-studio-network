/**
 * Выбор папок и файлов из браузера — по правильной стороне.
 *
 * Здесь две разные задачи, и их нельзя путать:
 *
 * 1. **Папка на сервере.** Студия работает на сервере, и всё, что она читает или пишет (модели,
 *    записи для наблюдения за папкой, готовые файлы, папка хранения проектов), лежит на серверном
 *    диске. Раньше это выбиралось системным диалогом на сервере — а у сервера без экрана диалога
 *    нет, и выбрать было нечем. Теперь папки сервера показывает `ServerFolderPicker`: сервер
 *    отдаёт список каталогов, человек ходит по ним прямо в браузере, может завести новую папку.
 * 2. **Папка на компьютере человека.** Готовые файлы человек забирает к себе, а звук и текст для
 *    работы выбирает из своих папок. Компьютер человека браузер знает только через своё окно
 *    выбора; сервер о нём ничего не знает и знать не должен. Для этого — `pickBrowserDir`
 *    (выбор папки через File System Access, если браузер умеет) и обычные `input type=file`.
 */

/** Одна запись списка: папка или файл. */
export type FsEntry = {
  name: string;
  path: string;
  dir: boolean;
  size: number;
  modified: number;
  hidden: boolean;
};

/** Ответ сервера на список папок. */
export type FsListing = {
  side: "server" | "browser";
  supported?: boolean;
  path?: string;
  parent?: string | null;
  places?: { name: string; path: string; kind: string }[];
  recent?: { name: string; path: string }[];
  entries?: FsEntry[];
  truncated?: boolean;
};

/** Адрес с учётом того, что сервер может стоять не в корне сайта. */
const BASE = "";

function api(path: string): string {
  return `${BASE}${path}`;
}

/** Запрос списка папок на сервере. `want` — что выбираем: папку или файл. */
export async function listServer(
  path: string,
  want: "folder" | "file" = "folder",
  hidden = false,
): Promise<FsListing> {
  const q = new URLSearchParams({ side: "server", want, hidden: hidden ? "1" : "0" });
  if (path) q.set("path", path);
  const r = await fetch(api(`/fs/list?${q}`), { credentials: "same-origin" });
  if (!r.ok) {
    const body = await r.json().catch(() => ({}));
    throw new Error(body.detail || body.error || `${r.status} ${r.statusText}`);
  }
  return (await r.json()) as FsListing;
}

/** Завести папку на сервере. */
export async function makeServerDir(path: string): Promise<string> {
  const r = await fetch(api("/fs/mkdir"), {
    method: "POST",
    credentials: "same-origin",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ path }),
  });
  const body = await r.json().catch(() => ({}));
  if (!r.ok) throw new Error(body.detail || body.error || `${r.status} ${r.statusText}`);
  return body.path as string;
}

/** Убрать папку из недавних на сервере. */
export async function forgetServerDir(path: string): Promise<void> {
  await fetch(api("/fs/forget"), {
    method: "POST",
    credentials: "same-origin",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ path }),
  });
}

/** Умеет ли этот браузер показывать окно выбора папки на компьютере человека. */
export function browserDirSupported(): boolean {
  return typeof (window as unknown as { showDirectoryPicker?: unknown }).showDirectoryPicker === "function";
}

/**
 * Выбрать папку на компьютере человека (не на сервере).
 *
 * Возвращает имя папки и её файлы; если браузер такого не умеет — null, и вызывающий показывает
 * обычный выбор файлов. Разрешение даётся на одну папку и только на чтение — этого хватает, чтобы
 * взять оттуда звук или текст.
 */
export async function pickBrowserDir(): Promise<{ name: string; files: File[] } | null> {
  const picker = (window as unknown as { showDirectoryPicker?: (opts?: { mode?: string }) => Promise<FileSystemDirectoryHandle> }).showDirectoryPicker;
  if (!picker) return null;
  let handle: FileSystemDirectoryHandle;
  try {
    handle = await picker({ mode: "read" });
  } catch (e) {
    // Отмена выбора — не ошибка: человек просто передумал.
    if (e instanceof DOMException && (e.name === "AbortError" || e.name === "NotAllowedError")) return null;
    throw e;
  }
  const files: File[] = [];
  // Обходим папку неглубоко: звук и текст обычно лежат прямо в ней.
  for await (const [name, entry] of (handle as unknown as { entries(): AsyncIterable<[string, FileSystemHandle]> }).entries()) {
    if (entry.kind !== "file") continue;
    const file = await (entry as FileSystemFileHandle).getFile();
    files.push(new File([file], name, { type: file.type, lastModified: file.lastModified }));
  }
  files.sort((a, b) => a.name.localeCompare(b.name, undefined, { numeric: true }));
  return { name: handle.name, files };
}

/** Путь на сервере к папке данных — для показа человеку и подстановки по умолчанию. */
export type AppPathsInfo = { data_dir: string; projects_dir: string; models_dir: string; has_screen?: boolean };

export async function appPaths(): Promise<AppPathsInfo> {
  const r = await fetch(api("/app/paths"), { credentials: "same-origin" });
  if (!r.ok) throw new Error(`${r.status} ${r.statusText}`);
  return (await r.json()) as AppPathsInfo;
}
