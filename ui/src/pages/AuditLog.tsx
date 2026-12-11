import { useEffect, useState } from "react";
import { ScrollText } from "lucide-react";
import { api, type AuditEvent, type AuditPage } from "../api";
import { useIsServerAdmin, useMe, useWorkspace } from "../session";
import { timeAgo, when } from "../format";
import { Avatar, Button, Card, EmptyState, ErrorNote, PageHeader, SearchField } from "../components/ui";

/** How each action reads in the log. Unknown actions show as they are. */
const LABELS: Record<string, string> = {
  "auth.sign_in": "Signed in",
  "auth.sign_in_failed": "Failed to sign in",
  "auth.sign_out": "Signed out",
  "auth.password_change": "Changed their password",
  "user.create": "Added a user",
  "user.password_reset": "Reset a password",
  "user.delete": "Removed a user",
  "user.admin_change": "Changed a server admin",
  "user.email_change": "Changed an email",
  "user.sign_in_link": "Linked to the sign-in provider",
  "user.sign_in_unlink": "Unlinked from the sign-in provider",
  "settings.sign_in_update": "Changed the sign-in settings",
  "workspace.create": "Added a workspace",
  "workspace.update": "Renamed a workspace",
  "workspace.delete": "Deleted a workspace",
  "workspace.retention": "Changed how long runs are kept",
  "workspace.tag_rules": "Changed the tag rules",
  "workspace.pause": "Paused new runs in a workspace",
  "workspace.resume": "Resumed new runs in a workspace",
  "workspace.import": "Imported a workspace archive",
  "workspace.export": "Took a workspace out with its vault's values",
  "server.pause": "Paused new runs on the server",
  "server.resume": "Resumed new runs on the server",
  "member.add": "Added a member",
  "member.role_change": "Changed a member's role",
  "member.remove": "Removed a member",
  "token.create": "Created an API token",
  "token.revoke": "Revoked an API token",
  "runbook.create": "Created a runbook",
  "runbook.update": "Edited a runbook",
  "runbook.delete": "Deleted a runbook",
  "runbook.import": "Imported runbook files",
  "git.connect": "Connected a Git repository",
  "git.settings": "Changed the Git settings",
  "git.disconnect": "Disconnected the Git repository",
  "git.apply": "Applied runbooks from Git",
  "git.host_keys": "Read the Git server's SSH host keys again",
  "git.hook": "Changed the address the Git host calls",
  "run.start": "Started a run",
  "run.retry": "Retried a run",
  "run.cancel": "Cancelled a run",
  "run.adhoc": "Ran a command",
  "run.approve": "Approved a run",
  "run.reject": "Rejected a run",
  "run.delete": "Deleted runs",
  "run.purge": "Removed old runs",
  "webhook.create": "Added a webhook",
  "webhook.update": "Changed a webhook",
  "webhook.rotate": "Gave a webhook a new URL",
  "webhook.delete": "Deleted a webhook",
  "secret.create": "Added a secret",
  "secret.update": "Changed a secret",
  "secret.delete": "Deleted a secret",
  "secret.move": "Moved a secret",
  "shared_secret.create": "Added a shared secret",
  "shared_secret.update": "Changed a shared secret",
  "shared_secret.share": "Shared a secret",
  "shared_secret.unshare": "Stopped sharing a secret",
  "shared_secret.move": "Moved a shared secret",
  "shared_secret.delete": "Deleted a shared secret",
  "host.enrollment_token": "Created an enrollment token",
  "host.enroll": "Enrolled a host",
  "host.update": "Renamed or tagged a host",
  "host.delete": "Removed a host",
  "host.share": "Shared a host into a workspace",
  "host.unshare": "Took a host out of a workspace",
  "host.ssh_key_pin": "Pinned a host's SSH key",
  "host.ssh_key_changed": "A host's SSH key changed",
  "host.ssh_key_accept": "Accepted a host's new SSH key",
  "inventory_source.create": "Added an inventory source",
  "inventory_source.update": "Changed an inventory source",
  "inventory_source.delete": "Removed an inventory source",
  "inventory_source.hosts_change": "An inventory source's hosts changed",
  "inventory_source.refresh_failed": "An inventory source failed to refresh",
  "inventory_source.recovered": "An inventory source works again",
  "inventory_source.jump_key_pin": "Pinned a jump host's SSH key",
  "inventory_source.jump_key_forget": "Forgot a jump host's pinned SSH key",
  "plugin.install": "Installed a plugin",
  "plugin.update": "Updated a plugin",
  "plugin.remove": "Removed a plugin",
  "connection.create": "Added a plugin connection",
  "connection.update": "Changed a plugin connection",
  "connection.delete": "Removed a plugin connection",
  "settings.email_update": "Changed email settings",
  "settings.email_delete": "Turned email off",
  "settings.retention": "Changed the run history default",
  "settings.output_storage": "Changed where output is stored",
};

