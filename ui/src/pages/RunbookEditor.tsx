import { useEffect, useState, type FormEvent, type ReactNode } from "react";
import { ArrowDown, ArrowLeft, ArrowUp, CalendarClock, Check, ChevronDown, CircleStop, Eye, FileText, Globe, Hand, KeyRound, ListFilter, Plus, Puzzle, RefreshCw, Save, ScanText, Server, SlidersHorizontal, Tag as TagIcon, Terminal, Trash2, Workflow, X } from "lucide-react";
import {
  api,
  CONDITION_OPS,
  HIGHLIGHT_COLORS,
  VIEW_KINDS,
  VIEW_WORDS,
  outputWords,
  conditionWords,
  defaultRollout,
  HTTP_METHODS,
  LOCAL_HOST_ID,
  MAX_OUTPUT_LINES,
  RUNBOOK_STATES,
  runsOnServer,
  secretEnvName,
  stepId,
  stepKind,
  useData,
  type ApprovalStep,
  type CallStep,
  type Capture,
  type Condition,
  type Connection,
  type CopyStep,
  type EndStep,
  type FailurePolicy,
  type Host,
  type Highlight,
  type HighlightColor,
  type HttpStep,
  type OutputOptions,
  type Quiet,
  type ViewKind,
  type InputDef,
  type InputKind,
  type PluginSettingDef,
  type PluginStep,
  type RefreshStep,
  type Rollout,
  type Runbook,
  type RunbookInput,
  type Schedule,
  type Step,
  type StepKind,
  type StepPlugin,
  type Targets,
} from "../api";
import { ConnectionPicker } from "../components/Connections";
import { Button, Card, cx, ErrorNote, PageHeader, StatusDot } from "../components/ui";
import { stepOptions } from "./RunbookDetail";
import { when, durationText } from "../format";
import { templates } from "../templates";
import { go } from "../router";
import { cleanNotification, NotificationsEditor } from "../components/Notifications";
import { useFollowWorkspace } from "../session";

const blank: RunbookInput = {
  name: "",
  description: "",
  tags: [],
  inputs: [],
  steps: [{ name: "", run: "" }],
  on_step_failure: "stop",
  secrets: [],
  targets: { hosts: [], tags: [] },
  timeout_seconds: 600,
};

const kinds: { id: InputKind; label: string }[] = [
  { id: "text", label: "Text" },
  { id: "number", label: "Number" },
  { id: "boolean", label: "Yes or no" },
  { id: "choice", label: "Choice" },
  { id: "secret", label: "Secret" },
  { id: "file", label: "File" },
];

const newInput = (): InputDef => ({ name: "", label: "", description: "", type: "text", required: false, default: null, choices: [], pattern: null });

/** The slug the server makes from a name: `Restart the web tier` gives `restart-the-web-tier`. */
function slugFromName(name: string): string {
  return name
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+/, "")
    .slice(0, 60)
    .replace(/-+$/, "");
}

/** A number of seconds stays a number; "10m" and the like go to the server as written. */
export function durationValue(text: string): number | string | null {
  const t = text.trim();
  if (t === "") return null;
  return /^\d+$/.test(t) ? Number(t) : t;
}

/** Tidy the editor's working copy into what the API expects. */
function cleanInput(d: InputDef): InputDef {
  return {
    ...d,
    name: d.name.trim(),
    choices: d.type === "choice" ? d.choices.map((c) => c.trim()).filter(Boolean) : [],
    pattern: (d.type === "text" || d.type === "secret") && d.pattern?.trim() ? d.pattern : null,
    default: d.type === "secret" || d.type === "file" || d.default === null || d.default === "" ? null : d.default,
  };
}

function toggle(list: string[], item: string) {
  return list.includes(item) ? list.filter((x) => x !== item) : [...list, item];
}

/** Where the steps run: the OpSkills server, or chosen hosts and host tags. */
/** The hosts a filter expression matches now, asked of the server as you type. */
function useFilterPreview(filter: string) {
  const [state, setState] = useState<{ ids: string[]; names: string[]; error: string | null }>({ ids: [], names: [], error: null });
  useEffect(() => {
    const f = filter.trim();
    if (!f) {
      setState({ ids: [], names: [], error: null });
      return;
    }
    const timer = setTimeout(() => {
      api.hosts(f).then(
        (hs) => setState({ ids: hs.map((h) => h.id), names: hs.map((h) => h.name), error: null }),
        (e) => setState({ ids: [], names: [], error: e instanceof Error ? e.message : String(e) }),
      );
    }, 300);
    return () => clearTimeout(timer);
  }, [filter]);
  return state;
}

export function RunOn({ targets, onChange, onHosts, setOnHosts }: { targets: Targets; onChange: (t: Targets) => void; onHosts: boolean; setOnHosts: (v: boolean) => void }) {
  const hosts = useData(() => api.hosts(), []);
  const others = (hosts.data ?? []).filter((h) => !h.builtin);
  // Only hosts the agent reaches can be picked by name; listed-only hosts come in by tag or filter.
  const enrolled = others.filter((h) => h.reach !== "listed");
  const hostTags = [...new Set(others.flatMap((h) => h.tags))].sort();
  const onServer = !onHosts;
  const preview = useFilterPreview(targets.filter ?? "");
  const picks = (h: (typeof others)[number]) => targets.hosts.includes(h.id) || h.tags.some((t) => targets.tags.includes(t)) || preview.ids.includes(h.id);
  const matched = enrolled.filter(picks);
  const skipped = others.filter((h) => h.reach === "listed" && picks(h));
  const count = matched.length + (targets.hosts.includes(LOCAL_HOST_ID) ? 1 : 0);
  const chip = (on: boolean) => cx("flex h-8 items-center gap-1.5 rounded-lg px-2.5 text-xs", on ? "bg-accent text-accent-ink" : "bg-surface-2 text-ink-2 hover:bg-surface-3");

  return (
    <Card className="p-6">
      <div className="flex items-center justify-between gap-3">
        <p className="text-sm font-medium">Run on</p>
        <a href="#/hosts" className="text-xs font-medium text-accent hover:underline">
          Manage hosts
        </a>
      </div>
      <div role="radiogroup" aria-label="Run on" className="mt-3 grid grid-cols-2 gap-1 rounded-xl bg-surface-2 p-1">
        {[
          {
            on: onServer,
            label: "OpSkills server",
            pick: () => {
              setOnHosts(false);
              onChange({ hosts: [], tags: [], filter: "" });
            },
          },
          {
            on: !onServer,
            label: "Hosts",
            pick: () => {
              if (onServer && enrolled.length === 1) onChange({ hosts: [enrolled[0].id], tags: [] });
              setOnHosts(true);
            },
          },
        ].map((o) => (
          <button key={o.label} type="button" role="radio" aria-checked={o.on} onClick={o.pick} className={cx("h-9 rounded-lg text-xs font-medium", o.on ? "bg-surface text-accent shadow-sm" : "text-muted hover:text-ink")}>
            {o.label}
          </button>
        ))}
      </div>
      {onServer ? (
        <p className="mt-3 text-xs text-muted">Steps run on the OpSkills server itself, as the user the server runs as.</p>
      ) : others.length === 0 ? (
        <p className="mt-3 text-xs text-muted">
          No hosts yet.{" "}
          <a href="#/hosts" className="font-medium text-accent hover:underline">
            Add a host
          </a>{" "}
          first, then pick it here.
        </p>
      ) : (
        <div className="mt-4 space-y-4">
          <div>
            <p className="text-xs font-medium text-muted">Hosts</p>
            <div className="mt-2 flex flex-wrap gap-2">
              <button type="button" aria-pressed={targets.hosts.includes(LOCAL_HOST_ID)} onClick={() => onChange({ ...targets, hosts: toggle(targets.hosts, LOCAL_HOST_ID) })} className={chip(targets.hosts.includes(LOCAL_HOST_ID))}>
                <Server className="size-3.5" /> OpSkills server
              </button>
              {enrolled.map((h) => {
                const on = targets.hosts.includes(h.id);
                return (
                  <button key={h.id} type="button" aria-pressed={on} onClick={() => onChange({ ...targets, hosts: toggle(targets.hosts, h.id) })} className={chip(on)}>
                    {on ? <Check className="size-3.5" /> : <StatusDot status={h.online ? "online" : "offline"} />}
                    {h.name}
                  </button>
                );
              })}
            </div>
          </div>
          {hostTags.length > 0 && (
            <div>
              <p className="text-xs font-medium text-muted">Or every host tagged</p>
              <div className="mt-2 flex flex-wrap gap-2">
                {hostTags.map((t) => {
                  const on = targets.tags.includes(t);
                  return (
                    <button key={t} type="button" aria-pressed={on} onClick={() => onChange({ ...targets, tags: toggle(targets.tags, t) })} className={chip(on)}>
                      {on ? <Check className="size-3.5" /> : <TagIcon className="size-3.5" />}
                      {t}
                    </button>
                  );
                })}
              </div>
            </div>
          )}
          <div>
            <label className="text-xs font-medium text-muted" htmlFor="rb-filter">
              Or hosts matching
            </label>
            <input
              id="rb-filter"
              value={targets.filter ?? ""}
              onChange={(e) => onChange({ ...targets, filter: e.target.value })}
              placeholder="tags:web !name:db-*"
              spellCheck={false}
              className="mt-2 h-10 w-full rounded-xl bg-surface-2 px-3 font-mono text-xs outline-none focus:ring-2 focus:ring-accent"
            />
            <p className="mt-1.5 text-xs text-muted">
              {preview.error ? (
                <span className="text-rose-600 dark:text-rose-400">{preview.error}</span>
              ) : targets.filter?.trim() ? (
                preview.names.length ? (
                  `Matches ${preview.names.join(", ")} now, and any host enrolled later that fits.`
                ) : (
                  "Matches no host now."
                )
              ) : (
                <>
                  Keys: tags, name, hostname, os, arch, or an attribute like env. <code className="font-mono">!</code> excludes, <code className="font-mono">*</code> is a wildcard, commas mean any of.
                </>
              )}
            </p>
          </div>
          <div>
            <label className="text-xs font-medium text-muted" htmlFor="rb-pick">
              Only some of them
            </label>
            <input
              id="rb-pick"
              type="number"
              min={1}
              max={1000}
              value={targets.pick ?? ""}
              onChange={(e) => onChange({ ...targets, pick: Number(e.target.value) >= 1 ? Math.floor(Number(e.target.value)) : undefined })}
              placeholder="All of them"
              className="mt-2 h-10 w-full rounded-xl bg-surface-2 px-3 text-sm outline-none focus:ring-2 focus:ring-accent"
            />
            <p className="mt-1.5 text-xs text-muted">A number of hosts. Each run goes to that many of the hosts above, chosen by chance, and says which it left out.</p>
          </div>
          <p className={cx("text-xs", count ? "text-muted" : "text-amber-700 dark:text-amber-300")}>
            {count
              ? targets.pick && targets.pick < count
                ? `Runs on ${targets.pick} of ${count} hosts, chosen anew for each run. Choose how below, under Rollout.`
                : `Runs on ${count} host${count === 1 ? "" : "s"} now. Choose how below, under Rollout.`
              : skipped.length
                ? "No host the agent reaches matches yet."
                : "Pick at least one host or tag, or enter a filter that matches a host."}
          </p>
          {skipped.length > 0 && (
            <p className="text-xs text-amber-700 dark:text-amber-300">
              {skipped.map((h) => h.name).join(", ")} {skipped.length === 1 ? "is" : "are"} only listed by an inventory source, so runs skip {skipped.length === 1 ? "it" : "them"} until the agent is installed.
            </p>
          )}
        </div>
      )}
    </Card>
  );
}

const field = "h-11 w-full rounded-xl bg-surface-2 px-4 text-sm outline-none focus:ring-2 focus:ring-accent";
const smallLabel = "text-xs font-medium text-muted";

