import { useState, type FormEvent } from "react";
import { Play } from "lucide-react";
import { api, useData, type InputDef, type Runbook } from "../api";
import { size } from "../format";
import { Button, ErrorNote, Modal } from "./ui";

const field = "h-11 w-full rounded-xl bg-surface-2 px-4 text-sm outline-none focus:ring-2 focus:ring-accent";

/** Help text ends with a full stop so the notes after it read as their own sentences. */
const sentence = (text: string) => (/[.!?]$/.test(text.trim()) ? text.trim() : `${text.trim()}.`);

export function inputLabel(def: InputDef) {
  return def.label || def.name;
}

/** Starting values: an earlier run's (never secrets or files), else each input's default. */
function initial(rb: Runbook, prefill?: Record<string, string>) {
  const values: Record<string, string> = {};
  for (const def of rb.inputs) {
    if (def.type === "file") continue;
    const earlier = def.type === "secret" ? undefined : prefill?.[def.name];
    values[def.name] = earlier ?? def.default ?? (def.type === "boolean" ? "false" : def.type === "choice" && def.required ? def.choices[0] ?? "" : "");
  }
  return values;
}

function InputField({ def, value, onChange, file, onFile, maxMb }: { def: InputDef; value: string; onChange: (v: string) => void; file?: File | null; onFile?: (f: File | null) => void; maxMb?: number }) {
  const id = `input-${def.name}`;
  const tooLarge = file && maxMb !== undefined && file.size > maxMb * 1024 * 1024;
  const control = (() => {
    switch (def.type) {
      case "file":
        return (
          <input
            id={id}
            type="file"
            required={def.required}
            onChange={(e) => onFile?.(e.target.files?.[0] ?? null)}
            className="mt-2 block w-full rounded-xl bg-surface-2 px-3 py-2.5 text-sm file:mr-3 file:rounded-lg file:border-0 file:bg-surface file:px-3 file:py-1.5 file:text-xs file:font-medium file:text-accent"
          />
        );
      case "boolean":
        return (
          <div role="radiogroup" aria-labelledby={`${id}-label`} className="mt-2 grid grid-cols-2 gap-1 rounded-xl bg-surface-2 p-1">
            {["true", "false"].map((v) => (
              <button key={v} type="button" role="radio" aria-checked={value === v} onClick={() => onChange(v)} className={`h-9 rounded-lg text-xs font-medium ${value === v ? "bg-surface text-accent shadow-sm" : "text-muted hover:text-ink"}`}>
                {v === "true" ? "Yes" : "No"}
              </button>
            ))}
          </div>
        );
      case "choice":
        return (
          <select id={id} value={value} required={def.required} onChange={(e) => onChange(e.target.value)} className={`mt-2 ${field}`}>
            {!def.required && <option value="">None</option>}
            {def.choices.map((c) => (
              <option key={c} value={c}>
                {c}
              </option>
            ))}
          </select>
        );
      case "number":
        return <input id={id} type="number" step="any" inputMode="decimal" required={def.required} value={value} onChange={(e) => onChange(e.target.value)} className={`mt-2 ${field}`} />;
      case "secret":
        return <input id={id} type="password" autoComplete="off" required={def.required} value={value} onChange={(e) => onChange(e.target.value)} className={`mt-2 ${field}`} />;
      default:
        return <input id={id} required={def.required} value={value} onChange={(e) => onChange(e.target.value)} className={`mt-2 ${field}`} spellCheck={false} />;
    }
  })();
  return (
    <div>
      <label id={`${id}-label`} htmlFor={id} className="text-sm font-medium">
        {inputLabel(def)}
        {def.required && <span className="text-rose-600"> *</span>}
      </label>
      {control}
      {(def.description || def.type === "secret" || def.type === "file" || def.pattern) && (
        <p className="mt-1.5 text-xs text-muted">
          {def.description && sentence(def.description)}
          {def.type === "secret" && " Masked in the output and not stored with the run."}
          {def.type === "file" && (
            <span data-testid={`file-note-${def.name}`}>
              {" "}
              {file ? `${file.name}, ${size(file.size)}. ` : ""}
              {tooLarge ? (
                <span className="text-rose-600 dark:text-rose-400">Larger than {maxMb} MB, the most a run's file can be here.</span>
              ) : (
                `It is put on every host of the run, and removed when the run ends.${maxMb !== undefined && !file ? ` Up to ${maxMb} MB.` : ""}`
              )}
            </span>
          )}
          {def.pattern && (
            <>
              {" "}
              Must match <code className="font-mono">{def.pattern}</code>.
            </>
          )}
        </p>
      )}
    </div>
  );
}

/** Asks for a runbook's inputs, then starts the run. */
export function StartRunDialog({
  rb,
  prefill,
  title,
  onStart,
  onClose,
}: {
  rb: Runbook;
  prefill?: Record<string, string>;
  title?: string;
  onStart: (inputs: Record<string, string>) => Promise<void>;
  onClose: () => void;
}) {
  const [values, setValues] = useState(() => initial(rb, prefill));
  // Files wait here until the run is started: then each is sent, and the run is given what the server kept.
  const [files, setFiles] = useState<Record<string, File | null>>({});
  const hasFiles = rb.inputs.some((d) => d.type === "file");
  const system = useData(() => (hasFiles ? api.system() : Promise.resolve(null)), [hasFiles]);
  const maxMb = system.data?.max_file_mb;
  const [busy, setBusy] = useState(false);
  const [sending, setSending] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const tooLarge = maxMb !== undefined && Object.values(files).some((f) => f && f.size > maxMb * 1024 * 1024);

  async function submit(e: FormEvent) {
    e.preventDefault();
    setBusy(true);
    setError(null);
    // Leave out empty optional values so the server applies defaults.
    const inputs = Object.fromEntries(Object.entries(values).filter(([, v]) => v !== ""));
    try {
      for (const def of rb.inputs) {
        const file = def.type === "file" ? files[def.name] : null;
        if (!file) continue;
        setSending(file.name);
        inputs[def.name] = (await api.uploadRunFile(rb.id, file)).id;
      }
      setSending(null);
      await onStart(inputs);
    } catch (err) {
      setSending(null);
      setError(err instanceof Error ? err.message : String(err));
      setBusy(false);
    }
  }

  return (
    <Modal
      title={title ?? `Run "${rb.name}"`}
      onClose={onClose}
      footer={
        <>
          <Button type="button" onClick={onClose}>
            Cancel
          </Button>
          <Button variant="primary" type="submit" form="start-run" disabled={busy || tooLarge}>
            <Play className="size-3.5" fill="currentColor" /> {sending ? `Sending ${sending}...` : busy ? "Starting..." : "Start run"}
          </Button>
        </>
      }
    >
      <form id="start-run" onSubmit={submit} className="space-y-5">
        {error && <ErrorNote>{error}</ErrorNote>}
        {rb.inputs.map((def) => (
          <InputField
            key={def.name}
            def={def}
            value={values[def.name] ?? ""}
            onChange={(v) => setValues((s) => ({ ...s, [def.name]: v }))}
            file={files[def.name]}
            onFile={(f) => setFiles((s) => ({ ...s, [def.name]: f }))}
            maxMb={maxMb}
          />
        ))}
      </form>
    </Modal>
  );
}