const AREAS: [string, string][] = [
  ["", "Everything"],
  ["auth.", "Sign-ins"],
  ["user.", "Users"],
  ["workspace.", "Workspaces"],
  ["member.", "Members"],
  ["token.", "API tokens"],
  ["runbook.", "Runbooks"],
  ["git.", "Git"],
  ["run.", "Runs"],
  ["webhook.", "Webhooks"],
  ["secret.", "Vault"],
  ["shared_secret.", "Shared secrets"],
  ["host.", "Hosts"],
  ["inventory_source.", "Inventory"],
  ["plugin.", "Plugins"],
  ["connection.", "Connections"],
  ["server.", "Maintenance"],
  ["settings.", "Settings"],
];

/** A link to what the event is about, when it still has a page. */
function targetHref(e: AuditEvent): string | null {
  if (!e.target) return null;
  if (e.target.kind === "runbook" && e.action !== "runbook.delete") return `#/runbooks/${e.target.id}`;
  if (e.target.kind === "run") return `#/runs/${e.target.id}`;
  return null;
}

/** Who changed what, and when: everything for server admins, one workspace for its Admins. */
/** A change's note. A long one, like a host's every tag and attribute, is cut until asked for. */
function Note({ text }: { text?: string | null }) {
  const [open, setOpen] = useState(false);
  const limit = 180;
  if (!text || text.length <= limit) return <>{text}</>;
  return (
    <>
      {open ? text : `${text.slice(0, limit).trimEnd()}...`}{" "}
      <button type="button" onClick={() => setOpen(!open)} aria-expanded={open} className="font-medium text-ink-2 hover:text-accent">
        {open ? "Show less" : "Show all"}
      </button>
    </>
  );
}

