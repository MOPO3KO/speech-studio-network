import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Check, Download, FolderOpen, Loader2, Save } from "lucide-react";
import { speechApi } from "../../lib/speech";
import { errorText } from "../../lib/voices";
import ShareMenu from "../ShareMenu";

/**
 * Кнопки работы с готовым файлом экспорта: скачать в браузере, сохранить на сервере, открыть папку.
 *
 * Раньше здесь была одна кнопка «Сохранить как», и она открывала системный диалог выбора папки
 * **на сервере**. На машине без графического экрана такого диалога нет — кнопка отвечала отказом,
 * и сохранить результат было нечем. Теперь главная кнопка — «Скачать»: файл забирает браузер и
 * кладёт его в папку загрузок того компьютера, где вы работаете. Это работает всегда, без диалога
 * на сервере и без прав на его диск.
 *
 * Остальные кнопки оставлены для случая, когда сервер запущен на вашем же компьютере с экраном.
 */
export default function FileActions({ pid, file, label, primary = false }: { pid: string; file: string; label?: string; primary?: boolean }) {
  const { t } = useTranslation();
  const [saved, setSaved] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  /** Скачивание в браузере: файл берётся с сервера и сохраняется туда, куда браузер кладёт загрузки. */
  const download = async () => {
    setBusy(true);
    setError(null);
    try {
      const r = await fetch(speechApi.exportUrl(pid, file), { credentials: "same-origin" });
      if (!r.ok) throw new Error(`${r.status} ${r.statusText}`);
      const blob = await r.blob();
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = file;
      document.body.appendChild(a);
      a.click();
      a.remove();
      // Ссылка на объект живёт, пока её не освободят: иначе память остаётся занятой.
      setTimeout(() => URL.revokeObjectURL(url), 1000);
      setSaved(file);
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  /** Сохранение на сервере через его собственный диалог: работает только при графическом экране. */
  const saveAs = async () => {
    setBusy(true);
    setError(null);
    try {
      const r = await speechApi.saveExportAs(pid, file);
      if (r.path) setSaved(r.path);
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  const btn = primary
    ? "inline-flex min-w-0 items-center gap-1.5 px-3 py-1.5 rounded-lg bg-[var(--color-accent)] text-[var(--color-on-accent)] text-[12px] font-semibold disabled:opacity-40"
    : "inline-flex min-w-0 items-center gap-1.5 px-2.5 py-1.5 rounded-lg border border-[var(--color-border)] text-[12px] hover:border-[var(--color-accent)] disabled:opacity-40";
  const quiet = "shrink-0 p-1.5 rounded-lg border border-[var(--color-border)] text-[var(--color-muted)] hover:text-[var(--color-text)]";
  return (
    <div className="flex flex-wrap items-center gap-1.5 min-w-0">
      <button onClick={() => void download()} disabled={busy} className={btn} title={t("files.downloadHint", { file })}>
        {busy ? <Loader2 size={13} className="shrink-0 animate-spin" /> : saved ? <Check size={13} className="shrink-0" /> : <Download size={13} className="shrink-0" />}<span className="truncate">{label ?? t("files.download", { file })}</span>
      </button>
      <button onClick={() => void saveAs()} disabled={busy} className={btn} title={t("files.saveOnServer")} aria-label={t("files.saveOnServer")}>
        <Save size={13} className="shrink-0" />
      </button>
      <button onClick={() => speechApi.revealExport(pid, file).catch((e: unknown) => setError(errorText(e)))} className={quiet} title={t("files.reveal")} aria-label={t("files.reveal")}><FolderOpen size={13} /></button>
      <ShareMenu title={file} file={() => fetch(speechApi.exportUrl(pid, file)).then((r) => { if (!r.ok) throw new Error(`${r.status} ${r.statusText}`); return r.blob(); }).then((b) => new File([b], file, { type: b.type }))} />
      {saved && <span className="text-[11px] text-[var(--color-muted)] truncate max-w-[24ch]" title={saved}>{t("files.downloaded", { file: saved })}</span>}
      {error && <span role="alert" className="text-[11px] text-[var(--color-warn)]">{error}</span>}
    </div>
  );
}
