import { useState } from "react";
import { ArrowLeft, CircleStop, Copy, Eye, FileText, Globe, Hand, ListFilter, Pencil, Play, Puzzle, RefreshCw, ScanText, Terminal, Trash2, Workflow } from "lucide-react";
import { api, conditionWords, LOCAL_HOST_ID, MAX_OUTPUT_LINES, outputWords, refreshWords, runsOnServer, stepId, useData, type FailurePolicy, type Host, type Rollout, type Run, type Runbook, type Step, type StepPlugin } from "../api";
import { inputLabel } from "../components/StartRun";
import { RunbookFileCard } from "../components/RunbookFiles";
import { WebhooksCard } from "../components/Webhooks";
import { duration, fromNow, runDuration, runNumber, timeAgo, when } from "../format";
import { Button, Card, CardHeader, cx, ErrorNote, PageHeader, StatusPill, Tag } from "../components/ui";
import { useRunNow } from "./Runbooks";
import { go } from "../router";
import { useCan, useFollowWorkspace } from "../session";

/** A rollout in words, like "In batches of 25%, after 1 canary host, 30s apart". */
export function rolloutText(r: Rollout | undefined) {
  if (!r) return "One host at a time";
  const secs = typeof r.pause_seconds === "number" ? r.pause_seconds : 0;
  const way = r.order === "descending" ? ", highest first" : "";
  const parts = [
    r.mode === "parallel"
      ? r.max_parallel
        ? `Up to ${r.max_parallel} hosts at once`
        : "All hosts at once"
      : r.mode === "batches"
        ? `In batches of ${r.batch_size}`
        : r.mode === "tiers"
          ? `In tiers by ${r.order_by}${way}${r.max_parallel ? `, up to ${r.max_parallel} hosts of a tier at once` : ""}`
          : "One host at a time",
  ];
  if (r.order_by && r.mode !== "tiers") parts.push(`in the order of ${r.order_by}${way}`);
  if (r.canary) parts.push(`after ${r.canary} canary host${r.canary === 1 ? "" : "s"}`);
  if (secs && (r.canary || r.mode === "batches" || r.mode === "tiers")) parts.push(`${duration(secs * 1000)} apart`);
  return parts.join(", ");
}

/** What a failed host means for the others, in words. */
export function hostFailureText(r: Rollout | undefined, steps: FailurePolicy | undefined) {
  const stop = r?.on_host_failure ? r.on_host_failure === "stop" : (steps ?? "stop") === "stop";
  return stop ? "Hosts not started yet are skipped" : "The other hosts still run";
}

/** Short words for a step's non-default options. */
export function stepOptions(s: { timeout_seconds?: number | string | null; retries?: number; retry_delay_seconds?: number | string; continue_on_error?: boolean }) {
  const out: string[] = [];
  if (s.timeout_seconds) out.push(`timeout ${typeof s.timeout_seconds === "number" ? duration(s.timeout_seconds * 1000) : s.timeout_seconds}`);
  if (s.retries) {
    const delay = s.retry_delay_seconds ? `, ${typeof s.retry_delay_seconds === "number" ? duration(s.retry_delay_seconds * 1000) : s.retry_delay_seconds} apart` : "";
    out.push(`${s.retries} ${s.retries === 1 ? "retry" : "retries"}${delay}`);
  }
  if (s.continue_on_error) out.push("continues on error");
  return out;
}

const pre = "scroll-thin mt-3 overflow-x-auto rounded-lg bg-surface-2 px-3 py-2 font-mono text-[12.5px] text-ink-2";