export function AuditLogPage() {
  const serverAdmin = useIsServerAdmin();
  const me = useMe();
  const workspace = useWorkspace();
  // Server admins choose a workspace, or "" for everything including server-wide events.
  const [scope, setScope] = useState("");
  const load = (p: { action: string; q: string; before?: string }): Promise<AuditPage> =>
    serverAdmin ? api.audit({ ...p, workspace: scope }) : api.workspaceAudit(workspace?.slug ?? "default", p);
  const names = Object.fromEntries((me?.workspaces ?? []).map((w) => [w.slug, w.name]));
  const showWhere = serverAdmin && scope === "";
  const [area, setArea] = useState("");
  const [q, setQ] = useState("");
  const [query, setQuery] = useState("");
  const [events, setEvents] = useState<AuditEvent[]>([]);
  const [next, setNext] = useState<string | null>(null);
  const [days, setDays] = useState<number | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);

  // Search after typing stops for a moment.
  useEffect(() => {
    const t = setTimeout(() => setQuery(q), 300);
    return () => clearTimeout(t);
  }, [q]);

  useEffect(() => {
    let alive = true;
    setLoading(true);
    load({ action: area, q: query })
      .then((page) => {
        if (!alive) return;
        setEvents(page.events);
        setNext(page.next);
        setDays(page.retention_days);
        setError(null);
      })
      .catch((e) => alive && setError(e instanceof Error ? e.message : String(e)))
      .finally(() => alive && setLoading(false));
    return () => {
      alive = false;
    };
  }, [area, query, scope]);

  async function more() {
    if (!next) return;
    setLoading(true);
    try {
      const page = await load({ action: area, q: query, before: next });
      setEvents((list) => [...list, ...page.events]);
      setNext(page.next);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setLoading(false);
    }
  }

  return (
    <div className="space-y-6">
      <PageHeader
        title="Audit log"
        subtitle={`${serverAdmin ? "Who changed what, and when, in every workspace and on the server." : `Who changed what in ${workspace?.name ?? "this workspace"}, and when.`} Reading isn't recorded, and secret values never are.${days ? ` Kept for ${days} days.` : ""}`}
      />
      <div className="flex flex-col gap-3 sm:flex-row sm:items-center">
        <SearchField value={q} onChange={setQ} placeholder="Search people, runbooks, hosts..." className="sm:w-80" />
        {serverAdmin && (
          <select aria-label="Workspace" value={scope} onChange={(e) => setScope(e.target.value)} className="h-11 rounded-xl bg-surface px-3 text-sm shadow-soft">
            <option value="">All workspaces and the server</option>
            {(me?.workspaces ?? []).map((w) => (
              <option key={w.slug} value={w.slug}>
                {w.name}
              </option>
            ))}
          </select>
        )}
        <select aria-label="Area" value={area} onChange={(e) => setArea(e.target.value)} className="h-11 rounded-xl bg-surface px-3 text-sm shadow-soft">
          {AREAS.map(([v, label]) => (
            <option key={v} value={v}>
              {label}
            </option>
          ))}
        </select>
      </div>
      {error && <ErrorNote>{error}</ErrorNote>}
      {!loading && events.length === 0 && !error ? (
        <Card>
          <EmptyState icon={ScrollText} title={q || area ? "Nothing matches" : "Nothing recorded yet"}>
            {q || area ? "Try another search or area." : "Changes show up here as people make them."}
          </EmptyState>
        </Card>
      ) : (
        <Card className="overflow-hidden">
          <div className="scroll-thin overflow-x-auto">
            <table className="w-full min-w-[860px] text-sm">
              <thead>
                <tr className="border-b border-line bg-surface-2 text-left text-xs text-muted">
                  <th className="px-6 py-3 font-medium">When</th>
                  <th className="px-3 py-3 font-medium">Who</th>
                  <th className="px-3 py-3 font-medium">What</th>
                  <th className="px-3 py-3 font-medium">On</th>
                  {showWhere && <th className="px-3 py-3 font-medium">Where</th>}
                  <th className="px-6 py-3 font-medium">Note</th>
                </tr>
              </thead>
              <tbody className="divide-y divide-line">
                {events.map((e) => {
                  const href = targetHref(e);
                  const failed = e.action === "auth.sign_in_failed";
                  return (
                    <tr key={e.id} className="align-top">
                      <td className="px-6 py-3 whitespace-nowrap text-muted" title={when(e.at)}>
                        {timeAgo(e.at)}
                      </td>
                      <td className="px-3 py-3">
                        <span className="flex items-center gap-2">
                          <Avatar name={e.actor} size="size-6" />
                          <span>
                            <span className="font-medium">{e.actor}</span>
                            {e.via && <span className="block text-xs text-muted">{e.via}</span>}
                          </span>
                        </span>
                      </td>
                      <td className={`min-w-[130px] px-3 py-3 ${failed ? "text-rose-600 dark:text-rose-400" : ""}`}>{LABELS[e.action] ?? e.action}</td>
                      <td className="max-w-[280px] min-w-[180px] px-3 py-3 break-words">
                        {e.target &&
                          (href ? (
                            <a href={href} className="font-medium text-accent hover:underline">
                              {e.target.name || e.target.id}
                            </a>
                          ) : (
                            <span className="font-medium">{e.target.name || e.target.id}</span>
                          ))}
                        {e.target && <span className="block text-xs text-muted">{e.target.kind}</span>}
                      </td>
                      {showWhere && <td className="px-3 py-3 text-muted">{e.workspace ? (names[e.workspace] ?? e.workspace) : "Server"}</td>}
                      <td className="min-w-[200px] px-6 py-3 break-words text-muted">
                        <Note text={e.detail} />
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
          {(next || loading) && (
            <div className="border-t border-line px-6 py-4 text-center">
              <Button size="sm" onClick={more} disabled={loading || !next}>
                {loading ? "Loading..." : "Load older"}
              </Button>
            </div>
          )}
        </Card>
      )}
    </div>
  );
}
