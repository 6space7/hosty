import { useId, useRef, useState, type PointerEvent, type ReactNode } from "react";
import { Link } from "react-router";
import { cx } from "../lib/format";

export interface Series { label: string; color: string; values: (number | null)[] }
type Pt = [number, number];

/** Monotone cubic: smooth, but never above or below what was measured. */
export function smooth(p: Pt[]): string {
  const n = p.length;
  if (n === 0) return "";
  const f = (v: number) => v.toFixed(1);
  let d = `M${f(p[0][0])} ${f(p[0][1])}`;
  if (n === 1) return `${d}h.1`;
  const s = p.slice(1).map((q, i) => (q[1] - p[i][1]) / (q[0] - p[i][0] || 1));
  const m = p.map((_, i) => (i === 0 ? s[0] : i === n - 1 ? s[n - 2] : s[i - 1] * s[i] <= 0 ? 0 : (2 * s[i - 1] * s[i]) / (s[i - 1] + s[i])));
  for (let i = 1; i < n; i++) {
    const h = (p[i][0] - p[i - 1][0]) / 3;
    d += `C${f(p[i - 1][0] + h)} ${f(p[i - 1][1] + m[i - 1] * h)} ${f(p[i][0] - h)} ${f(p[i][1] - m[i] * h)} ${f(p[i][0])} ${f(p[i][1])}`;
  }
  return d;
}

interface PlotOptions { max?: number; binary?: boolean; height: number; headroom?: number; floor?: number }
/** Scales, gaps and the crosshair, shared by every chart over time. */
function usePlot(times: number[], lists: (number | null)[][], { max, binary, height, headroom, floor = 0 }: PlotOptions) {
  const [hover, setHover] = useState<number | null>(null);
  const box = useRef<HTMLDivElement>(null);
  const peak = Math.max(floor, ...lists.flatMap((l) => l.map((v) => v ?? 0)));
  const top = max || (headroom ? peak * headroom || 1 : niceMax(peak, binary));
  const [t0, t1] = [times[0], times[times.length - 1]];
  const x = (i: number) => (t1 === t0 ? W : ((times[i] - t0) / (t1 - t0)) * W);
  const y = (v: number) => height - (Math.min(v, top) / top) * height;
  const step = times.length > 1 ? median(times.slice(1).map((t, i) => t - times[i])) : 0;
  // Gaps in the data stay gaps: a line across an outage would claim readings nobody took.
  const runs = (values: (number | null)[]) => {
    const out: Pt[][] = [];
    let run: Pt[] = [];
    values.forEach((v, i) => {
      if (run.length && (v === null || times[i] - times[i - 1] > step * 3)) { out.push(run); run = []; }
      if (v !== null) run.push([x(i), y(v)]);
    });
    return run.length ? [...out, run] : out;
  };
  const move = (e: PointerEvent) => {
    const r = box.current!.getBoundingClientRect();
    const at = t0 + ((e.clientX - r.left) / r.width) * (t1 - t0);
    let best = 0;
    times.forEach((t, i) => Math.abs(t - at) < Math.abs(times[best] - at) && (best = i));
    setHover(best);
  };
  const span = t1 - t0;
  const long = span > 86_400_000 * 1.5;
  const clock = (t: number) => new Date(t).toLocaleString(undefined, long ? { weekday: "short", hour: "2-digit", minute: "2-digit", hour12: false } : { hour: "2-digit", minute: "2-digit", second: span < 600_000 ? "2-digit" : undefined, hour12: false });
  const at = hover !== null && times[hover] !== undefined ? hover : null;
  return { box, top, t0, span, x, y, runs, clock, hover: at, left: at === null ? 0 : (x(at) / W) * 100, handlers: { onPointerMove: move, onPointerLeave: () => setHover(null) } };
}
type Plot = ReturnType<typeof usePlot>;
const W = 1000;

function Crosshair({ plot: { hover, left, y, clock }, times, series, format }: { plot: Plot; times: number[]; series: Series[]; format: (n: number) => string }) {
  if (hover === null) return null;
  return (
    <>
      <div className="pointer-events-none absolute inset-y-0 border-l border-line-strong transition-[left] duration-100 ease-out" style={{ left: `${left}%` }} />
      {series.map((s) => s.values[hover] != null && <i key={s.label} className="pointer-events-none absolute size-2.5 -translate-1/2 rounded-full ring-3 ring-pop transition-[left,top] duration-100 ease-out" style={{ background: s.color, left: `${left}%`, top: y(s.values[hover]!) }} />)}
      <div className="animate-fade lift pointer-events-none absolute top-0 z-10 min-w-36 rounded-lg px-3.5 py-2.5 whitespace-nowrap" style={left > 50 ? { right: `calc(${100 - left}% + 14px)` } : { left: `calc(${left}% + 14px)` }}>
        <div className="tnum mb-1 text-sm text-muted">{clock(times[hover])}</div>
        {series.map((s) => (
          <div key={s.label} className="flex items-center gap-2 py-px text-sm">
            {series.length > 1 && <i className="size-2 rounded-full" style={{ background: s.color }} />}<span>{s.label}</span>
            <strong className="tnum ml-auto pl-5 font-semibold">{s.values[hover] == null ? "–" : format(s.values[hover]!)}</strong>
          </div>
        ))}
      </div>
    </>
  );
}

