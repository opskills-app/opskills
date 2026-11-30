import { useEffect, useState, type FormEvent } from "react";
import { Check, GitBranch, RefreshCcw, Unplug } from "lucide-react";
import { api, GIT_CHANGED_EVENT, useData, useServerUrl, type GitAuth, type GitChanges, type GitCommit, type GitPending, type GitStatus, type GitSync } from "../api";
import { timeAgo } from "../format";
import { useCan, useSession } from "../session";
import { CopyButton } from "./CopyButton";
import { ImportRow } from "./RunbookFiles";
import { Button, Card, CardHeader, ErrorNote, Modal } from "./ui";

const field = "h-11 w-full rounded-xl bg-surface-2 px-4 text-sm outline-none focus:ring-2 focus:ring-accent";

function plural(n: number, one: string, many: string) {
  return `${n} ${n === 1 ? one : many}`;
}

/** "1 new, 2 changed, 1 removed, 1 with a problem" */
function pendingText(p: GitPending): string {
  return [p.created && `${p.created} new`, p.updated && `${p.updated} changed`, p.removed && `${p.removed} removed`, p.refused && `${p.refused} with a problem`].filter(Boolean).join(", ");
}

function hasPending(p: GitPending) {
  return p.created + p.updated + p.removed + p.refused > 0;
}

/** A commit as people quote it: its short id, its first line and who wrote it. */
function Commit({ c }: { c: GitCommit }) {
  return (
    <span>
      <code className="rounded bg-surface-2 px-1.5 py-0.5 font-mono text-xs">{c.sha.slice(0, 10)}</code> {c.subject} <span className="text-muted">by {c.author}</span>
    </span>
  );
}

/** "main of https://git.acme.example/ops/runbooks.git, folder runbooks" */
function where(s: GitSync): string {
  return `${s.branch} of ${s.repository}${s.folder ? `, folder ${s.folder}` : ""}`;
}

function useGit(pollMs: number) {
  const slug = useSession()?.workspace.slug ?? "default";
  const status = useData(() => api.gitStatus(slug), [slug], pollMs);
  useEffect(() => {
    window.addEventListener(GIT_CHANGED_EVENT, status.reload);
    return () => window.removeEventListener(GIT_CHANGED_EVENT, status.reload);
  }, [status.reload]);
  return { slug, status };
}

const changed = () => window.dispatchEvent(new Event(GIT_CHANGED_EVENT));

/** What the fetched commit would change, to look at and then apply. */
function ChangesDialog({ slug, onClose, onApplied }: { slug: string; onClose: () => void; onApplied: () => void }) {
  const [changes, setChanges] = useState<GitChanges | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [done, setDone] = useState(false);

  const load = () => {
    setError(null);
    api.gitChanges(slug).then(setChanges, (err) => setError(err instanceof Error ? err.message : String(err)));
  };
  useEffect(load, [slug]);

  async function apply() {
    if (!changes) return;
    setBusy(true);
    setError(null);
    try {
      setChanges(await api.gitApply(slug, changes.commit.sha));
      setDone(true);
      changed();
      onApplied();
    } catch (err) {
      // The repository may have moved on: show what it has now.
      setError(err instanceof Error ? err.message : String(err));
      api.gitChanges(slug).then(setChanges, () => {});
    } finally {
      setBusy(false);
    }
  }

  const r = changes?.report;
  const todo = r ? r.created + r.updated + r.removed : 0;
  return (
    <Modal
      title="Changes from Git"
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
            <Button variant="primary" disabled={busy || !r || r.refused > 0 || todo === 0} onClick={apply}>
              <Check className="size-4" />
              {busy ? "Applying..." : todo > 0 ? `Apply ${plural(todo, "change", "changes")}` : "Apply"}
            </Button>
          </>
        )
      }
    >
      <div className="space-y-4" data-testid="git-changes">
        {error && <ErrorNote>{error}</ErrorNote>}
        {!changes && !error && <p className="text-sm text-muted">Reading the repository...</p>}
        {changes && r && (
          <>
            <p className="text-sm text-ink-2">
              {done ? <span className="font-semibold text-emerald-600 dark:text-emerald-400">Applied.</span> : <span className="font-semibold text-ink">At commit</span>} <Commit c={changes.commit} />
            </p>
            <p role="status" className="text-sm text-ink-2" data-testid="git-summary">
              {done ? (
                <>
                  {r.created} created, {r.updated} updated, {r.removed} removed, {r.unchanged} unchanged.
                </>
              ) : (
                <>
                  <span className="font-semibold text-ink">Applying it would:</span> create {r.created}, update {r.updated}, remove {r.removed}, leave {r.unchanged} as {r.unchanged === 1 ? "it is" : "they are"}
                  {r.refused > 0 && (
                    <>
                      , and <span className="font-semibold text-rose-700 dark:text-rose-300">{plural(r.refused, "has a problem", "have problems")}</span>
                    </>
                  )}
                  .
                </>
              )}
            </p>
            {r.runbooks.length > 0 && (
              <ul className="scroll-thin max-h-[46vh] divide-y divide-line overflow-y-auto border-y border-line pr-1">
                {r.runbooks.map((item, i) => (
                  <ImportRow key={i} item={item} done={done} />
                ))}
              </ul>
            )}
            {!done && r.refused > 0 && <p className="text-sm text-ink-2">Fix what is wrong in the repository. Nothing is applied while a file has a problem: either every runbook goes in or none does.</p>}
            {!done && r.refused === 0 && todo === 0 && <p className="text-sm text-ink-2">The workspace already has everything as the repository has it.</p>}
            {changes.other_files > 0 && <p className="text-xs text-muted">{plural(changes.other_files, "other YAML file", "other YAML files")} in the folder {changes.other_files === 1 ? "isn't a runbook file and is" : "aren't runbook files and are"} left alone.</p>}
          </>
        )}
      </div>
    </Modal>
  );
}

