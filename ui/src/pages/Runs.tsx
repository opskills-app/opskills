import { useEffect, useMemo, useState } from "react";
import { Terminal, Trash2 } from "lucide-react";
import { api, useData, type Run, type RunFilter } from "../api";
import { duration, runDuration, runNumber, timeAgo } from "../format";
import { Avatar, Button, Card, cx, ErrorNote, SearchField, StatusPill } from "../components/ui";
import { RunsPerDay } from "../components/RunChart";
import { useCan } from "../session";
import { go } from "../router";

const PAGE = 50;
const select = "h-11 rounded-xl bg-surface-2 px-3 text-sm outline-none focus:ring-2 focus:ring-accent";

const periods = [
  { value: "24h", label: "24 hours" },
  { value: "7d", label: "7 days" },
  { value: "30d", label: "30 days" },
  { value: "90d", label: "90 days" },
  { value: "", label: "All time" },
];

const statuses = [
  { value: "", label: "Any status" },
  { value: "succeeded", label: "Succeeded" },
  { value: "failed", label: "Failed" },
  { value: "cancelled", label: "Cancelled" },
  { value: "running,queued,pending", label: "Running or queued" },
  { value: "waiting", label: "Waiting for approval" },
];

export const triggerLabels: Record<string, string> = {
  manual: "Web app",
  api: "API token",
  schedule: "Schedule",
  webhook: "Webhook",
  retry: "Retry",
  runbook: "Called by a runbook",
  adhoc: "Command",
};

function percent(rate: number | null | undefined) {
  if (rate === null || rate === undefined) return "No runs";
  const p = rate * 100;
  return `${p >= 99.95 || p === 0 ? p.toFixed(0) : p.toFixed(1)}%`;
}