/** How a run spreads over several hosts. */
export function RolloutCard({ rollout, stepPolicy, onChange }: { rollout: Rollout; stepPolicy: FailurePolicy; onChange: (r: Rollout) => void }) {
  const set = (patch: Partial<Rollout>) => onChange({ ...rollout, ...patch });
  const modes: { id: Rollout["mode"]; label: string; hint: string }[] = [
    { id: "sequential", label: "One by one", hint: "Each host runs all steps, then the next host starts." },
    { id: "parallel", label: "In parallel", hint: "Many hosts at once, up to the limit you set." },
    { id: "batches", label: "In batches", hint: "A group of hosts at a time; the next group starts when it's done." },
    { id: "tiers", label: "In tiers", hint: "Hosts with the same value of an attribute together; the next value starts when all of them are done. Replicas, then the primary." },
  ];
  const many = rollout.mode === "parallel" || rollout.mode === "tiers";
  return (
    <Card className="space-y-4 p-6">
      <div>
        <p className="text-sm font-medium">Rollout</p>
        <div role="radiogroup" aria-label="Rollout" className="mt-3 grid grid-cols-2 gap-1 rounded-xl bg-surface-2 p-1">
          {modes.map((m) => (
            <button
              key={m.id}
              type="button"
              role="radio"
              aria-checked={rollout.mode === m.id}
              onClick={() => set({ mode: m.id, batch_size: m.id === "batches" ? (rollout.batch_size ?? "25%") : undefined, max_parallel: m.id === "parallel" || m.id === "tiers" ? rollout.max_parallel : 0 })}
              className={cx("h-9 rounded-lg text-xs font-medium", rollout.mode === m.id ? "bg-surface text-accent shadow-sm" : "text-muted hover:text-ink")}
            >
              {m.label}
            </button>
          ))}
        </div>
        <p className="mt-2 text-xs text-muted">{modes.find((m) => m.id === rollout.mode)?.hint}</p>
      </div>
      {rollout.mode === "tiers" && (
        <div>
          <label className={smallLabel} htmlFor="ro-tier">
            Tiers by
          </label>
          <input id="ro-tier" required value={rollout.order_by ?? ""} placeholder="role" onChange={(e) => set({ order_by: e.target.value })} spellCheck={false} className={`mt-1.5 font-mono ${field}`} />
          <p className="mt-1.5 text-xs text-muted">A host attribute, like role or rank. Each of its values is a tier, in the order below; hosts without it are the last tier.</p>
        </div>
      )}
      {many && (
        <div>
          <label className={smallLabel} htmlFor="ro-max">
            {rollout.mode === "tiers" ? "Most hosts of a tier at once" : "Most hosts at once"}
          </label>
          <input id="ro-max" type="number" min={0} max={1000} value={rollout.max_parallel || ""} placeholder="All of them" onChange={(e) => set({ max_parallel: Number(e.target.value) || 0 })} className={`mt-1.5 ${field}`} />
        </div>
      )}
      <div className="grid grid-cols-2 gap-3">
        {rollout.mode !== "tiers" && (
          <div>
            <label className={smallLabel} htmlFor="ro-order-by">
              Order hosts by
            </label>
            <input id="ro-order-by" value={rollout.order_by ?? ""} placeholder="As listed" onChange={(e) => set({ order_by: e.target.value })} spellCheck={false} className={`mt-1.5 font-mono ${field}`} />
          </div>
        )}
        {(rollout.order_by ?? "").trim() !== "" && (
          <div className={rollout.mode === "tiers" ? "col-span-2" : undefined}>
            <label className={smallLabel} htmlFor="ro-order">
              {rollout.mode === "tiers" ? "Tiers go" : "Going"}
            </label>
            <select id="ro-order" value={rollout.order ?? "ascending"} onChange={(e) => set({ order: e.target.value as Rollout["order"] })} className={`mt-1.5 ${field}`}>
              <option value="ascending">Lowest first</option>
              <option value="descending">Highest first</option>
            </select>
          </div>
        )}
      </div>
      {rollout.mode !== "tiers" && (
        <p className="-mt-2 text-xs text-muted">
          <code className="font-mono">name</code>, or a host attribute like rank. Lowest first runs 1 before 2, then a before b: numbers by size, then other values as text. Hosts without the value run last. Left empty, hosts run as the Hosts page lists them.
        </p>
      )}
      {rollout.mode === "batches" && (
        <div>
          <label className={smallLabel} htmlFor="ro-batch">
            Batch size
          </label>
          <input id="ro-batch" required value={rollout.batch_size ?? ""} placeholder="5 or 25%" onChange={(e) => set({ batch_size: e.target.value })} className={`mt-1.5 ${field}`} />
          <p className="mt-1.5 text-xs text-muted">A number of hosts, or a percentage of the run's hosts (rounded up).</p>
        </div>
      )}
      <div className="grid grid-cols-2 gap-3">
        <div>
          <label className={smallLabel} htmlFor="ro-canary">
            Canary hosts
          </label>
          <input id="ro-canary" type="number" min={0} max={1000} value={rollout.canary || ""} placeholder="None" onChange={(e) => set({ canary: Number(e.target.value) || 0 })} className={`mt-1.5 ${field}`} />
        </div>
        <div>
          <label className={smallLabel} htmlFor="ro-pause">
            Pause between
          </label>
          <input id="ro-pause" value={typeof rollout.pause_seconds === "number" ? durationText(rollout.pause_seconds) : rollout.pause_seconds} placeholder="No pause" onChange={(e) => set({ pause_seconds: durationValue(e.target.value) ?? 0 })} className={`mt-1.5 ${field}`} />
        </div>
      </div>
      <p className="-mt-2 text-xs text-muted">Canary hosts are the first in the order, and run on their own. The pause comes after the canary and between batches or tiers, like 30s or 5m.</p>
      <div>
        <label className={smallLabel} htmlFor="ro-fail">
          If a host fails
        </label>
        <select
          id="ro-fail"
          value={rollout.on_host_failure ?? ""}
          onChange={(e) => set({ on_host_failure: (e.target.value || undefined) as Rollout["on_host_failure"] })}
          className={`mt-1.5 ${field}`}
        >
          <option value="">{stepPolicy === "finish_then_fail" ? "Keep going (default)" : "Skip the rest (default)"}</option>
          <option value="stop">Skip the rest</option>
          <option value="continue">Keep going</option>
        </select>
        <p className="mt-1.5 text-xs text-muted">
          "Skip the rest" means hosts that haven't started are skipped; hosts already running always finish. The default follows "When a step fails". Either way, the run ends as failed.
        </p>
      </div>
    </Card>
  );
}

/** Only the fields that apply to the chosen mode, as the API expects. */
export function cleanRollout(r: Rollout | undefined): Rollout {
  if (!r) return { ...defaultRollout };
  const out: Rollout = { mode: r.mode, canary: Number(r.canary) || 0, pause_seconds: typeof r.pause_seconds === "string" ? (durationValue(r.pause_seconds) ?? 0) : (r.pause_seconds ?? 0) };
  if (r.mode === "parallel" || r.mode === "tiers") out.max_parallel = Number(r.max_parallel) || 0;
  if (r.order_by?.trim()) {
    out.order_by = r.order_by.trim();
    if (r.order === "descending") out.order = "descending";
  }
  if (r.mode === "batches") {
    const b = String(r.batch_size ?? "").trim();
    out.batch_size = /^\d+$/.test(b) ? Number(b) : b;
  }
  if (r.on_host_failure) out.on_host_failure = r.on_host_failure;
  return out;
}

const cronPresets: { cron: string; label: string }[] = [
  { cron: "*/15 * * * *", label: "Every 15 minutes" },
  { cron: "0 * * * *", label: "Every hour" },
  { cron: "0 3 * * *", label: "Every day at 03:00" },
  { cron: "0 9 * * 1-5", label: "Weekdays at 09:00" },
  { cron: "0 6 * * 1", label: "Mondays at 06:00" },
];

const localZone = Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC";
const zones = (() => {
  const list = typeof Intl.supportedValuesOf === "function" ? Intl.supportedValuesOf("timeZone") : [];
  return ["UTC", ...list.filter((z) => z !== "UTC")];
})();

/** "2026-11-27T09:30" in the viewer's time zone, for a datetime-local field. */
function toLocalInput(ms: number) {
  const d = new Date(ms - new Date(ms).getTimezoneOffset() * 60_000);
  return d.toISOString().slice(0, 16);
}

const newSchedule = (): Schedule => ({ id: "", name: "", cron: "0 3 * * *", timezone: localZone, enabled: true, inputs: {} });

/** The next times a cron expression fires, asked of the server as you type. */
function useCronPreview(cron: string | undefined, timezone: string) {
  const [state, setState] = useState<{ next: number[]; error: string | null }>({ next: [], error: null });
  useEffect(() => {
    if (cron === undefined) return;
    const timer = setTimeout(() => {
      api.previewSchedule(cron, timezone).then(
        (r) => setState({ next: r.next, error: null }),
        (e) => setState({ next: [], error: e instanceof Error ? e.message : String(e) }),
      );
    }, 300);
    return () => clearTimeout(timer);
  }, [cron, timezone]);
  return state;
}

function ScheduleCard({ s, index, inputs, onChange, onRemove }: { s: Schedule; index: number; inputs: InputDef[]; onChange: (s: Schedule) => void; onRemove: () => void }) {
  const repeat = s.cron !== undefined;
  const preview = useCronPreview(s.cron, s.timezone);
  const preset = cronPresets.find((p) => p.cron === s.cron?.trim().replace(/\s+/g, " "));
  const fillable = inputs.filter((d) => d.type !== "secret" && d.type !== "file");
  return (
    <Card className="space-y-4 p-5 sm:p-6">
      <div className="flex flex-wrap items-center gap-3">
        <div role="radiogroup" aria-label={`Schedule ${index + 1} kind`} className="inline-flex gap-1 rounded-xl bg-surface-2 p-1">
          {[
            { on: repeat, label: "Repeat", pick: () => onChange({ ...s, cron: s.cron ?? "0 3 * * *", at: undefined }) },
            { on: !repeat, label: "Once", pick: () => onChange({ ...s, cron: undefined, at: s.at ?? Date.now() + 3_600_000 }) },
          ].map((o) => (
            <button key={o.label} type="button" role="radio" aria-checked={o.on} onClick={o.pick} className={cx("h-8 rounded-lg px-3 text-xs font-medium", o.on ? "bg-surface text-accent shadow-sm" : "text-muted hover:text-ink")}>
              {o.label}
            </button>
          ))}
        </div>
        <input value={s.name} onChange={(e) => onChange({ ...s, name: e.target.value })} placeholder="Name (optional), like nightly" aria-label={`Schedule ${index + 1} name`} className={`${field} h-9 flex-1 min-w-[10rem]`} />
        <label className="flex items-center gap-2 text-sm">
          <input type="checkbox" checked={s.enabled} onChange={(e) => onChange({ ...s, enabled: e.target.checked })} className="size-4 accent-accent" />
          On
        </label>
        <button type="button" onClick={onRemove} className="rounded-lg p-2 text-muted hover:text-rose-600" aria-label={`Remove schedule ${index + 1}`}>
          <Trash2 className="size-4" />
        </button>
      </div>
      {repeat ? (
        <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
          <div>
            <label className={smallLabel} htmlFor={`sc-preset-${index}`}>
              When
            </label>
            <select id={`sc-preset-${index}`} value={preset?.cron ?? ""} onChange={(e) => e.target.value && onChange({ ...s, cron: e.target.value })} className={`mt-1.5 ${field}`}>
              {cronPresets.map((p) => (
                <option key={p.cron} value={p.cron}>
                  {p.label}
                </option>
              ))}
              <option value="">Custom</option>
            </select>
          </div>
          <div>
            <label className={smallLabel} htmlFor={`sc-cron-${index}`}>
              Cron expression
            </label>
            <input id={`sc-cron-${index}`} value={s.cron} onChange={(e) => onChange({ ...s, cron: e.target.value })} spellCheck={false} className={`mt-1.5 font-mono ${field}`} />
          </div>
          <div>
            <label className={smallLabel} htmlFor={`sc-tz-${index}`}>
              Time zone
            </label>
            <select id={`sc-tz-${index}`} value={s.timezone} onChange={(e) => onChange({ ...s, timezone: e.target.value })} className={`mt-1.5 ${field}`}>
              {(zones.includes(s.timezone) ? zones : [s.timezone, ...zones]).map((z) => (
                <option key={z} value={z}>
                  {z}
                </option>
              ))}
            </select>
          </div>
          <div className="text-xs text-muted sm:pt-6">
            {preview.error ? (
              <span className="text-rose-600 dark:text-rose-400">{preview.error}</span>
            ) : preview.next.length ? (
              <>Next, in your time: {preview.next.slice(0, 3).map(when).join(" · ")}</>
            ) : (
              "Minute, hour, day of month, month, day of week."
            )}
          </div>
        </div>
      ) : (
        <div>
          <label className={smallLabel} htmlFor={`sc-at-${index}`}>
            Run once at (your time)
          </label>
          <input
            id={`sc-at-${index}`}
            type="datetime-local"
            value={s.at ? toLocalInput(s.at) : ""}
            onChange={(e) => onChange({ ...s, at: e.target.value ? new Date(e.target.value).getTime() : undefined })}
            className={`mt-1.5 ${field} sm:max-w-xs`}
          />
        </div>
      )}
      {fillable.length > 0 && (
        <div className="grid grid-cols-1 gap-4 rounded-xl bg-surface-2/60 p-4 sm:grid-cols-2">
          {fillable.map((d) => (
            <div key={d.name}>
              <label className={smallLabel} htmlFor={`sc-in-${index}-${d.name}`}>
                {d.label || d.name}
                {d.required && d.default === null && <span className="text-rose-600"> *</span>}
              </label>
              {d.type === "choice" || d.type === "boolean" ? (
                <select id={`sc-in-${index}-${d.name}`} value={s.inputs[d.name] ?? ""} onChange={(e) => onChange({ ...s, inputs: { ...s.inputs, [d.name]: e.target.value } })} className={`mt-1.5 ${field} bg-surface`}>
                  <option value="">{d.default !== null ? `Default (${d.default})` : "Choose"}</option>
                  {(d.type === "boolean" ? ["true", "false"] : d.choices).map((c) => (
                    <option key={c} value={c}>
                      {c}
                    </option>
                  ))}
                </select>
              ) : (
                <input id={`sc-in-${index}-${d.name}`} value={s.inputs[d.name] ?? ""} onChange={(e) => onChange({ ...s, inputs: { ...s.inputs, [d.name]: e.target.value } })} placeholder={d.default !== null ? `Default: ${d.default}` : ""} className={`mt-1.5 ${field} bg-surface`} />
              )}
            </div>
          ))}
          <p className="text-xs text-muted sm:col-span-2">Values for the runs this schedule starts. Secret inputs can't be scheduled.</p>
        </div>
      )}
    </Card>
  );
}

/** Repeating and one-time runs. */
function SchedulesEditor({ schedules, inputs, onChange }: { schedules: Schedule[]; inputs: InputDef[]; onChange: (s: Schedule[]) => void }) {
  return (
    <div className="space-y-4">
      <div>
        <h3 className="pt-4 text-[19px] font-semibold">Schedules</h3>
        <p className="mt-1 text-sm text-muted">Run this runbook by itself, on repeat or once. Times missed while the server is down are skipped.</p>
      </div>
      {schedules.map((s, i) => (
        <ScheduleCard key={s.id || `new-${i}`} s={s} index={i} inputs={inputs} onChange={(n) => onChange(schedules.map((x, k) => (k === i ? n : x)))} onRemove={() => onChange(schedules.filter((_, k) => k !== i))} />
      ))}
      <button
        type="button"
        onClick={() => onChange([...schedules, newSchedule()])}
        className="flex h-11 items-center gap-2 rounded-xl border border-dashed border-line-strong px-4 text-sm text-muted hover:border-accent hover:text-accent"
      >
        <CalendarClock className="size-4" /> Add schedule
      </button>
    </div>
  );
}

/** Only the values the API needs: no empty inputs, and one of cron or at. */
function cleanSchedule(s: Schedule): Schedule {
  const inputs = Object.fromEntries(Object.entries(s.inputs).filter(([, v]) => v !== ""));
  return s.cron !== undefined ? { ...s, at: undefined, cron: s.cron.trim(), inputs } : { ...s, cron: undefined, inputs };
}

