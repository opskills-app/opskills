import type { PluginSettingDef } from "../api";

const field = "h-11 w-full rounded-xl bg-surface-2 px-4 text-sm outline-none focus:ring-2 focus:ring-accent";
const smallLabel = "text-xs font-medium text-muted";

/** One setting of a plugin's step or notification. A secret setting is one of the runbook's secrets. */
export function PluginSettingField({ def, id, value, secrets, onChange, onPickSecret }: { def: PluginSettingDef; id: string; value: string; secrets: string[]; onChange: (v: string) => void; onPickSecret: (name: string) => void }) {
  const mark = def.required && !def.default ? <span className="text-rose-600"> *</span> : null;
  if (def.type === "boolean") {
    return (
      <label className="flex items-start gap-3 text-sm sm:col-span-2">
        <input
          type="checkbox"
          checked={(value || def.default) === "true"}
          // An empty value means the default, so a box that is on by default is turned
          // off by saying false, and one that is off by default is turned on by saying true.
          onChange={(e) => onChange(e.target.checked === (def.default === "true") ? "" : e.target.checked ? "true" : "false")}
          className="mt-0.5 size-4 accent-[var(--color-accent)]"
        />
        <span>
          {def.label}
          {def.help && <span className="block text-xs text-muted">{def.help}</span>}
        </span>
      </label>
    );
  }
  const wide = def.type === "block" || def.type === "text";
  return (
    <div className={wide ? "sm:col-span-2" : undefined}>
      <label className={smallLabel} htmlFor={id}>
        {def.label}
        {mark}
      </label>
      {def.type === "block" ? (
        <textarea
          id={id}
          value={value}
          onChange={(e) => onChange(e.target.value)}
          rows={Math.min(20, Math.max(4, value.split("\n").length + 1))}
          spellCheck={false}
          className="mt-1.5 w-full resize-y rounded-xl bg-term px-4 py-3 font-mono text-[13px] leading-relaxed text-term-ink outline-none placeholder:text-white/30 focus:ring-2 focus:ring-accent"
        />
      ) : def.type === "choice" ? (
        <select id={id} value={value || def.default || ""} onChange={(e) => onChange(e.target.value)} className={`mt-1.5 ${field} bg-surface`}>
          {!def.default && <option value="">Choose...</option>}
          {(def.choices ?? []).map((c) => (
            <option key={c} value={c}>
              {c}
            </option>
          ))}
        </select>
      ) : def.type === "secret" ? (
        <select
          id={id}
          value={value}
          onChange={(e) => {
            onChange(e.target.value);
            if (e.target.value) onPickSecret(e.target.value);
          }}
          className={`mt-1.5 font-mono ${field} bg-surface`}
        >
          <option value="">{def.required ? "Choose a secret" : "None"}</option>
          {secrets.map((n) => (
            <option key={n} value={n}>
              {n}
            </option>
          ))}
        </select>
      ) : (
        <input id={id} value={value} onChange={(e) => onChange(e.target.value)} placeholder={def.default ? `Default: ${def.default}` : def.type === "list" ? "comma separated" : ""} spellCheck={false} className={`mt-1.5 ${field} bg-surface`} />
      )}
      {(def.help || def.type === "secret") && (
        <p className="mt-1.5 text-xs text-muted">
          {def.help}
          {def.type === "secret" && " A vault secret: it is added to this runbook's secrets, and the plugin gets its value."}
        </p>
      )}
    </div>
  );
}