/** What a step does: its command, the file it writes, or the runbook it calls. */
function StepBody({ step, plugins, hosts }: { step: Step; plugins?: StepPlugin[]; hosts?: Host[] }) {
  const hostName = (id: string) => (hosts ?? []).find((h) => h.id === id)?.name;
  if (step.end) {
    const e = step.end;
    const as = e.status === "failed" ? "failed" : "succeeded";
    return (
      <div className="mt-3 text-sm text-ink-2">
        <p className="flex flex-wrap items-center gap-x-2 gap-y-1">
          <CircleStop className="size-4 text-muted" /> {e.scope === "run" ? `Ends the whole run as ${as}` : `Ends this host's steps as ${as}`}
        </p>
        {e.message && <p className="mt-2 rounded-lg bg-surface-2 px-3 py-2 text-[13px]">{e.message}</p>}
      </div>
    );
  }
  const runbooks = useData(() => (step.call ? api.runbooks() : Promise.resolve([] as Runbook[])), [step.call?.runbook]);
  if (step.refresh) {
    return (
      <p className="mt-3 flex flex-wrap items-center gap-x-2 gap-y-1 text-sm text-ink-2">
        <RefreshCw className="size-4 text-muted" /> {refreshWords(step.refresh)}, once for the run. Runs that start after it find the new hosts.
      </p>
    );
  }
  if (step.approval) {
    const a = step.approval;
    const role = a.role ?? ((a.users ?? []).length ? undefined : "operator");
    const words: Record<string, string> = { viewer: "Viewers and up", operator: "Operators and up", editor: "Editors and up", admin: "Admins" };
    const who = [role ? words[role] : "", (a.users ?? []).join(", ")].filter(Boolean).join(", or ");
    const need = (a.required ?? 1) > 1 ? `${a.required} approvals` : "approval";
    return (
      <>
        <p className="mt-3 flex flex-wrap items-center gap-x-2 gap-y-1 text-sm text-ink-2">
          <Hand className="size-4 text-muted" /> Waits for {need} from {who}, up to {a.timeout_seconds ? (typeof a.timeout_seconds === "number" ? duration(a.timeout_seconds * 1000) : a.timeout_seconds) : "24h"}
          {a.allow_starter ? "; whoever started it may approve" : ""}
        </p>
        {a.message && <p className="mt-2 rounded-xl bg-surface-2 px-4 py-3 text-sm whitespace-pre-wrap">{a.message}</p>}
      </>
    );
  }
  if (step.copy) {
    const c = step.copy;
    return (
      <>
        <p className="mt-3 flex flex-wrap items-center gap-x-2 gap-y-1 text-sm text-ink-2">
          <FileText className="size-4 text-muted" /> Writes <code className="font-mono text-[12.5px]">{c.to}</code>
          <span className="text-xs text-muted">mode {c.mode ?? (c.secret !== undefined ? "0600" : "0644")}</span>
          {c.secret !== undefined && (
            <>
              from the vault secret{" "}
              <a href="#/vault" className="font-mono text-[12.5px] hover:text-accent">
                {c.secret}
              </a>
            </>
          )}
        </p>
        {c.secret === undefined && <pre className={pre}>{c.content}</pre>}
      </>
    );
  }
  if (step.call) {
    const target = (runbooks.data ?? []).find((r) => r.id === step.call!.runbook);
    const inputs = Object.entries(step.call.inputs ?? {});
    return (
      <div className="mt-3 text-sm text-ink-2">
        <p className="flex items-center gap-2">
          <Workflow className="size-4 text-muted" /> Runs{" "}
          <a href={`#/runbooks/${step.call.runbook}`} className="font-medium text-accent hover:underline">
            {target?.name ?? "another runbook"}
          </a>{" "}
          on the same host and waits for it
        </p>
        {inputs.length > 0 && (
          <dl className="mt-2 space-y-1 rounded-lg bg-surface-2 px-3 py-2 font-mono text-[12px]">
            {inputs.map(([k, v]) => (
              <div key={k} className="flex gap-2">
                <dt className="text-muted">{k}:</dt>
                <dd className="min-w-0 break-all">{v}</dd>
              </div>
            ))}
          </dl>
        )}
      </div>
    );
  }
  if (step.http) {
    const h = step.http;
    const headers = Object.entries(h.headers ?? {});
    return (
      <>
        <p className="mt-3 flex flex-wrap items-center gap-x-2 gap-y-1 text-sm text-ink-2">
          <Globe className="size-4 text-muted" /> Sends a request from the OpSkills server
          <span className="text-xs text-muted">
            succeeds on {h.expect?.length ? h.expect.join(", ") : "any 2xx"}
            {h.follow_redirects ? ", follows redirects" : ""}
          </span>
        </p>
        <pre className={pre}>
          {h.method} {h.url}
          {headers.map(([k, v]) => `\n${k}: ${v}`).join("")}
          {h.body ? `\n\n${h.body}` : ""}
        </pre>
      </>
    );
  }
  if (step.plugin) {
    const p = step.plugin;
    const owner = (plugins ?? []).find((x) => x.name === p.name);
    const item = owner?.steps.find((s) => s.name === p.step);
    const label = (key: string) => item?.settings.find((d) => d.key === key)?.label ?? key;
    const settings = Object.entries(p.settings ?? {});
    return (
      <div className="mt-3 text-sm text-ink-2">
        <p className="flex flex-wrap items-center gap-x-2 gap-y-1">
          <Puzzle className="size-4 text-muted" /> {owner ? `${owner.title}: ${item?.title ?? p.step}` : `${p.name}: ${p.step}`}
          <span className="text-xs text-muted">
            {owner ? `${p.name} ${owner.version}, on ${p.on ? (hostName(p.on) ?? "a host that is gone") : "the OpSkills server"}` : "this plugin isn't installed"}
            {item?.scope === "group" ? ", once for the hosts that go together" : item?.scope === "run" ? ", once for the whole run" : ""}
            {p.connection ? `, connection ${p.connection}` : owner?.connection ? ", the default connection" : ""}
            {p.all_hosts ? ", can reach every host of the workspace" : ""}
          </span>
        </p>
        {settings.length > 0 && (
          <dl className="mt-2 space-y-1 rounded-lg bg-surface-2 px-3 py-2 text-[12.5px]">
            {settings.map(([k, v]) => (
              <div key={k} className={v.includes("\n") ? "" : "flex gap-2"}>
                <dt className="shrink-0 text-muted">{label(k)}:</dt>
                <dd className="min-w-0 font-mono text-[12px] break-words whitespace-pre-wrap">{v}</dd>
              </div>
            ))}
          </dl>
        )}
      </div>
    );
  }
  return <pre className={pre}>{step.run}</pre>;
}

