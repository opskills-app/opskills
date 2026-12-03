import { useState, type FormEvent } from "react";
import { Database, Globe, KeyRound, PackageCheck, Pencil, Plug, Plus, RefreshCw, Tags, TerminalSquare, Trash2, TriangleAlert, X } from "lucide-react";
import { api, useData, type AvailablePlugin, type Host, type InventorySource, type PluginSettingDef, type SourceHost, type SourceInput, type TagRule } from "../api";
import { timeAgo } from "../format";
import { Badge, Button, Card, CardHeader, cx, ErrorNote, Modal, Tag } from "../components/ui";
import { ConnectionPicker } from "../components/Connections";
import { useIsServerAdmin } from "../session";

const field = "h-11 w-full rounded-xl bg-surface-2 px-4 text-sm outline-none focus:ring-2 focus:ring-accent";
const area = "w-full rounded-xl bg-surface-2 px-4 py-3 font-mono text-xs outline-none focus:ring-2 focus:ring-accent";
const label = "text-sm font-medium";
const hint = "mt-1.5 text-xs text-muted";

type Kind = "static" | "url" | "program" | "plugin";
const kinds: { id: Kind; label: string; icon: typeof Globe; detail: string }[] = [
  { id: "static", label: "List", icon: Database, detail: "Hosts you write here." },
  { id: "url", label: "URL", icon: Globe, detail: "A JSON document OpSkills fetches on an interval." },
  { id: "program", label: "Program", icon: TerminalSquare, detail: "A program on the server that prints hosts. Server admins only." },
  { id: "plugin", label: "Plugin", icon: PackageCheck, detail: "An installed plugin, like Amazon EC2." },
];

/** What a plugin source can be: one inventory source of an installed plugin. */
interface PluginChoice {
  /** The plugin's name, or `plugin/source` when the plugin has several inventory sources. */
  key: string;
  plugin: string;
  source?: string;
  title: string;
  version: string;
  description: string;
  homepage?: string | null;
  settings: PluginSettingDef[];
  /** The plugin takes its site and sign-in from a connection of the workspace. */
  hasConnection: boolean;
}

function pluginChoices(plugins: AvailablePlugin[]): PluginChoice[] {
  return plugins.flatMap((p) => {
    const sources = (p.provides ?? []).filter((i) => i.type === "inventory");
    return sources.map((i) => ({
      key: sources.length > 1 ? `${p.name}/${i.name}` : p.name,
      plugin: p.name,
      source: sources.length > 1 ? i.name : undefined,
      // A plugin that is one inventory source goes by its own name.
      title: (p.provides ?? []).length === 1 ? p.title : i.title,
      version: p.version,
      description: i.description || p.description,
      homepage: p.homepage,
      settings: i.settings,
      hasConnection: !!p.connection,
    }));
  });
}

/** One field of a plugin's settings form. */
function PluginField({ def, value, onChange }: { def: PluginSettingDef; value: string; onChange: (v: string) => void }) {
  const id = `plugin-${def.key}`;
  const labelText = `${def.label}${def.required && !def.default ? " *" : ""}`;
  if (def.type === "boolean") {
    return (
      <label className="flex items-center gap-2 text-sm">
        <input type="checkbox" checked={(value || def.default) === "true"} onChange={(e) => onChange(e.target.checked ? "true" : "false")} className="size-4 accent-[var(--color-accent)]" />
        {def.label}
        {def.help && <span className="text-xs text-muted">({def.help})</span>}
      </label>
    );
  }
  return (
    <div>
      <label className={label} htmlFor={id}>
        {labelText}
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
      ) : (
        <input
          id={id}
          type={def.type === "number" ? "number" : "text"}
          value={value}
          onChange={(e) => onChange(e.target.value)}
          placeholder={def.type === "secret" ? "folder/NAME in the vault" : (def.default ?? (def.type === "list" ? "comma separated" : ""))}
          spellCheck={false}
          className={`mt-2 ${field}`}
        />
      )}
      {(def.help || def.type === "secret") && <p className={hint}>{def.help ?? "A vault secret's name; the plugin gets its value."}</p>}
    </div>
  );
}

const errText = (e: unknown) => (e instanceof Error ? e.message : String(e));

/** `KEY=value` lines to an object, and back. */
function parsePairs(text: string): Record<string, string> {
  const out: Record<string, string> = {};
  for (const line of text.split("\n")) {
    const t = line.trim();
    if (!t) continue;
    const i = t.indexOf("=");
    if (i < 1) throw new Error(`"${t}" is not KEY=value.`);
    out[t.slice(0, i).trim()] = t.slice(i + 1).trim();
  }
  return out;
}
const pairsText = (o?: Record<string, string>) =>
  Object.entries(o ?? {})
    .map(([k, v]) => `${k}=${v}`)
    .join("\n");
const list = (text: string) =>
  text
    .split(",")
    .map((t) => t.trim())
    .filter(Boolean);

const exampleHosts = JSON.stringify(
  {
    hosts: [
      { name: "web-1", hostname: "web-1.internal", tags: ["web"], attributes: { env: "prod", region: "eu-west-1" } },
      { name: "db-1", hostname: "10.0.0.12", tags: ["db"], attributes: { env: "prod" } },
    ],
  },
  null,
  2,
);

