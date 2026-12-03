import { useRef, useState, type FormEvent, type ReactNode } from "react";
import { Download, FileArchive, Upload } from "lucide-react";
import { api, ApiError, useServerUrl, type ArchivePart, type ArchiveReport, type ArchiveTarget } from "../api";
import { ROLE_LABELS, useCan, useIsServerAdmin, useSession } from "../session";
import { CopyButton } from "./CopyButton";
import { Diff, ImportRow, saveFile } from "./RunbookFiles";
import { Button, Card, CardHeader, cx, ErrorNote, Modal } from "./ui";

const field = "h-11 w-full rounded-xl bg-surface-2 px-4 text-sm outline-none focus:ring-2 focus:ring-accent";

/** The most an archive can be. */
const MAX_ARCHIVE_BYTES = 16 * 1024 * 1024;
const MIN_PASSPHRASE = 12;

function plural(n: number, one: string, many: string) {
  return `${n} ${n === 1 ? one : many}`;
}

const tones = {
  good: "border-emerald-500 bg-emerald-500/15 text-emerald-700 dark:border-emerald-400/70 dark:text-emerald-300",
  change: "border-sky-500 bg-sky-500/15 text-sky-700 dark:border-sky-400/70 dark:text-sky-300",
  none: "border-line-strong bg-surface-2 text-muted",
  warn: "border-amber-500 bg-amber-500/15 text-amber-700 dark:border-amber-400/70 dark:text-amber-300",
  bad: "border-rose-500 bg-rose-500/15 text-rose-700 dark:border-rose-400/70 dark:text-rose-300",
};

/** What an import would do with a thing, and what it is called once it has been done. */
const ACTIONS: Record<ArchivePart["action"], { label: string; done: string; tone: string }> = {
  create: { label: "New", done: "Created", tone: tones.good },
  update: { label: "Changes", done: "Updated", tone: tones.change },
  unchanged: { label: "No change", done: "No change", tone: tones.none },
  refuse: { label: "Problem", done: "Problem", tone: tones.bad },
  add: { label: "Add", done: "Added", tone: tones.good },
  change: { label: "Changes", done: "Changed", tone: tones.change },
  skip: { label: "Left out", done: "Left out", tone: tones.warn },
  fill: { label: "Gets its value", done: "Has its value", tone: tones.good },
  missing: { label: "Not here", done: "Not here", tone: tones.warn },
};

/** The actions that change something. */
const CHANGES: ArchivePart["action"][] = ["create", "update", "add", "change", "fill"];

function Pill({ action, done }: { action: ArchivePart["action"]; done: boolean }) {
  const a = ACTIONS[action];
  return <span className={cx("inline-flex min-w-[82px] justify-center rounded-[5px] border px-2 py-0.5 text-xs font-medium whitespace-nowrap", a.tone)}>{done ? a.done : a.label}</span>;
}

/** One thing of an archive: what happens to it, why not, and what is worth knowing. */
function PartRow({ part, done, detail, children }: { part: Pick<ArchivePart, "name" | "action" | "problems" | "notes" | "diff" | "file">; done: boolean; detail?: ReactNode; children?: ReactNode }) {
  return (
    <li className="py-3" data-testid="archive-item" data-action={part.action}>
      <div className="flex flex-wrap items-baseline gap-x-3 gap-y-1">
        <Pill action={part.action} done={done} />
        <span className="text-sm font-medium">{part.name}</span>
        {detail}
        {part.file && part.file !== part.name && <span className="ml-auto text-xs text-muted">{part.file}</span>}
      </div>
      {part.problems.map((p, i) => (
        <p key={i} className="mt-1.5 text-sm text-rose-700 dark:text-rose-300">
          {p}
        </p>
      ))}
      {part.notes.map((n, i) => (
        <p key={i} className="mt-1.5 text-xs text-muted">
          {n}
        </p>
      ))}
      {part.diff && (
        <details className="mt-1.5">
          <summary className="cursor-pointer text-xs font-medium text-accent">{done ? "What changed" : "What changes"}</summary>
          <Diff text={part.diff} />
        </details>
      )}
      {children}
    </li>
  );
}

function Section({ title, count, children }: { title: string; count: number; children: ReactNode }) {
  if (count === 0) return null;
  return (
    <section data-testid="archive-section" data-title={title}>
      <h3 className="text-xs font-semibold tracking-wide text-muted uppercase">
        {title} <span className="font-normal">({count})</span>
      </h3>
      <ul className="mt-1 divide-y divide-line border-y border-line">{children}</ul>
    </section>
  );
}