/** Values people fill in when they start a run. */
function InputsEditor({ inputs, onChange }: { inputs: InputDef[]; onChange: (inputs: InputDef[]) => void }) {
  const set = (i: number, patch: Partial<InputDef>) => onChange(inputs.map((d, k) => (k === i ? { ...d, ...patch } : d)));
  const example = inputs.find((d) => d.name.trim())?.name.trim() ?? "service";
  return (
    <div className="space-y-4">
      <div>
        <h3 className="text-[19px] font-semibold">Inputs</h3>
        <p className="mt-1 text-sm text-muted">
          Values asked for when someone starts a run. Use <code className="font-mono text-xs text-ink-2">{`{{ inputs.${example} }}`}</code> in a command (it becomes one safely quoted word), or{" "}
          <code className="font-mono text-xs text-ink-2">"$OPSKILLS_INPUT_{example.toUpperCase()}"</code>.
        </p>
      </div>
      {inputs.map((d, i) => (
        <Card key={i} className="grid grid-cols-1 gap-4 p-5 sm:grid-cols-2 sm:p-6">
          <div>
            <label className={smallLabel} htmlFor={`in-name-${i}`}>
              Name
            </label>
            <input id={`in-name-${i}`} required value={d.name} onChange={(e) => set(i, { name: e.target.value.toLowerCase() })} placeholder="service_name" spellCheck={false} className={`mt-1.5 font-mono ${field}`} />
          </div>
          <div>
            <label className={smallLabel} htmlFor={`in-label-${i}`}>
              Label
            </label>
            <input id={`in-label-${i}`} value={d.label} onChange={(e) => set(i, { label: e.target.value })} placeholder="Service to restart" className={`mt-1.5 ${field}`} />
          </div>
          <div>
            <label className={smallLabel} htmlFor={`in-type-${i}`}>
              Type
            </label>
            <select id={`in-type-${i}`} value={d.type} onChange={(e) => set(i, { type: e.target.value as InputKind, default: null })} className={`mt-1.5 ${field}`}>
              {kinds.map((k) => (
                <option key={k.id} value={k.id}>
                  {k.label}
                </option>
              ))}
            </select>
          </div>
          {d.type === "file" && (
            <p className="self-end pb-3 text-xs text-muted">
              Whoever starts a run uploads the file. It is put on every host of the run before the first step, and a step reads its path as <code className="font-mono">{`{{ inputs.${d.name || "name"} }}`}</code>.
            </p>
          )}
          {d.type !== "secret" && d.type !== "file" && (
            <div>
              <label className={smallLabel} htmlFor={`in-default-${i}`}>
                Default
              </label>
              {d.type === "boolean" ? (
                <select id={`in-default-${i}`} value={d.default ?? ""} onChange={(e) => set(i, { default: e.target.value || null })} className={`mt-1.5 ${field}`}>
                  <option value="">None</option>
                  <option value="true">Yes</option>
                  <option value="false">No</option>
                </select>
              ) : (
                <input id={`in-default-${i}`} value={d.default ?? ""} onChange={(e) => set(i, { default: e.target.value })} inputMode={d.type === "number" ? "decimal" : undefined} className={`mt-1.5 ${field}`} />
              )}
            </div>
          )}
          {d.type === "choice" && (
            <div className="sm:col-span-2">
              <label className={smallLabel} htmlFor={`in-choices-${i}`}>
                Choices, one per line
              </label>
              <textarea
                id={`in-choices-${i}`}
                rows={Math.min(8, Math.max(3, d.choices.length + 1))}
                value={d.choices.join("\n")}
                onChange={(e) => set(i, { choices: e.target.value.split("\n") })}
                className="mt-1.5 w-full resize-y rounded-xl bg-surface-2 px-4 py-3 text-sm outline-none focus:ring-2 focus:ring-accent"
              />
            </div>
          )}
          {(d.type === "text" || d.type === "secret") && (
            <div className="sm:col-span-2">
              <label className={smallLabel} htmlFor={`in-pattern-${i}`}>
                Must match (regular expression, optional)
              </label>
              <input id={`in-pattern-${i}`} value={d.pattern ?? ""} onChange={(e) => set(i, { pattern: e.target.value })} placeholder="[a-z0-9-]+" spellCheck={false} className={`mt-1.5 font-mono ${field}`} />
            </div>
          )}
          <div className="sm:col-span-2">
            <label className={smallLabel} htmlFor={`in-desc-${i}`}>
              Help text
            </label>
            <input id={`in-desc-${i}`} value={d.description} onChange={(e) => set(i, { description: e.target.value })} placeholder="Shown under the field when starting a run" className={`mt-1.5 ${field}`} />
          </div>
          <div className="flex items-center justify-between gap-3 sm:col-span-2">
            <label className="flex items-center gap-2 text-sm">
              <input type="checkbox" checked={d.required} onChange={(e) => set(i, { required: e.target.checked })} className="size-4 accent-accent" />
              Required
            </label>
            <button type="button" onClick={() => onChange(inputs.filter((_, k) => k !== i))} className="flex items-center gap-1.5 rounded-lg px-2 py-1 text-xs text-muted hover:text-rose-600" aria-label={`Remove input ${d.name || i + 1}`}>
              <Trash2 className="size-3.5" /> Remove
            </button>
          </div>
        </Card>
      ))}
      <button
        type="button"
        onClick={() => onChange([...inputs, newInput()])}
        className="flex h-11 items-center gap-2 rounded-xl border border-dashed border-line-strong px-4 text-sm text-muted hover:border-accent hover:text-accent"
      >
        <Plus className="size-4" /> Add input
      </button>
    </div>
  );
}

/** Timeout, retries and error handling for one step. */
function StepOptions({ step, index, onChange }: { step: Step; index: number; onChange: (patch: Partial<Step>) => void }) {
  const summary = stepOptions(step);
  const [open, setOpen] = useState(summary.length > 0);
  return (
    <div className="mt-3">
      <button type="button" onClick={() => setOpen((o) => !o)} aria-expanded={open} className="flex items-center gap-1.5 text-xs font-medium text-muted hover:text-ink">
        <SlidersHorizontal className="size-3.5" /> Options
        {!open && summary.length > 0 && <span className="font-normal">: {summary.join(", ")}</span>}
        <ChevronDown className={cx("size-3.5 transition-transform", open && "rotate-180")} />
      </button>
      {open && (
        <div className="mt-3 grid grid-cols-1 gap-4 rounded-xl bg-surface-2/60 p-4 sm:grid-cols-3">
          <div className="sm:col-span-3">
            <label className={smallLabel} htmlFor={`st-id-${index}`}>
              Step id
            </label>
            <input
              id={`st-id-${index}`}
              value={step.id ?? ""}
              onChange={(e) => onChange({ id: e.target.value.toLowerCase().replace(/[^a-z0-9_]/g, "_").slice(0, 40) })}
              placeholder={stepId({ name: step.name }, index)}
              spellCheck={false}
              className={`mt-1.5 font-mono ${field} bg-surface sm:max-w-xs`}
            />
            <p className="mt-1.5 text-xs text-muted">What later steps call this step when they read its outputs. Left empty, it comes from the step's name, so give it one of your own if you may rename the step.</p>
          </div>
          <div>
            <label className={smallLabel} htmlFor={`st-timeout-${index}`}>
              Timeout
            </label>
            <input
              id={`st-timeout-${index}`}
              value={step.timeout_seconds ?? ""}
              onChange={(e) => onChange({ timeout_seconds: durationValue(e.target.value) })}
              placeholder="Runbook default"
              className={`mt-1.5 ${field} bg-surface`}
            />
          </div>
          <div>
            <label className={smallLabel} htmlFor={`st-retries-${index}`}>
              Retries
            </label>
            <input
              id={`st-retries-${index}`}
              type="number"
              min={0}
              max={10}
              value={step.retries ?? 0}
              onChange={(e) => onChange({ retries: Math.max(0, Math.min(10, Number(e.target.value) || 0)) })}
              className={`mt-1.5 ${field} bg-surface`}
            />
          </div>
          <div>
            <label className={smallLabel} htmlFor={`st-delay-${index}`}>
              Wait between tries
            </label>
            <input
              id={`st-delay-${index}`}
              value={step.retry_delay_seconds || ""}
              onChange={(e) => onChange({ retry_delay_seconds: durationValue(e.target.value) ?? 0 })}
              placeholder="No wait"
              disabled={!step.retries}
              className={`mt-1.5 ${field} bg-surface disabled:opacity-50`}
            />
          </div>
          <label className="flex items-start gap-2 text-sm sm:col-span-3">
            <input type="checkbox" checked={!!step.continue_on_error} onChange={(e) => onChange({ continue_on_error: e.target.checked })} className="mt-0.5 size-4 accent-accent" />
            <span>
              Continue on error
              <span className="block text-xs text-muted">If this step still fails, record it and carry on as if it had succeeded.</span>
            </span>
          </label>
          <p className="text-xs text-muted sm:col-span-3">Durations: seconds, or with a unit, like 90s, 10m, 2h or 1h30m.</p>
        </div>
      )}
    </div>
  );
}

const kindsOfStep: { id: StepKind; label: string; icon: typeof Terminal }[] = [
  { id: "run", label: "Command", icon: Terminal },
  { id: "copy", label: "Copy a file", icon: FileText },
  { id: "call", label: "Call a runbook", icon: Workflow },
  { id: "http", label: "HTTP request", icon: Globe },
  { id: "approval", label: "Wait for approval", icon: Hand },
  { id: "plugin", label: "Plugin", icon: Puzzle },
  { id: "refresh", label: "Refresh inventory", icon: RefreshCw },
  { id: "end", label: "End the run", icon: CircleStop },
];

/** The change that makes `step` a step of kind `k`, keeping what it had of that kind. */
function asKind(step: Step, k: StepKind): Partial<Step> {
  return {
    copy: k === "copy" ? (step.copy ?? { to: "", content: "" }) : undefined,
    call: k === "call" ? (step.call ?? { runbook: "", inputs: {} }) : undefined,
    http: k === "http" ? (step.http ?? { method: "GET", url: "" }) : undefined,
    approval: k === "approval" ? (step.approval ?? { message: "", required: 1 }) : undefined,
    plugin: k === "plugin" ? (step.plugin ?? { name: "", step: "", settings: {} }) : undefined,
    end: k === "end" ? (step.end ?? { status: "succeeded", message: "", scope: "host" }) : undefined,
    refresh: k === "refresh" ? (step.refresh ?? {}) : undefined,
  };
}

const smallField = "h-10 w-full rounded-lg bg-surface px-3 text-sm outline-none focus:ring-2 focus:ring-accent";
const monoField = "h-10 w-full rounded-lg bg-surface px-3 font-mono text-[13px] outline-none focus:ring-2 focus:ring-accent";

/** How a runbook's state reads after "is" or "is not". */
const stateWords: Record<(typeof RUNBOOK_STATES)[number], string> = {
  running: "running now",
  succeeded: "succeeded last time",
  failed: "failed last time",
  cancelled: "cancelled last time",
  never: "never run",
};

/** The conditions a step runs under: all must hold, or the step is skipped. */
function WhenFields({ step, index, runbooks, onChange }: { step: Step; index: number; runbooks: Runbook[]; onChange: (patch: Partial<Step>) => void }) {
  const rows = step.when ?? [];
  const [open, setOpen] = useState(rows.length > 0);
  const set = (k: number, patch: Partial<Condition>) => onChange({ when: rows.map((c, j) => (j === k ? { ...c, ...patch } : c)) });
  const n = index + 1;
  return (
    <div className="mt-3">
      <button type="button" onClick={() => setOpen((o) => !o)} aria-expanded={open} className="flex max-w-full items-center gap-1.5 text-left text-xs font-medium text-muted hover:text-ink">
        <ListFilter className="size-3.5 shrink-0" /> Only when
        {!open && rows.length > 0 && <span className="min-w-0 truncate font-normal">: {rows.map(conditionWords).join(", and ")}</span>}
        <ChevronDown className={cx("size-3.5 shrink-0 transition-transform", open && "rotate-180")} />
      </button>
      {open && (
        <div className="mt-3 space-y-3 rounded-xl bg-surface-2/60 p-4">
          {rows.length === 0 && <p className="text-xs text-muted">This step always runs. With a condition it runs only when the condition holds; otherwise it is skipped and the run goes on.</p>}
          {rows.map((c, k) => {
            const aboutRunbook = c.runbook !== undefined;
            const takesTo = c.op !== "empty" && c.op !== "not_empty";
            return (
              <div key={k} className={cx("space-y-2", k > 0 && "border-t border-line pt-3")}>
                <div className="grid grid-cols-[minmax(0,1fr)_36px] gap-2 sm:grid-cols-[112px_minmax(0,1fr)_36px] sm:items-center">
                  <select
                    aria-label={`Step ${n} condition ${k + 1} compares`}
                    value={aboutRunbook ? "runbook" : "value"}
                    onChange={(e) => set(k, e.target.value === "runbook" ? { value: undefined, runbook: "", op: "equals", to: "succeeded" } : { runbook: undefined, value: "", op: "equals", to: "" })}
                    className={smallField}
                  >
                    <option value="value">Value</option>
                    <option value="runbook">Runbook</option>
                  </select>
                  {aboutRunbook ? (
                    <select
                      aria-label={`Step ${n} condition ${k + 1} runbook`}
                      value={c.runbook}
                      onChange={(e) => set(k, { runbook: e.target.value })}
                      className={`order-3 col-span-2 sm:order-none sm:col-span-1 ${smallField}`}
                    >
                      <option value="">Choose a runbook</option>
                      {c.runbook && !runbooks.some((r) => r.slug === c.runbook) && <option value={c.runbook}>{c.runbook}</option>}
                      {runbooks.map((r) => (
                        <option key={r.id} value={r.slug}>
                          {r.name}
                        </option>
                      ))}
                    </select>
                  ) : (
                    <input
                      aria-label={`Step ${n} condition ${k + 1} value`}
                      value={c.value ?? ""}
                      onChange={(e) => set(k, { value: e.target.value })}
                      placeholder="{{ inputs.env }}"
                      spellCheck={false}
                      className={`order-3 col-span-2 sm:order-none sm:col-span-1 ${monoField}`}
                    />
                  )}
                  <button type="button" onClick={() => onChange({ when: rows.filter((_, j) => j !== k) })} className="justify-self-end rounded-lg p-2 text-muted hover:text-rose-600" aria-label={`Remove condition ${k + 1} of step ${n}`}>
                    <X className="size-4" />
                  </button>
                </div>
                <div className="grid grid-cols-1 gap-2 sm:grid-cols-[170px_minmax(0,1fr)] sm:pr-11">
                  <select aria-label={`Step ${n} condition ${k + 1} comparison`} value={c.op} onChange={(e) => set(k, { op: e.target.value as Condition["op"] })} className={smallField}>
                    {CONDITION_OPS.filter((o) => !aboutRunbook || o.id === "equals" || o.id === "not_equals").map((o) => (
                      <option key={o.id} value={o.id}>
                        {o.words}
                      </option>
                    ))}
                  </select>
                  {aboutRunbook ? (
                    <select aria-label={`Step ${n} condition ${k + 1} state`} value={c.to ?? "succeeded"} onChange={(e) => set(k, { to: e.target.value })} className={smallField}>
                      {RUNBOOK_STATES.map((state) => (
                        <option key={state} value={state}>
                          {stateWords[state]}
                        </option>
                      ))}
                    </select>
                  ) : takesTo ? (
                    <input
                      aria-label={`Step ${n} condition ${k + 1} compared with`}
                      value={c.to ?? ""}
                      onChange={(e) => set(k, { to: e.target.value })}
                      placeholder={c.op === "matches" || c.op === "not_matches" ? "^2\\.\\d+" : c.op === "greater_than" || c.op === "less_than" ? "10" : "prod"}
                      spellCheck={false}
                      className={monoField}
                    />
                  ) : null}
                </div>
              </div>
            );
          })}
          <button
            type="button"
            onClick={() => onChange({ when: [...rows, { value: "", op: "equals", to: "" }] })}
            disabled={rows.length >= 10}
            className="flex h-9 items-center gap-1.5 rounded-lg border border-dashed border-line-strong px-3 text-xs font-medium text-muted hover:border-accent hover:text-accent disabled:opacity-50"
          >
            <Plus className="size-3.5" /> Add a condition
          </button>
          <p className="text-xs text-muted">
            {rows.length > 1 && "Every condition must hold. "}
            Compare run values like <code className={mono}>{"{{ inputs.env }}"}</code> or <code className={mono}>{"{{ host.name }}"}</code>, an earlier step's output, or how it ended: <code className={mono}>{"{{ steps.<id>.status }}"}</code> is
            succeeded, failed or skipped. An output or shared value nobody set counts as empty. "matches" takes a regular expression.
          </p>
        </div>
      )}
    </div>
  );
}