/** Where the sync stands, in a sentence or two. */
function Standing({ status }: { status: GitStatus }) {
  const s = status.state;
  return (
    <div className="space-y-1 text-sm text-ink-2" data-testid="git-standing">
      {s.error && <p className="text-rose-700 dark:text-rose-300">{s.error}</p>}
      {hasPending(s.pending) && s.commit && (
        <p>
          <span className="font-semibold text-ink">The repository has changes that are not applied yet:</span> {pendingText(s.pending)}. Its newest commit is <Commit c={s.commit} />.
        </p>
      )}
      {!hasPending(s.pending) && s.applied && (
        <p>
          <span className="font-medium text-emerald-600 dark:text-emerald-400">Up to date</span> with <Commit c={s.applied} />
          {s.applied_by && s.applied_at ? `, applied ${timeAgo(s.applied_at)} by ${s.applied_by}.` : "."}
        </p>
      )}
      {!s.commit && !s.error && <p className="text-muted">Not fetched yet.</p>}
    </div>
  );
}

/** On the Runbooks page: where the runbooks come from, and changes waiting to be applied. */
export function GitBanner({ onApplied }: { onApplied: () => void }) {
  const { slug, status } = useGit(30_000);
  const canEdit = useCan("editor");
  const [reviewing, setReviewing] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const d = status.data;
  if (!d?.settings) return null;
  const waiting = hasPending(d.state.pending);

  async function fetchNow() {
    setBusy(true);
    setError(null);
    try {
      await api.gitFetch(slug);
      changed();
      onApplied();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <div data-testid="git-banner" className={`flex flex-wrap items-start gap-4 rounded-2xl border px-5 py-4 text-sm ${waiting || d.state.error ? "border-amber-500/40 bg-amber-500/10" : "border-line bg-surface"}`}>
      {reviewing && <ChangesDialog slug={slug} onClose={() => setReviewing(false)} onApplied={onApplied} />}
      <GitBranch className="mt-0.5 size-5 shrink-0 text-accent" aria-hidden="true" />
      <div className="min-w-0 flex-1 space-y-1">
        <p className="text-ink-2">
          <span className="font-semibold text-ink">Runbooks marked Git come from a repository:</span> <span className="[overflow-wrap:anywhere]">{where(d.settings)}</span>. Change them there; they are read-only here.
        </p>
        <Standing status={d} />
        {error && <p className="text-rose-700 dark:text-rose-300">{error}</p>}
      </div>
      {canEdit && (
        <div className="flex flex-wrap gap-2">
          <Button size="sm" disabled={busy} onClick={fetchNow}>
            <RefreshCcw className="size-3.5" /> {busy ? "Fetching..." : "Fetch now"}
          </Button>
          {waiting && (
            <Button size="sm" variant="primary" onClick={() => setReviewing(true)}>
              Review changes
            </Button>
          )}
        </div>
      )}
    </div>
  );
}

const blank: GitSync = { repository: "", branch: "main", folder: "", auth: { type: "none" }, automatic: false, enable_schedules: false, removed: "turn_off" };

/** The settings form: where the repository is, how to sign in, and what to do with it. */
function SettingsForm({ slug, start, onSaved, onCancel }: { slug: string; start: GitSync; onSaved: () => void; onCancel: () => void }) {
  const [v, setV] = useState<GitSync>(start);
  const secrets = useData(() => api.secrets(), [slug]);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const set = (patch: Partial<GitSync>) => setV((s) => ({ ...s, ...patch }));
  const names = (secrets.data ?? []).map((s) => s.name);
  const secret = v.auth.type === "none" ? "" : v.auth.secret;
  const overSsh = /^(ssh:\/\/|[^/:]+@[^/:]+:)/.test(v.repository.trim());

  function setAuth(type: GitAuth["type"], name = secret) {
    set({ auth: type === "none" ? { type } : type === "token" ? { type, username: v.auth.type === "token" ? v.auth.username : "git", secret: name } : { type, secret: name } });
  }

  async function save(e: FormEvent) {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      await api.saveGit(slug, v);
      changed();
      onSaved();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <form onSubmit={save} className="space-y-4" data-testid="git-form">
      <div>
        <label className="text-sm font-medium" htmlFor="git-repository">
          Repository
        </label>
        <input id="git-repository" required value={v.repository} onChange={(e) => set({ repository: e.target.value })} placeholder="https://git.acme.example/ops/runbooks.git" spellCheck={false} className={`mt-2 font-mono ${field}`} />
        <p className="mt-1.5 text-xs text-muted">
          Over HTTPS, or over SSH as <span className="font-mono">git@git.acme.example:ops/runbooks.git</span>.
        </p>
      </div>
      <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
        <div>
          <label className="text-sm font-medium" htmlFor="git-branch">
            Branch
          </label>
          <input id="git-branch" required value={v.branch} onChange={(e) => set({ branch: e.target.value })} spellCheck={false} className={`mt-2 font-mono ${field}`} />
        </div>
        <div>
          <label className="text-sm font-medium" htmlFor="git-folder">
            Folder
          </label>
          <input id="git-folder" value={v.folder} onChange={(e) => set({ folder: e.target.value })} placeholder="The whole repository" spellCheck={false} className={`mt-2 font-mono ${field}`} />
        </div>
      </div>
      <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
        <div>
          <label className="text-sm font-medium" htmlFor="git-auth">
            Sign in with
          </label>
          <select id="git-auth" value={v.auth.type} onChange={(e) => setAuth(e.target.value as GitAuth["type"])} className={`mt-2 ${field}`}>
            <option value="none">Nothing: anyone can read it</option>
            <option value="token">A token, over HTTPS</option>
            <option value="ssh_key">An SSH key (a deploy key)</option>
          </select>
        </div>
        {v.auth.type !== "none" && (
          <div>
            <label className="text-sm font-medium" htmlFor="git-secret">
              {v.auth.type === "token" ? "Token, from the vault" : "Private key, from the vault"}
            </label>
            <select id="git-secret" required value={secret} onChange={(e) => setAuth(v.auth.type, e.target.value)} className={`mt-2 ${field}`}>
              <option value="">Choose a secret</option>
              {[...new Set([...names, ...(secret ? [secret] : [])])].map((n) => (
                <option key={n} value={n}>
                  {n}
                </option>
              ))}
            </select>
          </div>
        )}
      </div>
      {v.auth.type === "token" && (
        <div>
          <label className="text-sm font-medium" htmlFor="git-username">
            User name for the token
          </label>
          <input id="git-username" required value={v.auth.username} onChange={(e) => set({ auth: { ...(v.auth as { type: "token"; username: string; secret: string }), username: e.target.value } })} spellCheck={false} className={`mt-2 sm:max-w-xs ${field}`} />
          <p className="mt-1.5 text-xs text-muted">Many Git hosts take any name with a token; some want the token's own name.</p>
        </div>
      )}
      {overSsh && v.auth.type === "ssh_key" && <p className="text-xs text-muted">On saving, OpSkills reads the server's SSH host keys and from then on accepts only those. Compare the fingerprints shown afterwards with your Git host's.</p>}
      <fieldset>
        <legend className="text-sm font-medium">When the repository changes</legend>
        <label className="mt-2 flex items-start gap-2 text-sm">
          <input type="radio" name="git-apply" checked={!v.automatic} onChange={() => set({ automatic: false })} className="mt-1 size-4 accent-[var(--color-accent)]" />
          <span>
            A person looks at the changes and applies them
            <span className="block text-xs text-muted">Recommended. Nothing a push brings runs before someone here has seen it.</span>
          </span>
        </label>
        <label className="mt-2 flex items-start gap-2 text-sm">
          <input type="radio" name="git-apply" checked={v.automatic} onChange={() => set({ automatic: true })} className="mt-1 size-4 accent-[var(--color-accent)]" />
          <span>
            Apply by itself
            <span className="block text-xs text-muted">As soon as it is fetched. A push to the branch then changes what runs here, with no one in between.</span>
          </span>
        </label>
      </fieldset>
      <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
        <div>
          <label className="text-sm font-medium" htmlFor="git-removed">
            When a file is removed
          </label>
          <select id="git-removed" value={v.removed} onChange={(e) => set({ removed: e.target.value as GitSync["removed"] })} className={`mt-2 ${field}`}>
            <option value="turn_off">Turn its runbook off, and keep it</option>
            <option value="delete">Delete its runbook</option>
          </select>
        </div>
        <label className="flex items-start gap-2 self-end pb-2 text-sm">
          <input type="checkbox" checked={v.enable_schedules} onChange={(e) => set({ enable_schedules: e.target.checked })} className="mt-0.5 size-4 accent-[var(--color-accent)]" />
          <span>
            Run the schedules the files have
            <span className="block text-xs text-muted">Unticked, runbooks from Git have their schedules held off in this workspace, whatever their files say: for a workspace that follows a repository but must not run by itself.</span>
          </span>
        </label>
      </div>
      <p role="note" className="rounded-xl border border-amber-500/40 bg-amber-500/10 px-4 py-3 text-xs text-ink-2">
        <b>Whoever can push to this branch can run commands as root on this workspace's hosts,</b> the same as an Editor here. Protect the branch on your Git host, and require reviews there.
      </p>
      {error && <ErrorNote>{error}</ErrorNote>}
      <div className="flex flex-wrap gap-2">
        <Button variant="primary" type="submit" disabled={busy}>
          {busy ? "Saving and fetching..." : "Save and fetch"}
        </Button>
        <Button type="button" onClick={onCancel}>
          Cancel
        </Button>
      </div>
    </form>
  );
}

/** Settings: connect the workspace to a Git repository. For the workspace's Admins. */
export function GitCard() {
  const admin = useCan("admin");
  const { slug, status } = useGit(15_000);
  const base = useServerUrl();
  const [editing, setEditing] = useState(false);
  const [hookUrl, setHookUrl] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  if (!admin || !status.data) return null;
  const d = status.data;
  const s = d.settings;

  async function act(what: () => Promise<unknown>) {
    setBusy(true);
    setError(null);
    try {
      await what();
      await status.reload();
      changed();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  const signIn = !s ? "" : s.auth.type === "none" ? "Nothing" : s.auth.type === "token" ? `The token ${s.auth.secret}, as ${s.auth.username}` : `The SSH key ${s.auth.secret}`;
  return (
    <Card className="mb-4" data-testid="git-card">
      <CardHeader title="Git" hint="Take this workspace's runbooks from a Git repository: changed and reviewed there, read-only here." />
      <div className="space-y-4 px-6 pb-6 sm:px-8">
        {editing ? (
          <SettingsForm
            slug={slug}
            start={s ?? blank}
            onSaved={() => {
              setEditing(false);
              status.reload();
            }}
            onCancel={() => setEditing(false)}
          />
        ) : !s ? (
          <>
            <p className="text-sm text-ink-2">
              Not connected. Runbooks are made and changed here. Connect a repository of <a className="font-medium text-accent hover:underline" href="https://github.com/opskills-app/opskills/blob/main/docs/runbook-files.md">runbook files</a>, and OpSkills
              fetches it every {Math.round(d.interval_seconds / 60)} minutes and shows what a commit would change before anything is applied.
            </p>
            <Button onClick={() => setEditing(true)}>
              <GitBranch className="size-4" /> Connect a repository
            </Button>
          </>
        ) : (
          <>
            <dl className="grid grid-cols-1 gap-x-8 gap-y-2 text-sm sm:grid-cols-[auto_1fr]">
              <dt className="text-muted">Repository</dt>
              <dd className="min-w-0 font-mono text-xs leading-5 break-all">{s.repository}</dd>
              <dt className="text-muted">Branch, folder</dt>
              <dd className="font-mono text-xs leading-5">
                {s.branch}
                {s.folder ? `, ${s.folder}` : ", the whole repository"}
              </dd>
              <dt className="text-muted">Signs in with</dt>
              <dd>{signIn}</dd>
              <dt className="text-muted">Changes</dt>
              <dd>{s.automatic ? "Applied by themselves, as soon as they are fetched" : "Wait for a person to apply them"}</dd>
              <dt className="text-muted">A removed file</dt>
              <dd>{s.removed === "delete" ? "Deletes its runbook" : "Turns its runbook off"}</dd>
              <dt className="text-muted">Schedules</dt>
              <dd>{s.enable_schedules ? "Run as the files have them" : "Held off in this workspace"}</dd>
              <dt className="text-muted">Fetched</dt>
              <dd>
                {d.state.checked_at ? timeAgo(d.state.checked_at) : "Not yet"}, and every {Math.round(d.interval_seconds / 60)} minutes
              </dd>
              {d.host_key_fingerprints.length > 0 && (
                <>
                  <dt className="text-muted">SSH host keys</dt>
                  <dd className="space-y-0.5 font-mono text-xs leading-5 break-all">
                    {d.host_key_fingerprints.map((f) => (
                      <div key={f}>{f}</div>
                    ))}
                  </dd>
                </>
              )}
            </dl>
            <Standing status={d} />
            <div className="flex flex-wrap gap-2">
              <Button size="sm" disabled={busy} onClick={() => act(() => api.gitFetch(slug))}>
                <RefreshCcw className="size-3.5" /> Fetch now
              </Button>
              <Button size="sm" disabled={busy} onClick={() => setEditing(true)}>
                Change settings
              </Button>
              {d.host_key_fingerprints.length > 0 && (
                <Button size="sm" disabled={busy} onClick={() => window.confirm("Read the server's SSH host keys again and trust the ones it presents now? Do this only when the server's keys really changed.") && act(() => api.gitHostKeys(slug))}>
                  Read the host keys again
                </Button>
              )}
              <Button
                size="sm"
                disabled={busy}
                onClick={() =>
                  window.confirm("Disconnect the repository? The runbooks stay, and become ordinary runbooks that are changed here.") &&
                  act(async () => {
                    await api.disconnectGit(slug);
                    setHookUrl(null);
                  })
                }
              >
                <Unplug className="size-3.5" /> Disconnect
              </Button>
            </div>
            <div className="rounded-xl bg-surface-2 px-4 py-3 text-sm">
              <p className="font-medium">Fetch at once after a push</p>
              <p className="mt-1 text-xs text-muted">Give your Git host this address as a webhook for pushes, and OpSkills fetches when it is called instead of waiting for the next round. Whoever has the address can make OpSkills fetch, and nothing else.</p>
              {hookUrl ? (
                <div className="mt-2 flex flex-wrap items-center gap-2">
                  <code className="min-w-0 flex-1 rounded-lg bg-surface px-3 py-2 font-mono text-xs break-all" data-testid="git-hook-url">
                    {hookUrl}
                  </code>
                  <CopyButton text={hookUrl} />
                  <p className="basis-full text-xs text-muted">Copy it now: it is not shown again.</p>
                </div>
              ) : (
                <div className="mt-2 flex flex-wrap items-center gap-2">
                  <Button size="sm" disabled={busy} onClick={() => act(async () => setHookUrl(base + (await api.gitHook(slug)).path))}>
                    {d.hook ? "Make a new address" : "Make an address"}
                  </Button>
                  {d.hook && (
                    <Button size="sm" disabled={busy} onClick={() => act(() => api.removeGitHook(slug))}>
                      Remove the address
                    </Button>
                  )}
                  {d.hook && <span className="text-xs text-muted">There is one. A new one replaces it.</span>}
                </div>
              )}
            </div>
          </>
        )}
        {error && <ErrorNote>{error}</ErrorNote>}
      </div>
    </Card>
  );
}