/** Something given once: an address or a secret, with a button to copy it. */
function ShownOnce({ label, value }: { label: string; value: string }) {
  return (
    <div className="mt-2">
      <p className="text-xs font-medium text-ink-2">{label}</p>
      <div className="mt-1 flex items-center gap-2">
        <code className="scroll-thin min-w-0 flex-1 overflow-x-auto rounded-xl bg-surface-2 px-3 py-2 font-mono text-xs whitespace-nowrap">{value}</code>
        <CopyButton text={value} />
      </div>
    </div>
  );
}

type Chosen = { name: string; bytes: ArrayBuffer };

/**
 * Import a workspace archive: choose it, see what it would do, then apply. Nothing changes
 * before Import is pressed, and then the archive goes in whole or not at all. `into` is
 * the workspace that takes it; without one, the archive makes a new workspace.
 */
export function ArchiveImportDialog({ into, onClose, onImported }: { into?: { slug: string; name: string }; onClose: () => void; onImported: (slug: string) => void }) {
  const session = useSession();
  const base = useServerUrl();
  const [file, setFile] = useState<Chosen | null>(null);
  const [report, setReport] = useState<ArchiveReport | null>(null);
  const [slug, setSlug] = useState("");
  const [name, setName] = useState("");
  const [passphrase, setPassphrase] = useState("");
  const [enableSchedules, setEnableSchedules] = useState(false);
  const [members, setMembers] = useState(true);
  // What the report on screen was made with: anything typed since needs another check.
  const [checked, setChecked] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const input = useRef<HTMLInputElement>(null);

  type Options = { slug: string; name: string; passphrase: string; enableSchedules: boolean; members: boolean };
  const options: Options = { slug, name, passphrase, enableSchedules, members };
  const target = (o: Options): ArchiveTarget => (into ? { into: into.slug } : { slug: o.slug, name: o.name });

  function explain(err: unknown): string {
    // The server's words for this are for scripts; here there is a field to change.
    if (!into && err instanceof ApiError && err.status === 409) return "There is already a workspace with that id. Give the new one another id.";
    return err instanceof Error ? err.message : String(err);
  }

  async function check(chosen: Chosen, o: Options) {
    setBusy(true);
    setError(null);
    try {
      const r = await api.importArchive(target(o), chosen.bytes, { check: true, enableSchedules: o.enableSchedules, members: o.members, passphrase: o.passphrase });
      setReport(r);
      // For a new workspace, the first look fills in what the archive calls it.
      const filled = into ? o : { ...o, slug: o.slug || r.workspace.slug, name: o.name || r.workspace.name };
      if (!into) {
        setSlug(filled.slug);
        setName(filled.name);
      }
      setChecked(JSON.stringify(filled));
    } catch (err) {
      setError(explain(err));
    } finally {
      setBusy(false);
    }
  }

  async function choose(list: FileList | null) {
    const picked = list?.[0];
    if (!picked) return;
    setReport(null);
    setError(null);
    if (picked.size > MAX_ARCHIVE_BYTES) {
      setFile(null);
      setError("This file is larger than an archive can be (16 MB).");
      return;
    }
    const chosen = { name: picked.name, bytes: await picked.arrayBuffer() };
    setFile(chosen);
    // Another archive is another workspace: start from what it says, and without a passphrase.
    const fresh = { ...options, slug: "", name: "", passphrase: "" };
    setSlug("");
    setName("");
    setPassphrase("");
    await check(chosen, fresh);
  }

  async function apply() {
    if (!file) return;
    setBusy(true);
    setError(null);
    try {
      const done = await api.importArchive(target(options), file.bytes, { check: false, enableSchedules, members, passphrase });
      setReport(done);
      onImported(done.workspace.slug);
    } catch (err) {
      setError(explain(err));
    } finally {
      setBusy(false);
    }
  }

  const done = report?.applied === true;
  const stale = report !== null && checked !== JSON.stringify(options);
  const parts = report ? [...report.connections, ...report.inventory_sources, ...report.webhooks, ...report.members, ...report.secrets] : [];
  const changes = report ? parts.filter((p) => CHANGES.includes(p.action)).length + report.runbooks.created + report.runbooks.updated + (report.workspace.action === "create" || report.workspace.action === "update" ? 1 : 0) : 0;
  const waiting = report ? report.secrets.filter((s) => s.needs_value && s.action !== "refuse") : [];
  const canOpen = done && !into && session?.me.admin;

  return (
    <Modal
      title={into ? `Import an archive into ${into.name}` : "New workspace from an archive"}
      wide
      onClose={onClose}
      footer={
        done ? (
          <>
            {canOpen && report && (
              <Button
                type="button"
                onClick={() => {
                  session?.switchTo(report.workspace.slug);
                  onClose();
                }}
              >
                Open {report.workspace.name}
              </Button>
            )}
            <Button variant="primary" onClick={onClose}>
              Done
            </Button>
          </>
        ) : (
          <>
            <Button type="button" onClick={onClose}>
              Cancel
            </Button>
            {stale && file ? (
              <Button variant="primary" disabled={busy} onClick={() => check(file, options)}>
                {busy ? "Checking..." : "Check again"}
              </Button>
            ) : (
              <Button variant="primary" disabled={busy || !report || report.refused > 0 || changes === 0} onClick={apply}>
                <Upload className="size-4" />
                {busy && report ? "Importing..." : into ? "Import" : "Make the workspace"}
              </Button>
            )}
          </>
        )
      }
    >
      <div className="space-y-4" data-testid="archive-dialog">
        {!report && (
          <p className="text-sm text-ink-2">
            Choose a workspace archive (<span className="font-mono">.tar.gz</span>). You first see what it would do; nothing changes until you press {into ? "Import" : "Make the workspace"}, and then the archive goes in
            whole or not at all.
          </p>
        )}
        {!done && (
          <div className="flex flex-wrap items-center gap-3">
            <Button type="button" disabled={busy} onClick={() => input.current?.click()}>
              <FileArchive className="size-4" /> {file ? "Choose another archive" : "Choose an archive"}
            </Button>
            {file && <span className="min-w-0 truncate font-mono text-xs text-muted">{file.name}</span>}
            <input ref={input} type="file" accept=".gz,.tgz,application/gzip,application/x-gzip" className="hidden" data-testid="archive-file" onChange={(e) => choose(e.target.files).finally(() => (e.target.value = ""))} />
          </div>
        )}
        {error && <ErrorNote>{error}</ErrorNote>}
        {busy && !report && <p className="text-sm text-muted">Checking...</p>}

        {!into && file && !done && (
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
            <div>
              <label className="text-sm font-medium" htmlFor="archive-name">
                Name of the new workspace
              </label>
              <input id="archive-name" value={name} maxLength={60} disabled={busy} onChange={(e) => setName(e.target.value)} className={`mt-2 ${field}`} />
            </div>
            <div>
              <label className="text-sm font-medium" htmlFor="archive-slug">
                Id
              </label>
              <input id="archive-slug" value={slug} maxLength={40} disabled={busy} onChange={(e) => setSlug(e.target.value.toLowerCase())} className={`mt-2 font-mono ${field}`} />
            </div>
          </div>
        )}

        {report && (
          <>
            <p role="status" className="text-sm text-ink-2" data-testid="archive-summary">
              {done ? (
                <>
                  <span className="font-semibold text-emerald-600 dark:text-emerald-400">Imported.</span> {report.workspace.name} has what the archive brought.
                </>
              ) : (
                <>
                  An archive of <span className="font-semibold text-ink">{report.archive.name || report.archive.workspace || "a workspace"}</span>
                  {report.archive.exported_at && <>, made {report.archive.exported_at.slice(0, 10)}</>}
                  {report.archive.version && <> by OpSkills {report.archive.version}</>}.{" "}
                  {report.refused > 0 ? (
                    <span className="font-semibold text-rose-700 dark:text-rose-300">{plural(report.refused, "thing in it has a problem", "things in it have problems")}.</span>
                  ) : changes === 0 ? (
                    "Everything in it is already here as it has it."
                  ) : (
                    <>It would change {plural(changes, "thing", "things")}.</>
                  )}
                </>
              )}
            </p>

            {report.archive.secret_values && !done && (
              <div className="rounded-xl bg-surface-2 px-4 py-3">
                <label className="text-sm font-medium" htmlFor="archive-passphrase">
                  Passphrase
                </label>
                <input id="archive-passphrase" type="password" autoComplete="off" value={passphrase} disabled={busy} onChange={(e) => setPassphrase(e.target.value)} className="mt-2 h-11 w-full rounded-xl bg-surface px-4 text-sm outline-none focus:ring-2 focus:ring-accent" />
                <p className="mt-1.5 text-xs text-muted">
                  {report.archive.secret_values_opened
                    ? "The passphrase opened the vault's values: secrets that aren't here yet arrive with them."
                    : "This archive carries its vault's values, encrypted. Enter its passphrase to bring them. Left empty, only the names come, and each waits for a value."}
                </p>
              </div>
            )}

            <div className="scroll-thin max-h-[44vh] space-y-4 overflow-y-auto pr-1">
              <Section title="Workspace" count={1}>
                <PartRow part={{ ...report.workspace, file: undefined }} done={done} detail={<span className="font-mono text-xs text-muted">{report.workspace.slug}</span>} />
              </Section>
              <Section title="Runbooks" count={report.runbooks.runbooks.length}>
                {report.runbooks.runbooks.map((item, i) => (
                  <ImportRow key={i} item={item} done={done} />
                ))}
              </Section>
              <Section title="Plugin connections" count={report.connections.length}>
                {report.connections.map((p, i) => (
                  <PartRow key={i} part={p} done={done} />
                ))}
              </Section>
              <Section title="Inventory sources" count={report.inventory_sources.length}>
                {report.inventory_sources.map((p, i) => (
                  <PartRow key={i} part={p} done={done} />
                ))}
              </Section>
              <Section title="Inbound webhooks" count={report.webhooks.length}>
                {report.webhooks.map((p, i) => (
                  <PartRow key={i} part={p} done={done} detail={p.runbook && <span className="text-xs text-muted">starts {p.runbook}</span>}>
                    {p.token && <ShownOnce label="Its address, shown only now" value={`${base}/api/v1/hooks/${p.token}`} />}
                    {p.signing_secret && <ShownOnce label="Its signing secret, shown only now" value={p.signing_secret} />}
                  </PartRow>
                ))}
              </Section>
              <Section title="Members" count={report.members.length}>
                {report.members.map((p, i) => (
                  <PartRow key={i} part={p} done={done} detail={p.role && <span className="text-xs text-muted">{ROLE_LABELS[p.role]}</span>} />
                ))}
              </Section>
              <Section title="Vault" count={report.secrets.length}>
                {report.secrets.map((p, i) => (
                  <PartRow
                    key={i}
                    part={{ ...p, notes: p.action === "create" ? [] : p.notes }}
                    done={done}
                    detail={p.needs_value && p.action !== "refuse" && <span className={cx("rounded-[5px] border px-1.5 py-px text-[11px] font-medium whitespace-nowrap", tones.warn)}>Needs a value</span>}
                  />
                ))}
              </Section>
              <Section title="Shared secrets this server doesn't have for it" count={report.shared_secrets.length}>
                {report.shared_secrets.map((p, i) => (
                  <PartRow key={i} part={p} done={done} />
                ))}
              </Section>
            </div>

            {done && waiting.length > 0 && (
              <p role="note" className="rounded-xl border border-amber-500/60 bg-amber-500/10 px-4 py-3 text-sm text-ink-2">
                <b>{plural(waiting.length, "secret needs a value", "secrets need a value")}.</b> Give {waiting.length === 1 ? "it one" : "them theirs"} in the{" "}
                <a href="#/vault" className="font-medium text-accent" onClick={onClose}>
                  Vault
                </a>
                : until then, whatever uses {waiting.length === 1 ? "it" : "them"} fails, saying so.
              </p>
            )}
            {!done && report.refused > 0 && <p className="text-sm text-ink-2">Fix what is wrong in the archive and choose it again. Nothing is imported while anything in it has a problem.</p>}
            {!done && (
              <div className="space-y-2">
                {report.runbooks.created > 0 && (
                  <label className="flex items-start gap-2 text-sm">
                    <input type="checkbox" checked={enableSchedules} disabled={busy} onChange={(e) => (setEnableSchedules(e.target.checked), file && check(file, { ...options, enableSchedules: e.target.checked }))} className="mt-0.5 size-4 accent-[var(--color-accent)]" />
                    <span>
                      Switch on the schedules of new runbooks
                      <span className="block text-xs text-muted">Left unticked, a new runbook's schedules arrive switched off, so nothing starts by itself here before you have looked at it.</span>
                    </span>
                  </label>
                )}
                {report.members.length > 0 && (
                  <label className="flex items-start gap-2 text-sm">
                    <input type="checkbox" checked={members} disabled={busy} onChange={(e) => (setMembers(e.target.checked), file && check(file, { ...options, members: e.target.checked }))} className="mt-0.5 size-4 accent-[var(--color-accent)]" />
                    <span>
                      Bring the archive's members
                      <span className="block text-xs text-muted">People who have an account on this server get the role the archive gives them. Nobody is removed. Unticked, members stay as they are.</span>
                    </span>
                  </label>
                )}
              </div>
            )}
          </>
        )}
      </div>
    </Modal>
  );
}

