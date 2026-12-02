import { useEffect, useState, type FormEvent } from "react";
import { CirclePause, Play } from "lucide-react";
import { api, PAUSE_CHANGED_EVENT, useData, type Pause, type PauseInput, type RunCounts } from "../api";
import { fromNow, timeAgo, when } from "../format";
import { useCan, useIsServerAdmin, useSession } from "../session";
import { Button, Card, CardHeader, ErrorNote } from "./ui";

const field = "h-11 w-full rounded-xl bg-surface-2 px-4 text-sm outline-none focus:ring-2 focus:ring-accent";

/** "by admin: Upgrade at 14:00." or "by admin." */
function byAndWhy(p: Pause): string {
  const message = p.message.trim();
  if (!message) return `by ${p.by}.`;
  return `by ${p.by}: ${message}${/[.!?]$/.test(message) ? "" : "."}`;
}

/** "They resume Mon 30 Nov, 14:30 (in 25 min)." or what it takes otherwise. */
function resumes(p: Pause): string {
  return p.until ? `They resume ${when(p.until)} (${fromNow(p.until)}).` : "They resume when someone lifts the pause.";
}

/** Above every page while new runs are paused for the server or this workspace. */
export function PauseBanner() {
  const session = useSession();
  const slug = session?.workspace.slug;
  const serverAdmin = useIsServerAdmin();
  const admin = useCan("admin");
  const here = useData(() => api.pauseHere(), [slug], 15_000);
  useEffect(() => {
    window.addEventListener(PAUSE_CHANGED_EVENT, here.reload);
    return () => window.removeEventListener(PAUSE_CHANGED_EVENT, here.reload);
  }, [here.reload]);
  // A pause with an end time is over when that time comes, whenever the next check is.
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const t = setInterval(() => setNow(Date.now()), 5_000);
    return () => clearInterval(t);
  }, []);
  const holds = (p: Pause | null | undefined) => (p && (!p.until || p.until > now) ? p : null);
  const server = holds(here.data?.server);
  const workspace = holds(here.data?.workspace);
  if (!server && !workspace) return null;
  const canLift = server ? serverAdmin : admin;
  return (
    <div role="status" className="mx-4 mb-3 flex items-start gap-3 rounded-2xl border border-amber-500/40 bg-amber-500/10 px-5 py-4 text-sm text-ink-2 sm:mx-8 lg:mx-12">
      <CirclePause className="mt-0.5 size-5 shrink-0 text-amber-600 dark:text-amber-400" aria-hidden="true" />
      <div className="min-w-0 flex-1 space-y-1">
        {server && (
          <p>
            <span className="font-semibold text-ink">New runs are paused on this server</span> {byAndWhy(server)} {resumes(server)}
          </p>
        )}
        {workspace && (
          <p>
            <span className="font-semibold text-ink">New runs are paused in {session?.workspace.name ?? "this workspace"}</span> {byAndWhy(workspace)} {resumes(workspace)}
          </p>
        )}
        <p className="text-muted">
          Runs already going carry on, queued runs wait, and schedules skip their times.
          {canLift && (
            <>
              {" "}
              <a href={server ? "#/settings/server/maintenance" : "#/settings/workspace/pause"} className="font-medium text-accent hover:underline">
                Lift it in Settings
              </a>
              .
            </>
          )}
        </p>
      </div>
    </div>
  );
}

const LENGTHS: [string, string][] = [
  ["", "Until someone resumes"],
  ["15m", "For 15 minutes"],
  ["30m", "For 30 minutes"],
  ["1h", "For 1 hour"],
  ["2h", "For 2 hours"],
  ["4h", "For 4 hours"],
  ["at", "Until a time I choose"],
];

function plural(n: number, one: string, many: string) {
  return `${n} ${n === 1 ? one : many}`;
}

/** What is going now, and what a stop of the server would do to it. */
function Going({ runs, paused, server }: { runs: RunCounts; paused: boolean; server: boolean }) {
  const busy = runs.running + runs.waiting;
  const where = server ? "" : " in this workspace";
  return (
    <div className="space-y-1 text-sm text-ink-2" data-testid="pause-going">
      {busy === 0 ? (
        <p>
          <span className={paused ? "font-medium text-emerald-600 dark:text-emerald-400" : "font-medium"}>Nothing is running{where}.</span>
          {paused && server && " It is safe to stop or upgrade the server."}
        </p>
      ) : (
        <p>
          <span className="font-medium">{plural(runs.running, "run is", "runs are")} going{where}.</span>
          {paused && server && runs.running > 0 && ` Wait for ${runs.running === 1 ? "it" : "them"} to end before you stop the server.`}
        </p>
      )}
      {runs.waiting > 0 && (
        <p>
          {plural(runs.waiting, "run waits", "runs wait")} for approval.{server && " A stop of the server ends a waiting run as failed."}
        </p>
      )}
      {runs.queued > 0 && (
        <p>
          {plural(runs.queued, "queued run waits", "queued runs wait")}
          {paused ? ", and will start when new runs resume." : " for a free slot."}
        </p>
      )}
    </div>
  );
}

/**
 * Pause new runs: for the whole server (server admins, before an upgrade) or for the
 * current workspace (its Admins).
 */
