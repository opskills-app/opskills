import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { ArrowDownToLine, ArrowLeft, ArrowUpRight, Ban, BookPlus, Check, ChevronDown, ChevronUp, CircleStop, Clock3, Download, Filter, Loader2, Redo2, RotateCcw, Search, Server, Trash2, TriangleAlert, VolumeX, WrapText, X } from "lucide-react";
import { api, isActive, type LogLine, type Run, type Runbook, type StepResult, type ViewKind } from "../api";
import { MarkedText, renderView } from "../components/OutputView";
import { clock, duration, runDuration, runNumber, size, timeAgo } from "../format";
import { Button, Card, CardHeader, cx, ErrorNote, StatusPill } from "../components/ui";
import { RunNotices } from "../components/Notifications";
import { Approvals } from "../components/Approvals";
import { StartRunDialog } from "../components/StartRun";
import { go } from "../router";
import { useRunNow } from "./Runbooks";
import { useCan, useFollowWorkspace } from "../session";

/** What the output box draws: a line, a step's quiet lines folded into one row, or a
 *  block's heading with the block drawn under it. */
type Row =
  | { kind: "line"; line: LogLine; dim: boolean }
  | { kind: "fold"; first: number; count: number; step: number; host: string }
  | { kind: "block"; id: number; view: ViewKind; lines: LogLine[]; raw: boolean };

const VIEW_LABEL: Record<ViewKind, string> = { json: "JSON", csv: "Table", keyvalue: "Values", markdown: "Markdown" };

/** A small on/off button in the output toolbar. */
function ToggleButton({ on, onClick, title, children }: { on: boolean; onClick: () => void; title: string; children: React.ReactNode }) {
  return (
    <button
      onClick={onClick}
      title={title}
      aria-label={title}
      aria-pressed={on}
      className={cx("flex h-7 items-center gap-1 rounded-md px-2 text-xs", on ? "bg-white/15 text-white" : "text-white/50 hover:text-white/80")}
    >
      {children}
    </button>
  );
}

/** Hosts of a finished run that didn't finish well, as the server counts them for a retry. */
function unfinishedHosts(run: Run) {
  const ok = (s: StepResult) => s.status === "succeeded" || (s.status === "failed" && !!s.continue_on_error);
  return [...new Set(run.steps.filter((s) => !ok(s)).map((s) => s.host_name))];
}

/** Subscribe to a run's live events; replays everything so far, then streams. */
function useRunStream(id: string) {
  const [run, setRun] = useState<Run | null>(null);
  const [lines, setLines] = useState<LogLine[]>([]);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    setRun(null);
    setLines([]);
    setError(null);
    const seen = new Set<number>();
    let buffer: LogLine[] = [];
    let raf = 0;
    const flush = () => {
      raf = 0;
      const add = buffer;
      buffer = [];
      setLines((prev) => prev.concat(add));
    };
    const es = new EventSource(`/api/v1/runs/${encodeURIComponent(id)}/events`);
    es.addEventListener("run", (e) => setRun(JSON.parse((e as MessageEvent).data)));
    es.addEventListener("log", (e) => {
      const line: LogLine = JSON.parse((e as MessageEvent).data);
      if (seen.has(line.seq)) return;
      seen.add(line.seq);
      buffer.push(line);
      if (!raf) raf = requestAnimationFrame(flush);
    });
    es.addEventListener("end", (e) => {
      const last = JSON.parse((e as MessageEvent).data);
      if (last) setRun(last);
      es.close();
    });
    es.onerror = () => {
      if (es.readyState === EventSource.CLOSED) return;
      // The browser reconnects on its own; check whether the run still exists.
      api.run(id).then(setRun, (err) => {
        setError(err.message);
        es.close();
      });
    };
    return () => {
      es.close();
      if (raf) cancelAnimationFrame(raf);
    };
  }, [id]);

  return { run, lines, error };
}

function useNow(active: boolean) {
  const [now, setNow] = useState(Date.now());
  useEffect(() => {
    if (!active) return;
    const t = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(t);
  }, [active]);
  return now;
}

function StepIcon({ s }: { s: StepResult["status"] }) {
  if (s === "succeeded") return <Check className="size-3.5 shrink-0 text-emerald-500" strokeWidth={3} />;
  if (s === "running") return <Loader2 className="size-3.5 shrink-0 animate-spin text-sky-500" />;
  if (s === "failed") return <X className="size-3.5 shrink-0 text-rose-500" strokeWidth={3} />;
  if (s === "cancelled" || s === "skipped") return <Ban className="size-3.5 shrink-0 text-muted" />;
  return <span className="size-3.5 shrink-0 rounded-full border border-line-strong" />;
}