/** Each schedule with its next run and how the last one went. */
function SchedulesCard({ rb }: { rb: Runbook }) {
  const status = useData(() => api.scheduleStatus(rb.id), [rb.id, rb.updated_at], 30000);
  if (!rb.schedules?.length) return null;
  const byId = new Map((status.data ?? []).map((s) => [s.id, s]));
  return (
    <Card>
      <CardHeader title="Schedules" />
      <ul className="space-y-4 px-6 pb-6 text-sm sm:px-8">
        {rb.schedules.map((s) => {
          const st = byId.get(s.id);
          const next = st?.next[0];
          return (
            <li key={s.id}>
              <div className="flex items-baseline justify-between gap-3">
                <span className="font-medium">{s.name || (s.cron ? "Repeating" : "Once")}</span>
                <code className="font-mono text-[11px] text-muted">{s.cron ? `${s.cron} ${s.timezone}` : s.at ? when(s.at) : ""}</code>
              </div>
              <p className="mt-0.5 text-xs text-muted">
                {!s.enabled ? "Off" : rb.enabled === false ? "Paused: the runbook is off" : next ? `Next: ${when(next)} (${fromNow(next)})` : s.cron ? "No upcoming time" : st?.last_error && !st.last_run_id ? "Didn't run" : "Done"}
                {st?.last_run_id && (
                  <>
                    {" · last "}
                    <a href={`#/runs/${st.last_run_id}`} className="text-accent hover:underline">
                      run #{runNumber(st.last_run_id)}
                    </a>
                  </>
                )}
              </p>
              {st?.last_error && <p className="mt-1 text-xs text-rose-600 dark:text-rose-400">Last time it couldn't start: {st.last_error}</p>}
            </li>
          );
        })}
      </ul>
    </Card>
  );
}

function failureText(rb: Runbook) {
  return rb.on_step_failure === "finish_then_fail" ? "A failing step fails the run, but the remaining steps still run." : "The first failing step stops the run.";
}

/** Where a runbook runs, in words, with links to its hosts. */
function RunOnSummary({ rb, hosts }: { rb: Runbook; hosts: Host[] }) {
  if (runsOnServer(rb.targets)) return <span>OpSkills server</span>;
  const byId = new Map(hosts.map((h) => [h.id, h]));
  const named = rb.targets.hosts.map((id) => (id === LOCAL_HOST_ID ? "OpSkills server" : (byId.get(id)?.name ?? "a removed host")));
  const tagged = rb.targets.tags.map((t) => `tag ${t}`);
  const filtered = rb.targets.filter?.trim() ? [`hosts matching ${rb.targets.filter}`] : [];
  // The server knows which hosts a runbook targets, filter included: they list it as a user.
  const targeted = hosts.filter((h) => (h.builtin ? rb.targets.hosts.includes(LOCAL_HOST_ID) : h.used_by.some((u) => u.id === rb.id)));
  const count = targeted.filter((h) => h.reach !== "listed").length;
  const listed = targeted.length - count;
  return (
    <span className="text-right">
      {[...named, ...tagged, ...filtered].join(", ")}
      <a href="#/hosts" className="block text-xs text-muted hover:text-accent">
        {rb.targets.pick && rb.targets.pick < count ? `${rb.targets.pick} of ${count} hosts, chosen for each run` : `${count} host${count === 1 ? "" : "s"} now`}
        {listed ? `, ${listed} listed only (skipped)` : ""}
      </a>
    </span>
  );
}

const barColor: Record<string, string> = {
  succeeded: "bg-[#009966]",
  failed: "bg-[#ff2056]",
  cancelled: "bg-zinc-400 dark:bg-zinc-500",
};

/** The last 30 days in numbers, and the last 30 runs as bars (height is how long each took). */
function RecentRuns({ runbookId, history }: { runbookId: string; history: Run[] }) {
  const stats = useData(() => api.runStats({ runbookId, since: "30d" }), [runbookId], 15000);
  const s = stats.data;
  if (!s || (s.total === 0 && history.length === 0)) return null;
  const last = history.slice(0, 30).reverse();
  const took = (run: Run) => (run.started_at && run.finished_at ? run.finished_at - run.started_at : null);
  const longest = Math.max(1, ...last.map((run) => took(run) ?? 0));
  const rate = s.success_rate === null ? "None" : `${Math.round(s.success_rate * 100)}%`;
  return (
    <Card>
      <CardHeader title="Last 30 days" />
      <div className="px-6 pb-6 sm:px-8">
        <dl className="grid grid-cols-3 gap-3 text-sm">
          <div>
            <dt className="text-muted">Runs</dt>
            <dd className="mt-0.5 text-lg font-semibold tabular-nums">{s.total}</dd>
          </div>
          <div>
            <dt className="text-muted">Succeeded</dt>
            <dd className="mt-0.5 text-lg font-semibold tabular-nums">{rate}</dd>
          </div>
          <div>
            <dt className="text-muted">Typical</dt>
            <dd className="mt-0.5 text-lg font-semibold tabular-nums">{s.duration ? duration(s.duration.median_ms) : "None"}</dd>
          </div>
        </dl>
        {last.length > 0 && (
          <>
            <div className="mt-5 flex h-14 items-end gap-[3px] border-b border-line-strong" aria-label={`The last ${last.length} runs, oldest first`}>
              {last.map((run) => {
                const t = took(run);
                return (
                  <a
                    key={run.id}
                    href={`#/runs/${run.id}`}
                    title={`#${runNumber(run.id)} ${run.status}${t !== null ? `, ${duration(t)}` : ""}, ${timeAgo(run.created_at)}`}
                    aria-label={`Run #${runNumber(run.id)}: ${run.status}${t !== null ? `, ${duration(t)}` : ""}`}
                    className="flex h-full max-w-3 min-w-0 flex-1 items-end hover:opacity-70"
                  >
                    <span className={cx("w-full rounded-t-[2px]", barColor[run.status] ?? "bg-sky-500")} style={{ height: `${Math.max(8, ((t ?? longest) / longest) * 100)}%` }} />
                  </a>
                );
              })}
            </div>
            <p className="mt-2 text-xs text-muted">The last {last.length} runs, oldest first; taller took longer.</p>
          </>
        )}
      </div>
    </Card>
  );
}

export function RunbookDetail({ id }: { id: string }) {
  const rb = useData(() => api.runbook(id), [id]);
  useFollowWorkspace(rb.data?.workspace);
  const hosts = useData(() => api.hosts(), []);
  const runs = useData(() => api.runs({ runbookId: id, limit: 100 }), [id], 5000);
  const [tab, setTab] = useState<"steps" | "runs" | "yaml">("steps");
  // The steps installed plugins provide, to show a plugin's step by its titles.
  const stepPlugins = useData(() => api.stepPlugins(), []);
  const [deleteError, setDeleteError] = useState<string | null>(null);
  const canEdit = useCan("editor");
  const canRun = useCan("operator");
  const { runNow, busy, error, dialog } = useRunNow();

  if (rb.error) return <ErrorNote>{rb.error}</ErrorNote>;
  if (!rb.data) return <p className="text-sm text-muted">Loading...</p>;
  const r = rb.data;
  const history = runs.data ?? [];

  async function remove() {
    if (!window.confirm(`Delete the runbook "${r.name}"? Its past runs stay in the run history.`)) return;
    try {
      await api.deleteRunbook(r.id);
      go("runbooks");
    } catch (e) {
      setDeleteError(e instanceof Error ? e.message : String(e));
    }
  }

  return (
    <>
      {dialog}
      <a href="#/runbooks" className="mb-3 inline-flex items-center gap-1 text-sm text-muted hover:text-ink">
        <ArrowLeft className="size-3.5" /> Runbooks
      </a>
      <PageHeader
        title={r.name}
        subtitle={r.description || undefined}
        actions={
          <>
            {canEdit && (
              <>
                {!r.git && (
                  <Button onClick={remove} aria-label="Delete runbook">
                    <Trash2 className="size-4" />
                  </Button>
                )}
                <Button onClick={() => go(`runbooks/new/copy-${r.id}`)} title="Start a new runbook from this one">
                  <Copy className="size-3.5" /> Duplicate
                </Button>
                {!r.git && (
                  <Button onClick={() => go(`runbooks/${r.id}/edit`)}>
                    <Pencil className="size-3.5" /> Edit
                  </Button>
                )}
              </>
            )}
            {canRun && (
              <Button variant="primary" disabled={busy === r.id || r.enabled === false} title={r.enabled === false ? "This runbook is off" : undefined} onClick={() => runNow(r.id)}>
                <Play className="size-3.5" fill="currentColor" /> {busy === r.id ? "Starting..." : "Run now"}
              </Button>
            )}
          </>
        }
      />
      {(error || deleteError) && (
        <div className="mb-6">
          <ErrorNote>{error ?? deleteError}</ErrorNote>
        </div>
      )}
      {r.git && (
        <p role="note" data-testid="managed-in-git" className="mb-6 rounded-2xl border border-line bg-surface px-5 py-3 text-sm text-ink-2">
          <b>Managed in Git.</b> This runbook comes from <span className="font-mono text-xs">{r.git.file}</span> in the workspace's repository. Change it there and apply the change under Runbooks; it is read-only here.
        </p>
      )}
      {r.enabled === false && (
        <p role="status" className="mb-6 rounded-2xl border border-amber-300/60 bg-amber-50 px-5 py-3 text-sm text-amber-900 dark:border-amber-400/30 dark:bg-amber-400/10 dark:text-amber-200">
          <b>This runbook is off.</b> Nothing starts it: not Run now, the API, its schedules, its webhooks or other runbooks. {canEdit ? "Turn it on in its editor." : "An Editor can turn it on."}
        </p>
      )}

      <div className="mb-5 flex gap-1 border-b border-line">
        {(
          [
            ["steps", `Steps (${r.steps.length})`],
            ["runs", `Runs (${history.length})`],
            ["yaml", "YAML"],
          ] as const
        ).map(([k, label]) => (
          <button
            key={k}
            onClick={() => setTab(k)}
            className={cx("-mb-px border-b-2 px-3 py-2 text-sm font-medium", tab === k ? "border-accent text-ink" : "border-transparent text-muted hover:text-ink")}
          >
            {label}
          </button>
        ))}
      </div>

      <div className="grid grid-cols-1 gap-6 xl:grid-cols-[minmax(0,1fr)_340px]">
        <div className="min-w-0">
          {tab === "steps" && (
            <ol className="relative space-y-3">
              {r.steps.map((s, i) => (
                <li key={i} className="relative flex gap-4">
                  {i < r.steps.length - 1 && <span className="absolute top-10 bottom-[-12px] left-[19px] w-px bg-line" />}
                  <span className="relative z-10 flex size-10 shrink-0 items-center justify-center rounded-full bg-accent-soft text-accent">
                    {s.copy ? <FileText className="size-4" /> : s.call ? <Workflow className="size-4" /> : s.http ? <Globe className="size-4" /> : s.approval ? <Hand className="size-4" /> : s.plugin ? <Puzzle className="size-4" /> : <Terminal className="size-4" />}
                  </span>
                  <Card className="min-w-0 flex-1 p-5 sm:p-6">
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="text-xs font-medium text-muted tabular-nums">{String(i + 1).padStart(2, "0")}</span>
                      <h3 className="font-medium">{s.name}</h3>
                      {!s.approval && (
                        <code className="rounded-md bg-surface-2 px-2 py-0.5 font-mono text-[11px] text-muted" title={`Later steps read its outputs as {{ steps.${stepId(s, i)}.outputs.<name> }}`}>
                          {stepId(s, i)}
                        </code>
                      )}
                      {stepOptions(s).map((o) => (
                        <span key={o} className="rounded-md bg-surface-2 px-2 py-0.5 text-[11px] text-muted">
                          {o}
                        </span>
                      ))}
                    </div>
                    {(s.when?.length ?? 0) > 0 && (
                      <p className="mt-3 flex items-start gap-2 text-[13px] text-ink-2">
                        <ListFilter className="mt-0.5 size-4 shrink-0 text-muted" />
                        <span className="min-w-0">
                          Only when{" "}
                          {s.when!.map((c, k) => (
                            <span key={k}>
                              {k > 0 && ", and "}
                              <code className="rounded bg-surface-2 px-1.5 py-0.5 font-mono text-[12px] break-words">{conditionWords(c)}</code>
                            </span>
                          ))}
                          ; otherwise it is skipped.
                        </span>
                      </p>
                    )}
                    <StepBody step={s} plugins={stepPlugins.data} hosts={hosts.data} />
                    {(s.capture?.length ?? 0) > 0 && (
                      <p className="mt-3 flex items-start gap-2 text-[13px] text-ink-2">
                        <ScanText className="mt-0.5 size-4 shrink-0 text-muted" />
                        <span className="min-w-0">
                          Captures{" "}
                          {s.capture!.map((c, k) => (
                            <span key={k}>
                              {k > 0 && ", "}
                              <code className="rounded bg-surface-2 px-1.5 py-0.5 font-mono text-[12px] break-words" title={c.shared ? `{{ shared.${c.name} }}` : `{{ steps.${stepId(s, i)}.outputs.${c.name} }}`}>
                                {c.name}
                              </code>{" "}
                              <span className="text-muted">
                                {c.json !== undefined ? `from JSON at ${c.json}` : `with ${c.regex}`}
                                {c.shared ? ", shared with every host" : ""}
                              </span>
                            </span>
                          ))}
                        </span>
                      </p>
                    )}
                    {s.output && outputWords(s.output).length > 0 && (
                      <p className="mt-3 flex items-start gap-2 text-[13px] text-ink-2">
                        <Eye className="mt-0.5 size-4 shrink-0 text-muted" />
                        <span className="min-w-0 break-words">Output: {outputWords(s.output).join("; ")}.</span>
                      </p>
                    )}
                  </Card>
                </li>
              ))}
            </ol>
          )}

          {tab === "runs" && (
            <Card className="overflow-hidden">
              <ul className="divide-y divide-line">
                {history.length === 0 && <li className="p-8 text-center text-sm text-muted">No runs yet. Press Run now to start the first one.</li>}
                {history.map((run) => (
                  <li key={run.id}>
                    <a href={`#/runs/${run.id}`} className="flex flex-wrap items-center gap-x-4 gap-y-1 px-6 py-4 hover:bg-surface-2">
                      <StatusPill status={run.status} />
                      <span className="font-mono text-xs text-muted">#{runNumber(run.id)}</span>
                      <span className="flex-1 text-sm">{run.started_by}</span>
                      <span className="text-xs text-muted">{timeAgo(run.created_at)}</span>
                      <span className="w-20 text-right text-xs text-muted tabular-nums">{duration(runDuration(run))}</span>
                    </a>
                  </li>
                ))}
              </ul>
            </Card>
          )}

          {tab === "yaml" && <RunbookFileCard rb={r} />}
        </div>

        <aside className="space-y-4">
          <RecentRuns runbookId={r.id} history={history} />
          <Card>
            <CardHeader title="Details" />
            <dl className="space-y-3 px-6 pb-6 text-sm sm:px-8">
              <div className="flex justify-between gap-4">
                <dt className="text-muted" title="What this runbook's file is called, and how an import finds it again">
                  Slug
                </dt>
                <dd className="min-w-0 truncate font-mono text-xs leading-5">{r.slug}</dd>
              </div>
              <div className="flex justify-between gap-4">
                <dt className="text-muted">Runs on</dt>
                <dd className="min-w-0">
                  <RunOnSummary rb={r} hosts={hosts.data ?? []} />
                </dd>
              </div>
              <div className="flex justify-between gap-4">
                <dt className="text-muted">Steps</dt>
                <dd>{r.steps.length}</dd>
              </div>
              <div className="flex justify-between gap-4">
                <dt className="text-muted">Step timeout</dt>
                <dd>{duration(r.timeout_seconds * 1000)}</dd>
              </div>
              {r.run_timeout_seconds && (
                <div className="flex justify-between gap-4">
                  <dt className="text-muted">Run timeout</dt>
                  <dd>{duration(r.run_timeout_seconds * 1000)}</dd>
                </div>
              )}
              {r.one_at_a_time && (
                <div className="flex justify-between gap-4">
                  <dt className="text-muted">Runs</dt>
                  <dd>One at a time</dd>
                </div>
              )}
              {!runsOnServer(r.targets) && (
                <>
                  <div className="flex justify-between gap-4">
                    <dt className="text-muted">Rollout</dt>
                    <dd className="text-right">{rolloutText(r.rollout)}</dd>
                  </div>
                  <div className="flex justify-between gap-4">
                    <dt className="text-muted">If a host fails</dt>
                    <dd className="text-right">{hostFailureText(r.rollout, r.on_step_failure)}</dd>
                  </div>
                </>
              )}
              <div className="flex justify-between gap-4">
                <dt className="text-muted">If a step fails</dt>
                <dd className="text-right">{r.on_step_failure === "finish_then_fail" ? "Finish, then fail" : "Stop the run"}</dd>
              </div>
              {r.output_limit && (r.output_limit.lines !== MAX_OUTPUT_LINES || r.output_limit.action === "fail") && (
                <div className="flex justify-between gap-4">
                  <dt className="text-muted">Output limit</dt>
                  <dd className="text-right">
                    {r.output_limit.lines.toLocaleString()} lines, then {r.output_limit.action === "fail" ? "stop" : "drop output"}
                  </dd>
                </div>
              )}
              {r.inputs?.length > 0 && (
                <div>
                  <dt className="text-muted">Inputs</dt>
                  <dd className="mt-2 space-y-1.5">
                    {r.inputs.map((d) => (
                      <div key={d.name} className="flex items-baseline justify-between gap-3">
                        <span>
                          {inputLabel(d)}
                          {d.required && <span className="text-rose-600"> *</span>}
                        </span>
                        <code className="font-mono text-[11px] text-muted">{d.type}</code>
                      </div>
                    ))}
                  </dd>
                </div>
              )}
              <div className="flex justify-between gap-4">
                <dt className="text-muted">Created</dt>
                <dd>{timeAgo(r.created_at)}</dd>
              </div>
              <div className="flex justify-between gap-4">
                <dt className="text-muted">Last edited</dt>
                <dd>{timeAgo(r.updated_at)}</dd>
              </div>
              {r.secrets?.length > 0 && (
                <div>
                  <dt className="text-muted">Secrets</dt>
                  <dd className="mt-2 flex flex-wrap gap-1.5">
                    {r.secrets.map((n) => (
                      <a key={n} href="#/vault" className="inline-flex items-center rounded-md bg-surface-2 px-2 py-0.5 font-mono text-[11px] text-ink-2 hover:text-accent">
                        ${n}
                      </a>
                    ))}
                  </dd>
                </div>
              )}
              {r.tags.length > 0 && (
                <div>
                  <dt className="text-muted">Tags</dt>
                  <dd className="mt-2 flex flex-wrap gap-1.5">
                    {r.tags.map((t) => (
                      <Tag key={t}>{t}</Tag>
                    ))}
                  </dd>
                </div>
              )}
            </dl>
          </Card>
          <SchedulesCard rb={r} />
          <WebhooksCard rb={r} />
          {history[0] && (
            <Card>
              <CardHeader title="Last run" />
              <a href={`#/runs/${history[0].id}`} className="flex items-center justify-between gap-3 px-6 pb-6 text-sm hover:text-accent sm:px-8">
                <span>
                  #{runNumber(history[0].id)} · {timeAgo(history[0].created_at)}
                </span>
                <StatusPill status={history[0].status} />
              </a>
            </Card>
          )}
          <Card className="p-6 text-sm text-muted sm:px-8">
            {runsOnServer(r.targets)
              ? `Steps run one after another on the OpSkills server, as the user the server runs as. ${failureText(r)}`
              : `On each host, steps run one after another, as root through the OpSkills agent. ${rolloutText(r.rollout)}. ${failureText(r)}`}
          </Card>
        </aside>
      </div>
    </>
  );
}