/** Outputs a command step takes from what it printed. */
function CaptureFields({ step, index, onChange }: { step: Step; index: number; onChange: (patch: Partial<Step>) => void }) {
  const rows = step.capture ?? [];
  const [open, setOpen] = useState(rows.length > 0);
  const set = (k: number, patch: Partial<Capture>) => onChange({ capture: rows.map((c, j) => (j === k ? { ...c, ...patch } : c)) });
  const n = index + 1;
  const id = stepId(step, index);
  return (
    <div className="mt-3">
      <button type="button" onClick={() => setOpen((o) => !o)} aria-expanded={open} className="flex max-w-full items-center gap-1.5 text-left text-xs font-medium text-muted hover:text-ink">
        <ScanText className="size-3.5 shrink-0" /> Capture outputs
        {!open && rows.length > 0 && <span className="min-w-0 truncate font-normal">: {rows.map((c) => c.name).join(", ")}</span>}
        <ChevronDown className={cx("size-3.5 shrink-0 transition-transform", open && "rotate-180")} />
      </button>
      {open && (
        <div className="mt-3 space-y-3 rounded-xl bg-surface-2/60 p-4">
          {rows.length === 0 && <p className="text-xs text-muted">Take a value out of what the command prints, without changing the command: with a pattern, or from JSON it prints.</p>}
          {rows.map((c, k) => {
            const fromJson = c.json !== undefined;
            return (
              <div key={k} className={cx("grid grid-cols-[minmax(0,1fr)_36px] gap-2 sm:grid-cols-[minmax(0,1fr)_150px_36px] sm:items-center", k > 0 && "border-t border-line pt-3")}>
                <input
                  aria-label={`Step ${n} capture ${k + 1} name`}
                  value={c.name}
                  onChange={(e) => set(k, { name: e.target.value.replace(/[^A-Za-z0-9_-]/g, "_").slice(0, 64) })}
                  placeholder="version"
                  spellCheck={false}
                  className={monoField}
                />
                <select
                  aria-label={`Step ${n} capture ${k + 1} from`}
                  value={fromJson ? "json" : "regex"}
                  onChange={(e) => set(k, e.target.value === "json" ? { regex: undefined, json: "" } : { json: undefined, regex: "" })}
                  className={`order-3 col-span-2 sm:order-none sm:col-span-1 ${smallField}`}
                >
                  <option value="regex">Pattern</option>
                  <option value="json">JSON place</option>
                </select>
                <button type="button" onClick={() => onChange({ capture: rows.filter((_, j) => j !== k) })} className="justify-self-end rounded-lg p-2 text-muted hover:text-rose-600" aria-label={`Remove capture ${k + 1} of step ${n}`}>
                  <X className="size-4" />
                </button>
                <input
                  aria-label={`Step ${n} capture ${k + 1} ${fromJson ? "place" : "pattern"}`}
                  value={(fromJson ? c.json : c.regex) ?? ""}
                  onChange={(e) => set(k, fromJson ? { json: e.target.value } : { regex: e.target.value })}
                  placeholder={fromJson ? "items.0.id" : "nginx/(\\d+\\.\\d+\\.\\d+)"}
                  spellCheck={false}
                  className={`order-4 col-span-2 sm:order-none sm:col-span-3 ${monoField}`}
                />
                <label className="order-5 col-span-2 flex items-center gap-2 text-xs text-ink-2 sm:order-none sm:col-span-3">
                  <input type="checkbox" checked={!!c.shared} onChange={(e) => set(k, { shared: e.target.checked })} className="size-4 accent-accent" />
                  Share with every host of the run
                </label>
              </div>
            );
          })}
          <button
            type="button"
            onClick={() => onChange({ capture: [...rows, { name: "", regex: "" }] })}
            disabled={rows.length >= 10}
            className="flex h-9 items-center gap-1.5 rounded-lg border border-dashed border-line-strong px-3 text-xs font-medium text-muted hover:border-accent hover:text-accent disabled:opacity-50"
          >
            <Plus className="size-3.5" /> Add a capture
          </button>
          <p className="text-xs text-muted">
            A pattern is a regular expression looked for in everything the step printed: the value is its first group in brackets, or the whole match. A JSON place is a path into the JSON the command prints. Later steps read it as{" "}
            <code className={mono}>{`{{ steps.${id}.outputs.<name> }}`}</code>; shared with every host, any host's later steps read <code className={mono}>{"{{ shared.<name> }}"}</code>. Nothing found sets nothing, and the step still succeeds.
          </p>
        </div>
      )}
    </div>
  );
}

/** A step that asks inventory sources for their hosts now. */
function RefreshFields({ refresh, index, onChange }: { refresh: RefreshStep; index: number; onChange: (r: RefreshStep) => void }) {
  return (
    <div className="mt-4">
      <label className={smallLabel} htmlFor={`refresh-sources-${index}`}>
        Sources
      </label>
      <input
        id={`refresh-sources-${index}`}
        value={refresh.sources_text ?? (refresh.sources ?? []).join(", ")}
        onChange={(e) => onChange({ ...refresh, sources_text: e.target.value })}
        placeholder="Every source that is on"
        className={`mt-1.5 ${field}`}
      />
      <p className="mt-1.5 text-xs text-muted">
        Names of this workspace's inventory sources, separated by commas; left empty, every source that is on. They are asked for their hosts now, on the OpSkills server, once for the run however many hosts it has, and the
        step fails when a source fails. Runs that start after it find the new hosts, like a runbook this one calls next; this run keeps the hosts it started with.
      </p>
    </div>
  );
}

/** A step that ends its host's steps, or the run, here. */
function EndFields({ end, index, onChange }: { end: EndStep; index: number; onChange: (e: EndStep) => void }) {
  return (
    <div className="mt-4 space-y-4">
      <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
        <div>
          <label className={smallLabel} htmlFor={`end-scope-${index}`}>
            What ends here
          </label>
          <select id={`end-scope-${index}`} value={end.scope ?? "host"} onChange={(e) => onChange({ ...end, scope: e.target.value as EndStep["scope"] })} className={`mt-1.5 ${field}`}>
            <option value="host">This host's steps</option>
            <option value="run">The whole run</option>
          </select>
        </div>
        <div>
          <label className={smallLabel} htmlFor={`end-status-${index}`}>
            It ends as
          </label>
          <select id={`end-status-${index}`} value={end.status ?? "succeeded"} onChange={(e) => onChange({ ...end, status: e.target.value as EndStep["status"] })} className={`mt-1.5 ${field}`}>
            <option value="succeeded">Succeeded</option>
            <option value="failed">Failed</option>
          </select>
        </div>
      </div>
      <div>
        <label className={smallLabel} htmlFor={`end-message-${index}`}>
          Message
        </label>
        <input id={`end-message-${index}`} value={end.message ?? ""} onChange={(e) => onChange({ ...end, message: e.target.value })} placeholder="Already at {{ inputs.version }}." maxLength={500} className={`mt-1.5 ${field}`} />
        <p className="mt-1.5 text-xs text-muted">
          {(end.scope ?? "host") === "run"
            ? "Nothing more starts on any host: steps already going finish, and hosts that haven't started are skipped. The run ends as chosen, unless something already failed."
            : "The host's remaining steps are skipped and it ends as chosen; other hosts go on."}{" "}
          Put it behind a condition under Only when, or it ends things every time.
        </p>
      </div>
    </div>
  );
}

