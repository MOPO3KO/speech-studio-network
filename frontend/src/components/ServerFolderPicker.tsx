import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { ArrowUp, Check, Folder, FolderPlus, HardDrive, House, Loader2, Star, X } from "lucide-react";
import { useEscapeLayer } from "../lib/escape";
import { listServer, makeServerDir, type FsEntry, type FsListing } from "../lib/fsPicker";
import { fmtBytes } from "../lib/format";

/**
 * Выбор папки **на сервере** прямо в браузере.
 *
 * Зачем: у сервера без экрана нет системного окна выбора папки, а папку сервера всё равно надо
 * выбирать — куда складывать модели, откуда брать записи, куда копировать готовые файлы. Здесь
 * список папок приходит с сервера, а человек ходит по нему в своём браузере: поднимается наверх,
 * заходит вглубь, заводит новую папку. Ничего дополнительного устанавливать не нужно.
 *
 * `want="file"` — тот же список, но с файлами: когда нужно выбрать один файл с серверного диска.
 */
export default function ServerFolderPicker({ open, title, want = "folder", start, onPick, onClose }: {
  open: boolean;
  title?: string;
  want?: "folder" | "file";
  /** С чего начать: путь на сервере. Пусто — сервер предложит корень данных. */
  start?: string;
  onPick: (path: string) => void;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const [list, setList] = useState<FsListing | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [here, setHere] = useState(start ?? "");
  const [showHidden, setShowHidden] = useState(false);
  const [making, setMaking] = useState<string | null>(null);
  const [newName, setNewName] = useState("");

  useEscapeLayer(() => { if (!busy) onClose(); });

  const load = async (path: string) => {
    setBusy(true);
    setError(null);
    try {
      const r = await listServer(path, want, showHidden);
      setList(r);
      setHere(r.path ?? "");
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };

  useEffect(() => {
    if (!open) return;
    void load(start ?? "");
    // Список перезагружается только при открытии: ходить по папкам человек будет сам.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);

  const entries = useMemo(() => list?.entries ?? [], [list]);
  const dirs = entries.filter((e) => e.dir);
  const files = entries.filter((e) => !e.dir);

  const makeDir = async () => {
    const name = newName.trim();
    if (!name) return;
    setBusy(true);
    setError(null);
    try {
      const made = await makeServerDir(`${here.replace(/\/+$/, "")}/${name}`);
      setMaking(null);
      setNewName("");
      await load(made);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };

  if (!open) return null;
  const row = (e: FsEntry) => (
    <li key={e.path}>
      <button
        onClick={() => (e.dir ? void load(e.path) : onPick(e.path))}
        className="w-full flex items-center gap-2 px-2 py-1.5 rounded-md text-left hover:bg-[var(--color-surface-2)]"
        title={e.path}
      >
        <Folder size={14} className="shrink-0 text-[var(--color-accent)]" />
        <span className="min-w-0 flex-1 truncate text-[12.5px]" data-mcp-row={`folder ${e.name}`}>{e.name}</span>
        {!e.dir && <span className="shrink-0 text-[11px] tabnum text-[var(--color-muted)]">{fmtBytes(e.size)}</span>}
      </button>
    </li>
  );

  return (
    <div className="fixed inset-0 z-[70] grid place-items-center glass-scrim anim-fade" onClick={() => { if (!busy) onClose(); }}>
      <div role="dialog" aria-modal="true" aria-label={title ?? t("fs.pickOnServer")}
        onClick={(e) => e.stopPropagation()}
        className="w-[min(96vw,720px)] max-h-[86vh] flex flex-col rounded-xl glass-panel anim-pop p-4 gap-3">
        <div className="flex items-center gap-2">
          <HardDrive size={16} className="text-[var(--color-accent)]" />
          <h2 className="font-semibold text-[14px]">{title ?? t("fs.pickOnServer")}</h2>
          <span className="ml-1 text-[11px] text-[var(--color-muted)]">{t("fs.onServerHint")}</span>
          <button onClick={onClose} disabled={busy} className="ml-auto text-[var(--color-muted)] hover:text-[var(--color-text)] disabled:opacity-30"
            aria-label={t("a11y.close")} title={t("a11y.close")}><X size={16} /></button>
        </div>

        <div className="flex flex-wrap items-center gap-1.5 text-[11.5px]">
          <button onClick={() => list?.parent && void load(list.parent)} disabled={busy || !list?.parent}
            className="inline-flex items-center gap-1 px-2 py-1 rounded-md border border-[var(--color-border)] hover:border-[var(--color-accent)] disabled:opacity-40">
            <ArrowUp size={12} />{t("fs.up")}
          </button>
          {(list?.places ?? []).map((p) => (
            <button key={p.path} onClick={() => void load(p.path)} disabled={busy}
              className="inline-flex items-center gap-1 px-2 py-1 rounded-md border border-[var(--color-border)] hover:border-[var(--color-accent)] disabled:opacity-40">
              {p.kind === "home" ? <House size={12} /> : <HardDrive size={12} />}{p.name}
            </button>
          ))}
          <label className="inline-flex items-center gap-1 ml-auto text-[var(--color-muted)]">
            <input type="checkbox" checked={showHidden} onChange={(e) => setShowHidden(e.target.checked)} className="accent-[var(--color-accent)]" />
            {t("fs.hidden")}
          </label>
        </div>

        <div className="mono text-[11px] break-all rounded-md bg-[var(--color-surface-2)] border border-[var(--color-border)] px-2 py-1.5" title={here}>{here || t("fs.loading")}</div>

        {(list?.recent ?? []).length > 0 && (
          <div className="flex flex-wrap items-center gap-1.5">
            <Star size={11} className="text-[var(--color-muted)]" />
            <span className="text-[11px] text-[var(--color-muted)]">{t("fs.recent")}</span>
            {(list?.recent ?? []).map((r) => (
              <button key={r.path} onClick={() => void load(r.path)} disabled={busy} title={r.path}
                className="max-w-[16ch] truncate px-2 py-0.5 rounded-md text-[11px] border border-[var(--color-border)] hover:border-[var(--color-accent)] disabled:opacity-40">{r.name}</button>
            ))}
          </div>
        )}

        <div className="flex-1 min-h-24 overflow-y-auto rounded-md border border-[var(--color-border)] bg-[var(--color-surface)] p-1">
          {busy && !list && <div className="grid place-items-center h-24"><Loader2 size={18} className="animate-spin text-[var(--color-accent)]" /></div>}
          {!busy && entries.length === 0 && <p className="px-2 py-4 text-[12px] text-[var(--color-muted)]">{t("fs.empty")}</p>}
          <ul className="space-y-0.5">
            {dirs.map(row)}
            {want === "file" && files.length > 0 && (
              <>
                <li className="px-2 pt-2 text-[10.5px] uppercase tracking-[0.14em] text-[var(--color-muted)]">{t("fs.files")}</li>
                {files.map(row)}
              </>
            )}
          </ul>
          {list?.truncated && <p className="px-2 py-1 text-[11px] text-[var(--color-warn)]">{t("fs.truncated")}</p>}
        </div>

        {making !== null ? (
          <div className="flex items-center gap-2">
            <FolderPlus size={14} className="text-[var(--color-accent)]" />
            <input autoFocus value={newName} onChange={(e) => setNewName(e.target.value)}
              onKeyDown={(e) => { if (e.key === "Enter") void makeDir(); if (e.key === "Escape") { setMaking(null); setNewName(""); } }}
              placeholder={t("fs.newFolderName")}
              className="flex-1 min-w-0 bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-lg px-2 py-1 text-[12px]" />
            <button onClick={() => void makeDir()} disabled={busy || !newName.trim()}
              className="px-2.5 py-1 rounded-lg bg-[var(--color-accent)] text-[var(--color-on-accent)] text-[12px] font-semibold disabled:opacity-40">{t("fs.create")}</button>
            <button onClick={() => { setMaking(null); setNewName(""); }} className="px-2 py-1 text-[12px] text-[var(--color-muted)] hover:text-[var(--color-text)]">{t("fs.cancel")}</button>
          </div>
        ) : (
          <div className="flex flex-wrap items-center gap-2">
            <button onClick={() => { setMaking(here); setNewName(""); }} disabled={busy || !list}
              className="inline-flex items-center gap-1 px-2.5 py-1 rounded-md border border-[var(--color-border)] text-[12px] hover:border-[var(--color-accent)] disabled:opacity-40">
              <FolderPlus size={12} />{t("fs.newFolder")}
            </button>
            {want === "folder" && (
              <button onClick={() => list?.path && onPick(list.path)} disabled={busy || !list?.path}
                className="ml-auto inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-[var(--color-accent)] text-[var(--color-on-accent)] text-[12.5px] font-semibold disabled:opacity-40">
                <Check size={13} />{t("fs.chooseThis")}
              </button>
            )}
          </div>
        )}

        {error && <p role="alert" className="text-[12px] text-[var(--color-warn)] break-words">{error}</p>}
      </div>
    </div>
  );
}
