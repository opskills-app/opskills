import { useState } from "react";
import { Ban, Check, X } from "lucide-react";
import type { RunStats } from "../api";
import { cx } from "./ui";

type Day = RunStats["days"][number];

// Status colors, failed on the baseline. Checked for color-blind separation against
// both surfaces; the gaps, legend icons and tooltip are the second cue.
const parts = [
  { key: "failed", label: "Failed", Icon: X, fill: "bg-[#ff2056]" },
  { key: "succeeded", label: "Succeeded", Icon: Check, fill: "bg-[#009966]" },
  { key: "cancelled", label: "Cancelled", Icon: Ban, fill: "bg-zinc-400 dark:bg-zinc-500" },
] as const;

function dayLabel(date: string, long = false) {
  const [y, m, d] = date.split("-").map(Number);
  return new Intl.DateTimeFormat(undefined, long ? { weekday: "short", day: "numeric", month: "short", year: "numeric" } : { day: "numeric", month: "short" }).format(new Date(y, m - 1, d));
}

/** Runs per day as bars stacked by status, with a tooltip per day. */
export function RunsPerDay({ days }: { days: Day[] }) {
  const [at, setAt] = useState<number | null>(null);
  const max = Math.max(1, ...days.map((d) => d.succeeded + d.failed + d.cancelled));
  const gap = days.length > 60 ? 1 : days.length > 20 ? 2 : 4;
  const shown = at === null ? null : days[at];
  const ticks = days.length > 2 ? [0, Math.floor((days.length - 1) / 2), days.length - 1] : days.map((_, i) => i);
  return (
    <div>
      <div className="flex flex-wrap items-center justify-between gap-x-6 gap-y-2">
        <h3 className="text-sm font-medium">Runs per day</h3>
        <ul className="flex flex-wrap gap-x-4 gap-y-1 text-xs text-ink-2" aria-label="Legend">
          {parts.map((p) => (
            <li key={p.key} className="flex items-center gap-1.5">
              <span className={cx("size-2.5 rounded-[3px]", p.fill)} />
              <p.Icon className="size-3.5 text-muted" />
              {p.label}
            </li>
          ))}
        </ul>
      </div>
      <div className="relative mt-4" onMouseLeave={() => setAt(null)}>
        <span className="absolute -top-1 left-0 text-[11px] text-muted tabular-nums">{max}</span>
        <div className="flex h-36 items-end border-b border-line-strong pt-4 pl-7" style={{ gap }} aria-hidden="true">
          {days.map((d, i) => {
            const segments = parts.filter((p) => d[p.key] > 0);
            return (
              <div key={d.date} className="flex h-full min-w-0 flex-1 cursor-default flex-col-reverse" onMouseEnter={() => setAt(i)} onClick={() => setAt(i)}>
                <div className={cx("flex flex-col-reverse gap-[2px]", at !== null && at !== i && "opacity-50")} style={{ height: `${((d.succeeded + d.failed + d.cancelled) / max) * 100}%` }}>
                  {segments.map((p, j) => (
                    <div key={p.key} className={cx(p.fill, j === segments.length - 1 && "rounded-t-[4px]")} style={{ flexGrow: d[p.key], flexBasis: 0, minHeight: 2 }} />
                  ))}
                </div>
              </div>
            );
          })}
        </div>
        <div className="relative mt-1.5 h-4 pl-7 text-[11px] text-muted" aria-hidden="true">
          {ticks.map((i) => (
            <span
              key={i}
              className="absolute whitespace-nowrap"
              style={i === 0 ? { left: 28 } : i === days.length - 1 ? { right: 0 } : { left: `calc(28px + ${((i + 0.5) / days.length) * 100}% - ${((i + 0.5) / days.length) * 28}px)`, transform: "translateX(-50%)" }}
            >
              {dayLabel(days[i].date)}
            </span>
          ))}
        </div>
        {shown && at !== null && (
          <div
            role="status"
            className="pointer-events-none absolute top-4 z-10 w-44 rounded-xl border border-line bg-surface px-3 py-2.5 text-xs shadow-soft"
            style={(() => {
              // Beside the bar, on the side with more room, so it never covers it.
              const c = (at + 0.5) / days.length;
              return c < 0.5 ? { left: `calc(28px + ${c} * (100% - 28px) + 12px)` } : { right: `calc(${1 - c} * (100% - 28px) + 12px)` };
            })()}
          >
            <div className="font-medium">{dayLabel(shown.date, true)}</div>
            <div className="mt-1 text-muted">{shown.total === 1 ? "1 run" : `${shown.total} runs`}</div>
            <ul className="mt-1.5 space-y-1">
              {parts.map((p) => (
                <li key={p.key} className="flex items-center gap-1.5">
                  <span className={cx("size-2 rounded-[2px]", p.fill)} />
                  <span className="flex-1 text-ink-2">{p.label}</span>
                  <span className="tabular-nums">{shown[p.key]}</span>
                </li>
              ))}
              {shown.total > shown.succeeded + shown.failed + shown.cancelled && (
                <li className="text-muted">{shown.total - shown.succeeded - shown.failed - shown.cancelled} still going</li>
              )}
            </ul>
          </div>
        )}
      </div>
      {/* A table ignores sr-only's 1px width, so a div holds it. */}
      <div className="sr-only">
        <table>
          <caption>Runs per day</caption>
          <thead>
            <tr>
              <th>Day</th>
              <th>Runs</th>
              <th>Succeeded</th>
              <th>Failed</th>
              <th>Cancelled</th>
            </tr>
          </thead>
          <tbody>
            {days.map((d) => (
              <tr key={d.date}>
                <td>{dayLabel(d.date, true)}</td>
                <td>{d.total}</td>
                <td>{d.succeeded}</td>
                <td>{d.failed}</td>
                <td>{d.cancelled}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </div>
  );
}
