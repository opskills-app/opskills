import { useState, type FormEvent } from "react";
import type { Retention } from "../api";
import { Button, cx, ErrorNote } from "./ui";

const field = "h-11 w-24 rounded-xl bg-surface-2 px-3 text-sm tabular-nums outline-none focus:ring-2 focus:ring-accent";

/** A retention policy in words. */
export function describeRetention(r: Retention | null | undefined): string {
  if (!r || (r.runs_days === null && r.output_days === null)) return "Keep every run and its output";
  const runs = r.runs_days === null ? "Keep runs" : `Remove runs after ${r.runs_days} day${r.runs_days === 1 ? "" : "s"}`;
  const output = r.output_days === null ? "" : `, their output after ${r.output_days} day${r.output_days === 1 ? "" : "s"}`;
  return `${runs}${output}; always keep the newest ${r.keep_last} of each runbook`;
}

type Choice = "default" | "keep" | "remove";

/**
 * Choose how long runs are kept. A workspace can also use the server's default
 * (`inherit`); for the server default, keeping everything saves null.
 */
export function RetentionForm({ value, inherit, onSave }: { value: Retention | null; inherit?: Retention | null | undefined; onSave: (r: Retention | null) => Promise<void> }) {
  const forWorkspace = inherit !== undefined;
  const initial: Choice = value === null ? (forWorkspace ? "default" : "keep") : value.runs_days === null && value.output_days === null ? "keep" : "remove";
  const [choice, setChoice] = useState<Choice>(initial);
  const [runsDays, setRunsDays] = useState(value?.runs_days?.toString() ?? "90");
  const [outputDays, setOutputDays] = useState(value?.output_days?.toString() ?? "");
  const [keepLast, setKeepLast] = useState((value?.keep_last ?? 20).toString());
  const [error, setError] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);
  const [busy, setBusy] = useState(false);

  async function save(e: FormEvent) {
    e.preventDefault();
    setError(null);
    setSaved(false);
    const num = (t: string) => (t.trim() === "" ? null : Number(t));
    let r: Retention | null;
    if (choice === "default") r = null;
    else if (choice === "keep") r = forWorkspace ? { runs_days: null, output_days: null, keep_last: Number(keepLast) || 0 } : null;
    else r = { runs_days: num(runsDays), output_days: num(outputDays), keep_last: Number(keepLast) || 0 };
    if (r && choice === "remove" && r.runs_days === null && r.output_days === null) {
      setError("Give a number of days for runs, for output, or both.");
      return;
    }
    if (r && choice === "remove" && !window.confirm(`${describeRetention(r)}. Runs past that are removed within a minute, and then every hour. Continue?`)) return;
    setBusy(true);
    try {
      await onSave(r);
      setSaved(true);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  const options: { value: Choice; label: string; hint: string }[] = [
    ...(forWorkspace ? [{ value: "default" as const, label: "Use the server's default", hint: describeRetention(inherit) }] : []),
    { value: "keep", label: "Keep everything", hint: "Runs and their output stay until someone deletes them." },
    { value: "remove", label: "Remove old runs", hint: "Days count from when a run ended. Runs still going are never removed." },
  ];
  return (
    <form onSubmit={save} className="space-y-4">
      <div className="grid gap-2 sm:grid-cols-3" role="radiogroup">
        {options.map((o) => (
          <label key={o.value} className={cx("cursor-pointer rounded-xl border px-4 py-3 text-sm", choice === o.value ? "border-accent bg-accent-soft" : "border-line hover:bg-surface-2")}>
            <span className="flex items-center gap-2 font-medium">
              <input type="radio" name="retention" checked={choice === o.value} onChange={() => setChoice(o.value)} className="accent-[var(--color-accent)]" />
              {o.label}
            </span>
            <span className="mt-1 block text-xs text-muted">{o.hint}</span>
          </label>
        ))}
      </div>
      {choice === "remove" && (
        <div className="grid gap-4 sm:grid-cols-3">
          <label className="text-sm">
            <span className="font-medium">Remove runs after</span>
            <span className="mt-2 flex items-center gap-2">
              <input type="number" min={1} max={36500} value={runsDays} onChange={(e) => setRunsDays(e.target.value)} placeholder="Never" className={field} aria-label="Remove runs after, in days" />
              days
            </span>
            <span className="mt-1 block text-xs text-muted">Empty keeps runs; only output goes.</span>
          </label>
          <label className="text-sm">
            <span className="font-medium">Remove output after</span>
            <span className="mt-2 flex items-center gap-2">
              <input type="number" min={1} max={36500} value={outputDays} onChange={(e) => setOutputDays(e.target.value)} placeholder="With run" className={field} aria-label="Remove output after, in days" />
              days
            </span>
            <span className="mt-1 block text-xs text-muted">Output is most of the space; it can go sooner than the run.</span>
          </label>
          <label className="text-sm">
            <span className="font-medium">Always keep the newest</span>
            <span className="mt-2 flex items-center gap-2">
              <input type="number" min={0} max={10000} value={keepLast} onChange={(e) => setKeepLast(e.target.value)} className={field} aria-label="Always keep the newest runs of each runbook" />
              per runbook
            </span>
            <span className="mt-1 block text-xs text-muted">With their output, however old.</span>
          </label>
        </div>
      )}
      <div className="flex items-center gap-3">
        <Button type="submit" variant="primary" disabled={busy}>
          {busy ? "Saving..." : "Save"}
        </Button>
        {saved && <span className="text-sm text-emerald-600 dark:text-emerald-400">Saved.</span>}
      </div>
      {error && <ErrorNote>{error}</ErrorNote>}
    </form>
  );
}