function SourceEditor({ source, plugins: installed, onClose, onSaved }: { source: InventorySource | null; plugins: AvailablePlugin[]; onClose: () => void; onSaved: () => void }) {
  const plugins = pluginChoices(installed);
  // The source's own plugin source, however it was written down.
  const saved = source?.type === "plugin" ? source : null;
  const savedKey = saved ? (plugins.find((p) => p.plugin === saved.plugin && (!saved.source || !p.source || p.source === saved.source))?.key ?? saved.plugin) : null;
  const serverAdmin = useIsServerAdmin();
  const [plugin, setPlugin] = useState(savedKey ?? plugins[0]?.key ?? "");
  const [pluginSettings, setPluginSettings] = useState<Record<string, string>>(source?.type === "plugin" ? (source.settings ?? {}) : {});
  const [connection, setConnection] = useState<string | undefined>(source?.type === "plugin" ? (source.connection ?? undefined) : undefined);
  const connections = useData(() => api.connections(), []);
  const chosen = plugins.find((p) => p.key === plugin);
  const [kind, setKind] = useState<Kind>(source?.type ?? "static");
  const [name, setName] = useState(source?.name ?? "");
  const [interval, setInterval] = useState(String(source?.interval_seconds ?? 300));
  const [enabled, setEnabled] = useState(source?.enabled ?? true);
  const [sshOn, setSshOn] = useState(!!source?.ssh);
  const [sshUser, setSshUser] = useState(source?.ssh?.user ?? "root");
  const [sshPort, setSshPort] = useState(String(source?.ssh?.port ?? 22));
  const [sshAuth, setSshAuth] = useState<"key" | "password">(source?.ssh?.auth ?? "key");
  const [sshSecret, setSshSecret] = useState(source?.ssh?.secret ?? "");
  const [sshSudo, setSshSudo] = useState(source?.ssh?.sudo ?? true);
  const [jumpOn, setJumpOn] = useState(!!source?.ssh?.jump);
  const [jumpHost, setJumpHost] = useState(source?.ssh?.jump?.host ?? "");
  const [jumpPort, setJumpPort] = useState(String(source?.ssh?.jump?.port ?? 22));
  const [jumpUser, setJumpUser] = useState(source?.ssh?.jump?.user ?? "root");
  const [jumpSecret, setJumpSecret] = useState(source?.ssh?.jump?.secret ?? "");
  const [jumpKeys, setJumpKeys] = useState((source?.ssh?.jump?.host_keys ?? []).join("\n"));
  const [pinned, setPinned] = useState(source?.state.jump_keys?.pinned ?? []);
  const [hosts, setHosts] = useState(source?.type === "static" ? JSON.stringify({ hosts: source.hosts?.map(({ name, hostname, tags, attributes, ssh }) => ({ name, hostname, tags, attributes, ssh })) ?? [] }, null, 2) : exampleHosts);
  const [url, setUrl] = useState(source?.type === "url" ? source.url : "");
  const [header, setHeader] = useState(source?.type === "url" ? (source.header ?? "") : "");
  const [secret, setSecret] = useState(source?.type === "url" ? (source.secret ?? "") : "");
  const [command, setCommand] = useState(source?.type === "program" ? source.command : "");
  const [args, setArgs] = useState(source?.type === "program" ? (source.args ?? []).join("\n") : "");
  const [config, setConfig] = useState(source?.type === "program" ? pairsText(source.config) : "");
  const [secrets, setSecrets] = useState(source?.type === "program" ? (source.secrets ?? []).join(", ") : "");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const locked = source?.type === "program" && !serverAdmin;

  function input(): SourceInput {
    const hostKeys = jumpKeys
      .split("\n")
      .map((k) => k.trim())
      .filter(Boolean);
    const jump = jumpOn ? { host: jumpHost.trim(), port: Number(jumpPort) || 22, user: jumpUser.trim(), secret: jumpSecret.trim(), ...(hostKeys.length ? { host_keys: hostKeys } : {}) } : undefined;
    const ssh = sshOn ? { user: sshUser.trim(), port: Number(sshPort) || 22, auth: sshAuth, secret: sshSecret.trim(), sudo: sshSudo, ...(jump ? { jump } : {}) } : null;
    const common = { name, interval_seconds: Number(interval) || 300, enabled, ssh };
    if (kind === "static") {
      let doc: unknown;
      try {
        doc = JSON.parse(hosts);
      } catch (e) {
        throw new Error(`The host list isn't valid JSON: ${errText(e)}`);
      }
      const list = Array.isArray(doc) ? doc : (doc as { hosts?: unknown })?.hosts;
      if (!Array.isArray(list)) throw new Error('Write {"hosts": [...]}, a list of hosts.');
      return { ...common, type: "static", hosts: list as SourceHost[] };
    }
    if (kind === "url") return { ...common, type: "url", url: url.trim(), header: header.trim() || null, secret: secret.trim() || null };
    if (kind === "plugin") {
      if (!plugin) throw new Error("Choose a plugin. Server admins install them in Settings > Plugins.");
      const settings = Object.fromEntries(Object.entries(pluginSettings).filter(([, v]) => v.trim() !== ""));
      const named = chosen?.hasConnection && connection ? { connection } : {};
      return { ...common, type: "plugin", plugin: chosen?.plugin ?? saved?.plugin ?? plugin, ...(chosen?.source ? { source: chosen.source } : saved?.source ? { source: saved.source } : {}), settings, ...named };
    }
    return {
      ...common,
      type: "program",
      command: command.trim(),
      args: args
        .split("\n")
        .map((a) => a.trim())
        .filter(Boolean),
      config: parsePairs(config),
      secrets: list(secrets),
    };
  }

  async function save(e: FormEvent) {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      const body = input();
      const saved = source ? await api.updateInventorySource(source.id, body) : await api.createInventorySource(body);
      if (saved.state.error) {
        setError(`Saved, but the refresh failed: ${saved.state.error}`);
        onSaved();
        return;
      }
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
      wide
      title={source ? `Edit ${source.name}` : "Add an inventory source"}
      onClose={onClose}
      footer={
        <>
          <Button type="button" onClick={onClose}>
            Cancel
          </Button>
          <Button variant="primary" type="submit" form="source-editor" disabled={busy || locked || !name.trim()}>
            {busy ? "Saving..." : source ? "Save and refresh" : "Add and refresh"}
          </Button>
        </>
      }
    >
      <form id="source-editor" onSubmit={save} className="space-y-5">
        {error && <ErrorNote>{error}</ErrorNote>}
        {locked && <ErrorNote>A program source runs code on the server, so only server admins can change it.</ErrorNote>}
        <div role="radiogroup" aria-label="Source type" className="grid grid-cols-2 gap-1 rounded-xl bg-surface-2 p-1 sm:grid-cols-4">
          {kinds.map((k) => {
            const off = k.id === "program" && !serverAdmin;
            return (
              <button
                key={k.id}
                type="button"
                role="radio"
                aria-checked={kind === k.id}
                disabled={off || !!source}
                title={off ? "Only server admins can add a program source." : source ? "The type can't change; add a new source instead." : k.detail}
                onClick={() => setKind(k.id)}
                className={cx("flex h-9 items-center justify-center gap-1.5 rounded-lg text-xs font-medium disabled:opacity-50", kind === k.id ? "bg-surface text-accent shadow-sm" : "text-muted hover:text-ink")}
              >
                <k.icon className="size-3.5" /> {k.label}
              </button>
            );
          })}
        </div>
        <p className="-mt-3 text-xs text-muted">{kinds.find((k) => k.id === kind)?.detail}</p>
        <div className="grid gap-4 sm:grid-cols-[minmax(0,1fr)_160px]">
          <div>
            <label className={label} htmlFor="src-name">
              Name
            </label>
            <input id="src-name" autoFocus value={name} onChange={(e) => setName(e.target.value)} placeholder="CMDB" className={`mt-2 ${field}`} />
          </div>
          <div>
            <label className={label} htmlFor="src-interval">
              Refresh (seconds)
            </label>
            <input id="src-interval" type="number" min={30} max={86400} value={interval} onChange={(e) => setInterval(e.target.value)} className={`mt-2 ${field}`} />
          </div>
        </div>
        {kind === "static" && (
          <div>
            <label className={label} htmlFor="src-hosts">
              Hosts
            </label>
            <textarea id="src-hosts" rows={12} value={hosts} onChange={(e) => setHosts(e.target.value)} spellCheck={false} className={`mt-2 ${area}`} />
            <p className={hint}>Each host has a name, and optionally a hostname, tags and attributes. A host whose hostname matches an enrolled host adds its tags and attributes to that host.</p>
          </div>
        )}
        {kind === "url" && (
          <>
            <div>
              <label className={label} htmlFor="src-url">
                URL
              </label>
              <input id="src-url" value={url} onChange={(e) => setUrl(e.target.value)} placeholder="https://cmdb.example/opskills/hosts.json" className={`mt-2 ${field}`} />
              <p className={hint}>It must return {'{"hosts": [...]}'} in the same format as a list. Fetched with a 20 second limit, up to 4 MB.</p>
            </div>
            <div className="grid gap-4 sm:grid-cols-2">
              <div>
                <label className={label} htmlFor="src-header">
                  Header (optional)
                </label>
                <input id="src-header" value={header} onChange={(e) => setHeader(e.target.value)} placeholder="Authorization" className={`mt-2 ${field}`} />
              </div>
              <div>
                <label className={label} htmlFor="src-secret">
                  Its value from the vault
                </label>
                <input id="src-secret" value={secret} onChange={(e) => setSecret(e.target.value)} placeholder="inventory/CMDB_TOKEN" className={`mt-2 ${field}`} />
              </div>
            </div>
          </>
        )}
        {kind === "plugin" && (
          <>
            {plugins.length === 0 ? (
              <p className="rounded-xl border border-dashed border-line-strong px-4 py-4 text-sm text-muted">No installed plugin lists hosts. A server admin can install one, like Amazon EC2, in Settings &gt; Plugins.</p>
            ) : (
              <div>
                <label className={label} htmlFor="src-plugin">
                  Plugin
                </label>
                <select id="src-plugin" value={plugin} disabled={!!source} onChange={(e) => {
                    setPlugin(e.target.value);
                    setConnection(undefined);
                  }}
                  className={`mt-2 ${field}`}
                >
                  {plugins.map((p) => (
                    <option key={p.key} value={p.key}>
                      {p.title} {p.version}
                    </option>
                  ))}
                </select>
                {chosen && (
                  <p className={hint}>
                    {chosen.description}{" "}
                    {chosen.homepage && (
                      <a href={chosen.homepage} target="_blank" rel="noreferrer" className="font-medium text-accent hover:underline">
                        Guide
                      </a>
                    )}
                  </p>
                )}
              </div>
            )}
            {source?.type === "plugin" && !chosen && <ErrorNote>The plugin {source.plugin} isn't installed any more. A server admin can install it in Settings &gt; Plugins.</ErrorNote>}
            {chosen?.hasConnection && (
              <ConnectionPicker id="src-connection" plugin={chosen.plugin} title={chosen.title} value={connection} connections={connections.data} onChange={setConnection} />
            )}
            {chosen && (
              <div className="grid gap-4 sm:grid-cols-2">
                {chosen.settings.map((d) => (
                  <div key={d.key} className={d.type === "text" && (d.help?.length ?? 0) > 60 ? "sm:col-span-2" : undefined}>
                    <PluginField def={d} value={pluginSettings[d.key] ?? ""} onChange={(v) => setPluginSettings({ ...pluginSettings, [d.key]: v })} />
                  </div>
                ))}
              </div>
            )}
          </>
        )}
        {kind === "program" && (
          <>
            <div>
              <label className={label} htmlFor="src-command">
                Program
              </label>
              <input id="src-command" value={command} onChange={(e) => setCommand(e.target.value)} placeholder="/opt/opskills/plugins/list-hosts" disabled={locked} className={`mt-2 ${field} font-mono`} />
              <p className={hint}>An absolute path on the server. It must print {'{"hosts": [...]}'} and exit within 60 seconds.</p>
            </div>
            <div className="grid gap-4 sm:grid-cols-2">
              <div>
                <label className={label} htmlFor="src-args">
                  Arguments, one per line
                </label>
                <textarea id="src-args" rows={3} value={args} onChange={(e) => setArgs(e.target.value)} disabled={locked} spellCheck={false} className={`mt-2 ${area}`} />
              </div>
              <div>
                <label className={label} htmlFor="src-config">
                  Settings, KEY=value per line
                </label>
                <textarea id="src-config" rows={3} value={config} onChange={(e) => setConfig(e.target.value)} disabled={locked} placeholder="REGION=eu-west-1" spellCheck={false} className={`mt-2 ${area}`} />
                <p className={hint}>Each becomes $OPSKILLS_CONFIG_KEY.</p>
              </div>
            </div>
            <div>
              <label className={label} htmlFor="src-secrets">
                Vault secrets
              </label>
              <input id="src-secrets" value={secrets} onChange={(e) => setSecrets(e.target.value)} disabled={locked} placeholder="cloud/API_TOKEN" className={`mt-2 ${field}`} />
              <p className={hint}>Separate with commas. Each is set as a variable named after its last part, like $API_TOKEN, and hidden in errors.</p>
            </div>
          </>
        )}
        <div className="rounded-2xl border border-line p-4">
          <label className="flex items-center gap-2 text-sm font-medium">
            <input type="checkbox" checked={sshOn} onChange={(e) => setSshOn(e.target.checked)} className="size-4 accent-[var(--color-accent)]" />
            Reach its hosts over SSH
          </label>
          <p className={hint}>
            For hosts without the agent. OpSkills connects with the OpenSSH client and pins each host's key on first contact; a changed key is refused until an Admin accepts it. The credential comes only from here, never from what the source lists.
          </p>
          {sshOn && (
            <div className="mt-4 space-y-4">
              <div className="grid gap-4 sm:grid-cols-[minmax(0,1fr)_120px]">
                <div>
                  <label className={label} htmlFor="ssh-user">
                    User
                  </label>
                  <input id="ssh-user" value={sshUser} onChange={(e) => setSshUser(e.target.value)} className={`mt-2 ${field}`} />
                </div>
                <div>
                  <label className={label} htmlFor="ssh-port">
                    Port
                  </label>
                  <input id="ssh-port" type="number" min={1} max={65535} value={sshPort} onChange={(e) => setSshPort(e.target.value)} className={`mt-2 ${field}`} />
                </div>
              </div>
              <div className="grid gap-4 sm:grid-cols-[180px_minmax(0,1fr)]">
                <div>
                  <span className={label}>Sign in with</span>
                  <div role="radiogroup" aria-label="Sign in with" className="mt-2 grid h-11 grid-cols-2 gap-1 rounded-xl bg-surface-2 p-1">
                    {(["key", "password"] as const).map((a) => (
                      <button key={a} type="button" role="radio" aria-checked={sshAuth === a} onClick={() => setSshAuth(a)} className={cx("rounded-lg text-xs font-medium", sshAuth === a ? "bg-surface text-accent shadow-sm" : "text-muted hover:text-ink")}>
                        {a === "key" ? "Key" : "Password"}
                      </button>
                    ))}
                  </div>
                </div>
                <div>
                  <label className={label} htmlFor="ssh-secret">
                    {sshAuth === "key" ? "Private key from the vault" : "Password from the vault"}
                  </label>
                  <input id="ssh-secret" value={sshSecret} onChange={(e) => setSshSecret(e.target.value)} placeholder={sshAuth === "key" ? "ssh/OPS_KEY" : "ssh/OPS_PASSWORD"} className={`mt-2 ${field}`} />
                </div>
              </div>
              <label className="flex items-center gap-2 text-sm">
                <input type="checkbox" checked={sshSudo} onChange={(e) => setSshSudo(e.target.checked)} className="size-4 accent-[var(--color-accent)]" />
                Run steps as root with sudo (needs passwordless sudo; not used when the user is root)
              </label>
              {kind !== "program" && <p className="text-xs text-muted">A host may also set its own {'"ssh": {"user", "port", "host_keys"}'}; host keys given there are checked before the first connection.</p>}
              <div className="rounded-xl bg-surface-2/60 p-4">
                <label className="flex items-center gap-2 text-sm font-medium">
                  <input type="checkbox" checked={jumpOn} onChange={(e) => setJumpOn(e.target.checked)} className="size-4 accent-[var(--color-accent)]" />
                  Through a jump host
                </label>
                <p className={hint}>
                  For hosts only another host can reach, like a bastion. OpSkills signs in to the jump host with a key of its own and connects through it; nothing runs on it, and the hosts' credential never reaches it. Its host key is
                  pinned too.
                </p>
                {jumpOn && (
                  <div className="mt-4 space-y-4">
                    <div className="grid gap-4 sm:grid-cols-[minmax(0,1fr)_120px]">
                      <div>
                        <label className={label} htmlFor="jump-host">
                          Jump host
                        </label>
                        <input id="jump-host" required value={jumpHost} onChange={(e) => setJumpHost(e.target.value)} placeholder="bastion.example.com" spellCheck={false} className={`mt-2 ${field}`} />
                      </div>
                      <div>
                        <label className={label} htmlFor="jump-port">
                          Port
                        </label>
                        <input id="jump-port" type="number" min={1} max={65535} value={jumpPort} onChange={(e) => setJumpPort(e.target.value)} className={`mt-2 ${field}`} />
                      </div>
                    </div>
                    <div className="grid gap-4 sm:grid-cols-[180px_minmax(0,1fr)]">
                      <div>
                        <label className={label} htmlFor="jump-user">
                          User
                        </label>
                        <input id="jump-user" value={jumpUser} onChange={(e) => setJumpUser(e.target.value)} className={`mt-2 ${field}`} />
                      </div>
                      <div>
                        <label className={label} htmlFor="jump-secret">
                          Private key from the vault
                        </label>
                        <input id="jump-secret" required value={jumpSecret} onChange={(e) => setJumpSecret(e.target.value)} placeholder="ssh/BASTION_KEY" className={`mt-2 ${field}`} />
                      </div>
                    </div>
                    <div>
                      <label className={label} htmlFor="jump-keys">
                        Its host keys, if you know them
                      </label>
                      <textarea
                        id="jump-keys"
                        value={jumpKeys}
                        onChange={(e) => setJumpKeys(e.target.value)}
                        rows={2}
                        spellCheck={false}
                        placeholder="SHA256:... or ssh-ed25519 AAAA..., one per line"
                        className="mt-2 w-full rounded-xl bg-surface-2 px-4 py-3 font-mono text-xs outline-none focus:ring-2 focus:ring-accent"
                      />
                      <p className={hint}>Left empty, the key it presents at the first connection is pinned. Given, that connection must match one of them.</p>
                    </div>
                    {source?.ssh?.jump && (
                      <div data-testid="jump-pinned" className="text-xs text-muted">
                        {pinned.length === 0 ? (
                          "No host key is pinned for it yet; the next connection pins one."
                        ) : (
                          <>
                            Pinned for it{source.state.jump_keys?.pinned_by ? ` by ${source.state.jump_keys.pinned_by}` : ""}: <span className="font-mono break-all text-ink-2">{pinned.join(", ")}</span>{" "}
                            <button
                              type="button"
                              onClick={async () => {
                                if (!confirm("Forget the host key pinned for this jump host? The next connection pins the key it presents then. Do this only when you know why its key changed.")) return;
                                try {
                                  await api.forgetJumpKeys(source.id);
                                  setPinned([]);
                                } catch (e) {
                                  setError(e instanceof Error ? e.message : String(e));
                                }
                              }}
                              className="font-medium text-accent hover:underline"
                            >
                              Forget it
                            </button>
                          </>
                        )}
                      </div>
                    )}
                  </div>
                )}
              </div>
            </div>
          )}
        </div>
        <label className="flex items-center gap-2 text-sm">
          <input type="checkbox" checked={enabled} onChange={(e) => setEnabled(e.target.checked)} className="size-4 accent-[var(--color-accent)]" />
          On: refresh it and list its hosts
        </label>
      </form>
    </Modal>
  );
}

/** The workspace's inventory sources, for its Admins. */
export function InventorySources({ onChange }: { onChange: () => void }) {
  const sources = useData(() => api.inventorySources(), [], 15000);
  const plugins = useData(() => api.availablePlugins(), []);
  const serverAdmin = useIsServerAdmin();
  const [editing, setEditing] = useState<InventorySource | "new" | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const reload = () => {
    sources.reload();
    onChange();
  };

  async function refresh(s: InventorySource, acceptEmpty = false) {
    setBusy(s.id);
    setError(null);
    try {
      await api.refreshInventorySource(s.id, acceptEmpty);
      reload();
    } catch (e) {
      setError(errText(e));
    } finally {
      setBusy(null);
    }
  }

  async function remove(s: InventorySource) {
    if (!window.confirm(`Remove the source ${s.name}? Hosts only it lists leave this workspace, and enrolled hosts lose what it added.`)) return;
    setError(null);
    try {
      await api.deleteInventorySource(s.id);
      reload();
    } catch (e) {
      setError(errText(e));
    }
  }

  const all = sources.data ?? [];
  return (
    <Card className="overflow-hidden">
      <CardHeader
        title="Inventory sources"
        hint="Hosts and attributes from a list, a URL, a plugin or a program. Hosts that match an enrolled host by hostname add to it; others are listed until the agent is installed, or reached over SSH."
        action={
          <Button onClick={() => setEditing("new")}>
            <Plus className="size-4" /> Add source
          </Button>
        }
      />
      <div className="px-6 pb-6 sm:px-8">
        {error && (
          <div className="mb-3">
            <ErrorNote>{error}</ErrorNote>
          </div>
        )}
        {sources.error && <ErrorNote>{sources.error}</ErrorNote>}
        {all.length === 0 ? (
          <p className="rounded-2xl border border-dashed border-line-strong px-4 py-6 text-center text-sm text-muted">{sources.data ? "No sources yet. Hosts come only from agents that enroll." : "Loading..."}</p>
        ) : (
          <ul className="divide-y divide-line">
            {all.map((s) => {
              const k = kinds.find((x) => x.id === s.type)!;
              const emptyGuard = s.state.error?.includes("listed no hosts after listing");
              const canChange = s.type !== "program" || serverAdmin;
              return (
                <li key={s.id} className="grid grid-cols-[auto_minmax(0,1fr)] items-start gap-x-4 gap-y-2 py-4 text-sm sm:grid-cols-[auto_minmax(0,1fr)_auto]">
                  <span className="flex size-9 shrink-0 items-center justify-center rounded-full bg-accent-soft text-accent">
                    <k.icon className="size-4" />
                  </span>
                  <span className="min-w-0">
                    <span className="flex flex-wrap items-center gap-2">
                      <span className="font-medium">{s.name}</span>
                      <span className="text-xs text-muted">
                        {k.label}
                        {s.type === "url" && ` · ${s.url.replace(/^https?:\/\//, "").split(/[/?]/)[0]}`}
                        {s.type === "program" && ` · ${s.command}`}
                        {s.type === "plugin" && ` · ${(plugins.data ?? []).find((p) => p.name === s.plugin)?.title ?? s.plugin}${s.connection ? `, connection ${s.connection}` : ""}`}
                        {s.ssh && ` · SSH as ${s.ssh.user}`}
                        {s.ssh?.jump && ` through ${s.ssh.jump.host}`}
                      </span>
                    </span>
                    <span className="mt-0.5 block text-xs text-muted">
                      {!s.enabled
                        ? "Off"
                        : `${s.state.host_count} host${s.state.host_count === 1 ? "" : "s"} · ${s.state.last_success ? `refreshed ${timeAgo(s.state.last_success)}` : "not refreshed yet"} · every ${s.interval_seconds >= 60 && s.interval_seconds % 60 === 0 ? `${s.interval_seconds / 60} min` : `${s.interval_seconds} s`}`}
                    </span>
                    {s.state.error && (
                      <span className="mt-2 flex items-start gap-1.5 text-xs text-rose-700 dark:text-rose-300">
                        <TriangleAlert className="mt-0.5 size-3.5 shrink-0" />
                        <span>
                          {s.state.last_attempt ? `${timeAgo(s.state.last_attempt)}: ` : ""}
                          {s.state.error}
                          {emptyGuard && (
                            <>
                              {" "}
                              <button type="button" onClick={() => refresh(s, true)} className="font-medium underline">
                                Accept the empty list
                              </button>
                            </>
                          )}
                        </span>
                      </span>
                    )}
                  </span>
                  <span className="col-span-2 flex items-center justify-end gap-1 sm:col-span-1">
                    {s.enabled ? <Badge tone={s.state.error ? "red" : "green"}>{s.state.error ? "Failing" : "OK"}</Badge> : <Badge tone="gray">Off</Badge>}
                    <Button size="sm" variant="ghost" disabled={busy === s.id || !s.enabled} onClick={() => refresh(s)} aria-label={`Refresh ${s.name}`} title="Refresh now">
                      <RefreshCw className={cx("size-3.5", busy === s.id && "animate-spin")} />
                    </Button>
                    {canChange && (
                      <>
                        <Button size="sm" variant="ghost" onClick={() => api.inventorySource(s.id).then(setEditing, (e) => setError(errText(e)))} aria-label={`Edit ${s.name}`} title="Edit">
                          <Pencil className="size-3.5" />
                        </Button>
                        <Button size="sm" variant="ghost" onClick={() => remove(s)} aria-label={`Remove ${s.name}`} title="Remove" className="hover:text-rose-600">
                          <Trash2 className="size-3.5" />
                        </Button>
                      </>
                    )}
                  </span>
                </li>
              );
            })}
          </ul>
        )}
      </div>
      {editing && <SourceEditor source={editing === "new" ? null : editing} plugins={plugins.data ?? []} onClose={() => setEditing(null)} onSaved={reload} />}
    </Card>
  );
}

/** Tags for hosts that match a filter, for the workspace's Admins. */
export function TagRules({ slug, onChange }: { slug: string; onChange: () => void }) {
  const ws = useData(() => api.workspace(slug), [slug]);
  const [rules, setRules] = useState<{ filter: string; tags: string }[] | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const saved: TagRule[] = ws.data?.workspace.tag_rules ?? [];
  const editing = rules !== null;

  async function save() {
    if (!rules) return;
    setBusy(true);
    setError(null);
    try {
      await api.setTagRules(
        slug,
        rules.filter((r) => r.filter.trim() || r.tags.trim()).map((r) => ({ filter: r.filter.trim(), tags: list(r.tags) })),
      );
      setRules(null);
      ws.reload();
      onChange();
    } catch (e) {
      setError(errText(e));
    } finally {
      setBusy(false);
    }
  }

  return (
    <Card className="overflow-hidden">
      <CardHeader
        title="Tag rules"
        hint="Hosts that match a filter get its tags, so runbooks can target them by tag. Rules see tags and attributes from agents, Admins and sources."
        action={
          editing ? (
            <span className="flex gap-2">
              <Button onClick={() => setRules(null)}>Cancel</Button>
              <Button variant="primary" disabled={busy} onClick={save}>
                {busy ? "Saving..." : "Save rules"}
              </Button>
            </span>
          ) : (
            <Button onClick={() => setRules(saved.length ? saved.map((r) => ({ filter: r.filter, tags: r.tags.join(", ") })) : [{ filter: "", tags: "" }])}>
              <Tags className="size-4" /> Edit rules
            </Button>
          )
        }
      />
      <div className="px-6 pb-6 sm:px-8">
        {error && (
          <div className="mb-3">
            <ErrorNote>{error}</ErrorNote>
          </div>
        )}
        {editing ? (
          <div className="space-y-3">
            {rules.map((r, i) => (
              <div key={i} className="grid grid-cols-[minmax(0,1fr)_auto] gap-2 sm:grid-cols-[minmax(0,1.4fr)_minmax(0,1fr)_auto]">
                <input
                  aria-label={`Rule ${i + 1} filter`}
                  value={r.filter}
                  onChange={(e) => setRules(rules.map((x, j) => (j === i ? { ...x, filter: e.target.value } : x)))}
                  placeholder="os:debian* env:prod"
                  spellCheck={false}
                  className="col-span-2 h-10 rounded-xl bg-surface-2 px-3 font-mono text-xs outline-none focus:ring-2 focus:ring-accent sm:col-span-1"
                />
                <input
                  aria-label={`Rule ${i + 1} tags`}
                  value={r.tags}
                  onChange={(e) => setRules(rules.map((x, j) => (j === i ? { ...x, tags: e.target.value } : x)))}
                  placeholder="debian, prod"
                  className="h-10 rounded-xl bg-surface-2 px-3 text-sm outline-none focus:ring-2 focus:ring-accent"
                />
                <Button size="sm" variant="ghost" type="button" onClick={() => setRules(rules.filter((_, j) => j !== i))} aria-label={`Remove rule ${i + 1}`}>
                  <X className="size-3.5" />
                </Button>
              </div>
            ))}
            <Button size="sm" type="button" onClick={() => setRules([...rules, { filter: "", tags: "" }])}>
              <Plus className="size-3.5" /> Add rule
            </Button>
            <p className="text-xs text-muted">Filters use the same keys as runbook targets: tags, name, hostname, os, arch, or an attribute like env.</p>
          </div>
        ) : saved.length === 0 ? (
          <p className="rounded-2xl border border-dashed border-line-strong px-4 py-6 text-center text-sm text-muted">{ws.data ? "No rules yet." : "Loading..."}</p>
        ) : (
          <ul className="divide-y divide-line">
            {saved.map((r, i) => (
              <li key={i} className="flex flex-wrap items-center gap-x-3 gap-y-1.5 py-3 text-sm">
                <code className="rounded-lg bg-surface-2 px-2 py-1 font-mono text-xs">{r.filter}</code>
                <span className="text-xs text-muted">gets</span>
                {r.tags.map((t) => (
                  <Tag key={t}>{t}</Tag>
                ))}
              </li>
            ))}
          </ul>
        )}
      </div>
    </Card>
  );
}

/** A host reached over SSH: test the connection, see its pinned keys, accept a changed key. */
export function SshHostDialog({ host, onClose, onChange }: { host: Host; onClose: () => void; onChange: () => void }) {
  const ssh = host.ssh!;
  const [busy, setBusy] = useState<"test" | "keys" | "accept" | null>(null);
  const [test, setTest] = useState<{ ok: boolean; output?: string[]; error: string | null; pinned_now: string[] | null } | null>(null);
  const [keys, setKeys] = useState<{ pinned: string[]; presented: { type: string; fingerprint: string; pinned: boolean }[] } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const changed = keys?.presented.some((k) => !k.pinned) ?? false;

  async function act(what: "test" | "keys" | "accept") {
    setBusy(what);
    setError(null);
    try {
      if (what === "test") {
        setTest(await api.testSsh(host.id));
        onChange();
      } else if (what === "keys") {
        setKeys(await api.sshKeys(host.id));
      } else if (keys) {
        await api.acceptSshKeys(
          host.id,
          keys.presented.map((k) => k.fingerprint),
        );
        setKeys(await api.sshKeys(host.id));
        setTest(null);
        onChange();
      }
    } catch (e) {
      setError(errText(e));
    } finally {
      setBusy(null);
    }
  }

  return (
    <Modal
      wide
      title={`${host.name} over SSH`}
      onClose={onClose}
      footer={
        <>
          <Button type="button" onClick={() => act("keys")} disabled={busy !== null}>
            <KeyRound className="size-3.5" /> {busy === "keys" ? "Checking..." : "Check host keys"}
          </Button>
          <Button variant="primary" type="button" onClick={() => act("test")} disabled={busy !== null}>
            <Plug className="size-3.5" /> {busy === "test" ? "Connecting..." : "Test connection"}
          </Button>
        </>
      }
    >
      <div className="space-y-5 text-sm">
        {error && <ErrorNote>{error}</ErrorNote>}
        <dl className="grid grid-cols-1 gap-x-4 gap-y-1 sm:grid-cols-[120px_minmax(0,1fr)] sm:gap-y-2 [&>dd]:mb-2 sm:[&>dd]:mb-0">
          <dt className="text-muted">Connects to</dt>
          <dd className="font-mono text-xs break-all">
            {ssh.user}@{ssh.address}:{ssh.port}
            {ssh.jump && <span className="font-sans text-muted"> through the jump host </span>}
            {ssh.jump}
          </dd>
          <dt className="text-muted">Signs in with</dt>
          <dd>
            {ssh.auth === "key" ? "a private key" : "a password"} from its source{ssh.sudo ? ", runs steps with sudo" : ""}
          </dd>
          <dt className="text-muted">Last connection</dt>
          <dd>{ssh.last_error ? <span className="text-rose-700 dark:text-rose-300">{ssh.last_error}</span> : ssh.last_ok ? `worked ${timeAgo(ssh.last_ok)}` : "none yet"}</dd>
          <dt className="text-muted">Pinned keys</dt>
          <dd>
            {ssh.fingerprints.length === 0 ? (
              "None yet: the first connection pins the keys the host presents."
            ) : (
              <>
                {ssh.fingerprints.map((f) => (
                  <span key={f} className="block font-mono text-xs break-all">
                    {f}
                  </span>
                ))}
                <span className="mt-1 block text-xs text-muted">
                  Pinned {ssh.pinned_at ? timeAgo(ssh.pinned_at) : ""} by {ssh.pinned_by ?? "OpSkills"}
                </span>
              </>
            )}
          </dd>
        </dl>
        {ssh.key_changed_at && !keys && (
          <div className="rounded-xl border border-rose-500/40 bg-rose-500/10 px-4 py-3 text-rose-700 dark:text-rose-300">
            The host presented a different key {timeAgo(ssh.key_changed_at)}, so runs on it are refused. That's expected after a rebuild or re-key; otherwise someone may be posing as it. Check its keys to decide.
          </div>
        )}
        {test && (
          <div className={cx("rounded-xl border px-4 py-3", test.ok ? "border-emerald-500/40 bg-emerald-500/10" : "border-rose-500/40 bg-rose-500/10 text-rose-700 dark:text-rose-300")}>
            {test.ok ? (
              <>
                {(test.output ?? []).map((l, i) => (
                  <span key={i} className="block font-mono text-xs">
                    {l}
                  </span>
                ))}
                {test.pinned_now && <span className="mt-1 block text-xs">Pinned its host keys on this first contact.</span>}
              </>
            ) : (
              test.error
            )}
          </div>
        )}
        {keys && (
          <div>
            <p className="font-medium">Keys the host presents now</p>
            <ul className="mt-2 space-y-1.5">
              {keys.presented.map((k) => (
                <li key={k.fingerprint} className="flex flex-wrap items-center gap-2">
                  <Badge tone={k.pinned ? "green" : "amber"} className="min-w-0">
                    {k.pinned ? "Pinned" : "New"}
                  </Badge>
                  <span className="text-xs text-muted">{k.type}</span>
                  <span className="font-mono text-xs break-all">{k.fingerprint}</span>
                </li>
              ))}
            </ul>
            {changed ? (
              <div className="mt-4 rounded-xl border border-amber-500/40 bg-amber-500/10 px-4 py-3">
                <p>Compare these fingerprints with the host's own (on the host: ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub). Accept them only if they match.</p>
                <Button className="mt-3" variant="primary" disabled={busy !== null} onClick={() => act("accept")}>
                  {busy === "accept" ? "Accepting..." : "Accept and pin these keys"}
                </Button>
              </div>
            ) : (
              <p className="mt-3 text-xs text-muted">They match the pinned keys.</p>
            )}
          </div>
        )}
      </div>
    </Modal>
  );
}