export function RunsPage() {
  const [period, setPeriod] = useState("30d");
  const [status, setStatus] = useState("");
  const [trigger, setTrigger] = useState("");
  const [runbookId, setRunbookId] = useState("");
  const [q, setQ] = useState("");
  const [query, setQuery] = useState("");
  const admin = useCan("admin");
  const canEdit = useCan("editor");

  // Search as you type, a moment after typing stops.
  useEffect(() => {
    const t = setTimeout(() => setQuery(q.trim()), 300);
    return () => clearTimeout(t);
  }, [q]);

  const filter: RunFilter = useMemo(() => ({ since: period || undefined, status: status || undefined, trigger: trigger || undefined, runbookId: runbookId || undefined, q: query || undefined }), [period, status, trigger, runbookId, query]);
  const key = JSON.stringify(filter);
  const runbooks = useData(() => api.runbooks(), []);
  const stats = useData(() => api.runStats(filter), [key], 10000);

  const [selected, setSelected] = useState<Set<string>>(new Set());
  // The first page refreshes on its own; once more pages are loaded the list holds still.
  const [more, setMore] = useState<Run[]>([]);
  const [moreDone, setMoreDone] = useState(false);
  const [loadingMore, setLoadingMore] = useState(false);
  const first = useData(() => api.runs({ ...filter, limit: PAGE }), [key], more.length ? undefined : 3000);
  useEffect(() => {
    setMore([]);
    setMoreDone(false);
    setSelected(new Set());
  }, [key]);
  const list = useMemo(() => {
    const seen = new Set<string>();
    return [...(first.data ?? []), ...more].filter((r) => !seen.has(r.id) && seen.add(r.id));
  }, [first.data, more]);
  const canLoadMore = !moreDone && (more.length ? true : (first.data?.length ?? 0) === PAGE);

  async function loadMore() {
    const last = list[list.length - 1];
    if (!last) return;
    setLoadingMore(true);
    try {
      const page = await api.runs({ ...filter, limit: PAGE, before: last.id });
      setMore((m) => [...m, ...page]);
      if (page.length < PAGE) setMoreDone(true);
    } finally {
      setLoadingMore(false);
    }
  }

  // Admins delete many runs at once.
  const [deleting, setDeleting] = useState(false);
  const [deleteError, setDeleteError] = useState<string | null>(null);
  const finished = list.filter((r) => !["running", "queued", "pending", "waiting"].includes(r.status));
  const toggle = (id: string) =>
    setSelected((s) => {
      const n = new Set(s);
      if (!n.delete(id)) n.add(id);
      return n;
    });
  async function deleteSelected() {
    const ids = [...selected];
    if (!window.confirm(`Delete ${ids.length === 1 ? "this run" : `these ${ids.length} runs`} and ${ids.length === 1 ? "its" : "their"} output? This can't be undone.`)) return;
    setDeleting(true);
    setDeleteError(null);
    try {
      await api.deleteRuns(ids);
      setSelected(new Set());
      setMore((m) => m.filter((r) => !ids.includes(r.id)));
      first.reload();
      stats.reload();
    } catch (err) {
      setDeleteError(err instanceof Error ? err.message : String(err));
    } finally {
      setDeleting(false);
    }
  }

  const s = stats.data;
  const kpis = [
    { label: "Runs", value: s ? s.total.toLocaleString() : "...", hint: s ? `${s.by_status.failed} failed, ${s.by_status.cancelled} cancelled` : "" },
    { label: "Success rate", value: s ? percent(s.success_rate) : "...", hint: "Of runs that succeeded or failed" },
    { label: "Typical duration", value: s?.duration ? duration(s.duration.median_ms) : s ? "None yet" : "...", hint: s?.duration ? `Average ${duration(s.duration.average_ms)}` : "" },
    { label: "Slowest 5%", value: s?.duration ? `${duration(s.duration.p95_ms)}+` : s ? "None yet" : "...", hint: s?.duration ? `Longest ${duration(s.duration.longest_ms)}` : "" },
  ];
  const longest = s?.duration?.longest_run;

  return (
    <div className="space-y-6">
      {canEdit && (
        <div className="flex justify-end">
          <Button onClick={() => go("run-command")} title="Run a command once, without a runbook">
            <Terminal className="size-4" /> Run a command
          </Button>
        </div>
      )}
      <Card className="px-4 py-5 sm:px-8">
        <div className="flex flex-wrap items-center gap-2">
          <div className="flex w-full rounded-xl bg-surface-2 p-1 sm:w-auto" role="group" aria-label="Period">
            {periods.map((p) => (
              <button
                key={p.label}
                onClick={() => setPeriod(p.value)}
                aria-pressed={period === p.value}
                className={cx("h-9 flex-1 rounded-lg px-1.5 text-xs font-medium whitespace-nowrap sm:px-3", period === p.value ? "bg-surface text-ink shadow-sm" : "text-muted hover:text-ink")}
              >
                {p.label}
              </button>
            ))}
          </div>
          <select aria-label="Runbook" value={runbookId} onChange={(e) => setRunbookId(e.target.value)} className={cx(select, "w-full sm:w-auto sm:max-w-[200px]")}>
            <option value="">Every runbook</option>
            {(runbooks.data ?? []).map((rb) => (
              <option key={rb.id} value={rb.id}>
                {rb.name}
              </option>
            ))}
          </select>
          <select aria-label="Status" value={status} onChange={(e) => setStatus(e.target.value)} className={cx(select, "w-[calc(50%-4px)] sm:w-auto")}>
            {statuses.map((x) => (
              <option key={x.label} value={x.value}>
                {x.label}
              </option>
            ))}
          </select>
          <select aria-label="Trigger" value={trigger} onChange={(e) => setTrigger(e.target.value)} className={cx(select, "w-[calc(50%-4px)] sm:w-auto")}>
            <option value="">Any trigger</option>
            {Object.entries(triggerLabels).map(([value, label]) => (
              <option key={value} value={value}>
                {label}
              </option>
            ))}
          </select>
          <SearchField value={q} onChange={setQ} placeholder="Runbook, person, run, error" className="w-full lg:ml-auto lg:w-56" />
        </div>

        <div className="mt-6 grid grid-cols-2 gap-x-6 gap-y-5 lg:grid-cols-4">
          {kpis.map((k) => (
            <div key={k.label}>
              <div className="text-sm text-muted">{k.label}</div>
              <div className="mt-0.5 text-[28px] leading-tight font-semibold tabular-nums">{k.value}</div>
              <div className="mt-0.5 text-xs text-muted">
                {k.label === "Slowest 5%" && longest ? (
                  <a href={`#/runs/${longest}`} className="hover:text-accent">
                    {k.hint}
                  </a>
                ) : (
                  k.hint
                )}
              </div>
            </div>
          ))}
        </div>
        {stats.error && <ErrorNote>{stats.error}</ErrorNote>}
        {s && s.days.length > 1 && (
          <div className="mt-8">
            <RunsPerDay days={s.days} />
          </div>
        )}
      </Card>

      <Card className="overflow-hidden">
        <div className="flex flex-wrap items-center gap-3 px-6 pt-6 pb-4 sm:px-10">
          <div className="mr-auto">
            <h2 className="text-lg font-semibold">Runs</h2>
            <p className="text-sm text-muted">Newest first{list.length ? `, ${list.length.toLocaleString()} shown` : ""}</p>
          </div>
          {admin && finished.length > 0 && (
            <>
              <label className="flex items-center gap-2 text-sm text-ink-2">
                <input
                  type="checkbox"
                  checked={finished.length > 0 && finished.every((r) => selected.has(r.id))}
                  onChange={(e) => setSelected(e.target.checked ? new Set(finished.map((r) => r.id)) : new Set())}
                  className="size-4 accent-[var(--color-accent)]"
                />
                Select all shown
              </label>
              <Button onClick={deleteSelected} disabled={!selected.size || deleting} aria-label="Delete the selected runs">
                <Trash2 className="size-4" /> {selected.size ? `Delete ${selected.size}` : "Delete"}
              </Button>
            </>
          )}
        </div>
        {deleteError && (
          <div className="px-6 pb-4 sm:px-10">
            <ErrorNote>{deleteError}</ErrorNote>
          </div>
        )}
        {first.error && (
          <div className="px-6 pb-4 sm:px-10">
            <ErrorNote>{first.error}</ErrorNote>
          </div>
        )}

        <div className={cx("hidden gap-4 border-y border-line px-10 py-4 text-sm font-medium text-muted xl:grid", admin ? "grid-cols-[16px_minmax(0,1.6fr)_minmax(0,1fr)_56px_96px_88px_112px]" : "grid-cols-[minmax(0,1.6fr)_minmax(0,1fr)_56px_96px_88px_112px]")}>
          {admin && <span />}
          <span>Runbook</span>
          <span>Started by</span>
          <span>Steps</span>
          <span>Started</span>
          <span>Duration</span>
          <span className="text-center">Status</span>
        </div>
        <ul className="px-6 sm:px-10">
          {list.length === 0 && <li className="py-12 text-center text-sm text-muted">{first.loading ? "Loading..." : "No runs match these filters."}</li>}
          {list.map((r) => {
            const done = !["running", "queued", "pending", "waiting"].includes(r.status);
            return (
              <li key={r.id} className={cx("flex items-center gap-4 border-b border-line last:border-0", selected.has(r.id) && "bg-accent-soft/40")}>
                {admin && (
                  <input
                    type="checkbox"
                    aria-label={`Select run #${runNumber(r.id)}`}
                    disabled={!done}
                    checked={selected.has(r.id)}
                    onChange={() => toggle(r.id)}
                    className="size-4 shrink-0 accent-[var(--color-accent)] disabled:opacity-30"
                  />
                )}
                <a href={`#/runs/${r.id}`} className="grid min-w-0 flex-1 grid-cols-[minmax(0,1fr)_auto] items-center gap-x-4 gap-y-1 py-4 text-sm xl:grid-cols-[minmax(0,1.6fr)_minmax(0,1fr)_56px_96px_88px_112px]">
                  <span className="min-w-0">
                    <span className="block truncate font-medium hover:text-accent" title={r.runbook_name}>
                      {r.runbook_name}
                    </span>
                    <span className="font-mono text-xs text-muted">#{runNumber(r.id)}</span>
                    {r.hosts?.length > 0 && !(r.hosts.length === 1 && r.hosts[0].id === "local") && (
                      <span className="text-xs text-muted"> · {r.hosts.length === 1 ? r.hosts[0].name : `${r.hosts.length} hosts`}</span>
                    )}
                    <span className="text-xs text-muted xl:hidden"> · {timeAgo(r.created_at)}</span>
                  </span>
                  <span className="hidden min-w-0 items-center gap-2 xl:flex">
                    <Avatar name={r.started_by} size="size-7" />
                    <span className="min-w-0">
                      <span className="block truncate" title={r.started_by}>
                        {r.started_by}
                      </span>
                      {r.trigger !== "manual" && <span className="block truncate text-xs text-muted">{triggerLabels[r.trigger] ?? r.trigger}</span>}
                    </span>
                  </span>
                  <span className="hidden tabular-nums xl:block">
                    {r.steps.filter((x) => x.status === "succeeded").length}/{r.steps.length}
                  </span>
                  <span className="hidden text-muted xl:block">{timeAgo(r.created_at)}</span>
                  <span className="hidden tabular-nums xl:block">{duration(runDuration(r)) || "Not started"}</span>
                  <span className="text-center">
                    <StatusPill status={r.status} />
                  </span>
                </a>
              </li>
            );
          })}
        </ul>
        {(canLoadMore || more.length > 0) && (
          <div className="flex items-center justify-center gap-3 border-t border-line px-6 py-5">
            {canLoadMore ? (
              <Button onClick={loadMore} disabled={loadingMore}>
                {loadingMore ? "Loading..." : `Show ${PAGE} more`}
              </Button>
            ) : (
              <span className="text-sm text-muted">That's every run that matches.</span>
            )}
            {more.length > 0 && (
              <Button
                variant="ghost"
                onClick={() => {
                  setMore([]);
                  setMoreDone(false);
                  first.reload();
                }}
              >
                Back to the newest
              </Button>
            )}
          </div>
        )}
      </Card>
    </div>
  );
}
