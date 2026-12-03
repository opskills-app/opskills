import { useState, type FormEvent } from "react";
import { CheckCircle2, Pencil, Plug, Plus, Star, Trash2, XCircle } from "lucide-react";
import { api, useData, type AvailablePlugin, type Connection, type PluginSettingDef } from "../api";
import { timeAgo } from "../format";
import { useCan, useSession } from "../session";
import { settingsPath } from "../settingsIndex";
import { Badge, Button, Card, CardHeader, ErrorNote, Modal } from "./ui";

const field = "h-11 w-full rounded-xl bg-surface-2 px-4 text-sm outline-none focus:ring-2 focus:ring-accent";
const label = "text-sm font-medium";
const hint = "mt-1.5 text-xs text-muted";
const errText = (e: unknown) => (e instanceof Error ? e.message : String(e));

/** Where a workspace's Admins manage connections. */
export const CONNECTIONS_PATH = `#/${settingsPath("connections")}`;

/** One setting of a connection. A secret names a vault secret of the workspace. */
function SettingField({ def, value, secrets, onChange }: { def: PluginSettingDef; value: string; secrets: string[]; onChange: (v: string) => void }) {
  const id = `connection-${def.key}`;
  if (def.type === "boolean") {
    return (
      <label className="flex items-start gap-3 text-sm sm:col-span-2">
        <input
          type="checkbox"
          checked={(value || def.default) === "true"}
          // An empty value means the default.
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
  const wide = def.type === "text" || def.type === "block";
  return (
    <div className={wide ? "sm:col-span-2" : undefined}>
      <label className={label} htmlFor={id}>
        {def.label}
        {def.required && !def.default && <span className="text-rose-600"> *</span>}
      </label>
      {def.type === "choice" ? (
        <select id={id} value={value || def.default || ""} onChange={(e) => onChange(e.target.value)} className={`mt-2 ${field}`}>
          {!def.default && <option value="">Choose...</option>}
          {(def.choices ?? []).map((c) => (
            <option key={c} value={c}>
              {c}
            </option>
          ))}
        </select>
      ) : def.type === "secret" ? (
        <select id={id} value={value} onChange={(e) => onChange(e.target.value)} className={`mt-2 font-mono ${field}`}>
          <option value="">{def.required ? "Choose a secret" : "None"}</option>
          {[...new Set([...secrets, ...(value ? [value] : [])])].map((n) => (
            <option key={n} value={n}>
              {n}
            </option>
          ))}
        </select>
      ) : def.type === "block" ? (
        <textarea id={id} value={value} onChange={(e) => onChange(e.target.value)} rows={4} spellCheck={false} className="mt-2 w-full resize-y rounded-xl bg-surface-2 px-4 py-3 font-mono text-[13px] outline-none focus:ring-2 focus:ring-accent" />
      ) : (
        <input id={id} value={value} onChange={(e) => onChange(e.target.value)} placeholder={def.default ? `Default: ${def.default}` : def.type === "list" ? "comma separated" : ""} spellCheck={false} className={`mt-2 ${field}`} />
      )}
      {(def.help || def.type === "secret") && (
        <p className={hint}>
          {def.help}
          {def.type === "secret" && `${def.help ? " " : ""}A secret of this workspace's vault, or a shared one: the plugin gets its value.`}
        </p>
      )}
    </div>
  );
}

/** Add a connection, or change one: its name and plugin stay as they are. */
function ConnectionDialog({ start, plugins, onClose, onSaved }: { start: Connection | null; plugins: AvailablePlugin[]; onClose: () => void; onSaved: () => void }) {
  const withConnections = plugins.filter((p) => p.connection);
  const [plugin, setPlugin] = useState(start?.plugin ?? withConnections[0]?.name ?? "");
  const [name, setName] = useState(start?.name ?? "");
  const [description, setDescription] = useState(start?.description ?? "");
  const [settings, setSettings] = useState<Record<string, string>>(start?.settings ?? {});
  const [makeDefault, setMakeDefault] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const vault = useData(() => api.secrets(), []);
  const chosen = plugins.find((p) => p.name === plugin);
  const spec = chosen?.connection;

  async function save(e: FormEvent) {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      const body = {
        description,
        settings: Object.fromEntries(Object.entries(settings).filter(([, v]) => v.trim() !== "")),
        ...(makeDefault ? { default: true } : {}),
      };
      if (start) await api.updateConnection(start.name, body);
      else await api.createConnection({ ...body, name: name.trim(), plugin });
      onSaved();
      onClose();
    } catch (err) {
      setError(errText(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <Modal
      title={start ? `Change ${start.name}` : "New connection"}
      onClose={onClose}
      wide
      footer={
        <>
          <Button onClick={onClose}>Cancel</Button>
          <Button variant="primary" type="submit" form="connection-form" disabled={busy || !spec}>
            {busy ? "Saving..." : start ? "Save" : "Add connection"}
          </Button>
        </>
      }
    >
      <form id="connection-form" onSubmit={save} className="space-y-5">
        {error && <ErrorNote>{error}</ErrorNote>}
        {!start && withConnections.length === 0 ? (
          <p className="rounded-xl border border-dashed border-line-strong px-4 py-4 text-sm text-muted">No installed plugin has connections. A server admin can install one, like Jira, in Settings &gt; Plugins.</p>
        ) : (
          <div className="grid gap-4 sm:grid-cols-2">
            <div>
              <label className={label} htmlFor="connection-plugin">
                Plugin
              </label>
              <select
                id="connection-plugin"
                value={plugin}
                disabled={!!start}
                onChange={(e) => {
                  setPlugin(e.target.value);
                  setSettings({});
                }}
                className={`mt-2 ${field}`}
              >
                {(start && !chosen ? [{ name: start.plugin, title: `${start.plugin} (not installed)`, version: "" }] : withConnections).map((p) => (
                  <option key={p.name} value={p.name}>
                    {p.title} {p.version}
                  </option>
                ))}
              </select>
              {spec?.description && <p className={hint}>{spec.description}</p>}
            </div>
            <div>
              <label className={label} htmlFor="connection-name">
                Name
              </label>
              <input id="connection-name" value={name} disabled={!!start} onChange={(e) => setName(e.target.value)} required placeholder="acme-jira" spellCheck={false} autoComplete="off" className={`mt-2 font-mono ${field}`} />
              <p className={hint}>{start ? "Steps, sources and files use the name, so it stays." : "Lowercase letters, digits and dashes. Steps and runbook files use it, so it can't change later."}</p>
            </div>
            <div className="sm:col-span-2">
              <label className={label} htmlFor="connection-description">
                Description
              </label>
              <input id="connection-description" value={description} onChange={(e) => setDescription(e.target.value)} placeholder="Acme's Jira, for incidents" className={`mt-2 ${field}`} />
            </div>
          </div>
        )}
        {start && !chosen && <ErrorNote>The plugin {start.plugin} isn't installed any more. A server admin can install it in Settings &gt; Plugins.</ErrorNote>}
        {spec && (
          <div className="grid gap-4 rounded-xl border border-line p-4 sm:grid-cols-2">
            <p className="text-sm font-medium sm:col-span-2">{spec.title || "Connection"}</p>
            {spec.settings.map((d) => (
              <SettingField key={`${plugin}-${d.key}`} def={d} value={settings[d.key] ?? ""} secrets={(vault.data ?? []).map((s) => s.name)} onChange={(v) => setSettings({ ...settings, [d.key]: v })} />
            ))}
          </div>
        )}
        {spec && !start?.default && (
          <label className="flex items-start gap-3 text-sm">
            <input type="checkbox" checked={makeDefault} onChange={(e) => setMakeDefault(e.target.checked)} className="mt-0.5 size-4 accent-[var(--color-accent)]" />
            <span>
              Make it the default for {chosen?.title}
              <span className="block text-xs text-muted">Steps and inventory sources of the plugin that name no connection use the default. A plugin's first connection is its default anyway.</span>
            </span>
          </label>
        )}
      </form>
    </Modal>
  );
}

/** Settings > Workspace > Connections: where and as whom plugins work, saved once. */
export function ConnectionsCard() {
  const slug = useSession()?.workspace.slug ?? "default";
  const admin = useCan("admin");
  const list = useData(() => api.connections(), [slug]);
  const plugins = useData(() => (admin ? api.availablePlugins() : Promise.resolve([] as AvailablePlugin[])), [admin, slug]);
  const [editing, setEditing] = useState<Connection | "new" | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [checks, setChecks] = useState<Record<string, { busy?: boolean; ok?: boolean; message?: string }>>({});

  async function act(work: () => Promise<unknown>) {
    setError(null);
    try {
      await work();
      list.reload();
    } catch (err) {
      setError(errText(err));
    }
  }

  async function check(c: Connection) {
    setChecks((m) => ({ ...m, [c.name]: { busy: true } }));
    try {
      const r = await api.checkConnection(c.name);
      setChecks((m) => ({ ...m, [c.name]: r }));
    } catch (err) {
      setChecks((m) => ({ ...m, [c.name]: { ok: false, message: errText(err) } }));
    }
  }

  const remove = (c: Connection) => {
    if (!window.confirm(`Remove the connection ${c.name}?`)) return;
    act(() => api.deleteConnection(c.name));
  };
  const makeDefault = (c: Connection) => act(() => api.updateConnection(c.name, { settings: c.settings, default: true }));

  const connections = list.data ?? [];
  return (
    <Card className="mb-4">
      <CardHeader
        title="Connections"
        hint="Where and as whom plugins work, like a Jira site and its token: saved once, used by the plugin's steps and inventory sources"
        action={
          admin && (
            <Button size="sm" variant="primary" onClick={() => setEditing("new")}>
              <Plus className="size-3.5" /> New connection
            </Button>
          )
        }
      />
      {(error || list.error) && (
        <div className="px-6 pb-4 sm:px-8">
          <ErrorNote>{error ?? list.error}</ErrorNote>
        </div>
      )}
      {connections.length === 0 ? (
        <p className="px-6 pb-6 text-sm text-muted sm:px-8">
          No connections yet. Plugins that work with another service, like Jira or ServiceNow, take their site and sign-in from a connection{admin ? "." : ", which this workspace's Admins add here."}
        </p>
      ) : (
        <ul className="divide-y divide-line border-t border-line">
          {connections.map((c) => {
            const result = checks[c.name];
            return (
              <li key={c.name} className="px-6 py-4 sm:px-8" data-testid={`connection-${c.name}`}>
                <div className="flex flex-wrap items-start gap-3">
                  <Plug className="mt-0.5 size-4 shrink-0 text-muted" />
                  <div className="min-w-0 flex-1">
                    <p className="flex flex-wrap items-center gap-2 text-sm">
                      <span className="font-mono font-medium">{c.name}</span>
                      {c.default && <Badge tone="blue">Default</Badge>}
                      <span className="text-muted">{c.plugin_title ?? `${c.plugin} (not installed)`}</span>
                    </p>
                    {c.description && <p className="mt-0.5 text-sm text-ink-2">{c.description}</p>}
                    <p className="mt-1 text-xs text-muted">
                      {c.used_by.length === 0 ? "Not used yet" : `Used by ${c.used_by.join(", ")}`} · changed {timeAgo(c.updated_at)}
                      {c.updated_by ? ` by ${c.updated_by}` : ""}
                    </p>
                    {result && !result.busy && (
                      <p className={`mt-2 flex items-start gap-1.5 text-xs ${result.ok ? "text-emerald-700 dark:text-emerald-400" : "text-rose-600 dark:text-rose-400"}`}>
                        {result.ok ? <CheckCircle2 className="mt-px size-3.5 shrink-0" /> : <XCircle className="mt-px size-3.5 shrink-0" />}
                        <span className="break-words">{result.message}</span>
                      </p>
                    )}
                  </div>
                  {admin && (
                    <div className="flex flex-wrap items-center gap-1">
                      {c.can_check && (
                        <Button size="sm" onClick={() => check(c)} disabled={result?.busy}>
                          {result?.busy ? "Checking..." : "Check"}
                        </Button>
                      )}
                      {!c.default && (
                        <button type="button" onClick={() => makeDefault(c)} className="inline-flex items-center gap-1 rounded-lg px-2 py-1 text-xs text-muted hover:text-ink" aria-label={`Make ${c.name} the default`}>
                          <Star className="size-3.5" /> Make default
                        </button>
                      )}
                      <button type="button" onClick={() => setEditing(c)} className="inline-flex items-center gap-1 rounded-lg px-2 py-1 text-xs text-muted hover:text-ink" aria-label={`Change ${c.name}`}>
                        <Pencil className="size-3.5" /> Change
                      </button>
                      <button type="button" onClick={() => remove(c)} className="inline-flex items-center gap-1 rounded-lg px-2 py-1 text-xs text-muted hover:text-rose-600" aria-label={`Remove ${c.name}`}>
                        <Trash2 className="size-3.5" /> Remove
                      </button>
                    </div>
                  )}
                </div>
              </li>
            );
          })}
        </ul>
      )}
      {editing && <ConnectionDialog start={editing === "new" ? null : editing} plugins={plugins.data ?? []} onClose={() => setEditing(null)} onSaved={list.reload} />}
    </Card>
  );
}

/** Which of the workspace's connections a step or source of `plugin` uses: one by name,
 * or the plugin's default. */
export function ConnectionPicker({
  id,
  plugin,
  title,
  value,
  connections,
  onChange,
  className,
}: {
  id: string;
  plugin: string;
  /** The plugin's title, for messages. */
  title: string;
  value: string | null | undefined;
  connections: Connection[] | undefined;
  onChange: (name: string | undefined) => void;
  className?: string;
}) {
  const mine = (connections ?? []).filter((c) => c.plugin === plugin);
  const fallback = mine.find((c) => c.default);
  return (
    <div className={className}>
      <label className="text-xs font-medium text-muted" htmlFor={id}>
        Connection
      </label>
      <select id={id} value={value ?? ""} onChange={(e) => onChange(e.target.value || undefined)} className={`mt-1.5 ${field} bg-surface`}>
        <option value="">{fallback ? `The default (${fallback.name})` : "The default"}</option>
        {mine.map((c) => (
          <option key={c.name} value={c.name}>
            {c.name}
            {c.description ? `: ${c.description}` : ""}
          </option>
        ))}
        {value && !mine.some((c) => c.name === value) && <option value={value}>{value} (not in this workspace)</option>}
      </select>
      {connections && mine.length === 0 ? (
        <p className="mt-1.5 text-xs text-rose-600 dark:text-rose-400">
          This workspace has no connection for {title} yet. A workspace Admin can add one in{" "}
          <a href={CONNECTIONS_PATH} className="font-medium underline">
            Settings &gt; Workspace &gt; Connections
          </a>
          .
        </p>
      ) : (
        <p className="mt-1.5 text-xs text-muted">Where and as whom {title} works, saved once for the workspace. The default follows the workspace: when an Admin makes another connection the default, steps that use the default change with it.</p>
      )}
    </div>
  );
}
