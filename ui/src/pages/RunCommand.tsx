import { useEffect, useState, type FormEvent } from "react";
import { ArrowLeft, Check, KeyRound, Play } from "lucide-react";
import { api, defaultRollout, runsOnServer, secretEnvName, useData, type Rollout, type Targets } from "../api";
import { Button, Card, ErrorNote, PageHeader } from "../components/ui";
import { durationText } from "../format";
import { go } from "../router";
import { useCan, useFollowWorkspace, useWorkspace } from "../session";
import { cleanRollout, durationValue, RolloutCard, RunOn } from "./RunbookEditor";

const field = "h-11 w-full rounded-xl bg-surface-2 px-4 text-sm outline-none focus:ring-2 focus:ring-accent";

/** Run a command now, without a runbook. `from` is an earlier such run to start from. */
export function RunCommand({ from }: { from?: string }) {
  const canEdit = useCan("editor");
  const vault = useData(() => (canEdit ? api.secrets() : Promise.resolve([])), [canEdit]);
  const [command, setCommand] = useState("");
  const [name, setName] = useState("");
  const [targets, setTargets] = useState<Targets>({ hosts: [], tags: [], filter: "" });
  // A workspace that may not run on the server starts on its hosts.
  const ws = useWorkspace();
  const [onHosts, setOnHosts] = useState(() => ws?.run_on_server === false);
  const [rollout, setRollout] = useState<Rollout>({ ...defaultRollout });
  const [timeout, setTimeoutText] = useState("");
  const [limit, setLimit] = useState("");
  const [secrets, setSecrets] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [workspaceOf, setWorkspaceOf] = useState<string>();
  useFollowWorkspace(workspaceOf);

  useEffect(() => {
    if (!from) return;
    api.run(from).then(
      (run) => {
        setWorkspaceOf(run.workspace);
        const firstLine = (run.steps[0]?.run ?? "").split("\n").find((l) => l.trim()) ?? "";
        setCommand(run.steps[0]?.run ?? "");
        // A name the earlier run was given, not the one made from its command.
        setName(run.runbook_name === firstLine.trim().slice(0, 100) ? "" : run.runbook_name);
        const t = run.adhoc?.targets ?? { hosts: [], tags: [], filter: "" };
        setTargets(t);
        setOnHosts(!runsOnServer(t));
        setRollout(run.rollout ?? { ...defaultRollout });
        setTimeoutText(run.timeout_seconds ? durationText(run.timeout_seconds) : "");
        setLimit(run.run_timeout_seconds ? durationText(run.run_timeout_seconds) : "");
        setSecrets(run.secrets ?? []);
      },
      (e) => setError(e.message),
    );
  }, [from]);

  if (!canEdit) {
    return (
      <>
        <PageHeader title="Run a command" />
        <ErrorNote>Only Editors and Admins can run a command that isn't a runbook. Operators run the runbooks they wrote.</ErrorNote>
      </>
    );
  }

  async function start(e: FormEvent) {
    e.preventDefault();
    if (onHosts && runsOnServer(targets)) {
      setError("Pick at least one host or tag to run on, or choose the OpSkills server.");
      return;
    }
    setBusy(true);
    setError(null);
    try {
      const run = await api.runAdhoc({
        command,
        name: name.trim() || undefined,
        targets: onHosts ? targets : { hosts: [], tags: [], filter: "" },
        rollout: onHosts ? cleanRollout(rollout) : undefined,
        timeout_seconds: durationValue(timeout) ?? undefined,
        run_timeout_seconds: durationValue(limit) ?? undefined,
        secrets,
      });
      go(`runs/${run.id}`);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
      setBusy(false);
    }
  }

  const names = [...(vault.data ?? []).map((s) => s.name), ...secrets.filter((r) => !(vault.data ?? []).some((s) => s.name === r))];
  return (
    <form onSubmit={start}>
      <a href="#/runs" className="mb-3 inline-flex items-center gap-1 text-sm text-muted hover:text-ink">
        <ArrowLeft className="size-3.5" /> Runs
      </a>
      <PageHeader
        title="Run a command"
        subtitle="Once, now, without writing a runbook. It is kept in the run history and the audit log like any run."
        actions={
          <Button variant="primary" type="submit" disabled={busy || !command.trim()}>
            <Play className="size-4" />
            {busy ? "Starting..." : "Run"}
          </Button>
        }
      />
      {error && (
        <div className="mb-6">
          <ErrorNote>{error}</ErrorNote>
        </div>
      )}
      <div className="grid grid-cols-1 gap-8 xl:grid-cols-[minmax(0,1fr)_340px]">
        <div className="space-y-4">
          <Card className="p-5 sm:p-6">
            <label className="text-sm font-medium" htmlFor="adhoc-command">
              Command
            </label>
            <textarea
              id="adhoc-command"
              required
              autoFocus
              value={command}
              onChange={(e) => setCommand(e.target.value)}
              placeholder="systemctl status nginx --no-pager"
              rows={Math.min(16, Math.max(4, command.split("\n").length + 1))}
              spellCheck={false}
              className="mt-3 w-full resize-y rounded-xl bg-term px-4 py-3 font-mono text-[13px] leading-relaxed text-term-ink outline-none placeholder:text-white/30 focus:ring-2 focus:ring-accent"
            />
            <p className="mt-1.5 text-xs text-muted">
              Runs with <code className="font-mono text-[11.5px] text-ink-2">/bin/sh</code>, on each host you pick: as root through the agent or over SSH, or as the server's own user on the OpSkills server. Several lines are fine.{" "}
              <code className="font-mono text-[11.5px] text-ink-2">{"{{ host.name }}"}</code> names the host.
            </p>
          </Card>
          <Card className="grid grid-cols-1 gap-4 p-5 sm:grid-cols-3 sm:p-6">
            <div>
              <label className="text-sm font-medium" htmlFor="adhoc-name">
                Name
              </label>
              <input id="adhoc-name" maxLength={100} value={name} onChange={(e) => setName(e.target.value)} placeholder="The command's first line" className={`mt-2 ${field}`} />
              <p className="mt-1.5 text-xs text-muted">What the history calls this run.</p>
            </div>
            <div>
              <label className="text-sm font-medium" htmlFor="adhoc-timeout">
                Timeout
              </label>
              <input id="adhoc-timeout" value={timeout} onChange={(e) => setTimeoutText(e.target.value)} placeholder="10m" className={`mt-2 ${field}`} />
              <p className="mt-1.5 text-xs text-muted">On each host. Seconds, or like 90s or 10m.</p>
            </div>
            <div>
              <label className="text-sm font-medium" htmlFor="adhoc-limit">
                Run timeout
              </label>
              <input id="adhoc-limit" value={limit} onChange={(e) => setLimit(e.target.value)} placeholder="No limit" className={`mt-2 ${field}`} />
              <p className="mt-1.5 text-xs text-muted">For the whole run, over all hosts.</p>
            </div>
          </Card>
          <Card className="p-5 sm:p-6">
            <div className="flex items-center justify-between gap-3">
              <p className="text-sm font-medium">Secrets</p>
              <a href="#/vault" className="text-xs font-medium text-accent hover:underline">
                Open the vault
              </a>
            </div>
            <p className="mt-1 text-xs text-muted">The command gets none unless you pick them. A picked secret is an environment variable named after its last part, and its value is masked in the output.</p>
            <div className="mt-3 flex flex-wrap gap-2">
              {names.map((secret) => {
                const on = secrets.includes(secret);
                return (
                  <button
                    key={secret}
                    type="button"
                    aria-pressed={on}
                    onClick={() => setSecrets(on ? secrets.filter((x) => x !== secret) : [...secrets, secret])}
                    className={`flex h-8 items-center gap-1.5 rounded-lg px-2.5 font-mono text-xs ${on ? "bg-accent text-accent-ink" : "bg-surface-2 text-ink-2 hover:bg-surface-3"}`}
                  >
                    {on ? <Check className="size-3.5" /> : <KeyRound className="size-3.5" />}
                    {secret}
                  </button>
                );
              })}
              {names.length === 0 && <p className="text-xs text-muted">The vault is empty.</p>}
            </div>
            {secrets.length > 0 && (
              <p className="mt-3 text-xs text-muted">
                Use it in the command as <code className="font-mono text-ink-2">"${secretEnvName(secrets[0])}"</code>.
              </p>
            )}
          </Card>
        </div>
        <div className="space-y-4">
          <RunOn targets={targets} onChange={setTargets} onHosts={onHosts} setOnHosts={setOnHosts} />
          {onHosts && <RolloutCard rollout={rollout} stepPolicy="stop" onChange={setRollout} />}
          <Card className="p-6 text-sm text-muted">
            <p className="font-medium text-ink">Worth keeping?</p>
            <p className="mt-2">Once it has run, its run page can save the command as a runbook, with these hosts and settings, for others to run.</p>
          </Card>
        </div>
      </div>
    </form>
  );
}