/** One setting of a plugin's step. A secret setting is one of the runbook's secrets. */
function PluginSettingField({ def, id, value, secrets, onChange, onPickSecret }: { def: PluginSettingDef; id: string; value: string; secrets: string[]; onChange: (v: string) => void; onPickSecret: (name: string) => void }) {
  const mark = def.required && !def.default ? <span className="text-rose-600"> *</span> : null;
  if (def.type === "boolean") {
    return (
      <label className="flex items-start gap-3 text-sm sm:col-span-2">
        <input
          type="checkbox"
          checked={(value || def.default) === "true"}
          // An empty value means the default, so a box that is on by default is turned
          // off by saying false, and one that is off by default is turned on by saying true.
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
  const wide = def.type === "block" || def.type === "text";
  return (
    <div className={wide ? "sm:col-span-2" : undefined}>
      <label className={smallLabel} htmlFor={id}>
        {def.label}
        {mark}
      </label>
      {def.type === "block" ? (
        <textarea
          id={id}
          value={value}
          onChange={(e) => onChange(e.target.value)}
          rows={Math.min(20, Math.max(4, value.split("\n").length + 1))}
          spellCheck={false}
          className="mt-1.5 w-full resize-y rounded-xl bg-term px-4 py-3 font-mono text-[13px] leading-relaxed text-term-ink outline-none placeholder:text-white/30 focus:ring-2 focus:ring-accent"
        />
      ) : def.type === "choice" ? (
        <select id={id} value={value || def.default || ""} onChange={(e) => onChange(e.target.value)} className={`mt-1.5 ${field} bg-surface`}>
          {!def.default && <option value="">Choose...</option>}
          {(def.choices ?? []).map((c) => (
            <option key={c} value={c}>
              {c}
            </option>
          ))}
        </select>
      ) : def.type === "secret" ? (
        <select
          id={id}
          value={value}
          onChange={(e) => {
            onChange(e.target.value);
            if (e.target.value) onPickSecret(e.target.value);
          }}
          className={`mt-1.5 font-mono ${field} bg-surface`}
        >
          <option value="">{def.required ? "Choose a secret" : "None"}</option>
          {secrets.map((n) => (
            <option key={n} value={n}>
              {n}
            </option>
          ))}
        </select>
      ) : (
        <input id={id} value={value} onChange={(e) => onChange(e.target.value)} placeholder={def.default ? `Default: ${def.default}` : def.type === "list" ? "comma separated" : ""} spellCheck={false} className={`mt-1.5 ${field} bg-surface`} />
      )}
      {(def.help || def.type === "secret") && (
        <p className="mt-1.5 text-xs text-muted">
          {def.help}
          {def.type === "secret" && " A vault secret: it is added to this runbook's secrets, and the plugin gets its value."}
        </p>
      )}
    </div>
  );
}

/** A plugin's step: which one, its settings, and how far it may reach. */
function PluginFields({
  plugin,
  index,
  plugins,
  loading,
  vaultNames,
  hosts,
  connections,
  onChange,
  onPickSecret,
}: {
  plugin: PluginStep;
  index: number;
  plugins: StepPlugin[];
  loading: boolean;
  vaultNames: string[];
  /** The workspace's plugin connections. */
  connections: Connection[] | undefined;
  /** The workspace's hosts with the agent: where the plugin can run besides the server. */
  hosts: Host[];
  onChange: (p: PluginStep) => void;
  onPickSecret: (name: string) => void;
}) {
  const [more, setMore] = useState(false);
  const owner = plugins.find((p) => p.name === plugin.name);
  const item = owner?.steps.find((s) => s.name === plugin.step);
  const settings = plugin.settings ?? {};
  const chosen = plugin.name ? `${plugin.name}/${plugin.step}` : "";
  if (!loading && plugins.length === 0 && !plugin.name) {
    return <p className="mt-4 rounded-xl border border-dashed border-line-strong px-4 py-4 text-sm text-muted">No installed plugin has steps. A server admin can install plugins, like Ansible, in Settings &gt; Plugins.</p>;
  }
  // The settings to fill in first: the required ones and those that had a value when the
  // step was opened. The rest wait under "More settings". A setting stays where it is
  // while it is typed in.
  const [filled] = useState(() => new Set(Object.keys(settings).filter((k) => settings[k] !== "")));
  const first = (item?.settings ?? []).filter((d) => d.required || filled.has(d.key));
  const rest = (item?.settings ?? []).filter((d) => !first.includes(d));
  const fieldFor = (d: PluginSettingDef) => (
    <PluginSettingField key={d.key} def={d} id={`plugin-${index}-${d.key}`} value={settings[d.key] ?? ""} secrets={vaultNames} onChange={(v) => onChange({ ...plugin, settings: { ...settings, [d.key]: v } })} onPickSecret={onPickSecret} />
  );
  return (
    <div className="mt-4 space-y-4">
      <div>
        <label className={smallLabel} htmlFor={`plugin-step-${index}`}>
          Step
        </label>
        <select
          id={`plugin-step-${index}`}
          required
          value={chosen}
          onChange={(e) => {
            const [name, step] = e.target.value.split("/");
            onChange({ name: name ?? "", step: step ?? "", settings: {}, on: plugin.on, connection: name === plugin.name ? plugin.connection : undefined });
          }}
          className={`mt-1.5 ${field}`}
        >
          <option value="">Choose a plugin's step</option>
          {plugins.map((p) => (
            <optgroup key={p.name} label={p.title}>
              {p.steps.map((s) => (
                <option key={s.name} value={`${p.name}/${s.name}`}>
                  {p.title}: {s.title}
                </option>
              ))}
            </optgroup>
          ))}
          {plugin.name && !item && <option value={chosen}>{chosen} (not installed)</option>}
        </select>
        {item && (
          <p className="mt-1.5 text-xs text-muted">
            {item.description} {item.scope === "group" ? "It runs once for the hosts that go together in the rollout: all of them when they run all at once, each batch, or one host at a time." : "It runs once for each host."}
          </p>
        )}
        {plugin.name && !item && !loading && <ErrorNote>{owner ? `${owner.title} has no step called ${plugin.step}.` : `The plugin ${plugin.name} isn't installed. A server admin can install it in Settings > Plugins.`}</ErrorNote>}
      </div>
      {item && (
        <div className="grid grid-cols-1 gap-4 rounded-xl bg-surface-2/60 p-4 sm:grid-cols-2">
          <div className="sm:col-span-2">
            <label className={smallLabel} htmlFor={`plugin-on-${index}`}>
              Run the plugin on
            </label>
            <select id={`plugin-on-${index}`} value={plugin.on ?? ""} onChange={(e) => onChange({ ...plugin, on: e.target.value || undefined })} className={`mt-1.5 ${field} bg-surface`}>
              <option value="">The OpSkills server</option>
              {hosts.map((h) => (
                <option key={h.id} value={h.id}>
                  {h.name}
                  {h.online ? "" : " (offline)"}
                </option>
              ))}
              {plugin.on && !hosts.some((h) => h.id === plugin.on) && <option value={plugin.on}>{plugin.on} (not a host with the agent)</option>}
            </select>
            <p className="mt-1.5 text-xs text-muted">
              Where the plugin's program runs, whichever hosts the step is for. On a host with the agent, OpSkills sends the plugin there and what the plugin needs, like Ansible, must be installed on that host; paths in the settings are then paths on
              that host.
            </p>
          </div>
          {owner?.connection && (
            <ConnectionPicker
              id={`plugin-connection-${index}`}
              className="sm:col-span-2"
              plugin={owner.name}
              title={owner.title}
              value={plugin.connection}
              connections={connections}
              onChange={(connection) => onChange({ ...plugin, connection })}
            />
          )}
          {first.map(fieldFor)}
          {item.bridge && (
            <label className="flex items-start gap-3 text-sm sm:col-span-2">
              <input type="checkbox" checked={!!plugin.all_hosts} onChange={(e) => onChange({ ...plugin, all_hosts: e.target.checked || undefined })} className="mt-0.5 size-4 accent-[var(--color-accent)]" />
              <span>
                Reach every host of the workspace
                <span className="block text-xs text-muted">The step still runs for this runbook's hosts, but it can also reach the workspace's other hosts, for example to hand a task to a load balancer. Off, it reaches only the hosts it runs for.</span>
              </span>
            </label>
          )}
          {rest.length > 0 && (
            <div className="sm:col-span-2">
              <button type="button" onClick={() => setMore((m) => !m)} aria-expanded={more} className="flex items-center gap-1.5 text-xs font-medium text-muted hover:text-ink">
                <ChevronDown className={cx("size-3.5 transition-transform", more && "rotate-180")} /> More settings ({rest.length})
              </button>
            </div>
          )}
          {more && rest.map(fieldFor)}
          <p className="text-xs text-muted sm:col-span-2">Text settings can use this runbook's values, like {"{{ inputs.x }}"}, and its secrets as {"{{ secrets.NAME }}"}.</p>
        </div>
      )}
    </div>
  );
}

/** How a later step reads one of this step's outputs. */
function OutputHint({ step, index, children }: { step: Step; index: number; children: (ref: (name: string) => string) => ReactNode }) {
  const id = stepId(step, index);
  return <p className="mt-1.5 text-xs text-muted">{children((name) => `{{ steps.${id}.outputs.${name} }}`)}</p>;
}

const mono = "font-mono text-[11.5px] text-ink-2";

/** An HTTP step's request: method, URL, headers, body and what counts as success. */
function HttpFields({ http, step, index, secrets, onChange }: { http: HttpStep; step: Step; index: number; secrets: string[]; onChange: (h: HttpStep) => void }) {
  const rows: [string, string][] = http.header_rows ?? Object.entries(http.headers ?? {});
  const setRows = (next: [string, string][]) => onChange({ ...http, header_rows: next });
  const hasBody = !["GET", "HEAD"].includes(http.method);
  const expectText = http.expect_text ?? (http.expect ?? []).join(", ");
  return (
    <div className="mt-4 space-y-4">
      <div className="grid grid-cols-1 gap-4 sm:grid-cols-[130px_minmax(0,1fr)]">
        <div>
          <label className={smallLabel} htmlFor={`http-method-${index}`}>
            Method
          </label>
          <select id={`http-method-${index}`} value={http.method} onChange={(e) => onChange({ ...http, method: e.target.value })} className={`mt-1.5 ${field}`}>
            {HTTP_METHODS.map((m) => (
              <option key={m}>{m}</option>
            ))}
          </select>
        </div>
        <div>
          <label className={smallLabel} htmlFor={`http-url-${index}`}>
            URL
          </label>
          <input
            id={`http-url-${index}`}
            required
            value={http.url}
            onChange={(e) => onChange({ ...http, url: e.target.value })}
            placeholder="https://lb.example.com/api/pools/web/members/{{ host.name }}/drain"
            spellCheck={false}
            className={`mt-1.5 font-mono ${field}`}
          />
        </div>
      </div>
      <div>
        <p className={smallLabel}>Headers</p>
        <div className="mt-1.5 space-y-2">
          {rows.map(([name, value], r) => (
            <div key={r} className="flex items-center gap-2">
              <input
                aria-label={`Step ${index + 1} header ${r + 1} name`}
                value={name}
                onChange={(e) => setRows(rows.map((row, k) => (k === r ? [e.target.value, row[1]] : row)))}
                placeholder="Authorization"
                spellCheck={false}
                className="h-10 w-2/5 min-w-0 rounded-xl bg-surface-2 px-3 font-mono text-[13px] outline-none focus:ring-2 focus:ring-accent"
              />
              <input
                aria-label={`Step ${index + 1} header ${r + 1} value`}
                value={value}
                onChange={(e) => setRows(rows.map((row, k) => (k === r ? [row[0], e.target.value] : row)))}
                placeholder={secrets.length ? `Bearer {{ secrets.${secrets[0]} }}` : "Bearer {{ secrets.API_TOKEN }}"}
                spellCheck={false}
                className="h-10 min-w-0 flex-1 rounded-xl bg-surface-2 px-3 font-mono text-[13px] outline-none focus:ring-2 focus:ring-accent"
              />
              <button type="button" onClick={() => setRows(rows.filter((_, k) => k !== r))} className="rounded-lg p-2 text-muted hover:text-rose-600" aria-label={`Remove header ${r + 1}`}>
                <Trash2 className="size-4" />
              </button>
            </div>
          ))}
          <button type="button" onClick={() => setRows([...rows, ["", ""]])} className="flex items-center gap-1.5 text-xs font-medium text-muted hover:text-accent">
            <Plus className="size-3.5" /> Add header
          </button>
        </div>
      </div>
      {hasBody && (
        <div>
          <label className={smallLabel} htmlFor={`http-body-${index}`}>
            Body
          </label>
          <textarea
            id={`http-body-${index}`}
            value={http.body ?? ""}
            onChange={(e) => onChange({ ...http, body: e.target.value })}
            placeholder={'{"wait": true, "host": "{{ host.name }}"}'}
            rows={Math.min(12, Math.max(3, (http.body ?? "").split("\n").length + 1))}
            spellCheck={false}
            className="mt-1.5 w-full resize-y rounded-xl bg-term px-4 py-3 font-mono text-[13px] leading-relaxed text-term-ink outline-none placeholder:text-white/30 focus:ring-2 focus:ring-accent"
          />
          <p className="mt-1.5 text-xs text-muted">A JSON body is sent as JSON, and values are filled in inside its strings, so quotes in a value can't break it. Anything else is sent as text. Up to 64 KB.</p>
        </div>
      )}
      <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
        <div>
          <label className={smallLabel} htmlFor={`http-expect-${index}`}>
            Statuses that count as success
          </label>
          <input id={`http-expect-${index}`} value={expectText} onChange={(e) => onChange({ ...http, expect_text: e.target.value })} placeholder="Any 2xx" spellCheck={false} className={`mt-1.5 ${field}`} />
        </div>
        <label className="flex items-start gap-2 self-end pb-2 text-sm">
          <input type="checkbox" checked={!!http.follow_redirects} onChange={(e) => onChange({ ...http, follow_redirects: e.target.checked })} className="mt-0.5 size-4 accent-accent" />
          <span>
            Follow redirects
            <span className="block text-xs text-muted">Off, a redirect is the answer.</span>
          </span>
        </label>
      </div>
      <p className="text-xs text-muted">
        The OpSkills server sends the request, once for each host the step runs for; nothing is needed on the hosts. The URL, headers and body can use run values like {"{{ host.name }}"}, and this runbook's secrets as{" "}
        <code className={mono}>{`{{ secrets.${secrets[0] ?? "NAME"} }}`}</code>.
      </p>
      <OutputHint step={step} index={index}>
        {(ref) => (
          <>
            Later steps read the answer as <code className={mono}>{ref("status")}</code>, <code className={mono}>{ref("body")}</code> and, from a JSON answer, a place in it like <code className={mono}>{ref("json.id")}</code>.
          </>
        )}
      </OutputHint>
    </div>
  );
}

function StepKindSwitch({ kind, index, onChange }: { kind: StepKind; index: number; onChange: (k: StepKind) => void }) {
  return (
    <div role="radiogroup" aria-label={`Step ${index + 1} type`} className="mt-4 inline-flex flex-wrap gap-1 rounded-xl bg-surface-2 p-1">
      {kindsOfStep.map((k) => (
        <button
          key={k.id}
          type="button"
          role="radio"
          aria-checked={kind === k.id}
          onClick={() => onChange(k.id)}
          className={cx("flex h-8 items-center gap-1.5 rounded-lg px-3 text-xs font-medium", kind === k.id ? "bg-surface text-accent shadow-sm" : "text-muted hover:text-ink")}
        >
          <k.icon className="size-3.5" /> {k.label}
        </button>
      ))}
    </div>
  );
}

/** Where a copy step writes, and what. */
/** Add a secret whose folder a choice input picks, like `{{ inputs.env }}/DB_PASSWORD`. */
function PickedByInput({ inputs, onAdd }: { inputs: InputDef[]; onAdd: (reference: string) => void }) {
  const choices = inputs.filter((d) => d.type === "choice" && d.name);
  const [inputName, setInputName] = useState("");
  const [rest, setRest] = useState("");
  if (choices.length === 0) return null;
  const pick = inputName || choices[0].name;
  const reference = `{{ inputs.${pick} }}/${rest.replace(/^\/+/, "")}`;
  return (
    <div className="mt-4 rounded-xl bg-surface-2 p-3">
      <p className="text-xs font-medium text-ink-2">Pick the folder with a choice input</p>
      <div className="mt-2 flex flex-wrap items-center gap-2">
        <select aria-label="Choice input" value={pick} onChange={(e) => setInputName(e.target.value)} className="h-9 rounded-lg bg-surface px-2 font-mono text-xs outline-none focus:ring-2 focus:ring-accent">
          {choices.map((d) => (
            <option key={d.name} value={d.name}>
              {`{{ inputs.${d.name} }}`}
            </option>
          ))}
        </select>
        <span className="font-mono text-xs text-muted">/</span>
        <input aria-label="Rest of the secret's name" value={rest} onChange={(e) => setRest(e.target.value)} placeholder="DB_PASSWORD" spellCheck={false} className="h-9 w-48 rounded-lg bg-surface px-3 font-mono text-xs outline-none focus:ring-2 focus:ring-accent" />
        <Button
          size="sm"
          type="button"
          disabled={!/[A-Z0-9_]$/.test(rest)}
          onClick={() => {
            onAdd(reference);
            setRest("");
          }}
        >
          Add
        </Button>
      </div>
      <p className="mt-1.5 text-xs text-muted">Each run uses the secret in the folder its input names, like prod/DB_PASSWORD or staging/DB_PASSWORD. Every choice must have one.</p>
    </div>
  );
}

function CopyFields({ copy, index, vaultNames, onChange, onPickSecret }: { copy: CopyStep; index: number; vaultNames: string[]; onChange: (c: CopyStep) => void; onPickSecret: (name: string) => void }) {
  const fromSecret = copy.secret !== undefined;
  return (
    <div className="mt-4 grid grid-cols-1 gap-4 sm:grid-cols-[minmax(0,1fr)_140px]">
      <div>
        <label className={smallLabel} htmlFor={`cp-to-${index}`}>
          Destination path
        </label>
        <input id={`cp-to-${index}`} required value={copy.to} onChange={(e) => onChange({ ...copy, to: e.target.value })} placeholder="/etc/myapp/config.yml" spellCheck={false} className={`mt-1.5 font-mono ${field}`} />
      </div>
      <div>
        <label className={smallLabel} htmlFor={`cp-mode-${index}`}>
          Mode
        </label>
        <input id={`cp-mode-${index}`} value={copy.mode ?? ""} onChange={(e) => onChange({ ...copy, mode: e.target.value })} placeholder={fromSecret ? "0600" : "0644"} spellCheck={false} className={`mt-1.5 font-mono ${field}`} />
      </div>
      <div className="sm:col-span-2">
        <div role="radiogroup" aria-label="Copy from" className="inline-flex gap-1 rounded-xl bg-surface-2 p-1">
          {[
            { on: !fromSecret, label: "Text", pick: () => onChange({ to: copy.to, mode: copy.mode, content: copy.content ?? "" }) },
            { on: fromSecret, label: "Vault secret", pick: () => onChange({ to: copy.to, mode: copy.mode, secret: copy.secret ?? "" }) },
          ].map((o) => (
            <button key={o.label} type="button" role="radio" aria-checked={o.on} onClick={o.pick} className={cx("h-8 rounded-lg px-3 text-xs font-medium", o.on ? "bg-surface text-accent shadow-sm" : "text-muted hover:text-ink")}>
              {o.label}
            </button>
          ))}
        </div>
        {fromSecret ? (
          <div className="mt-3">
            <select
              aria-label={`Step ${index + 1} secret to copy`}
              required
              value={copy.secret}
              onChange={(e) => {
                onChange({ ...copy, secret: e.target.value });
                if (e.target.value) onPickSecret(e.target.value);
              }}
              className={`font-mono ${field}`}
            >
              <option value="">Choose a secret</option>
              {vaultNames.map((n) => (
                <option key={n} value={n}>
                  {n}
                </option>
              ))}
            </select>
            <p className="mt-1.5 text-xs text-muted">The secret is added to this runbook's secrets. Its value is masked if it shows up in output.</p>
          </div>
        ) : (
          <>
            <textarea
              value={copy.content ?? ""}
              onChange={(e) => onChange({ ...copy, content: e.target.value })}
              placeholder={"server_name {{ host.name }};\nlisten 8080;"}
              aria-label={`Step ${index + 1} file content`}
              rows={Math.min(14, Math.max(4, (copy.content ?? "").split("\n").length + 1))}
              spellCheck={false}
              className="mt-3 w-full resize-y rounded-xl bg-term px-4 py-3 font-mono text-[13px] leading-relaxed text-term-ink outline-none placeholder:text-white/30 focus:ring-2 focus:ring-accent"
            />
            <p className="mt-1.5 text-xs text-muted">{"{{ inputs.x }}"} and other run values are filled in as plain text. Up to 64 KB.</p>
          </>
        )}
      </div>
      <p className="text-xs text-muted sm:col-span-2">A relative path is inside the run's working folder. The file is written in full, then moved into place.</p>
    </div>
  );
}

/** Which runbook a call step runs, and the values for its inputs. */
/** Who approves an approval step, how many, and for how long it waits. */
function ApprovalFields({ approval, index, onChange }: { approval: ApprovalStep; index: number; onChange: (a: ApprovalStep) => void }) {
  const set = (patch: Partial<ApprovalStep>) => onChange({ ...approval, ...patch });
  const usersText = (approval.users ?? []).join(", ");
  return (
    <div className="mt-4 grid grid-cols-1 gap-4 sm:grid-cols-2">
      <label className="text-xs font-medium text-muted sm:col-span-2">
        Message for the approvers
        <textarea
          value={approval.message ?? ""}
          onChange={(e) => set({ message: e.target.value })}
          rows={2}
          placeholder="Deploy {{ inputs.version }} to production."
          aria-label={`Step ${index + 1} approval message`}
          className={`mt-1.5 w-full rounded-xl bg-surface-2 px-4 py-3 text-sm text-ink outline-none focus:ring-2 focus:ring-accent`}
        />
      </label>
      <label className="text-xs font-medium text-muted">
        Who may approve
        <select
          value={approval.role ?? (approval.users?.length ? "" : "operator")}
          onChange={(e) => set({ role: (e.target.value || undefined) as ApprovalStep["role"] })}
          className={`mt-1.5 ${field} text-ink`}
        >
          <option value="viewer">Viewers and up</option>
          <option value="operator">Operators and up</option>
          <option value="editor">Editors and up</option>
          <option value="admin">Admins</option>
          <option value="">Only the people named</option>
        </select>
      </label>
      <label className="text-xs font-medium text-muted">
        Also these people (user names)
        <input
          defaultValue={usersText}
          onBlur={(e) => set({ users: e.target.value.split(",").map((u) => u.trim()).filter(Boolean) })}
          placeholder="alice, bob"
          className={`mt-1.5 ${field} text-ink`}
        />
      </label>
      <label className="text-xs font-medium text-muted">
        Approvals needed
        <input type="number" min={1} max={10} value={approval.required ?? 1} onChange={(e) => set({ required: Number(e.target.value) || 1 })} className={`mt-1.5 ${field} text-ink`} />
      </label>
      <label className="text-xs font-medium text-muted">
        Wait at most
        <input value={typeof approval.timeout_seconds === "number" ? durationText(approval.timeout_seconds) : (approval.timeout_seconds ?? "")} onChange={(e) => set({ timeout_seconds: e.target.value || null })} placeholder="24h" className={`mt-1.5 ${field} text-ink`} />
      </label>
      <label className="flex items-start gap-2 text-sm sm:col-span-2">
        <input type="checkbox" checked={approval.allow_starter ?? false} onChange={(e) => set({ allow_starter: e.target.checked })} className="mt-0.5 size-4 accent-[var(--color-accent)]" />
        <span>
          Whoever started the run may approve it too
          <span className="block text-xs text-muted">Off by default, so someone else always looks. API tokens can never approve.</span>
        </span>
      </label>
      <p className="text-xs text-muted sm:col-span-2">
        The run pauses here until it has enough approvals; one rejection, or no answer in time, stops it. On several hosts, it asks once for all of them.
      </p>
    </div>
  );
}

function CallFields({ call, index, runbooks, onChange }: { call: CallStep; index: number; runbooks: Runbook[]; onChange: (c: CallStep) => void }) {
  const target = runbooks.find((r) => r.id === call.runbook);
  return (
    <div className="mt-4 space-y-4">
      <div>
        <label className={smallLabel} htmlFor={`call-rb-${index}`}>
          Runbook to run
        </label>
        <select id={`call-rb-${index}`} required value={call.runbook} onChange={(e) => onChange({ runbook: e.target.value, inputs: {} })} className={`mt-1.5 ${field}`}>
          <option value="">Choose a runbook</option>
          {runbooks.map((r) => (
            <option key={r.id} value={r.id}>
              {r.name}
            </option>
          ))}
        </select>
        <p className="mt-1.5 text-xs text-muted">It runs on the same host as this step, as its own run, and this step waits for it. A failed or cancelled call fails the step.</p>
      </div>
      {target && target.inputs.length > 0 && (
        <div className="grid grid-cols-1 gap-4 rounded-xl bg-surface-2/60 p-4 sm:grid-cols-2">
          {target.inputs.map((d) => (
            <div key={d.name}>
              <label className={smallLabel} htmlFor={`call-in-${index}-${d.name}`}>
                {d.label || d.name}
                {d.required && d.default === null && <span className="text-rose-600"> *</span>}
              </label>
              <input
                id={`call-in-${index}-${d.name}`}
                value={call.inputs[d.name] ?? ""}
                onChange={(e) => onChange({ ...call, inputs: { ...call.inputs, [d.name]: e.target.value } })}
                placeholder={d.default !== null ? `Default: ${d.default}` : d.type === "choice" ? d.choices.join(" | ") : "{{ inputs.x }} or a value"}
                type={d.type === "secret" ? "password" : "text"}
                spellCheck={false}
                className={`mt-1.5 ${field} bg-surface`}
              />
            </div>
          ))}
          <p className="text-xs text-muted sm:col-span-2">Use this runbook's values, like {"{{ inputs.x }}"} or {"{{ host.name }}"}. Empty fields use the called runbook's defaults.</p>
        </div>
      )}
    </div>
  );
}

/** A dot in a highlight's color, as the output shows it. */
const SWATCH: Record<HighlightColor, string> = { amber: "bg-amber-400", red: "bg-rose-500", green: "bg-emerald-500", blue: "bg-sky-500", purple: "bg-violet-500" };

/** Highlights, of a step or of the whole runbook: a pattern and a color each. */
function HighlightRows({ rows, label, narrow, onChange }: { rows: Highlight[]; label: string; narrow?: boolean; onChange: (rows: Highlight[]) => void }) {
  const set = (k: number, patch: Partial<Highlight>) => onChange(rows.map((h, j) => (j === k ? { ...h, ...patch } : h)));
  return (
    <div className="space-y-2">
      {rows.map((h, k) => (
        <div key={k} className={cx("grid grid-cols-[minmax(0,1fr)_36px] gap-2", !narrow && "sm:grid-cols-[minmax(0,1fr)_150px_36px] sm:items-center", k > 0 && narrow && "border-t border-line pt-2")}>
          <input aria-label={`${label} highlight ${k + 1} pattern`} value={h.pattern} onChange={(e) => set(k, { pattern: e.target.value })} placeholder="ERROR|FATAL" spellCheck={false} className={monoField} />
          <label className={cx("order-3 col-span-2 flex items-center gap-2", !narrow && "sm:order-none sm:col-span-1")}>
            <span aria-hidden className={cx("size-3 shrink-0 rounded-full", SWATCH[h.color ?? "amber"])} />
            <select aria-label={`${label} highlight ${k + 1} color`} value={h.color ?? "amber"} onChange={(e) => set(k, { color: e.target.value as HighlightColor })} className={smallField}>
              {HIGHLIGHT_COLORS.map((c) => (
                <option key={c} value={c}>
                  {c[0].toUpperCase() + c.slice(1)}
                </option>
              ))}
            </select>
          </label>
          <button type="button" onClick={() => onChange(rows.filter((_, j) => j !== k))} className="justify-self-end rounded-lg p-2 text-muted hover:text-rose-600" aria-label={`Remove ${label} highlight ${k + 1}`}>
            <X className="size-4" />
          </button>
        </div>
      ))}
      <button
        type="button"
        onClick={() => onChange([...rows, { pattern: "" }])}
        disabled={rows.length >= 10}
        className="flex h-9 items-center gap-1.5 rounded-lg border border-dashed border-line-strong px-3 text-xs font-medium text-muted hover:border-accent hover:text-accent disabled:opacity-50"
      >
        <Plus className="size-3.5" /> Add a highlight
      </button>
    </div>
  );
}

/** Highlights with no pattern aren't highlights. */
function cleanHighlights(rows: Highlight[] | undefined): Highlight[] {
  return (rows ?? []).filter((h) => h.pattern !== "").map((h) => (h.color && h.color !== "amber" ? { pattern: h.pattern, color: h.color } : { pattern: h.pattern }));
}

/** What a step's output options come to once the empty ones are dropped. */
function cleanOutput(o: OutputOptions | undefined): OutputOptions | undefined {
  if (!o) return undefined;
  const out: OutputOptions = {};
  if (o.quiet) {
    out.quiet = o.quiet;
    if (o.quiet !== "all") out.quiet_pattern = o.quiet_pattern ?? "";
  }
  const highlight = cleanHighlights(o.highlight);
  if (highlight.length) out.highlight = highlight;
  if (o.view) out.view = o.view;
  return Object.keys(out).length ? out : undefined;
}

/** How a step's output is shown on the run's page: quiet lines, highlights, a view. */
function OutputFields({ step, index, onChange }: { step: Step; index: number; onChange: (patch: Partial<Step>) => void }) {
  const o = step.output ?? {};
  const words = outputWords(cleanOutput(o) ?? {});
  const [open, setOpen] = useState(words.length > 0);
  const set = (patch: Partial<OutputOptions>) => onChange({ output: { ...o, ...patch } });
  const n = index + 1;
  return (
    <div className="mt-3">
      <button type="button" onClick={() => setOpen((v) => !v)} aria-expanded={open} className="flex max-w-full items-center gap-1.5 text-left text-xs font-medium text-muted hover:text-ink">
        <Eye className="size-3.5 shrink-0" /> Show the output
        {!open && words.length > 0 && <span className="min-w-0 truncate font-normal">: {words.join(", ")}</span>}
        <ChevronDown className={cx("size-3.5 shrink-0 transition-transform", open && "rotate-180")} />
      </button>
      {open && (
        <div className="mt-3 space-y-4 rounded-xl bg-surface-2/60 p-4">
          <div>
            <label className="block text-xs font-medium text-ink-2" htmlFor={`step-${n}-quiet`}>
              Quiet lines
            </label>
            <div className="mt-1.5 grid gap-2">
              <select
                id={`step-${n}-quiet`}
                value={o.quiet ?? ""}
                onChange={(e) => set({ quiet: (e.target.value || undefined) as Quiet | undefined, ...(e.target.value === "" || e.target.value === "all" ? { quiet_pattern: undefined } : {}) })}
                className={`sm:max-w-[220px] ${smallField}`}
              >
                <option value="">None</option>
                <option value="all">Everything it prints</option>
                <option value="matching">Lines that match</option>
                <option value="not_matching">Lines that don't match</option>
              </select>
              {(o.quiet === "matching" || o.quiet === "not_matching") && (
                <input
                  aria-label={`Step ${n} quiet pattern`}
                  value={o.quiet_pattern ?? ""}
                  onChange={(e) => set({ quiet_pattern: e.target.value })}
                  placeholder={o.quiet === "matching" ? "^\\+ |^DEBUG" : "^(RESULT|warning|error)"}
                  spellCheck={false}
                  className={monoField}
                />
              )}
            </div>
            <p className="mt-1.5 text-xs text-muted">Quiet lines are kept, and folded into one row on the run's page. When the step fails, all of it is shown.</p>
          </div>
          <div>
            <label className="block text-xs font-medium text-ink-2" htmlFor={`step-${n}-view`}>
              Show it as
            </label>
            <select id={`step-${n}-view`} value={o.view ?? ""} onChange={(e) => set({ view: (e.target.value || undefined) as ViewKind | undefined })} className={`mt-1.5 sm:max-w-[220px] ${smallField}`}>
              <option value="">Text</option>
              {VIEW_KINDS.map((v) => (
                <option key={v} value={v}>
                  {VIEW_WORDS[v][0].toUpperCase() + VIEW_WORDS[v].slice(1)}
                </option>
              ))}
            </select>
            <p className="mt-1.5 text-xs text-muted">
              Everything the step prints on standard output is drawn as one table, JSON value or Markdown text. For only a part of it, leave this as text and print <code className={mono}>::view json</code> (or <code className={mono}>csv</code>, <code className={mono}>keyvalue</code>,{" "}
              <code className={mono}>markdown</code>) before that part and <code className={mono}>::endview</code> after it.
            </p>
          </div>
          <div>
            <p className="text-xs font-medium text-ink-2">Highlights</p>
            <div className="mt-1.5">
              <HighlightRows rows={o.highlight ?? []} label={`Step ${n}`} onChange={(highlight) => set({ highlight })} />
            </div>
            <p className="mt-1.5 text-xs text-muted">A regular expression: what it matches is colored, or only its groups in brackets when it has any. The runbook's own highlights, under Highlight in output, apply to every step.</p>
          </div>
        </div>
      )}
    </div>
  );
}

/** Drop the fields of the kinds a step isn't, so the API sees exactly one. */
function cleanStep(step: Step): Step {
  const kind = stepKind(step);
  // Rows left empty aren't conditions or captures.
  const when: Condition[] = (step.when ?? [])
    .filter((c) => (c.runbook !== undefined ? c.runbook.trim() !== "" : (c.value ?? "").trim() !== ""))
    .map((c) => {
      const side = c.runbook !== undefined ? { runbook: c.runbook.trim() } : { value: c.value ?? "" };
      return c.op === "empty" || c.op === "not_empty" ? { ...side, op: c.op } : { ...side, op: c.op, to: c.to ?? "" };
    });
  const capture: Capture[] = (kind === "run" ? (step.capture ?? []) : [])
    .filter((c) => c.name.trim() !== "" || (c.regex ?? c.json ?? "").trim() !== "")
    .map((c) => ({ name: c.name.trim(), ...(c.json !== undefined ? { json: c.json.trim() } : { regex: c.regex ?? "" }), ...(c.shared ? { shared: true } : {}) }));
  // An id left empty comes from the step's name.
  const output = kind === "run" || kind === "plugin" ? cleanOutput(step.output) : undefined;
  const s: Step = { ...step, id: step.id?.trim() || undefined, when: when.length ? when : undefined, capture: capture.length ? capture : undefined, output, end: kind === "end" ? step.end : undefined };
  if (kind === "end") {
    const e = s.end!;
    const end: EndStep = { status: e.status ?? "succeeded" };
    if (e.message?.trim()) end.message = e.message.trim();
    if (e.scope === "run") end.scope = "run";
    // A step that ends the run doesn't retry, continue on error or take a timeout.
    return { id: s.id, name: s.name, run: "", when: s.when, end };
  }
  if (kind === "refresh") {
    const r = s.refresh!;
    const sources = (r.sources_text !== undefined ? r.sources_text.split(",") : (r.sources ?? [])).map((n) => n.trim()).filter(Boolean);
    return { ...s, run: "", copy: undefined, call: undefined, approval: undefined, http: undefined, plugin: undefined, end: undefined, refresh: sources.length ? { sources } : {} };
  }
  if (kind === "http") {
    const h = s.http!;
    const http: HttpStep = { method: h.method, url: h.url.trim() };
    const rows = (h.header_rows ?? Object.entries(h.headers ?? {})).filter(([name]) => name.trim());
    if (rows.length) http.headers = Object.fromEntries(rows.map(([name, value]) => [name.trim(), value]));
    if (h.body && !["GET", "HEAD"].includes(h.method)) http.body = h.body;
    const expect = (h.expect_text ?? (h.expect ?? []).join(","))
      .split(/[\s,]+/)
      .filter(Boolean)
      .map(Number);
    if (expect.length) http.expect = expect;
    if (h.follow_redirects) http.follow_redirects = true;
    return { ...s, run: "", copy: undefined, call: undefined, approval: undefined, plugin: undefined, http };
  }
  if (kind === "plugin") {
    const p = s.plugin!;
    const settings = Object.fromEntries(Object.entries(p.settings ?? {}).filter(([, v]) => v.trim() !== ""));
    const plugin: PluginStep = { name: p.name, step: p.step };
    if (Object.keys(settings).length) plugin.settings = settings;
    if (p.all_hosts) plugin.all_hosts = true;
    if (p.on) plugin.on = p.on;
    if (p.connection) plugin.connection = p.connection;
    return { ...s, run: "", copy: undefined, call: undefined, approval: undefined, http: undefined, plugin };
  }
  if (kind === "copy") {
    const c = s.copy!;
    const copy: CopyStep = c.secret !== undefined ? { to: c.to, secret: c.secret } : { to: c.to, content: c.content ?? "" };
    if (c.mode?.trim()) copy.mode = c.mode.trim();
    return { ...s, run: "", call: undefined, approval: undefined, http: undefined, plugin: undefined, copy };
  }
  if (kind === "call") {
    const inputs = Object.fromEntries(Object.entries(s.call!.inputs).filter(([, v]) => v !== ""));
    return { ...s, run: "", copy: undefined, approval: undefined, http: undefined, plugin: undefined, call: { runbook: s.call!.runbook, inputs } };
  }
  if (kind === "approval") {
    const a = s.approval!;
    const approval: ApprovalStep = { message: a.message ?? "", required: a.required ?? 1 };
    if (a.role) approval.role = a.role;
    if (a.users?.length) approval.users = a.users;
    if (a.timeout_seconds !== undefined && a.timeout_seconds !== null && a.timeout_seconds !== "") approval.timeout_seconds = a.timeout_seconds;
    if (a.allow_starter) approval.allow_starter = true;
    // Approval steps don't retry, continue on error or take a step timeout.
    return { name: s.name, run: "", when: s.when, approval };
  }
  return { ...s, copy: undefined, call: undefined, approval: undefined, http: undefined, plugin: undefined };
}

export function RunbookEditor({ id, template }: { id?: string; template?: string }) {
  const editing = !!id;
  // "copy-<id>" in place of a template starts a new runbook from an existing one.
  const copyOf = !id && template?.startsWith("copy-") ? template.slice(5) : undefined;
  // "run-<id>" starts one from a command that was run without a runbook.
  const fromRun = !id && template?.startsWith("run-") ? template.slice(4) : undefined;
  // "template-<id>" starts one from a template of the catalog.
  const templateOf = !id && template?.startsWith("template-") ? template.slice(9) : undefined;
  const [fromTemplate, setFromTemplate] = useState<string | null>(null);
  const [input, setInput] = useState<RunbookInput>(() => structuredClone(templates.find((t) => t.key === template)?.input ?? blank));
  const [tagsText, setTagsText] = useState(input.tags.join(", "));
  const [loaded, setLoaded] = useState(!editing && !copyOf && !fromRun && !templateOf);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const vault = useData(() => api.secrets(), []);
  const stepPlugins = useData(() => api.stepPlugins(), []);
  const connections = useData(() => api.connections(), []);
  const allHosts = useData(() => api.hosts(), []);
  const others = useData(() => api.runbooks(), []);
  const [workspaceOf, setWorkspaceOf] = useState<string>();
  useFollowWorkspace(workspaceOf);
  const [onHosts, setOnHosts] = useState(false);

  useEffect(() => {
    const from = id ?? copyOf;
    if (!from) return;
    api.runbook(from).then(
      (rb) => {
        // A runbook that comes from Git is changed in Git; a copy of it is one's own.
        if (rb.git && !copyOf) {
          go(`runbooks/${rb.id}`);
          return;
        }
        setWorkspaceOf(rb.workspace);
        setInput({
          // A copy is a runbook of its own: its slug comes from its new name.
          slug: copyOf ? undefined : rb.slug,
          name: copyOf ? `Copy of ${rb.name}`.slice(0, 120) : rb.name,
          description: rb.description,
          tags: rb.tags,
          inputs: rb.inputs ?? [],
          steps: rb.steps,
          on_step_failure: rb.on_step_failure ?? "stop",
          output_limit: rb.output_limit,
          exact_order: rb.exact_order ?? false,
          mask: rb.mask ?? [],
          highlight: rb.highlight ?? [],
          rollout: rb.rollout ?? defaultRollout,
          // A copy's schedules start switched off, so it doesn't run by itself unasked.
          schedules: copyOf ? (rb.schedules ?? []).map((s) => ({ ...s, id: "", enabled: false })) : (rb.schedules ?? []),
          notifications: copyOf ? (rb.notifications ?? []).map((n) => ({ ...n, id: "" })) : (rb.notifications ?? []),
          secrets: rb.secrets ?? [],
          targets: rb.targets ?? { hosts: [], tags: [] },
          timeout_seconds: rb.timeout_seconds,
          run_timeout_seconds: rb.run_timeout_seconds ? durationText(rb.run_timeout_seconds) : "",
          enabled: copyOf ? true : (rb.enabled ?? true),
          one_at_a_time: rb.one_at_a_time ?? false,
        });
        setTagsText(rb.tags.join(", "));
        setOnHosts(!runsOnServer(rb.targets));
        setLoaded(true);
      },
      (e) => setError(e.message),
    );
  }, [id, copyOf]);

  useEffect(() => {
    if (!templateOf) return;
    api.runbookTemplate(templateOf).then(
      (t) => {
        const rb = t.runbook;
        setInput({
          name: rb.name,
          description: rb.description,
          tags: rb.tags,
          inputs: rb.inputs ?? [],
          steps: rb.steps,
          on_step_failure: rb.on_step_failure ?? "stop",
          output_limit: rb.output_limit,
          exact_order: rb.exact_order ?? false,
          mask: rb.mask ?? [],
          highlight: rb.highlight ?? [],
          rollout: rb.rollout ?? defaultRollout,
          schedules: [],
          notifications: [],
          secrets: rb.secrets ?? [],
          targets: rb.targets ?? { hosts: [], tags: [] },
          timeout_seconds: rb.timeout_seconds,
          run_timeout_seconds: rb.run_timeout_seconds ? durationText(rb.run_timeout_seconds) : "",
          enabled: true,
          one_at_a_time: rb.one_at_a_time ?? false,
        });
        setTagsText(rb.tags.join(", "));
        setOnHosts(!runsOnServer(rb.targets));
        setFromTemplate(rb.name);
        setLoaded(true);
      },
      (e) => setError(e.message),
    );
  }, [templateOf]);

  useEffect(() => {
    if (!fromRun) return;
    api.run(fromRun).then(
      (run) => {
        setWorkspaceOf(run.workspace);
        const targets = run.adhoc?.targets ?? { hosts: [], tags: [] };
        setInput({
          ...structuredClone(blank),
          name: run.runbook_name.slice(0, 100),
          steps: [{ name: "Run the command", run: run.steps[0]?.run ?? "" }],
          rollout: run.rollout ?? defaultRollout,
          secrets: run.secrets ?? [],
          targets,
          timeout_seconds: run.timeout_seconds,
          run_timeout_seconds: run.run_timeout_seconds ? durationText(run.run_timeout_seconds) : "",
        });
        setOnHosts(!runsOnServer(targets));
        setLoaded(true);
      },
      (e) => setError(e.message),
    );
  }, [fromRun]);

  function applyTemplate(key: string) {
    const t = templates.find((x) => x.key === key);
    if (!t) return;
    setInput(structuredClone(t.input));
    setTagsText(t.input.tags.join(", "));
  }

  function setStep(i: number, patch: Partial<RunbookInput["steps"][number]>) {
    setInput((s) => ({ ...s, steps: s.steps.map((st, k) => (k === i ? { ...st, ...patch } : st)) }));
  }

  function moveStep(i: number, by: number) {
    setInput((s) => {
      const steps = [...s.steps];
      const j = i + by;
      if (j < 0 || j >= steps.length) return s;
      [steps[i], steps[j]] = [steps[j], steps[i]];
      return { ...s, steps };
    });
  }

  async function save(e: FormEvent) {
    e.preventDefault();
    if (onHosts && runsOnServer(input.targets)) {
      setError("Pick at least one host or tag to run on, or choose the OpSkills server.");
      window.scrollTo({ top: 0, behavior: "smooth" });
      return;
    }
    setBusy(true);
    setError(null);
    const body: RunbookInput = {
      ...input,
      slug: input.slug?.trim() || undefined,
      tags: tagsText
        .split(",")
        .map((t) => t.trim())
        .filter(Boolean),
      inputs: (input.inputs ?? []).map(cleanInput),
      steps: input.steps.map(cleanStep),
      highlight: cleanHighlights(input.highlight),
      schedules: (input.schedules ?? []).map(cleanSchedule),
      notifications: (input.notifications ?? []).map(cleanNotification),
      rollout: onHosts ? cleanRollout(input.rollout) : { ...defaultRollout },
      timeout_seconds: typeof input.timeout_seconds === "string" ? (durationValue(input.timeout_seconds) ?? undefined) : input.timeout_seconds,
      run_timeout_seconds: typeof input.run_timeout_seconds === "string" ? (durationValue(input.run_timeout_seconds) ?? undefined) : (input.run_timeout_seconds ?? undefined),
    };
    try {
      const rb = editing ? await api.updateRunbook(id!, body) : await api.createRunbook(body);
      go(`runbooks/${rb.id}`);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
      window.scrollTo({ top: 0, behavior: "smooth" });
    } finally {
      setBusy(false);
    }
  }

  if (!loaded) return <p className="text-sm text-muted">{error ?? "Loading..."}</p>;

  return (
    <form onSubmit={save} className="space-y-8">
      <a href={editing ? `#/runbooks/${id}` : "#/runbooks"} className="inline-flex items-center gap-1 text-sm text-muted hover:text-ink">
        <ArrowLeft className="size-3.5" /> {editing ? "Back to runbook" : "Runbooks"}
      </a>
      <PageHeader
        title={editing ? "Edit runbook" : "New runbook"}
        subtitle="Each step is a shell command. Steps run in order on the hosts you choose. Inputs let people fill in values when they start a run."
        actions={
          <>
            <Button type="button" onClick={() => go(editing ? `runbooks/${id}` : "runbooks")}>
              Cancel
            </Button>
            <Button variant="primary" type="submit" disabled={busy}>
              <Save className="size-4" />
              {busy ? "Saving..." : editing ? "Save changes" : "Create runbook"}
            </Button>
          </>
        }
      />

      {error && <ErrorNote>{error}</ErrorNote>}

      {fromTemplate && (
        <p data-testid="from-template" className="rounded-xl bg-accent-soft px-4 py-3 text-sm text-ink-2">
          <b>From the template "{fromTemplate}".</b> It is a runbook of your own from here: change what you like. Nothing is saved until you create it, and it runs on the OpSkills server unless you choose hosts under Run on.
        </p>
      )}
      {!editing && !templateOf && (
        <div className="flex flex-wrap items-center gap-2 text-sm">
          <span className="mr-1 text-muted">Start from an example:</span>
          {templates.map((t) => (
            <button key={t.key} type="button" onClick={() => applyTemplate(t.key)} className="h-9 rounded-xl bg-surface px-4 text-xs font-medium text-ink-2 shadow-soft hover:text-accent">
              {t.label}
            </button>
          ))}
          <a href="#/runbooks/templates" className="ml-1 text-xs font-medium text-accent hover:underline">
            More templates
          </a>
        </div>
      )}

      <div className="grid grid-cols-1 gap-8 xl:grid-cols-[minmax(0,1fr)_340px]">
        <div className="space-y-4">
          <InputsEditor inputs={input.inputs ?? []} onChange={(inputs) => setInput((s) => ({ ...s, inputs }))} />
          <h3 className="pt-4 text-[19px] font-semibold">Steps</h3>
          {input.steps.map((step, i) => (
            <Card key={i} className="p-5 sm:p-6">
              <div className="flex items-center gap-3">
                <span className="flex size-9 shrink-0 items-center justify-center rounded-full bg-accent-soft text-sm font-semibold text-accent">{i + 1}</span>
                <input
                  value={step.name}
                  onChange={(e) => setStep(i, { name: e.target.value })}
                  placeholder={`Step ${i + 1} name, for example "Restart the service"`}
                  aria-label={`Step ${i + 1} name`}
                  className={field}
                />
                <div className="flex shrink-0 items-center">
                  <button type="button" onClick={() => moveStep(i, -1)} disabled={i === 0} className="rounded-lg p-2 text-muted hover:text-ink disabled:opacity-30" aria-label="Move step up">
                    <ArrowUp className="size-4" />
                  </button>
                  <button type="button" onClick={() => moveStep(i, 1)} disabled={i === input.steps.length - 1} className="rounded-lg p-2 text-muted hover:text-ink disabled:opacity-30" aria-label="Move step down">
                    <ArrowDown className="size-4" />
                  </button>
                  <button
                    type="button"
                    onClick={() => setInput((s) => ({ ...s, steps: s.steps.filter((_, k) => k !== i) }))}
                    disabled={input.steps.length === 1}
                    className="rounded-lg p-2 text-muted hover:text-rose-600 disabled:opacity-30"
                    aria-label="Remove step"
                  >
                    <Trash2 className="size-4" />
                  </button>
                </div>
              </div>
              <StepKindSwitch kind={stepKind(step)} index={i} onChange={(k) => setStep(i, asKind(step, k))} />
              {stepKind(step) === "run" && (
                <textarea
                  value={step.run}
                  onChange={(e) => setStep(i, { run: e.target.value })}
                  placeholder="Shell command, for example: df -h"
                  aria-label={`Step ${i + 1} command`}
                  rows={Math.min(12, Math.max(3, step.run.split("\n").length + 1))}
                  spellCheck={false}
                  className="mt-4 w-full resize-y rounded-xl bg-term px-4 py-3 font-mono text-[13px] leading-relaxed text-term-ink outline-none placeholder:text-white/30 focus:ring-2 focus:ring-accent"
                />
              )}
              {stepKind(step) === "run" && (
                <OutputHint step={step} index={i}>
                  {(ref) => (
                    <>
                      To hand a value to later steps, print <code className={mono}>{'echo "::output version=1.2.3"'}</code>; they read it as <code className={mono}>{ref("version")}</code>. With <code className={mono}>::share</code> in
                      place of <code className={mono}>::output</code>, every host's later steps read it as <code className={mono}>{"{{ shared.version }}"}</code>.
                    </>
                  )}
                </OutputHint>
              )}
              {step.http && <HttpFields http={step.http} step={step} index={i} secrets={input.secrets.map(secretEnvName)} onChange={(http) => setStep(i, { http })} />}
              {step.copy && (
                <CopyFields
                  copy={step.copy}
                  index={i}
                  vaultNames={[...new Set([...(vault.data ?? []).map((s) => s.name), ...input.secrets])]}
                  onChange={(copy) => setStep(i, { copy })}
                  onPickSecret={(name) => setInput((s) => (s.secrets.includes(name) ? s : { ...s, secrets: [...s.secrets, name] }))}
                />
              )}
              {step.plugin && (
                <PluginFields
                  key={`${step.plugin.name}/${step.plugin.step}`}
                  plugin={step.plugin}
                  index={i}
                  plugins={stepPlugins.data ?? []}
                  loading={stepPlugins.loading}
                  vaultNames={[...new Set([...(vault.data ?? []).map((s) => s.name), ...input.secrets])]}
                  hosts={(allHosts.data ?? []).filter((h) => !h.builtin && h.reach === "agent")}
                  connections={connections.data}
                  onChange={(plugin) => setStep(i, { plugin })}
                  onPickSecret={(name) => setInput((s) => (s.secrets.includes(name) ? s : { ...s, secrets: [...s.secrets, name] }))}
                />
              )}
              {step.plugin && (
                <OutputHint step={step} index={i}>
                  {(ref) => (
                    <>
                      A value the plugin hands on is read by later steps like any step's, as <code className={mono}>{ref("name")}</code>.
                    </>
                  )}
                </OutputHint>
              )}
              {step.call && <CallFields call={step.call} index={i} runbooks={(others.data ?? []).filter((r) => r.id !== id)} onChange={(call) => setStep(i, { call })} />}
              {step.call && (
                <OutputHint step={step} index={i}>
                  {(ref) => (
                    <>
                      What the called runbook's steps hand on comes back as this step's outputs, like <code className={mono}>{ref("name")}</code>.
                    </>
                  )}
                </OutputHint>
              )}
              {step.approval && <ApprovalFields approval={step.approval} index={i} onChange={(approval) => setStep(i, { approval })} />}
              {step.end && <EndFields end={step.end} index={i} onChange={(end) => setStep(i, { end })} />}
              {step.refresh && !step.end && <RefreshFields refresh={step.refresh} index={i} onChange={(refresh) => setStep(i, { refresh })} />}
              <WhenFields step={step} index={i} runbooks={(others.data ?? []).filter((r) => r.id !== id)} onChange={(patch) => setStep(i, patch)} />
              {stepKind(step) === "run" && <CaptureFields step={step} index={i} onChange={(patch) => setStep(i, patch)} />}
              {(stepKind(step) === "run" || stepKind(step) === "plugin") && <OutputFields step={step} index={i} onChange={(patch) => setStep(i, patch)} />}
              {!step.approval && !step.end && <StepOptions step={step} index={i} onChange={(patch) => setStep(i, patch)} />}
            </Card>
          ))}
          <button
            type="button"
            onClick={() => setInput((s) => ({ ...s, steps: [...s.steps, { name: "", run: "" }] }))}
            className="flex h-11 items-center gap-2 rounded-xl border border-dashed border-line-strong px-4 text-sm text-muted hover:border-accent hover:text-accent"
          >
            <Plus className="size-4" /> Add step
          </button>
          <SchedulesEditor schedules={input.schedules ?? []} inputs={input.inputs ?? []} onChange={(schedules) => setInput((s) => ({ ...s, schedules }))} />
          <NotificationsEditor notifications={input.notifications ?? []} onChange={(notifications) => setInput((s) => ({ ...s, notifications }))} />
        </div>

        <aside className="space-y-4">
          <Card className="space-y-4 p-6">
            <div>
              <label className="text-sm font-medium" htmlFor="rb-name">
                Name
              </label>
              <input id="rb-name" required maxLength={100} value={input.name} onChange={(e) => setInput({ ...input, name: e.target.value })} placeholder="Restart the web tier" className={`mt-2 ${field}`} />
            </div>
            <div>
              <label className="text-sm font-medium" htmlFor="rb-slug">
                Slug
              </label>
              <input
                id="rb-slug"
                maxLength={60}
                pattern="[a-z0-9]+(-[a-z0-9]+)*"
                title="Lower case letters, digits and dashes, like restart-web"
                value={input.slug ?? ""}
                onChange={(e) => setInput({ ...input, slug: e.target.value.toLowerCase() })}
                placeholder={input.name.trim() ? slugFromName(input.name) || "runbook" : "restart-the-web-tier"}
                spellCheck={false}
                className={`mt-2 font-mono ${field}`}
              />
              <p className="mt-1.5 text-xs text-muted">
                {editing
                  ? "What this runbook's file is called and how an import finds it again. Change it, and files with the old slug make a new runbook."
                  : "What this runbook's file is called and how an import finds it again. Left empty, it comes from the name."}
              </p>
            </div>
            <div>
              <label className="text-sm font-medium" htmlFor="rb-desc">
                Description
              </label>
              <textarea
                id="rb-desc"
                maxLength={1000}
                rows={3}
                value={input.description}
                onChange={(e) => setInput({ ...input, description: e.target.value })}
                placeholder="What it does and when to use it"
                className="mt-2 w-full resize-y rounded-xl bg-surface-2 px-4 py-3 text-sm outline-none focus:ring-2 focus:ring-accent"
              />
            </div>
            <div>
              <label className="text-sm font-medium" htmlFor="rb-tags">
                Tags
              </label>
              <input id="rb-tags" value={tagsText} onChange={(e) => setTagsText(e.target.value)} placeholder="web, prod" className={`mt-2 ${field}`} />
              <p className="mt-1.5 text-xs text-muted">Separate with commas.</p>
            </div>
            <div>
              <label className="text-sm font-medium" htmlFor="rb-timeout">
                Step timeout
              </label>
              <input id="rb-timeout" value={input.timeout_seconds ?? ""} onChange={(e) => setInput({ ...input, timeout_seconds: e.target.value })} placeholder="600" className={`mt-2 ${field}`} />
              <p className="mt-1.5 text-xs text-muted">Seconds, or like 10m or 2h. A step still running after this is stopped and fails. Steps can override it.</p>
            </div>
            <div>
              <label className="text-sm font-medium" htmlFor="rb-run-timeout">
                Run timeout
              </label>
              <input
                id="rb-run-timeout"
                value={input.run_timeout_seconds ?? ""}
                onChange={(e) => setInput({ ...input, run_timeout_seconds: e.target.value })}
                placeholder="No limit"
                className={`mt-2 ${field}`}
              />
              <p className="mt-1.5 text-xs text-muted">The longest a whole run may take, like 30m or 2h, over all its steps and hosts and any wait for approval. Longer, the run is stopped and fails.</p>
            </div>
          </Card>
          <Card className="space-y-4 p-6">
            <div>
              <p className="text-sm font-medium">When a step fails</p>
              <div role="radiogroup" aria-label="When a step fails" className="mt-3 space-y-2">
                {(
                  [
                    ["stop", "Stop the run", "Skip every later step."],
                    ["finish_then_fail", "Finish, then fail", "Run the remaining steps, then mark the run as failed. Good for cleanup steps."],
                  ] as const
                ).map(([id, label, hint]) => {
                  const on = (input.on_step_failure ?? "stop") === id;
                  return (
                    <button
                      key={id}
                      type="button"
                      role="radio"
                      aria-checked={on}
                      onClick={() => setInput((s) => ({ ...s, on_step_failure: id }))}
                      className={cx("block w-full rounded-xl px-4 py-3 text-left", on ? "bg-accent-soft ring-1 ring-accent" : "bg-surface-2 hover:bg-surface-3")}
                    >
                      <span className="block text-sm font-medium">{label}</span>
                      <span className="block text-xs text-muted">{hint}</span>
                    </button>
                  );
                })}
              </div>
              <p className="mt-2 text-xs text-muted">Steps set to continue on error never fail the run.</p>
            </div>
            <div>
              <label className="text-sm font-medium" htmlFor="rb-limit">
                Output limit (lines)
              </label>
              <div className="mt-2 grid grid-cols-[minmax(0,1fr)_auto] gap-2">
                <input
                  id="rb-limit"
                  type="number"
                  min={10}
                  max={MAX_OUTPUT_LINES}
                  value={input.output_limit?.lines ?? MAX_OUTPUT_LINES}
                  onChange={(e) => setInput((s) => ({ ...s, output_limit: { lines: Number(e.target.value) || MAX_OUTPUT_LINES, action: s.output_limit?.action ?? "truncate" } }))}
                  className={field}
                />
                <select
                  aria-label="When the limit is reached"
                  value={input.output_limit?.action ?? "truncate"}
                  onChange={(e) => setInput((s) => ({ ...s, output_limit: { lines: s.output_limit?.lines ?? MAX_OUTPUT_LINES, action: e.target.value as "truncate" | "fail" } }))}
                  className={`${field} w-auto`}
                >
                  <option value="truncate">then drop output</option>
                  <option value="fail">then stop the run</option>
                </select>
              </div>
              <p className="mt-1.5 text-xs text-muted">Up to {MAX_OUTPUT_LINES.toLocaleString()} lines per run.</p>
            </div>
            <div>
              <label className="flex items-start gap-2 text-sm">
                <input
                  type="checkbox"
                  checked={input.exact_order ?? false}
                  onChange={(e) => setInput((s) => ({ ...s, exact_order: e.target.checked }))}
                  className="mt-0.5 size-4 accent-[var(--color-accent)]"
                />
                <span>
                  <span className="font-medium">Keep exact order</span>
                  <span className="mt-0.5 block text-xs text-muted">Errors (stderr) go into the output stream, so every line stays in place; they're no longer shown apart.</span>
                </span>
              </label>
            </div>
            <div>
              <label className="text-sm font-medium" htmlFor="rb-mask">
                Hide in output
              </label>
              <textarea
                id="rb-mask"
                rows={2}
                value={(input.mask ?? []).join("\n")}
                onChange={(e) => setInput((s) => ({ ...s, mask: e.target.value.split("\n") }))}
                placeholder={"password=\\S+\nAuthorization: .*"}
                spellCheck={false}
                className="mt-2 w-full rounded-xl bg-surface-2 px-4 py-3 font-mono text-xs outline-none focus:ring-2 focus:ring-accent"
              />
              <p className="mt-1.5 text-xs text-muted">Regular expressions, one per line; matches show as •••••• like vault secrets, which are always hidden.</p>
            </div>
            <div>
              <p className="text-sm font-medium">Highlight in output</p>
              <div className="mt-2 rounded-xl bg-surface-2/60 p-4">
                <HighlightRows rows={input.highlight ?? []} label="Runbook" narrow onChange={(highlight) => setInput((s) => ({ ...s, highlight }))} />
              </div>
              <p className="mt-1.5 text-xs text-muted">Text to color in every step's output, like ERROR or a percentage: a regular expression and a color. A step can have its own too, and can keep its output quiet or show it as a table.</p>
            </div>
          </Card>
          <Card className="p-6">
            <p className="text-sm font-medium">Runs</p>
            <label className="mt-3 flex items-start gap-2 text-sm">
              <input type="checkbox" checked={input.enabled ?? true} onChange={(e) => setInput((s) => ({ ...s, enabled: e.target.checked }))} className="mt-0.5 size-4 accent-[var(--color-accent)]" />
              <span>
                On
                <span className="block text-xs text-muted">Off: nothing starts it, by hand, through the API, on a schedule, from a webhook or from another runbook.</span>
              </span>
            </label>
            <label className="mt-3 flex items-start gap-2 text-sm">
              <input type="checkbox" checked={input.one_at_a_time ?? false} onChange={(e) => setInput((s) => ({ ...s, one_at_a_time: e.target.checked }))} className="mt-0.5 size-4 accent-[var(--color-accent)]" />
              <span>
                One run at a time
                <span className="block text-xs text-muted">A start while a run of it is still going is refused, and a schedule skips that time. For work that mustn't overlap, like backups and deploys.</span>
              </span>
            </label>
          </Card>
          <RunOn targets={input.targets} onChange={(targets) => setInput((s) => ({ ...s, targets }))} onHosts={onHosts} setOnHosts={setOnHosts} />
          {onHosts && <RolloutCard rollout={input.rollout ?? defaultRollout} stepPolicy={input.on_step_failure ?? "stop"} onChange={(rollout) => setInput((s) => ({ ...s, rollout }))} />}
          <Card className="p-6">
            <div className="flex items-center justify-between gap-3">
              <p className="text-sm font-medium">Secrets</p>
              <a href="#/vault" className="text-xs font-medium text-accent hover:underline">
                Open the vault
              </a>
            </div>
            <p className="mt-1 text-xs text-muted">Selected secrets are environment variables in every step, named after their last part. Their values are masked in the output.</p>
            <div className="mt-3 flex flex-wrap gap-2">
              {[...(vault.data ?? []).map((sec) => sec.name), ...input.secrets.filter((r) => !(vault.data ?? []).some((sec) => sec.name === r))].map((name) => {
                const on = input.secrets.includes(name);
                return (
                  <button
                    key={name}
                    type="button"
                    aria-pressed={on}
                    onClick={() => setInput((s) => ({ ...s, secrets: on ? s.secrets.filter((x) => x !== name) : [...s.secrets, name] }))}
                    className={`flex h-8 items-center gap-1.5 rounded-lg px-2.5 font-mono text-xs ${on ? "bg-accent text-accent-ink" : "bg-surface-2 text-ink-2 hover:bg-surface-3"}`}
                  >
                    {on ? <Check className="size-3.5" /> : <KeyRound className="size-3.5" />}
                    {name}
                  </button>
                );
              })}
              {vault.data?.length === 0 && input.secrets.length === 0 && <p className="text-xs text-muted">The vault is empty. Add a secret there first.</p>}
            </div>
            <PickedByInput inputs={input.inputs ?? []} onAdd={(r) => setInput((s) => (s.secrets.includes(r) ? s : { ...s, secrets: [...s.secrets, r] }))} />
            {input.secrets.length > 0 && (
              <p className="mt-3 text-xs text-muted">
                Use it in a command as <code className="font-mono text-ink-2">"${secretEnvName(input.secrets[0])}"</code>.
              </p>
            )}
          </Card>
          <Card className="p-6 text-sm text-muted">
            <p className="font-medium text-ink">How steps run</p>
            <ul className="mt-2 list-disc space-y-1 pl-5">
              <li>
                With <code className="font-mono text-xs">/bin/sh</code>: on the OpSkills server as the user it runs as, or on a host as root through the OpSkills agent.
              </li>
              <li>In a fresh temporary folder for each run, on each host.</li>
              <li>Each host runs all the steps in order. Several hosts run one by one, in parallel, in batches or in tiers, as the rollout says.</li>
              <li>
                <code className="font-mono text-xs">$OPSKILLS_RUN_ID</code>, <code className="font-mono text-xs">$OPSKILLS_STEP</code>, <code className="font-mono text-xs">$OPSKILLS_HOST_NAME</code> and one{" "}
                <code className="font-mono text-xs">$OPSKILLS_INPUT_...</code> per input are set for each step.
              </li>
              <li>
                <code className="font-mono text-xs">{"{{ host.name }}"}</code>, <code className="font-mono text-xs">{"{{ host.attr.env }}"}</code>, <code className="font-mono text-xs">{"{{ run.id }}"}</code> and <code className="font-mono text-xs">{"{{ inputs.x }}"}</code> in a command become quoted values.
              </li>
              <li>
                A step hands a value to later steps by printing <code className="font-mono text-xs">::output name=value</code>; they read it as <code className="font-mono text-xs">{"{{ steps.<id>.outputs.name }}"}</code>.
              </li>
              <li>A step that exits with a non-zero code fails. What happens next is set under "When a step fails".</li>
            </ul>
          </Card>
        </aside>
      </div>
    </form>
  );
}
