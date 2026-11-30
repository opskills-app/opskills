import { useRef, useState } from "react";
import { Check, Copy, Download, FileUp, FolderUp, Upload } from "lucide-react";
import { api, useData, type ImportItem, type ImportReport, type Runbook } from "../api";
import { Button, Card, cx, ErrorNote, Modal } from "./ui";

/** Hand the browser a text file to save. */
export function saveTextFile(name: string, text: string) {
  saveFile(name, new Blob([text], { type: "application/yaml" }));
}

/** Hand the browser a file to save. */
export function saveFile(name: string, blob: Blob) {
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = name;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

function plural(n: number, one: string, many: string) {
  return `${n} ${n === 1 ? one : many}`;
}

/** Notification addresses a runbook's file would hold in plain text. */
export function plainWebhooks(rb: Runbook): number {
  return (rb.notifications ?? []).filter((n) => n.webhook && !n.webhook.includes("{{")).length;
}

/** The runbook as its file, to read, copy or download. */
export function RunbookFileCard({ rb }: { rb: Runbook }) {
  const file = useData(() => api.runbookFile(rb.id), [rb.id, rb.updated_at]);
  const [copied, setCopied] = useState(false);
  const plain = plainWebhooks(rb);
  return (
    <Card className="overflow-hidden">
      <div className="flex flex-wrap items-center justify-between gap-3 border-b border-line px-6 py-3 text-xs text-muted">
        <span className="min-w-0 flex-1 basis-56">
          This runbook as a file, <span className="font-mono">{rb.slug}.yaml</span>. Import it on another server, or keep it in Git.
        </span>
        <span className="flex gap-1">
          <Button
            size="sm"
            variant="ghost"
            disabled={file.data === undefined}
            onClick={() => {
              navigator.clipboard.writeText(file.data ?? "").then(() => {
                setCopied(true);
                setTimeout(() => setCopied(false), 1500);
              });
            }}
          >
            {copied ? <Check className="size-3.5" /> : <Copy className="size-3.5" />} {copied ? "Copied" : "Copy"}
          </Button>
          <Button size="sm" variant="ghost" disabled={file.data === undefined} onClick={() => saveTextFile(`${rb.slug}.yaml`, file.data ?? "")}>
            <Download className="size-3.5" /> Download
          </Button>
        </span>
      </div>
      {plain > 0 && (
        <p role="note" className="border-b border-line bg-amber-500/10 px-6 py-3 text-xs text-ink-2">
          This file holds {plural(plain, "notification address", "notification addresses")} in plain text, and such an address is often a secret in itself. To keep it out of the file, store it in the vault and
          write <code className="font-mono">{"{{ secrets.NAME }}"}</code> as the notification's URL.
        </p>
      )}
      {file.error && (
        <div className="p-5">
          <ErrorNote>{file.error}</ErrorNote>
        </div>
      )}
      <pre data-testid="runbook-file" className="scroll-thin overflow-x-auto bg-term p-5 font-mono text-[12.5px] leading-relaxed text-term-ink">
        {file.data ?? (file.error ? "" : "Loading...")}
      </pre>
    </Card>
  );
}

/** What an import would do with a runbook, and what it is called once it has been done. */
const ACTIONS: Record<ImportItem["action"], { label: string; done: string; tone: string }> = {
  create: { label: "New", done: "Created", tone: "border-emerald-500 bg-emerald-500/15 text-emerald-700 dark:border-emerald-400/70 dark:text-emerald-300" },
  update: { label: "Changes", done: "Updated", tone: "border-sky-500 bg-sky-500/15 text-sky-700 dark:border-sky-400/70 dark:text-sky-300" },
  unchanged: { label: "No change", done: "No change", tone: "border-line-strong bg-surface-2 text-muted" },
  turn_off: { label: "Turn off", done: "Turned off", tone: "border-amber-500 bg-amber-500/15 text-amber-700 dark:border-amber-400/70 dark:text-amber-300" },
  delete: { label: "Delete", done: "Deleted", tone: "border-rose-500 bg-rose-500/15 text-rose-700 dark:border-rose-400/70 dark:text-rose-300" },
  refuse: { label: "Problem", done: "Problem", tone: "border-rose-500 bg-rose-500/15 text-rose-700 dark:border-rose-400/70 dark:text-rose-300" },
};

/** A unified diff, with what goes in red and what comes in green. */
export function Diff({ text }: { text: string }) {
  return (
    <pre className="scroll-thin mt-2 max-h-72 overflow-auto rounded-xl bg-term py-3 font-mono text-[12px] leading-relaxed text-term-ink">
      {text
        .replace(/\n$/, "")
        .split("\n")
        .map((line, i) => (
          <span key={i} className={cx("block min-w-max px-4", line.startsWith("+") && "bg-emerald-500/20", line.startsWith("-") && "bg-rose-500/25", line.startsWith("@@") && "pt-1 opacity-60")}>
            {line || " "}
          </span>
        ))}
    </pre>
  );
}

export function ImportRow({ item, done }: { item: ImportItem; done: boolean }) {
  const a = ACTIONS[item.action];
  return (
    <li className="py-3" data-testid="import-item" data-action={item.action}>
      <div className="flex flex-wrap items-baseline gap-x-3 gap-y-1">
        <span className={cx("inline-flex min-w-[82px] justify-center rounded-[5px] border px-2 py-0.5 text-xs font-medium whitespace-nowrap", a.tone)}>{done ? a.done : a.label}</span>
        <span className="text-sm font-medium">{item.name || item.slug || item.file || "Runbook"}</span>
        {item.slug && <span className="font-mono text-xs text-muted">{item.slug}</span>}
        {item.file && (item.name || item.slug) && <span className="ml-auto text-xs text-muted">{item.file}</span>}
      </div>
      {item.problems.map((p, i) => (
        <p key={i} className="mt-1.5 text-sm text-rose-700 dark:text-rose-300">
          {p}
        </p>
      ))}
      {item.notes.map((n, i) => (
        <p key={i} className="mt-1.5 text-xs text-muted">
          {n}
        </p>
      ))}
      {item.diff && (
        <details className="mt-1.5">
          <summary className="cursor-pointer text-xs font-medium text-accent">{done ? "What changed" : "What changes"}</summary>
          <Diff text={item.diff} />
        </details>
      )}
    </li>
  );
}

type ChosenFile = { name: string; content: string };

/** The most an import can send. */
const MAX_IMPORT_BYTES = 4 * 1024 * 1024;

/**
 * Import runbook files: choose them, see what would happen, then apply. Nothing changes
 * before Import is pressed, and either every runbook goes in or none does.
 */
export function ImportDialog({ onClose, onImported }: { onClose: () => void; onImported: () => void }) {
  const [files, setFiles] = useState<ChosenFile[] | null>(null);
  const [leftOut, setLeftOut] = useState(0);
  const [report, setReport] = useState<ImportReport | null>(null);
  const [enableSchedules, setEnableSchedules] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const fileInput = useRef<HTMLInputElement>(null);
  const folderInput = useRef<HTMLInputElement>(null);

  async function check(chosen: ChosenFile[], schedules: boolean) {
    setBusy(true);
    setError(null);
    try {
      setReport(await api.importRunbooks(chosen, { check: true, enableSchedules: schedules }));
    } catch (err) {
      setReport(null);
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  async function choose(list: FileList | null, folder: boolean) {
    if (!list || list.length === 0) return;
    setReport(null);
    setError(null);
    let picked = Array.from(list);
    if (folder) {
      // A folder holds other things too: only YAML files, and nothing under a hidden folder.
      picked = picked.filter((f) => /\.ya?ml$/i.test(f.name) && !f.webkitRelativePath.split("/").some((part) => part.startsWith(".")));
    }
    if (picked.reduce((sum, f) => sum + f.size, 0) > MAX_IMPORT_BYTES) {
      setFiles(null);
      setError("These files are larger than one import can take (4 MB). Import them in parts.");
      return;
    }
    let chosen: ChosenFile[] = await Promise.all(picked.map(async (f) => ({ name: f.webkitRelativePath || f.name, content: await f.text() })));
    let other = 0;
    if (folder) {
      // In a folder, YAML that isn't a runbook file is someone else's and is left out.
      const runbooks = chosen.filter((f) => /^opskills:/m.test(f.content));
      other = chosen.length - runbooks.length;
      chosen = runbooks;
    }
    chosen.sort((a, b) => a.name.localeCompare(b.name));
    setLeftOut(other);
    if (chosen.length === 0) {
      setFiles(null);
      setError(folder ? "There are no runbook files in that folder. A runbook file is YAML that starts with opskills: runbook/v1." : "Choose at least one file.");
      return;
    }
    setFiles(chosen);
    await check(chosen, enableSchedules);
  }

  async function apply() {
    if (!files) return;
    setBusy(true);
    setError(null);
    try {
      const done = await api.importRunbooks(files, { check: false, enableSchedules });
      setReport(done);
      onImported();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  const changes = report ? report.created + report.updated : 0;
  const done = report?.applied === true;
  const chooser = (
    <div className="flex flex-wrap gap-2">
      <Button type="button" disabled={busy} onClick={() => fileInput.current?.click()}>
        <FileUp className="size-4" /> Choose files
      </Button>
      <Button type="button" disabled={busy} onClick={() => folderInput.current?.click()}>
        <FolderUp className="size-4" /> Choose a folder
      </Button>
      <input ref={fileInput} type="file" multiple accept=".yaml,.yml,application/yaml,text/yaml" className="hidden" data-testid="import-files" onChange={(e) => choose(e.target.files, false).finally(() => (e.target.value = ""))} />
      <input
        ref={(el) => {
          folderInput.current = el;
          el?.setAttribute("webkitdirectory", "");
        }}
        type="file"
        multiple
        className="hidden"
        data-testid="import-folder"
        onChange={(e) => choose(e.target.files, true).finally(() => (e.target.value = ""))}
      />
    </div>
  );

  return (
    <Modal
      title="Import runbooks"
      wide
      onClose={onClose}
      footer={
        done ? (
          <Button variant="primary" onClick={onClose}>
            Done
          </Button>
        ) : (
          <>
            <Button type="button" onClick={onClose}>
              Cancel
            </Button>
            <Button variant="primary" disabled={busy || !report || report.refused > 0 || changes === 0} onClick={apply}>
              <Upload className="size-4" />
              {busy && report ? "Importing..." : changes > 0 ? `Import ${plural(changes, "runbook", "runbooks")}` : "Import"}
            </Button>
          </>
        )
      }
    >
      <div className="space-y-4" data-testid="import-dialog">
        {!report && (
          <p className="text-sm text-ink-2">
            Choose runbook files (<span className="font-mono">.yaml</span>), or a folder of them. You first see what the import would do; nothing changes until you press Import, and then either every runbook goes in
            or none does.
          </p>
        )}
        {!done && chooser}
        {error && <ErrorNote>{error}</ErrorNote>}
        {busy && !report && <p className="text-sm text-muted">Checking...</p>}

        {report && (
          <>
            <p role="status" className="text-sm text-ink-2" data-testid="import-summary">
              {done ? (
                <>
                  <span className="font-semibold text-emerald-600 dark:text-emerald-400">Imported.</span> {report.created} created, {report.updated} updated, {report.unchanged} unchanged.
                </>
              ) : (
                <>
                  <span className="font-semibold text-ink">This import would:</span> create {report.created}, update {report.updated}, leave {report.unchanged} as {report.unchanged === 1 ? "it is" : "they are"}
                  {report.refused > 0 && (
                    <>
                      , and <span className="font-semibold text-rose-700 dark:text-rose-300">{plural(report.refused, "has a problem", "have problems")}</span>
                    </>
                  )}
                  .
                </>
              )}
            </p>
            {leftOut > 0 && !done && <p className="text-xs text-muted">{plural(leftOut, "other YAML file", "other YAML files")} in the folder {leftOut === 1 ? "isn't a runbook file and was" : "aren't runbook files and were"} left out.</p>}
            <ul className="scroll-thin max-h-[46vh] divide-y divide-line overflow-y-auto border-y border-line pr-1">
              {report.runbooks.map((item, i) => (
                <ImportRow key={i} item={item} done={done} />
              ))}
            </ul>
            {!done && report.refused > 0 && <p className="text-sm text-ink-2">Fix what is wrong in the files and choose them again. Nothing is imported while one of them has a problem.</p>}
            {!done && report.refused === 0 && changes === 0 && <p className="text-sm text-ink-2">Everything in these files is already here as they have it.</p>}
            {!done && report.created > 0 && (
              <label className="flex items-start gap-2 text-sm">
                <input
                  type="checkbox"
                  checked={enableSchedules}
                  disabled={busy}
                  onChange={(e) => {
                    setEnableSchedules(e.target.checked);
                    if (files) check(files, e.target.checked);
                  }}
                  className="mt-0.5 size-4 accent-[var(--color-accent)]"
                />
                <span>
                  Switch on the schedules of new runbooks
                  <span className="block text-xs text-muted">Left unticked, a new runbook's schedules arrive switched off, so nothing starts by itself here before you have looked at it.</span>
                </span>
              </label>
            )}
          </>
        )}
      </div>
    </Modal>
  );
}