const barTone: Record<string, string> = {
  succeeded: "bg-emerald-500",
  running: "progress-live bg-sky-500",
  failed: "bg-rose-500",
  cancelled: "bg-zinc-400",
  skipped: "bg-surface-3",
  pending: "bg-surface-3",
  queued: "bg-surface-3",
};

/** What a step handed on to later steps: each name and value, secrets hidden. */
function StepOutputs({ step }: { step: StepResult }) {
  const [all, setAll] = useState(false);
  const entries = Object.entries(step.outputs ?? {});
  if (entries.length === 0) return null;
  const shown = all ? entries : entries.slice(0, 4);
  return (
    <div className="mb-1.5 ml-[42px] mr-3 rounded-lg bg-surface-2 px-2.5 py-1.5">
      <p className="text-[10px] font-semibold tracking-wide text-muted uppercase">Outputs</p>
      <dl className="mt-0.5 space-y-0.5 font-mono text-[11px]">
        {shown.map(([name, value]) => (
          <div key={name} className="flex gap-1.5" title={step.id ? `{{ steps.${step.id}.outputs.${name} }}` : undefined}>
            <dt className="shrink-0 text-muted">{name}</dt>
            <dd className={cx("min-w-0", all ? "break-all whitespace-pre-wrap" : "truncate")}>{value}</dd>
          </div>
        ))}
      </dl>
      {entries.length > 4 && (
        <button type="button" onClick={() => setAll((a) => !a)} className="mt-1 text-[11px] font-medium text-accent hover:underline">
          {all ? "Show fewer" : `Show all ${entries.length}`}
        </button>
      )}
    </div>
  );
}

