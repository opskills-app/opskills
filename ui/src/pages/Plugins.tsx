import { useRef, useState } from "react";
import { Download, ExternalLink, PackageCheck, RefreshCw, Trash2, Upload } from "lucide-react";
import { api, useData, type CatalogPlugin, type InstalledPlugin } from "../api";
import { timeAgo } from "../format";
import { Badge, Button, Card, CardHeader, ErrorNote, Modal } from "../components/ui";

const errText = (e: unknown) => (e instanceof Error ? e.message : String(e));

const originLabel: Record<InstalledPlugin["origin"], { text: string; tone: "green" | "amber" | "gray"; title: string }> = {
  official: { text: "Official", tone: "green", title: "From the signed official catalog" },
  custom: { text: "Custom", tone: "amber", title: "Uploaded by a server admin; not in the official catalog" },
  folder: { text: "Folder", tone: "gray", title: "Found in the plugins folder from the server's config; managed by hand" },
};

/** Settings > Plugins, for server admins: installed plugins, the official catalog, uploads. */
export function PluginsCard() {
  const data = useData(() => api.plugins(), []);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [customFile, setCustomFile] = useState<File | null>(null);
  const fileInput = useRef<HTMLInputElement>(null);
  const d = data.data;
  const installed = d?.installed ?? [];
  const available = (d?.catalog ?? []).filter((c) => !installed.some((i) => i.name === c.name));

  async function act(key: string, work: () => Promise<string | void>) {
    setBusy(key);
    setError(null);
    setNotice(null);
    try {
      const msg = await work();
      if (msg) setNotice(msg);
      data.reload();
    } catch (e) {
      setError(errText(e));
    } finally {
      setBusy(null);
    }
  }

  const install = (c: CatalogPlugin | InstalledPlugin, verb: string) =>
    act(`install:${c.name}`, async () => {
      const r = await api.installPlugin(c.name);
      return `${verb} ${r.title} ${r.version}.`;
    });

  const remove = (p: InstalledPlugin) => {
    if (!window.confirm(`Remove ${p.title}? Sources can't use it until it's installed again.`)) return;
    void act(`remove:${p.name}`, async () => {
      await api.removePlugin(p.name);
      return `Removed ${p.title}.`;
    });
  };

  async function upload(file: File, custom: boolean) {
    setCustomFile(null);
    await act("upload", async () => {
      try {
        const r = await api.uploadPlugin(file, custom);
        return `Installed ${r.title} ${r.version} (${r.origin}).`;
      } catch (e) {
        if (!custom && errText(e).includes("custom plugin")) {
          setCustomFile(file);
          return;
        }
        throw e;
      }
    });
    if (fileInput.current) fileInput.current.value = "";
  }

  return (
    <Card className="mb-4">
      <CardHeader
        title="Plugins"
        hint="Programs that add to OpSkills: inventory sources, like one for a cloud provider, steps for runbooks, like Ansible, and notifications. Only server admins install them; workspace Admins then use them in inventory sources, and Editors in runbook steps and notifications."
        action={
          <span className="flex gap-2">
            <Button onClick={() => fileInput.current?.click()} disabled={busy !== null} title="Install a plugin file (.tar.gz), for servers without internet access or your own plugins">
              <Upload className="size-4" /> Upload
            </Button>
            <Button onClick={() => act("refresh", async () => void (await api.plugins(true)))} disabled={busy !== null} aria-label="Check the catalog again" title="Check the catalog again">
              <RefreshCw className={busy === "refresh" ? "size-4 animate-spin" : "size-4"} />
            </Button>
          </span>
        }
      />
      <input
        ref={fileInput}
        type="file"
        accept=".tar.gz,.tgz,application/gzip"
        className="hidden"
        onChange={(e) => {
          const f = e.target.files?.[0];
          if (f) void upload(f, false);
        }}
      />
      <div className="space-y-5 px-6 pb-6 sm:px-8">
        {error && <ErrorNote>{error}</ErrorNote>}
        {notice && <p className="rounded-xl border border-emerald-500/40 bg-emerald-500/10 px-4 py-3 text-sm text-emerald-800 dark:text-emerald-200">{notice}</p>}
        {data.error && <ErrorNote>{data.error}</ErrorNote>}

        <div>
          <p className="text-sm font-medium">Installed</p>
          {installed.length === 0 ? (
            <p className="mt-2 rounded-2xl border border-dashed border-line-strong px-4 py-5 text-center text-sm text-muted">{d ? "No plugins installed yet." : "Loading..."}</p>
          ) : (
            <ul className="mt-2 divide-y divide-line">
              {installed.map((p) => {
                const o = originLabel[p.origin];
                return (
                  <li key={p.name} className="grid grid-cols-[auto_minmax(0,1fr)] items-start gap-x-4 gap-y-2 py-4 text-sm sm:grid-cols-[auto_minmax(0,1fr)_auto]">
                    <span className="flex size-9 items-center justify-center rounded-full bg-accent-soft text-accent">
                      <PackageCheck className="size-4" />
                    </span>
                    <span className="min-w-0">
                      <span className="flex flex-wrap items-center gap-2">
                        <span className="font-medium">{p.title}</span>
                        <span className="text-xs text-muted">
                          {p.name} {p.version}
                        </span>
                        <Badge tone={o.tone} className="min-w-0 px-2 py-0 text-[11px]">
                          <span title={o.title}>{o.text}</span>
                        </Badge>
                      </span>
                      <span className="mt-0.5 block text-xs text-muted">
                        {p.description}
                        {p.installed_at ? ` Installed ${timeAgo(p.installed_at)} by ${p.installed_by}.` : ""}
                      </span>
                      {(p.provides ?? []).length > 1 && (
                        <span className="mt-0.5 block text-xs text-muted">
                          Provides {(p.provides ?? []).map((i) => `${i.title} (${i.type === "step" ? "step" : i.type === "notification" ? "notification" : "inventory source"})`).join(", ")}
                        </span>
                      )}
                      <span className="mt-0.5 block text-xs text-muted">{p.used_by.length ? `Used by ${p.used_by.map((u) => `${u.runbook ? `the runbook ${u.runbook}` : u.source} (${u.workspace})`).join(", ")}` : "Not used yet"}</span>
                      {(p.connections ?? []).length > 0 && <span className="mt-0.5 block text-xs text-muted">Connections: {(p.connections ?? []).join(", ")}</span>}
                    </span>
                    <span className="col-span-2 flex items-center justify-end gap-1 sm:col-span-1">
                      {p.update && (
                        <Button size="sm" variant="primary" disabled={busy !== null} onClick={() => install(p, "Updated to")}>
                          {busy === `install:${p.name}` ? "Updating..." : `Update to ${p.update}`}
                        </Button>
                      )}
                      {p.homepage && (
                        <a href={p.homepage} target="_blank" rel="noreferrer" className="inline-flex size-8 items-center justify-center rounded-lg text-muted hover:text-ink" aria-label={`About ${p.title}`} title="About this plugin">
                          <ExternalLink className="size-3.5" />
                        </a>
                      )}
                      {p.origin !== "folder" && (
                        <Button size="sm" variant="ghost" disabled={busy !== null} onClick={() => remove(p)} aria-label={`Remove ${p.title}`} title="Remove" className="hover:text-rose-600">
                          <Trash2 className="size-3.5" />
                        </Button>
                      )}
                    </span>
                  </li>
                );
              })}
            </ul>
          )}
        </div>

        <div>
          <p className="text-sm font-medium">Official plugins</p>
          {d?.catalog_error ? (
            <p className="mt-2 text-sm text-rose-700 dark:text-rose-300">
              Couldn't read the catalog: {d.catalog_error} You can still upload a plugin file.
            </p>
          ) : !d ? (
            <p className="mt-2 text-sm text-muted">Loading...</p>
          ) : available.length === 0 ? (
            <p className="mt-2 text-sm text-muted">Every official plugin is installed.</p>
          ) : (
            <ul className="mt-2 divide-y divide-line">
              {available.map((c) => (
                <li key={c.name} className="grid grid-cols-[minmax(0,1fr)_auto] items-start gap-x-4 gap-y-2 py-4 text-sm">
                  <span className="min-w-0">
                    <span className="flex flex-wrap items-center gap-2">
                      <span className="font-medium">{c.title}</span>
                      <span className="text-xs text-muted">
                        {c.name} {c.version ?? c.newest?.version} · {c.license}
                      </span>
                    </span>
                    <span className="mt-0.5 block text-xs text-muted">{c.description}</span>
                    {!c.version && c.newest && <span className="mt-0.5 block text-xs text-amber-700 dark:text-amber-300">Needs OpSkills {c.newest.min_opskills} or a build for {d.platform}.</span>}
                  </span>
                  <Button size="sm" disabled={busy !== null || !c.version} onClick={() => install(c, "Installed")}>
                    <Download className="size-3.5" /> {busy === `install:${c.name}` ? "Installing..." : "Install"}
                  </Button>
                </li>
              ))}
            </ul>
          )}
          <p className="mt-2 text-xs text-muted">The catalog is signed; OpSkills checks the signature and each download's checksum before installing.</p>
        </div>
      </div>
      {customFile && (
        <Modal
          title="Install a custom plugin?"
          onClose={() => setCustomFile(null)}
          footer={
            <>
              <Button type="button" onClick={() => setCustomFile(null)}>
                Cancel
              </Button>
              <Button variant="primary" type="button" onClick={() => upload(customFile, true)}>
                Install it
              </Button>
            </>
          }
        >
          <p className="text-sm">
            <span className="font-medium">{customFile.name}</span> isn't an official plugin (or the catalog couldn't be checked). It will run on this server with the settings and secrets its sources give it. Install it only if you trust where it came from.
          </p>
        </Modal>
      )}
    </Card>
  );
}