/**
 * The workspace as one file, for its Admins: download it, or take one in. A server admin
 * can put the vault's values in it, encrypted with a passphrase.
 */
export function ArchiveCard({ onImported }: { onImported?: () => void }) {
  const session = useSession();
  const admin = useCan("admin");
  const serverAdmin = useIsServerAdmin();
  const [withValues, setWithValues] = useState(false);
  const [passphrase, setPassphrase] = useState("");
  const [again, setAgain] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [saved, setSaved] = useState<string | null>(null);
  const [importing, setImporting] = useState(false);
  if (!admin || !session) return null;
  const ws = session.workspace;
  const mismatch = withValues && again !== "" && again !== passphrase;
  const ready = !withValues || (passphrase.length >= MIN_PASSPHRASE && passphrase === again);

  async function download(e: FormEvent) {
    e.preventDefault();
    setBusy(true);
    setError(null);
    setSaved(null);
    try {
      const { name, blob } = await api.exportWorkspace(ws.slug, withValues ? passphrase : undefined);
      saveFile(name, blob);
      setSaved(withValues ? `${name} holds the vault's values. Keep the file and its passphrase apart; without the passphrase the values can't be read, by anyone.` : `${name} is in your downloads.`);
      setPassphrase("");
      setAgain("");
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <Card className="mb-4" data-testid="archive-card">
      <CardHeader
        title="Workspace archive"
        hint={`${ws.name} as one file: its settings, runbooks, inventory sources, inbound webhooks, members and the names in its vault. Take it to another server, or start a new workspace from it.`}
      />
      <form onSubmit={download} className="space-y-4 px-6 pb-6 sm:px-8">
        <p className="text-sm text-muted">Hosts and run history stay behind. Secrets go by name only{serverAdmin ? ", unless you include their values." : ": a server admin can make an archive that holds their values too."}</p>
        {serverAdmin && (
          <label className="flex items-start gap-2 text-sm">
            <input type="checkbox" checked={withValues} disabled={busy} onChange={(e) => (setWithValues(e.target.checked), setSaved(null))} className="mt-0.5 size-4 accent-[var(--color-accent)]" />
            <span>
              Include the vault's values, encrypted with a passphrase
              <span className="block text-xs text-muted">Whoever has the file and the passphrase can read every secret of this workspace. Making such an archive is written to the audit log.</span>
            </span>
          </label>
        )}
        {withValues && (
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
            <div>
              <label className="text-sm font-medium" htmlFor="export-passphrase">
                Passphrase
              </label>
              <input id="export-passphrase" type="password" autoComplete="new-password" value={passphrase} disabled={busy} onChange={(e) => setPassphrase(e.target.value)} className={`mt-2 ${field}`} />
              <p className="mt-1.5 text-xs text-muted">At least {MIN_PASSPHRASE} characters. It isn't kept anywhere: lose it, and the values in the file are lost.</p>
            </div>
            <div>
              <label className="text-sm font-medium" htmlFor="export-passphrase-again">
                Once more
              </label>
              <input id="export-passphrase-again" type="password" autoComplete="new-password" value={again} disabled={busy} onChange={(e) => setAgain(e.target.value)} className={`mt-2 ${field}`} />
              {mismatch && <p className="mt-1.5 text-xs text-rose-700 dark:text-rose-300">The two don't match.</p>}
            </div>
          </div>
        )}
        {error && <ErrorNote>{error}</ErrorNote>}
        {saved && (
          <p role="status" className="text-sm text-emerald-600 dark:text-emerald-400">
            {saved}
          </p>
        )}
        <div className="flex flex-wrap gap-3">
          <Button type="submit" disabled={busy || !ready}>
            <Download className="size-4" /> {busy ? "Making the archive..." : "Download the archive"}
          </Button>
          <Button type="button" disabled={busy} onClick={() => setImporting(true)}>
            <Upload className="size-4" /> Import an archive
          </Button>
        </div>
      </form>
      {importing && (
        <ArchiveImportDialog
          into={{ slug: ws.slug, name: ws.name }}
          onClose={() => setImporting(false)}
          onImported={() => {
            session.reload();
            onImported?.();
          }}
        />
      )}
    </Card>
  );
}