export function PauseCard({ scope }: { scope: "server" | "workspace" }) {
  const session = useSession();
  const slug = session?.workspace.slug ?? "default";
  const serverAdmin = useIsServerAdmin();
  const admin = useCan("admin");
  const allowed = scope === "server" ? serverAdmin : admin;
  const state = useData(
    async () => {
      if (!allowed) return null;
      if (scope === "server") {
        const s = await api.serverPause();
        return { pause: s.pause, runs: s.runs, also: null as Pause | null, pausedWorkspaces: s.paused_workspaces };
      }
      const w = await api.workspacePause(slug);
      return { pause: w.pause, runs: w.runs, also: w.server, pausedWorkspaces: 0 };
    },
    [scope, slug, allowed],
    // Someone may be watching the runs end before they stop the server.
    5_000,
  );
  const paused = !!state.data?.pause;

  const [message, setMessage] = useState("");
  const [length, setLength] = useState("");
  const [at, setAt] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  async function change(act: () => Promise<unknown>) {
    setError(null);
    setBusy(true);
    try {
      await act();
      await state.reload();
      window.dispatchEvent(new Event(PAUSE_CHANGED_EVENT));
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  function pause(e: FormEvent) {
    e.preventDefault();
    const body: PauseInput = { message };
    if (length === "at") {
      const until = at ? new Date(at).getTime() : NaN;
      if (Number.isNaN(until)) {
        setError("Choose the time to resume.");
        return;
      }
      body.until = until;
    } else if (length) {
      body.for_seconds = length;
    }
    change(() => (scope === "server" ? api.pauseServer(body) : api.pauseWorkspace(slug, body))).then(() => setMessage(""));
  }

  if (!allowed || !state.data) return null;
  const d = state.data;
  const id = `pause-${scope}`;
  const title = scope === "server" ? "Maintenance" : `Pause ${session?.workspace.name ?? "this workspace"}`;
  const hint =
    scope === "server"
      ? "Pause new runs on the whole server, for an upgrade or a risky change. Runs already going carry on."
      : "Pause new runs in this workspace only, for a change freeze or an incident. Runs already going carry on.";
  return (
    <Card className="mb-4" data-testid={id}>
      <CardHeader title={title} hint={hint} />
      <div className="space-y-4 px-6 pb-6 sm:px-8">
        {d.pause ? (
          <div className="flex flex-wrap items-start gap-4 rounded-2xl border border-amber-500/40 bg-amber-500/10 px-5 py-4">
            <CirclePause className="mt-0.5 size-5 shrink-0 text-amber-600 dark:text-amber-400" aria-hidden="true" />
            <div className="min-w-0 flex-1 text-sm text-ink-2">
              <p>
                <span className="font-semibold text-ink">New runs are paused</span> {byAndWhy(d.pause)}
              </p>
              <p className="mt-1 text-muted">
                Paused {timeAgo(d.pause.at)}. {resumes(d.pause)}
              </p>
            </div>
            <Button variant="primary" disabled={busy} onClick={() => change(() => (scope === "server" ? api.resumeServer() : api.resumeWorkspace(slug)))}>
              <Play className="size-4" />
              Resume new runs
            </Button>
          </div>
        ) : (
          <form onSubmit={pause} className="grid grid-cols-1 gap-3 md:grid-cols-[2fr_1fr_auto] md:items-end">
            <div>
              <label className="text-sm font-medium" htmlFor={`${id}-message`}>
                Message for everyone
              </label>
              <input id={`${id}-message`} value={message} maxLength={300} onChange={(e) => setMessage(e.target.value)} placeholder="Upgrade at 14:00, back in half an hour" className={`mt-2 ${field}`} />
            </div>
            <div>
              <label className="text-sm font-medium" htmlFor={`${id}-length`}>
                How long
              </label>
              <select id={`${id}-length`} value={length} onChange={(e) => setLength(e.target.value)} className={`mt-2 ${field}`}>
                {LENGTHS.map(([value, label]) => (
                  <option key={value} value={value}>
                    {label}
                  </option>
                ))}
              </select>
            </div>
            <Button type="submit" disabled={busy}>
              <CirclePause className="size-4" />
              Pause new runs
            </Button>
            {length === "at" && (
              <div className="md:col-span-3">
                <label className="text-sm font-medium" htmlFor={`${id}-at`}>
                  Resume at
                </label>
                <input id={`${id}-at`} type="datetime-local" value={at} onChange={(e) => setAt(e.target.value)} className={`mt-2 ${field} md:max-w-xs`} />
              </div>
            )}
          </form>
        )}
        {error && <ErrorNote>{error}</ErrorNote>}
        <Going runs={d.runs} paused={paused} server={scope === "server"} />
        {scope === "workspace" && d.also && <p className="text-sm text-muted">New runs are also paused on the whole server {byAndWhy(d.also)}</p>}
        {scope === "server" && d.pausedWorkspaces > 0 && (
          <p className="text-sm text-muted">{plural(d.pausedWorkspaces, "workspace is", "workspaces are")} paused on their own, by their Admins.</p>
        )}
        {!paused && (
          <p className="text-sm text-muted">
            While paused, nothing new starts: by hand, through the API, from a webhook or on a schedule. Schedules skip their times and do not make them up later.
          </p>
        )}
      </div>
    </Card>
  );
}
