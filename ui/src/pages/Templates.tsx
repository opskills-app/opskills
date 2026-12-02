import { useMemo, useState } from "react";
import { ArrowLeft, ExternalLink, LayoutTemplate, Plus, RefreshCw } from "lucide-react";
import { api, useData, stepKind, type InputDef, type RunbookTemplate, type Step } from "../api";
import { Button, Card, cx, EmptyState, ErrorNote, Modal, PageHeader, SearchField, Tag } from "../components/ui";
import { go } from "../router";

const INPUT_KINDS: Record<string, string> = { text: "text", number: "a number", boolean: "yes or no", choice: "a choice", secret: "a secret", file: "a file" };

const STEP_KINDS: Record<string, string> = {
  run: "A command",
  copy: "Copies a file",
  call: "Calls a runbook",
  approval: "Waits for approval",
  http: "An HTTP request",
  plugin: "A plugin's step",
  end: "Ends the run",
  refresh: "Refreshes the inventory",
};

const counted = (n: number, one: string, many: string) => `${n} ${n === 1 ? one : many}`;
/** With a full stop, when it has no end of its own. */
const sentence = (text: string) => (/[.!?]$/.test(text.trim()) ? text.trim() : `${text.trim()}.`);

function matches(t: RunbookTemplate, q: string) {
  const words = q.toLowerCase().split(/\s+/).filter(Boolean);
  const text = [t.name, t.description, ...t.tags, ...t.steps.map((s) => s.name)].join(" ").toLowerCase();
  return words.every((w) => text.includes(w));
}

function InputRow({ d }: { d: InputDef }) {
  return (
    <li className="flex flex-wrap items-baseline gap-x-2 py-1.5">
      <span className="text-sm font-medium">{d.label || d.name}</span>
      <span className="text-xs text-muted">
        {INPUT_KINDS[d.type ?? "text"] ?? d.type}
        {d.required ? ", required" : ""}
        {d.default ? `, ${d.type === "boolean" ? (d.default === "true" ? "yes" : "no") : d.default} unless changed` : ""}
      </span>
      {d.description && <span className="basis-full text-xs text-muted">{d.description}</span>}
    </li>
  );
}

function StepRow({ step, n }: { step: Step; n: number }) {
  const kind = stepKind(step);
  return (
    <li className="py-2">
      <div className="flex items-baseline gap-2">
        <span className="flex size-6 shrink-0 items-center justify-center rounded-full bg-accent-soft text-[11px] font-semibold text-accent">{n}</span>
        <span className="text-sm font-medium">{step.name}</span>
        {kind !== "run" && <span className="text-xs text-muted">{STEP_KINDS[kind] ?? kind}</span>}
      </div>
      {kind === "run" && step.run && <pre className="scroll-thin mt-2 max-h-56 overflow-auto rounded-xl bg-term px-4 py-3 font-mono text-[11.5px] leading-5 text-term-ink">{step.run.trimEnd()}</pre>}
    </li>
  );
}

/** What a template would do, before it is used. */
function Preview({ t, onClose }: { t: RunbookTemplate; onClose: () => void }) {
  return (
    <Modal
      title={t.name}
      onClose={onClose}
      wide
      footer={
        <>
          <Button type="button" onClick={onClose}>
            Close
          </Button>
          <Button variant="primary" type="button" data-testid="template-use" onClick={() => go(`runbooks/new/template-${t.id}`)}>
            <Plus className="size-4" /> Use this template
          </Button>
        </>
      }
    >
      <p className="text-sm text-ink-2">{t.description}</p>
      {t.inputs.length > 0 && (
        <>
          <h3 className="mt-5 text-xs font-semibold tracking-wide text-muted uppercase">It asks for</h3>
          <ul className="mt-1 divide-y divide-line">
            {t.inputs.map((d) => (
              <InputRow key={d.name} d={d} />
            ))}
          </ul>
        </>
      )}
      <h3 className="mt-5 text-xs font-semibold tracking-wide text-muted uppercase">{counted(t.steps.length, "Step", "Steps")}</h3>
      <ol className="mt-1" data-testid="template-steps">
        {t.steps.map((s, i) => (
          <StepRow key={i} step={s} n={i + 1} />
        ))}
      </ol>
      <p className="mt-4 text-xs text-muted">Using it opens the editor with a copy. Nothing is saved until you save it there, and you choose the hosts it runs on.</p>
    </Modal>
  );
}

