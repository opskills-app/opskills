import { useState } from "react";
import { Check, Hand, X } from "lucide-react";
import { api, ROLES, type Approval, type Role, type Run } from "../api";
import { timeAgo, when } from "../format";
import { Button, Card, cx, ErrorNote } from "./ui";
import { useMe, useWorkspace } from "../session";

const roleWord: Record<Role, string> = { viewer: "Viewers", operator: "Operators", editor: "Editors", admin: "Admins" };

/** Who may answer, in words. */
function whoMay(a: Approval): string {
  const users = a.users ?? [];
  if (a.role && users.length) return `${roleWord[a.role]} and up, or ${users.join(", ")}`;
  if (a.role) return a.role === "admin" ? "Admins" : `${roleWord[a.role]} and up`;
  return users.join(", ");
}

const outcomeWord: Record<NonNullable<Approval["outcome"]>, string> = { approved: "Approved", rejected: "Rejected", timed_out: "No answer in time", cancelled: "Cancelled" };

/** The run's approvals: the one waiting, with Approve and Reject for those who may answer, and earlier ones. */
export function Approvals({ run }: { run: Run }) {
  const approvals = run.approvals ?? [];
  if (approvals.length === 0) return null;
  const open = approvals.filter((a) => !a.outcome);
  const done = approvals.filter((a) => a.outcome);
  return (
    <div className="mb-6 space-y-4">
      {open.map((a) => (
        <Waiting key={a.step} run={run} a={a} several={open.length > 1} />
      ))}
      {done.length > 0 && (
        <Card className="px-6 py-5 sm:px-8">
          <h3 className="text-sm font-semibold">Approvals</h3>
          <ul className="mt-3 space-y-3 text-sm">
            {done.map((a) => (
              <li key={a.step}>
                <div className="flex flex-wrap items-center gap-x-2">
                  <span className={cx("font-medium", a.outcome === "approved" ? "text-emerald-700 dark:text-emerald-400" : "text-rose-700 dark:text-rose-400")}>{outcomeWord[a.outcome!]}</span>
                  <span className="text-muted">· step "{a.name}"{a.decided_at ? ` · ${when(a.decided_at)}` : ""}</span>
                </div>
                <Decisions a={a} />
              </li>
            ))}
          </ul>
        </Card>
      )}
    </div>
  );
}

function Decisions({ a }: { a: Approval }) {
  if (a.decisions.length === 0) return null;
  return (
    <ul className="mt-1.5 space-y-1 text-xs text-ink-2">
      {a.decisions.map((d) => (
        <li key={d.user} className="flex items-start gap-1.5">
          {d.approved ? <Check className="mt-0.5 size-3.5 shrink-0 text-emerald-600" /> : <X className="mt-0.5 size-3.5 shrink-0 text-rose-600" />}
          <span>
            <span className="font-medium">{d.user}</span> {d.approved ? "approved" : "rejected"} {timeAgo(d.at)}
            {d.comment && <span className="text-muted">: {d.comment}</span>}
          </span>
        </li>
      ))}
    </ul>
  );
}

function Waiting({ run, a, several }: { run: Run; a: Approval; several: boolean }) {
  const me = useMe()?.user ?? "";
  const myRole = useWorkspace()?.role;
  const [comment, setComment] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [sent, setSent] = useState(false);
  const answered = a.decisions.some((d) => d.user === me);
  const isStarter = run.starter === me && !a.allow_starter;
  const byName = (a.users ?? []).includes(me);
  const byRole = !!a.role && !!myRole && ROLES.indexOf(myRole) >= ROLES.indexOf(a.role);
  const may = !answered && !isStarter && (byName || byRole);
  const why = answered ? "You answered." : isStarter ? "You started this run, so someone else must approve it." : `Only ${whoMay(a)} can answer.`;

  async function send(approve: boolean) {
    if (!approve && !comment.trim() && !window.confirm("Reject without saying why?")) return;
    setBusy(true);
    setError(null);
    try {
      await api.answerApproval(run.id, approve, comment.trim(), several ? a.step : undefined);
      setSent(true);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  const left = a.deadline - Date.now();
  return (
    <Card className="border border-amber-300/70 px-6 py-5 sm:px-8 dark:border-amber-500/40">
      <div className="flex items-start gap-3">
        <span className="mt-0.5 flex size-9 shrink-0 items-center justify-center rounded-full bg-amber-100 text-amber-700 dark:bg-amber-500/15 dark:text-amber-300">
          <Hand className="size-4.5" />
        </span>
        <div className="min-w-0 flex-1">
          <h3 className="font-semibold">Waiting for approval</h3>
          {a.message && <p className="mt-1 text-sm whitespace-pre-wrap">{a.message}</p>}
          <p className="mt-1.5 text-xs text-muted">
            Step "{a.name}" · asked {timeAgo(a.asked_at)}
            {run.hosts.length > 1 ? ` (first on ${a.host})` : ""} · {a.decisions.filter((d) => d.approved).length} of {a.required} approval{a.required === 1 ? "" : "s"} ·{" "}
            {left > 0 ? `waits until ${when(a.deadline)}` : "time is up"} · {whoMay(a)}
          </p>
          <Decisions a={a} />
          {sent ? (
            <p className="mt-3 text-sm text-emerald-700 dark:text-emerald-400">Thanks, your answer is in.</p>
          ) : may ? (
            <div className="mt-4 space-y-3">
              <textarea value={comment} onChange={(e) => setComment(e.target.value)} rows={2} maxLength={1000} placeholder="A comment, for the record (optional)" aria-label="Comment" className="w-full rounded-xl bg-surface-2 px-4 py-3 text-sm outline-none focus:ring-2 focus:ring-accent" />
              <div className="flex flex-wrap gap-2">
                <Button variant="primary" disabled={busy} onClick={() => send(true)}>
                  <Check className="size-4" /> Approve
                </Button>
                <Button disabled={busy} onClick={() => send(false)} className="text-rose-600 dark:text-rose-400">
                  <X className="size-4" /> Reject
                </Button>
              </div>
            </div>
          ) : (
            <p className="mt-3 text-sm text-muted">{why}</p>
          )}
          {error && (
            <div className="mt-3">
              <ErrorNote>{error}</ErrorNote>
            </div>
          )}
        </div>
      </div>
    </Card>
  );
}