const DataTable = ({ title, times, series, format, clock }: { title: string; times: number[]; series: Series[]; format: (n: number) => string; clock: (t: number) => string }) => (
  <table className="sr-only">
    <caption>{title}</caption>
    <thead><tr><th>Time</th>{series.map((s) => <th key={s.label}>{s.label}</th>)}</tr></thead>
    <tbody>{times.map((t, i) => i % Math.ceil(times.length / 20) === 0 && <tr key={t}><td>{clock(t)}</td>{series.map((s) => <td key={s.label}>{s.values[i] == null ? "" : format(s.values[i]!)}</td>)}</tr>)}</tbody>
  </table>
);

export interface Marker { id: string; at: number; label: string; failed: boolean }

/** One measure from edge to edge, without an axis: its number stands beside it. Releases are marked where they happened. */
export function AreaChart({ title, times, values, format, height, markers = [], floor, className, quiet }: { title: string; times: number[]; values: (number | null)[]; format: (n: number) => string; height: number; markers?: Marker[]; floor?: number; className?: string; quiet?: boolean }) {
  const id = useId();
  const plot = usePlot(times, [values], { height, floor, headroom: markers.length ? 1.45 : 1.2 });
  const series = [{ label: title, color: "var(--chart)", values }];
  const place = (t: number) => ((t - plot.t0) / (plot.span || 1)) * 100;
  const shown = markers.filter((m) => m.at >= plot.t0 && m.at <= plot.t0 + plot.span).sort((a, b) => a.at - b.at);
  return (
    <div className={className}>
      <div ref={plot.box} className="[container-type:inline-size] relative touch-pan-y" style={{ height }} {...plot.handlers}>
        <svg viewBox={`0 0 ${W} ${height}`} preserveAspectRatio="none" className="animate-draw absolute inset-0 size-full" aria-hidden>
          <linearGradient id={`${id}g`} x1="0" y1="0" x2="0" y2="1"><stop stopColor="var(--chart)" stopOpacity={quiet ? 0.16 : 0.3} /><stop offset="1" stopColor="var(--chart)" stopOpacity={0} /></linearGradient>
          {plot.runs(values).map((r, i) => (
            <g key={i}>
              {r.length > 1 && <path d={`${smooth(r)}L${r.at(-1)![0]} ${height}L${r[0][0]} ${height}Z`} fill={`url(#${id}g)`} />}
              <path d={smooth(r)} fill="none" stroke="var(--chart)" strokeWidth={quiet ? 1.6 : 2} strokeLinejoin="round" strokeLinecap="round" vectorEffect="non-scaling-stroke" />
            </g>
          ))}
        </svg>
        {shown.map((m, i) => {
          const left = place(m.at);
          const room = (i + 1 < shown.length ? place(shown[i + 1].at) : 100) - left;
          const before = left - (i ? place(shown[i - 1].at) : 0);
          // A label needs space up to the next release. The last one may lean the other way.
          const flip = room < 14 && i === shown.length - 1 && before > 28;
          return (
            <div key={m.id} className={cx("animate-fade absolute inset-y-0 border-l", m.failed ? "border-bad!" : "border-ink/45")} style={{ left: `${left}%`, animationDelay: `${left * 9}ms` }}>
              {(room >= 14 || flip) && (
                <Link to={`/d/${m.id}`} title={m.label} style={{ maxWidth: `calc(${flip ? before / 2 : room}cqw - 1rem)` }} className={cx("absolute top-0 truncate text-sm hover:underline", flip ? "right-2" : "left-2", room < 32 && "max-sm:hidden", m.failed && "text-bad")}>{m.failed && "Failed: "}{m.label}</Link>
              )}
            </div>
          );
        })}
        <Crosshair plot={plot} times={times} series={series} format={format} />
      </div>
      <DataTable title={title} times={times} series={series} format={format} clock={plot.clock} />
    </div>
  );
}