export function RunDetail({ id }: { id: string }) {
  const { run, lines, error } = useRunStream(id);
  useFollowWorkspace(run?.workspace);
  const active = !!run && isActive(run.status);
  const now = useNow(active);
  const [stepFilter, setStepFilter] = useState<number | null>(null);
  const [hostFilter, setHostFilter] = useState<string | null>(null);
  const [errorsOnly, setErrorsOnly] = useState(false);
  const [onlyMatches, setOnlyMatches] = useState(false);
  const [wrap, setWrap] = useState(true);
  // Quiet lines: all shown, or the folds the reader opened (by their first line).
  const [showQuiet, setShowQuiet] = useState(false);
  const [openFolds, setOpenFolds] = useState<Set<number>>(new Set());
  // Blocks the reader wants as text.
  const [rawBlocks, setRawBlocks] = useState<Set<number>>(new Set());
  const [times, setTimes] = useState(true);
  const [matchAt, setMatchAt] = useState(0);
  const [q, setQ] = useState("");
  const [follow, setFollow] = useState(true);
  const [cancelling, setCancelling] = useState(false);
  const canRun = useCan("operator");
  const canEdit = useCan("editor");
  const [deleting, setDeleting] = useState(false);
  const [actionError, setActionError] = useState<string | null>(null);
  const logRef = useRef<HTMLDivElement>(null);
  const { runNow, busy, error: runError, dialog } = useRunNow();
  const [retrying, setRetrying] = useState(false);
  // A runbook with secret inputs asks for them again before retrying.
  const [retryAsk, setRetryAsk] = useState<Runbook | null>(null);

  const needle = q.trim().toLowerCase();
  // Steps whose messages count as errors, like the server's `errors=true`.
  const failedSteps = useMemo(() => new Set((run?.steps ?? []).flatMap((s, i) => (s.status === "failed" || s.status === "cancelled" ? [i] : []))), [run]);
  const shown = useMemo(
    () =>
      lines.filter(
        (l) =>
          (stepFilter === null || l.step === stepFilter) &&
          (hostFilter === null || l.host === hostFilter) &&
          (!errorsOnly || l.stream === "stderr" || (l.stream === "system" && failedSteps.has(l.step))) &&
          (!onlyMatches || !needle || l.line.toLowerCase().includes(needle)),
      ),
    [lines, stepFilter, hostFilter, errorsOnly, failedSteps, onlyMatches, needle],
  );
  const hasQuiet = useMemo(() => lines.some((l) => l.quiet), [lines]);
  // The rows to draw. A step's quiet lines fold into one row unless the step failed,
  // the reader asked for them, or the search found one; a block's lines are drawn as
  // one thing, except while searching, when everything is text.
  const rows = useMemo(() => {
    const out: Row[] = [];
    const blocks = new Map<number, Extract<Row, { kind: "block" }>>();
    let fold: Extract<Row, { kind: "fold" }> | null = null;
    let group: { first: number; step: number } | null = null;
    for (const l of shown) {
      const quiet = !!l.quiet && !failedSteps.has(l.step);
      if (quiet && !showQuiet && !(needle && l.line.toLowerCase().includes(needle))) {
        if (!group || group.step !== l.step) group = { first: l.seq, step: l.step };
        if (!openFolds.has(group.first)) {
          if (fold && fold.first === group.first) fold.count++;
          else out.push((fold = { kind: "fold", first: group.first, count: 1, step: l.step, host: l.host }));
          continue;
        }
      } else {
        group = null;
        fold = null;
      }
      if (l.block !== undefined && l.view) {
        let b = blocks.get(l.block);
        if (!b) {
          b = { kind: "block", id: l.block, view: l.view, lines: [], raw: !!needle || rawBlocks.has(l.block) };
          blocks.set(l.block, b);
          out.push(b);
        }
        b.lines.push(l);
        if (!b.raw) continue;
      }
      out.push({ kind: "line", line: l, dim: quiet });
    }
    return out;
  }, [shown, failedSteps, showQuiet, openFolds, rawBlocks, needle]);
  // Sequence numbers of the shown lines that contain the search text.
  const matches = useMemo(() => (needle ? shown.filter((l) => l.line.toLowerCase().includes(needle)).map((l) => l.seq) : []), [shown, needle]);

  // What the output box keeps in view: the end (following), a match, or nothing once
  // the reader scrolls it. Only the box scrolls, never the page.
  const pin = useRef<"end" | number | null>("end");
  const contentRef = useRef<HTMLDivElement>(null);
  const applyPin = useCallback(() => {
    const box = logRef.current;
    const target = pin.current;
    if (!box || target === null) return;
    if (target === "end") {
      box.scrollTop = box.scrollHeight;
      return;
    }
    const el = box.querySelector(`[data-seq="${target}"]`);
    if (!el) return;
    const at = el.getBoundingClientRect();
    box.scrollTop += at.top - box.getBoundingClientRect().top - box.clientHeight / 2 + at.height / 2;
  }, []);
  // Lines out of sight are drawn lazily with an estimated height, so a jump lands short
  // once they get their real one: keep the pinned place whenever the content resizes.
  const loaded = run !== null;
  useEffect(() => {
    const content = contentRef.current;
    if (!content) return;
    const observer = new ResizeObserver(() => applyPin());
    observer.observe(content);
    return () => observer.disconnect();
  }, [applyPin, loaded]);

  useEffect(() => {
    if (follow) pin.current = "end";
    else if (pin.current === "end") pin.current = null;
    applyPin();
  }, [follow, shown.length, applyPin]);

  // Jump to the first match while typing, and to the current one when it changes.
  const currentMatch = needle ? matches[matchAt] : undefined;
  useEffect(() => {
    if (currentMatch === undefined) return;
    pin.current = currentMatch;
    setFollow(false);
    applyPin();
  }, [currentMatch, applyPin]);

  const step = (by: number) => {
    if (!matches.length) return;
    const next = (matchAt + by + matches.length) % matches.length;
    setMatchAt(next);
    setFollow(false);
    pin.current = matches[next];
    applyPin();
  };

  // The reader scrolls the box: stop holding a place; reaching the end follows again.
  const release = () => {
    pin.current = null;
    setFollow(false);
  };
  const onBoxScroll = () => {
    const box = logRef.current;
    if (box && pin.current === null && box.scrollHeight - box.clientHeight - box.scrollTop < 4) setFollow(true);
  };

  if (error) return <ErrorNote>{error}</ErrorNote>;
  if (!run) return <p className="text-sm text-muted">Loading run...</p>;

  const unfinished = isActive(run.status) || run.status === "succeeded" ? [] : unfinishedHosts(run);

  async function retry() {
    setRetrying(true);
    setActionError(null);
    try {
      // A command run without a runbook has no inputs to ask for again.
      const rb = run!.adhoc ? null : await api.runbook(run!.runbook_id);
      // Secrets aren't kept and files are gone with the run: both are asked for again.
      if (rb?.inputs?.some((d) => d.type === "secret" || d.type === "file")) {
        setRetryAsk(rb);
      } else {
        const again = await api.retryRun(run!.id);
        go(`runs/${again.id}`);
      }
    } catch (e) {
      setActionError(e instanceof Error ? e.message : String(e));
    } finally {
      setRetrying(false);
    }
  }

  async function remove() {
    if (!run || !window.confirm(`Delete run #${runNumber(run.id)} and its output? This can't be undone.`)) return;
    setDeleting(true);
    setActionError(null);
    try {
      await api.deleteRun(run.id);
      go("/runs");
    } catch (err) {
      setActionError(err instanceof Error ? err.message : String(err));
      setDeleting(false);
    }
  }

  async function cancel() {
    setCancelling(true);
    setActionError(null);
    try {
      await api.cancelRun(run!.id);
    } catch (e) {
      setActionError(e instanceof Error ? e.message : String(e));
    } finally {
      setCancelling(false);
    }
  }

  const done = run.steps.filter((s) => s.status === "succeeded").length;
  const hostCount = Math.max(1, run.hosts?.length ?? 1);
  const multi = hostCount > 1;
  const perHost = Math.max(1, run.steps.length / hostCount);
  const stepNo = (i: number) => (i % perHost) + 1;
  const hostNames = (run.hosts ?? []).map((h) => h.name);
  const lastExit = [...run.steps].reverse().find((s) => s.exit_code !== null)?.exit_code;
  const inputs = Object.entries(run.inputs ?? {});

  return (
    <>
      {dialog}
      {retryAsk && (
        <StartRunDialog
          rb={retryAsk}
          prefill={run.inputs}
          title={`Retry ${unfinished.length} host${unfinished.length === 1 ? "" : "s"} of run #${runNumber(run.id)}`}
          onStart={async (inputs) => {
            const again = await api.retryRun(run.id, inputs);
            setRetryAsk(null);
            go(`runs/${again.id}`);
          }}
          onClose={() => setRetryAsk(null)}
        />
      )}
      {run.adhoc ? (
        <a href="#/runs" className="mb-3 inline-flex items-center gap-1 text-sm text-muted hover:text-ink">
          <ArrowLeft className="size-3.5" /> Runs
        </a>
      ) : (
        <a href={`#/runbooks/${run.runbook_id}`} className="mb-3 inline-flex items-center gap-1 text-sm text-muted hover:text-ink">
          <ArrowLeft className="size-3.5" /> {run.runbook_name}
        </a>
      )}

      <div className="mb-6 flex flex-wrap items-start justify-between gap-4">
        <div>
          <div className="flex flex-wrap items-center gap-3">
            <h1 className="text-[26px] font-semibold tracking-tight">Run #{runNumber(run.id)}</h1>
            <StatusPill status={run.status} />
            {run.adhoc && <span className="rounded-md bg-surface-2 px-2 py-0.5 text-xs font-medium text-muted">Command, no runbook</span>}
          </div>
          {run.adhoc && <p className="mt-1 truncate font-mono text-[13px] text-ink-2">{run.runbook_name}</p>}
          <p className="mt-1 text-sm text-muted">
            {run.retry_of ? (
              <>
                Retries{" "}
                <a href={`#/runs/${run.retry_of}`} className="font-medium text-accent hover:underline">
                  run #{runNumber(run.retry_of)}
                </a>
                , started by {run.started_by}
              </>
            ) : run.parent ? (
              <>
                Called by{" "}
                <a href={`#/runs/${run.parent.run_id}`} className="font-medium text-accent hover:underline">
                  {run.parent.runbook_name} #{runNumber(run.parent.run_id)}
                </a>
                , for {run.started_by}
              </>
            ) : (
              <>
                {run.trigger === "manual" ? "Started" : run.trigger === "adhoc" ? "Run" : run.trigger === "api" ? "Started with an API token" : `Triggered by ${run.trigger},`} by {run.started_by}
              </>
            )}{" "}
            {timeAgo(run.created_at, now)}
            {hostNames.length > 0 && <> · on {hostNames.length > 3 ? `${hostNames.length} hosts` : hostNames.join(", ")}</>}
            {run.secrets?.length > 0 && <> · secrets: <span className="font-mono text-xs">{run.secrets.join(", ")}</span> (masked in output)</>}
            {run.run_timeout_seconds && <> · stops after {duration(run.run_timeout_seconds * 1000)}</>}
          </p>
        </div>
        <div className={canRun ? "flex items-center gap-2" : "hidden"}>
          {active ? (
            <Button onClick={cancel} disabled={cancelling} className="text-rose-600 dark:text-rose-400">
              <CircleStop className="size-4" /> {cancelling ? "Cancelling..." : "Cancel run"}
            </Button>
          ) : (
            <>
              {unfinished.length > 0 && (
                <Button disabled={retrying} onClick={retry} title={`Run again on ${unfinished.join(", ")}`}>
                  <Redo2 className="size-3.5" /> {retrying ? "Starting..." : `Retry ${unfinished.length} host${unfinished.length === 1 ? "" : "s"}`}
                </Button>
              )}
              {canEdit && (
                <Button onClick={remove} disabled={deleting} aria-label="Delete this run" title="Delete this run and its output">
                  <Trash2 className="size-4" />
                </Button>
              )}
              {run.adhoc ? (
                canEdit && (
                  <>
                    <Button onClick={() => go(`runbooks/new/run-${run.id}`)} title="Start a runbook from this command, its hosts and settings">
                      <BookPlus className="size-4" /> Save as runbook
                    </Button>
                    <Button variant="primary" onClick={() => go(`run-command/${run.id}`)} title="Open the command to change it or run it again">
                      <RotateCcw className="size-3.5" /> Run again
                    </Button>
                  </>
                )
              ) : (
                <Button variant="primary" disabled={busy === run.runbook_id} onClick={() => runNow(run.runbook_id, run.inputs)}>
                  <RotateCcw className="size-3.5" /> Run again
                </Button>
              )}
            </>
          )}
        </div>
      </div>

      <Approvals run={run} />
      {(run.error || actionError || runError) && (
        <div className="mb-4">
          <ErrorNote>{actionError ?? runError ?? run.error}</ErrorNote>
        </div>
      )}

      {run.ended && (
        <div
          className={cx(
            "mb-4 flex items-start gap-3 rounded-xl border px-4 py-3 text-sm",
            run.ended.status === "failed" ? "border-rose-500/40 bg-rose-500/10 text-rose-800 dark:text-rose-200" : "border-line bg-surface-2 text-ink-2",
          )}
        >
          <CircleStop className="mt-0.5 size-4 shrink-0" />
          <span className="min-w-0 break-words">
            Ended early as {run.ended.status} by the step "{run.ended.step}" on {run.ended.host}
            {run.ended.message ? `: ${run.ended.message}` : "."}
          </span>
        </div>
      )}

      {(run.skipped_hosts?.length ?? 0) > 0 && (
        <div className="mb-4 rounded-xl border border-amber-500/40 bg-amber-500/10 px-4 py-3 text-sm text-amber-800 dark:text-amber-200">
          Skipped {run.skipped_hosts!.join(", ")}: only listed by an inventory source, so nothing can reach {run.skipped_hosts!.length === 1 ? "it" : "them"} yet. Install the agent to include {run.skipped_hosts!.length === 1 ? "it" : "them"}.
        </div>
      )}

      {(run.not_picked?.length ?? 0) > 0 && (
        <div data-testid="not-picked" className="mb-4 rounded-xl bg-surface-2 px-4 py-3 text-sm text-ink-2">
          This run was to go to {run.hosts.length} of {run.hosts.length + run.not_picked!.length} hosts, chosen by chance. Left out this time: {run.not_picked!.join(", ")}.
        </div>
      )}

      {Object.keys(run.shared ?? {}).length > 0 && (
        <Card className="mb-4 rounded-2xl px-5 py-4">
          <div className="text-xs text-muted">Shared values, read by every host as {"{{ shared.<name> }}"}</div>
          <dl className="mt-2 flex flex-wrap gap-x-6 gap-y-2 text-sm">
            {Object.entries(run.shared!).map(([k, v]) => (
              <div key={k} className="flex min-w-0 items-baseline gap-2">
                <dt className="font-mono text-xs text-muted">{k}</dt>
                <dd className="min-w-0 truncate font-medium" title={v}>
                  {v === "" ? <span className="text-muted">empty</span> : v}
                </dd>
              </div>
            ))}
          </dl>
        </Card>
      )}

      {inputs.length > 0 && (
        <Card className="mb-4 rounded-2xl px-5 py-4">
          <div className="text-xs text-muted">Inputs</div>
          <dl className="mt-2 flex flex-wrap gap-x-6 gap-y-2 text-sm">
            {inputs.map(([k, v]) => {
              const file = (run.files ?? []).find((f) => f.input === k);
              return (
                <div key={k} className="flex min-w-0 items-baseline gap-2">
                  <dt className="font-mono text-xs text-muted">{k}</dt>
                  <dd className="min-w-0 truncate font-medium" title={file ? `${file.name}, ${file.size} bytes, SHA-256 ${file.sha256}` : v}>
                    {v === "" ? <span className="text-muted">empty</span> : v}
                    {file && (
                      <span data-testid={`run-file-${k}`} className="ml-2 text-xs font-normal text-muted">
                        {size(file.size)}, SHA-256 <span className="font-mono">{file.sha256.slice(0, 12)}</span>
                      </span>
                    )}
                  </dd>
                </div>
              );
            })}
          </dl>
        </Card>
      )}

      <div className="mb-4 grid grid-cols-2 gap-3 md:grid-cols-4">
        {[
          ["Elapsed", run.started_at ? duration(runDuration(run, now)) : "Waiting to start"],
          ["Steps", `${done} of ${run.steps.length} succeeded`],
          ["Last exit code", lastExit === undefined || lastExit === null ? "None yet" : String(lastExit)],
          ["Step timeout", duration(run.timeout_seconds * 1000)],
        ].map(([k, v]) => (
          <Card key={k} className="rounded-2xl px-5 py-4">
            <div className="text-xs text-muted">{k}</div>
            <div className="mt-0.5 truncate text-sm font-semibold tabular-nums">{v}</div>
          </Card>
        ))}
      </div>

      <Card className="mb-4 rounded-2xl p-5">
        <ol className="grid gap-3" style={{ gridTemplateColumns: `repeat(${Math.min(run.steps.length, 6)}, minmax(0, 1fr))` }}>
          {run.steps.map((s, i) => (
            <li key={i} className="min-w-0">
              <div className={cx("h-1 rounded-full", barTone[s.status])} />
              <div className="mt-2 flex items-center gap-1.5 text-xs">
                <StepIcon s={s.status} />
                <span className={cx("truncate font-medium", (s.status === "pending" || s.status === "skipped") && "text-muted")}>{multi ? `${s.host_name}: ${s.name}` : s.name}</span>
              </div>
            </li>
          ))}
        </ol>
      </Card>

      <div className="grid grid-cols-1 items-start gap-4 xl:grid-cols-[300px_minmax(0,1fr)]">
        <div className="space-y-4">
          <Card>
            <CardHeader title="Steps" hint="Click a step to filter the output" />
            <ul className="space-y-1 px-3 pb-4 sm:px-5">
              {run.steps.map((s, i) => {
                const took = s.started_at ? (s.finished_at ?? now) - s.started_at : null;
                const firstOfHost = i % perHost === 0;
                return (
                  <li key={i}>
                    {firstOfHost && (multi || s.host_id !== "local") && (
                      <div className={cx("flex items-center gap-2 px-3 pb-1 text-xs font-semibold text-muted", i > 0 && "mt-3")}>
                        <Server className="size-3.5" /> {s.host_name}
                      </div>
                    )}
                    <button
                      onClick={() => setStepFilter((f) => (f === i ? null : i))}
                      className={cx("flex w-full items-center gap-3 rounded-xl px-3 py-2.5 text-left text-sm", stepFilter === i ? "bg-accent-soft" : "hover:bg-surface-2")}
                    >
                      <StepIcon s={s.status} />
                      <span className="min-w-0 flex-1">
                        <span className="block truncate font-medium">{s.name}</span>
                        <span className="block truncate font-mono text-[11px] text-muted">
                          {s.end ? (s.end.scope === "run" ? "ends the run" : "ends this host's steps") : s.refresh ? "refreshes the inventory" : s.copy ? `copy to ${s.copy.to}` : s.call ? "calls a runbook" : s.approval ? "waits for approval" : s.http ? `${s.http.method} ${s.http.url}` : s.plugin ? `${s.plugin.name}: ${s.plugin.step}${s.plugin_version ? ` (${s.plugin_version})` : ""}` : s.run.split("\n")[0]}
                        </span>
                      </span>
                      <span className="text-right text-xs text-muted tabular-nums">
                        {took !== null && <span className="block">{duration(took)}</span>}
                        {s.exit_code !== null && <span className="block">exit {s.exit_code}</span>}
                        {(s.attempts ?? 0) > 1 && <span className="block">{s.attempts} tries</span>}
                        {s.status === "failed" && s.continue_on_error && <span className="block">continued</span>}
                      </span>
                    </button>
                    {s.child_run_id && (
                      <a href={`#/runs/${s.child_run_id}`} className="ml-[42px] inline-flex items-center gap-1 pb-1 text-[11px] font-medium text-accent hover:underline">
                        Open called run #{runNumber(s.child_run_id)} <ArrowUpRight className="size-3" />
                      </a>
                    )}
                    {s.message && (
                      <p className={cx("mb-1.5 ml-[42px] mr-3 rounded-lg px-2.5 py-1.5 text-[11.5px] leading-snug break-words", s.status === "failed" ? "bg-rose-500/10 text-rose-700 dark:text-rose-300" : "bg-surface-2 text-ink-2")}>{s.message}</p>
                    )}
                    <StepOutputs step={s} />
                  </li>
                );
              })}
            </ul>
          </Card>
          <RunNotices runId={run.id} active={active} />
        </div>

        <div className="flex min-h-[460px] flex-col overflow-hidden rounded-[22px] bg-term text-term-ink shadow-soft">
          <div className="flex flex-wrap items-center gap-2 border-b border-white/10 px-4 py-3">
            <span className="flex items-center gap-2 text-xs font-medium text-white/80">
              {active && <span className="live-dot size-2 rounded-full bg-emerald-400 text-emerald-400" />}
              {active ? "Live output" : "Output"}
              <span className="text-white/40">{shown.length === lines.length ? `${lines.length} lines` : `${shown.length} of ${lines.length} lines`}</span>
            </span>
            {stepFilter !== null && (
              <button onClick={() => setStepFilter(null)} className="rounded bg-white/15 px-2 py-0.5 font-mono text-[11px] text-white">
                {multi && `${run.steps[stepFilter]?.host_name} `}step {stepNo(stepFilter)} ×
              </button>
            )}
            {multi && (
              <select
                aria-label="Host"
                value={hostFilter ?? ""}
                onChange={(e) => setHostFilter(e.target.value || null)}
                className="h-7 rounded-md bg-white/5 px-2 text-xs text-white outline-none [&>option]:text-black"
              >
                <option value="">All hosts</option>
                {[...new Set(run.steps.map((s) => s.host_name))].map((h) => (
                  <option key={h} value={h}>
                    {h}
                  </option>
                ))}
              </select>
            )}
            <div className="flex-1" />
            {/* It gives way before the buttons go to a second row, and takes room when there is some. */}
            <label className="flex h-7 max-w-40 min-w-0 grow basis-24 items-center gap-1.5 rounded-md bg-white/5 px-2">
              <Search className="size-3.5 shrink-0 text-white/40" />
              <input
                value={q}
                onChange={(e) => {
                  setQ(e.target.value);
                  setMatchAt(0);
                }}
                onKeyDown={(e) => {
                  if (e.key === "Enter") {
                    e.preventDefault();
                    step(e.shiftKey ? -1 : 1);
                  }
                }}
                placeholder="Find in output"
                aria-label="Find in output"
                className="w-full min-w-0 bg-transparent text-xs text-ellipsis text-white outline-none placeholder:text-white/35"
              />
              {needle && <span className="text-[11px] whitespace-nowrap text-white/50 tabular-nums">{matches.length ? `${Math.min(matchAt + 1, matches.length)}/${matches.length}` : "0"}</span>}
            </label>
            {needle && (
              <>
                <button onClick={() => step(-1)} aria-label="Previous match" title="Previous match (Shift+Enter)" className="flex size-7 items-center justify-center rounded-md text-white/60 hover:text-white">
                  <ChevronUp className="size-3.5" />
                </button>
                <button onClick={() => step(1)} aria-label="Next match" title="Next match (Enter)" className="flex size-7 items-center justify-center rounded-md text-white/60 hover:text-white">
                  <ChevronDown className="size-3.5" />
                </button>
                <ToggleButton on={onlyMatches} onClick={() => setOnlyMatches((v) => !v)} title="Only lines that match">
                  <Filter className="size-3.5" />
                </ToggleButton>
              </>
            )}
            {!run.exact_order && (
              <ToggleButton on={errorsOnly} onClick={() => setErrorsOnly((v) => !v)} title="Only errors (stderr and failure messages)">
                <TriangleAlert className="size-3.5" /> Errors
              </ToggleButton>
            )}
            {hasQuiet && (
              <ToggleButton on={showQuiet} onClick={() => setShowQuiet((v) => !v)} title="Show quiet lines (a failed step's are always shown)">
                <VolumeX className="size-3.5" /> Quiet
              </ToggleButton>
            )}
            <ToggleButton on={wrap} onClick={() => setWrap((v) => !v)} title="Wrap long lines">
              <WrapText className="size-3.5" />
            </ToggleButton>
            <ToggleButton on={times} onClick={() => setTimes((v) => !v)} title="Show times">
              <Clock3 className="size-3.5" />
            </ToggleButton>
            <ToggleButton on={follow} onClick={() => setFollow((f) => !f)} title="Follow new output">
              <ArrowDownToLine className="size-3.5" />
            </ToggleButton>
            <a
              href={`/api/v1/runs/${encodeURIComponent(run.id)}/logs.txt?${new URLSearchParams({
                ...(stepFilter !== null ? { step: String(stepFilter) } : {}),
                ...(hostFilter ? { host: hostFilter } : {}),
                ...(errorsOnly ? { errors: "true" } : {}),
              }).toString()}`}
              className="flex size-7 items-center justify-center rounded-md text-white/60 hover:text-white"
              aria-label="Download output"
              title={stepFilter !== null || hostFilter || errorsOnly ? "Download these lines" : "Download the output"}
            >
              <Download className="size-3.5" />
            </a>
          </div>
          <div
            ref={logRef}
            onWheel={(e) => {
              if (!(e.deltaY > 0 && pin.current === "end")) release();
            }}
            onTouchMove={release}
            onPointerDown={release}
            onScroll={onBoxScroll}
            className={cx("scroll-thin max-h-[640px] flex-1 overflow-y-auto py-2 font-mono text-[12.5px] leading-6", !wrap && "overflow-x-auto")}
          >
            <div ref={contentRef}>
              {rows.map((row) => {
                const columns = multi ? (times ? "grid-cols-[64px_minmax(0,88px)_28px_minmax(0,1fr)]" : "grid-cols-[minmax(0,88px)_28px_minmax(0,1fr)]") : times ? "grid-cols-[64px_44px_minmax(0,1fr)]" : "grid-cols-[44px_minmax(0,1fr)]";
                if (row.kind === "fold") {
                  return (
                    <button
                      key={`q${row.first}`}
                      type="button"
                      data-fold={row.first}
                      onClick={() => setOpenFolds((s) => new Set(s).add(row.first))}
                      title="Show these lines"
                      className={cx("grid w-full gap-3 px-4 text-left text-white/35 hover:bg-white/[0.04] hover:text-white/70", columns)}
                    >
                      {times && <span />}
                      {multi && <span className="truncate text-sky-300/40">{row.host}</span>}
                      <span>#{stepNo(row.step)}</span>
                      <span className="flex items-center gap-1.5">
                        <VolumeX className="size-3" /> {row.count} quiet {row.count === 1 ? "line" : "lines"}
                      </span>
                    </button>
                  );
                }
                if (row.kind === "block") {
                  const first = row.lines[0];
                  const drawn = row.raw ? null : renderView(row.view, row.lines.map((l) => l.line));
                  const problem = drawn && "problem" in drawn ? drawn.problem : null;
                  const toggle = () =>
                    setRawBlocks((s) => {
                      const next = new Set(s);
                      if (!next.delete(row.id)) next.add(row.id);
                      return next;
                    });
                  return (
                    <div key={`b${row.id}`} data-block={row.id} data-view={row.view} className="px-4 py-1">
                      <div className="flex flex-wrap items-center gap-x-2 gap-y-0.5 text-[11.5px] text-white/45">
                        {times && <span className="tabular-nums">{clock(first.ts)}</span>}
                        {multi && <span className="text-sky-300/70">{first.host}</span>}
                        <span>#{stepNo(first.step)}</span>
                        <span className="rounded bg-white/10 px-1.5 font-sans font-medium text-white/70">{VIEW_LABEL[row.view]}</span>
                        {drawn && "what" in drawn && <span className="font-sans">{drawn.what}</span>}
                        {problem && <span className="font-sans text-amber-300/80">{problem}</span>}
                        {needle ? (
                          <span className="font-sans">Shown as text while you search.</span>
                        ) : (
                          !problem && (
                            <button type="button" onClick={toggle} className="rounded px-1 font-sans text-white/60 underline decoration-white/25 hover:text-white">
                              {row.raw ? `Show as ${VIEW_LABEL[row.view]}` : "Show as text"}
                            </button>
                          )
                        )}
                      </div>
                      {drawn && "node" in drawn && <div className="mt-1 mb-1.5 max-w-full rounded-lg border border-white/10 bg-white/[0.03] text-term-ink">{drawn.node}</div>}
                      {problem && (
                        <div className="mt-1 mb-1.5">
                          {row.lines.map((l) => (
                            <div key={l.seq} data-seq={l.seq} className={wrap ? "break-words whitespace-pre-wrap" : "whitespace-pre"}>
                              {l.line || " "}
                            </div>
                          ))}
                        </div>
                      )}
                    </div>
                  );
                }
                const l = row.line;
                const current = needle && matches[matchAt] === l.seq;
                return (
                  <div
                    key={l.seq}
                    data-seq={l.seq}
                    data-quiet={l.quiet ? "true" : undefined}
                    style={{ contentVisibility: "auto", containIntrinsicSize: "auto 24px" }}
                    className={cx("grid gap-3 px-4 hover:bg-white/[0.04]", current && "bg-amber-300/15", columns, !wrap && "w-max min-w-full")}
                  >
                    {times && <span className="text-white/30 tabular-nums">{clock(l.ts)}</span>}
                    {multi && (
                      <span className="truncate text-sky-300/70" title={l.host}>
                        {l.host}
                      </span>
                    )}
                    <span className="text-white/35">#{stepNo(l.step)}</span>
                    <span className={cx(wrap ? "break-words whitespace-pre-wrap" : "whitespace-pre", l.stream === "stderr" && "text-amber-300", l.stream === "system" && "text-violet-300", row.dim && "opacity-60")}>
                      <MarkedText text={l.line} marks={l.marks} q={needle} />
                    </span>
                  </div>
                );
              })}
              {active && (
                <div className="px-4 text-white/40">
                  <span className="inline-block h-4 w-2 animate-pulse bg-white/60" />
                </div>
              )}
              {!active && shown.length === 0 && (
                <div className="px-4 py-6 text-white/40">
                  {lines.length ? "No lines match." : run.output_removed_at ? `The output was removed on ${new Date(run.output_removed_at).toLocaleDateString()} by this workspace's retention policy; the run's steps and results are kept.` : "No output."}
                </div>
              )}
            </div>
          </div>
        </div>
      </div>
    </>
  );
}