/** Runbooks > Templates: runbooks for everyday jobs, from the signed catalog, to start a runbook from. */
export function TemplatesPage() {
  // How often the catalog was asked again; the first look takes what the server has.
  const [asked, setAsked] = useState(0);
  const data = useData(() => api.runbookTemplates(asked > 0), [asked]);
  const [q, setQ] = useState("");
  const [category, setCategory] = useState<string | null>(null);
  const [open, setOpen] = useState<RunbookTemplate | null>(null);
  const d = data.data;
  const shown = useMemo(() => (d?.templates ?? []).filter((t) => (!category || t.category === category) && matches(t, q)).sort((a, b) => a.name.localeCompare(b.name)), [d, q, category]);
  const groups = (d?.categories ?? []).map((c) => ({ ...c, templates: shown.filter((t) => t.category === c.id) })).filter((g) => g.templates.length > 0);

  return (
    <div className="space-y-6">
      <a href="#/runbooks" className="inline-flex items-center gap-1 text-sm text-muted hover:text-ink">
        <ArrowLeft className="size-3.5" /> Runbooks
      </a>
      <PageHeader
        title="Start from a template"
        subtitle="Runbooks for everyday jobs. Pick one, look at what it does, and make it your own: choose its hosts, change its steps, and save it."
        actions={
          <Button variant="primary" onClick={() => go("runbooks/new")}>
            <Plus className="size-4" /> Start from scratch
          </Button>
        }
      />
      {data.error && <ErrorNote>{data.error}</ErrorNote>}
      {!d && !data.error && <p className="px-1 text-sm text-muted">Fetching the templates...</p>}
      {d?.problem && (
        <div data-testid="templates-problem" className="rounded-xl border border-amber-500/40 bg-amber-500/10 px-4 py-3 text-sm text-amber-800 dark:text-amber-200">
          <b>{d.templates.length > 0 ? "These are the templates fetched earlier." : "The templates couldn't be fetched."}</b> {sentence(d.problem)}
          {d.templates.length === 0 && (
            <>
              {" "}
              They come with the plugin catalog, which this server reads from the internet. Without it, download the runbook files from the{" "}
              <a className="underline" href="https://github.com/opskills-app/plugins/tree/main/templates" target="_blank" rel="noreferrer">
                templates folder of the plugins repository
              </a>{" "}
              and bring them in with Import on the Runbooks page.
            </>
          )}{" "}
          <button type="button" className="font-medium underline" onClick={() => setAsked((n) => n + 1)}>
            Try again
          </button>
        </div>
      )}
      {d && d.templates.length === 0 && !d.problem && (
        <Card>
          <EmptyState icon={LayoutTemplate} title="No templates yet">
            The plugin catalog this server reads has no templates for this version of OpSkills.
          </EmptyState>
        </Card>
      )}
      {d && d.templates.length > 0 && (
        <>
          <Card className="flex flex-wrap items-center gap-4 px-6 py-5 sm:px-8">
            <SearchField value={q} onChange={setQ} placeholder="Search templates" />
            <div className="flex flex-1 flex-wrap gap-2">
              {[null, ...d.categories].map((c) => (
                <button
                  key={c?.id ?? "all"}
                  type="button"
                  data-testid={`template-category-${c?.id ?? "all"}`}
                  onClick={() => setCategory(c?.id ?? null)}
                  className={cx("h-9 rounded-xl px-4 text-xs font-medium transition-colors", category === (c?.id ?? null) ? "bg-accent text-accent-ink" : "bg-surface-2 text-ink-2 hover:bg-surface-3")}
                >
                  {c?.title ?? "All"}
                </button>
              ))}
            </div>
          </Card>
          {groups.length === 0 && <p className="px-2 text-sm text-muted">No template matches.</p>}
          {groups.map((g) => (
            <section key={g.id} data-testid={`template-group-${g.id}`}>
              <h2 className="px-1 text-[17px] font-semibold">{g.title}</h2>
              <p className="mt-0.5 px-1 text-sm text-muted">{g.description}</p>
              <div className="mt-3 grid grid-cols-1 gap-4 md:grid-cols-2 2xl:grid-cols-3">
                {g.templates.map((t) => (
                  <button
                    key={t.id}
                    type="button"
                    data-testid={`template-card-${t.id}`}
                    onClick={() => setOpen(t)}
                    className="flex flex-col rounded-[24px] bg-surface p-6 text-left shadow-soft transition-shadow hover:shadow-md focus-visible:outline-2 focus-visible:outline-accent"
                  >
                    <span className="text-[15px] font-semibold">{t.name}</span>
                    <span className="mt-1.5 line-clamp-3 text-sm text-muted">{t.description}</span>
                    <span className="mt-4 flex flex-wrap items-center gap-2">
                      {t.tags.slice(0, 3).map((tag) => (
                        <Tag key={tag}>{tag}</Tag>
                      ))}
                      <span className="ml-auto text-xs text-muted">
                        {t.inputs.length > 0 ? `${counted(t.inputs.length, "input", "inputs")}, ` : ""}
                        {counted(t.steps.length, "step", "steps")}
                      </span>
                    </span>
                  </button>
                ))}
              </div>
            </section>
          ))}
          <p className="flex flex-wrap items-center gap-x-4 gap-y-1 px-1 text-xs text-muted">
            <span data-testid="templates-version">
              {counted(d.templates.length, "template", "templates")}, version {d.version}, from the signed plugin catalog.
            </span>
            {d.notes && (
              <a className="inline-flex items-center gap-1 hover:text-ink" href={d.notes} target="_blank" rel="noreferrer">
                Release notes <ExternalLink className="size-3" />
              </a>
            )}
            <button type="button" className="inline-flex items-center gap-1 hover:text-ink" onClick={() => setAsked((n) => n + 1)}>
              <RefreshCw className="size-3" /> Look for newer ones
            </button>
          </p>
        </>
      )}
      {open && <Preview t={open} onClose={() => setOpen(null)} />}
    </div>
  );
}