/** Time series on one axis: thin lines, recessive grid, crosshair with tooltip, table for screen readers. */
export function LineChart({ title, times, series, format, max, binary, height = 190, note, className }: { title: string; times: number[]; series: Series[]; format: (n: number) => string; max?: number; binary?: boolean; height?: number; note?: ReactNode; className?: string }) {
  const id = useId();
  const plot = usePlot(times, series.map((s) => s.values), { max, binary, height });
  const { box, top, t0, span, runs, clock } = plot;
  const at = plot.hover ?? times.length - 1;
  const ticks = [1, 0.75, 0.5, 0.25, 0];

  return (
    <figure aria-labelledby={id} className={cx("pane min-w-0 p-5", className)}>
      <figcaption className="mb-4 flex flex-wrap items-center justify-between gap-x-4 gap-y-1">
        <span id={id} className="text-muted">{title}</span>
        <span className="flex flex-wrap items-center gap-x-4 text-sm">
          {series.map((s) => (
            <span key={s.label} className="flex items-center gap-2">
              {series.length > 1 && <><i className="h-[3px] w-3.5 rounded-full" style={{ background: s.color }} /><span className="text-muted">{s.label}</span></>}
              <span className="tnum font-semibold">{s.values[at] == null ? "–" : format(s.values[at]!)}</span>
            </span>
          ))}
          {note && <span className="tnum text-muted">{note}</span>}
        </span>
      </figcaption>
      <div className="flex gap-3">
        <div className="tnum flex w-15 shrink-0 flex-col justify-between text-right text-2xs leading-none text-faint" style={{ height: height + 11, marginBlock: -5.5 }} aria-hidden>
          {ticks.map((f) => <span key={f}>{format(top * f)}</span>)}
        </div>
        <div ref={box} className="relative min-w-0 flex-1 touch-pan-y" style={{ height }} {...plot.handlers}>
          <svg viewBox={`0 0 ${W} ${height}`} preserveAspectRatio="none" className="animate-draw absolute inset-0 size-full overflow-visible" aria-hidden>
            {ticks.map((f) => <line key={f} x1={0} x2={W} y1={f * height} y2={f * height} stroke="var(--line)" strokeDasharray={f === 1 ? undefined : "3 6"} vectorEffect="non-scaling-stroke" />)}
            {series.length === 1 && <linearGradient id={`${id}g`} x1="0" y1="0" x2="0" y2="1"><stop stopColor={series[0].color} stopOpacity={0.26} /><stop offset="1" stopColor={series[0].color} stopOpacity={0} /></linearGradient>}
            {series.map((s) => runs(s.values).map((r, i) => (
              <g key={s.label + i}>
                {series.length === 1 && r.length > 1 && <path d={`${smooth(r)}L${r.at(-1)![0]} ${height}L${r[0][0]} ${height}Z`} fill={`url(#${id}g)`} />}
                <path d={smooth(r)} fill="none" stroke={s.color} strokeWidth={2} strokeLinejoin="round" strokeLinecap="round" vectorEffect="non-scaling-stroke" />
              </g>
            )))}
          </svg>
          <Crosshair plot={plot} times={times} series={series} format={format} />
        </div>
      </div>
      <div className="tnum mt-3 flex justify-between pl-18 text-2xs text-faint" aria-hidden>{[0, 0.25, 0.5, 0.75, 1].map((f) => <span key={f} className={cx((f === 0.25 || f === 0.75) && "max-sm:hidden")}>{clock(t0 + span * f)}</span>)}</div>
      <DataTable title={title} times={times} series={series} format={format} clock={clock} />
    </figure>
  );
}

/** The shape of the last hour, next to the number it belongs to. */
export function Spark({ values, className }: { values: number[]; className?: string }) {
  if (values.length < 2) return <span className={className} />;
  const top = Math.max(...values, 0.001) * 1.15;
  return (
    <svg viewBox="0 0 100 30" preserveAspectRatio="none" aria-hidden className={cx("animate-draw overflow-visible opacity-75", className)}>
      <path d={smooth(values.map((v, i) => [(i / (values.length - 1)) * 100, 29 - (v / top) * 28]))} fill="none" stroke="currentColor" strokeWidth={1.5} strokeLinecap="round" vectorEffect="non-scaling-stroke" />
    </svg>
  );
}

const median = (a: number[]) => [...a].sort((p, q) => p - q)[Math.floor(a.length / 2)];
/** Rounds up to a number whose quarters are clean too. Bytes are clean in powers of 1024. */
function niceMax(v: number, binary = false): number {
  if (v <= 0) return 1;
  if (binary && v >= 1024) {
    const unit = 1024 ** Math.floor(Math.log2(v) / 10);
    return niceMax(v / unit) * unit;
  }
  const p = 10 ** Math.floor(Math.log10(v));
  return ([1, 2, 4, 6, 8, 10].find((m) => m * p >= v) ?? 10) * p;
}

/** Share of a limit, always next to its number. Colour is a second hint, not the only one. */
export function Meter({ value, label }: { value: number; label: string }) {
  const pct = Math.min(100, Math.max(0, value * 100));
  return (
    <div role="meter" aria-label={label} aria-valuenow={Math.round(pct)} aria-valuemin={0} aria-valuemax={100} className="h-1.5 overflow-hidden rounded-full bg-line">
      <div className={cx("animate-grow h-full rounded-full transition-[width,background-color] duration-700 ease-(--ease)", pct > 90 ? "bg-bad" : pct > 75 ? "bg-warn" : "bg-(--chart)")} style={{ width: `${pct}%` }} />
    </div>
  );
}
