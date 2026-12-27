import { Gauge } from "lucide-react";
import { useState, type ReactNode } from "react";
import { useApi, type Deployment, type Usage } from "../lib/api";
import { bytes, cx } from "../lib/format";
import { Empty, Segments, Skeleton } from "../ui";
import { Tween } from "../ui/motion";
import { AreaChart, LineChart, Spark, type Marker } from "../ui/chart";

const ranges = { "1h": "1h", "6h": "6h", "24h": "24h", "7d": "7d" };
const rate = (n: number) => `${bytes(n)}/s`;
export const percent = (n: number) => `${n === 0 || n >= 10 ? n.toFixed(0) : n >= 1 ? +n.toFixed(1) : +n.toFixed(2)}%`;
const load = (n: number) => n.toFixed(2);
const [single, blue, orange, green] = ["var(--chart)", "var(--series-1)", "var(--series-2)", "var(--series-3)"];

const useMetrics = (subject: string | null, range: string) => useApi<{ points: Usage[] }>(subject && `/metrics/${subject}?range=${range}`, { refetchInterval: (q) => ((q.state.data?.points.length ?? 0) > 1 ? 30_000 : 5_000), placeholderData: (p) => p });

export function MetricsView({ subject, server, title }: { subject: string; server?: boolean; title?: ReactNode }) {
  const [range, setRange] = useState<keyof typeof ranges>("1h");
  const { data } = useMetrics(subject, range);
  const p = data?.points ?? [];
  const times = p.map((x) => x.ts);
  const last = p.at(-1);
  const line = (label: string, color: string, pick: (u: Usage) => number) => ({ label, color, values: p.map(pick) });
  return (
    <section className="mb-9">
      <div className="mb-4 flex flex-wrap items-center justify-between gap-3">
        {typeof title === "string" ? <h2 className="text-lg font-semibold tracking-[-0.01em]">{title}</h2> : title ?? <span />}
        <Segments label="Time range" value={range} options={ranges} onChange={setRange} />
      </div>
      {!data ? <Skeleton className="h-64" /> : p.length < 2 ? <Empty icon={Gauge} title="No measurements yet">Charts appear about a minute after something starts running.</Empty> : (
        <div className="grid gap-4 md:grid-cols-2">
          <LineChart className="md:col-span-2" title="CPU" times={times} format={percent} max={server ? 100 : undefined} height={220}
            series={server ? [line("Total", blue, (u) => u.cpu), line("User", green, (u) => Math.max(0, u.cpu - u.cpu_sys)), line("System", orange, (u) => u.cpu_sys)] : [line("CPU", single, (u) => u.cpu)]} />
          <LineChart title="Memory" times={times} series={[line("Memory", single, (u) => u.mem)]} binary format={(n) => bytes(n)} max={server ? last?.mem_limit : undefined} note={last?.mem_limit ? `/ ${bytes(last.mem_limit)}` : undefined} />
          {server && <LineChart title="Load average" times={times} format={load} series={[line("1m", blue, (u) => u.load1), line("5m", orange, (u) => u.load5), line("15m", green, (u) => u.load15)]} />}
          <LineChart title="Network" times={times} series={[line("Received", green, (u) => u.rx), line("Sent", blue, (u) => u.tx)]} binary format={rate} />
          {server && <LineChart title="Disk activity" times={times} series={[line("Disk activity", single, (u) => u.io)]} binary format={rate} />}
        </div>
      )}
    </section>
  );
}

const MEASURES = {
  cpu: { label: "CPU", pick: (u: Usage) => u.cpu, format: percent, floor: 1 },
  mem: { label: "Memory", pick: (u: Usage) => u.mem, format: (n: number) => bytes(n), floor: 0 },
  net: { label: "Network", pick: (u: Usage) => u.rx + u.tx, format: rate, floor: 1024 },
};
type Measure = keyof typeof MEASURES;
const measures = Object.entries(MEASURES) as [Measure, (typeof MEASURES)[Measure]][];

/** Numbers that are also the switch for the chart below them. Releases stand where they happened. */
export function Glance({ subject, releases, framed, named, extra }: { subject: string; releases?: Deployment[]; framed?: boolean; named?: boolean; extra?: [string, ReactNode] }) {
  const [range, setRange] = useState<keyof typeof ranges>("1h");
  const [shown, show] = useState<Measure>("cpu");
  const { data } = useMetrics(subject, range);
  const p = data?.points ?? [];
  const last = p.at(-1);
  const m = MEASURES[shown];
  const markers = releases?.filter((d) => d.finished_at && (d.status === "ready" || d.status === "failed") && !d.preview_id)
    .map((d): Marker => ({ id: d.id, at: d.finished_at!, label: `${named ? `${d.service_name}: ` : ""}${d.commit_message || "Released"}`, failed: d.status === "failed" }));
  return (
    <section aria-label="Usage" className={cx("mb-6", framed && "pane overflow-hidden")}>
      <div className={cx("flex flex-wrap items-end gap-x-6 gap-y-3 sm:gap-x-10", framed && "px-5.5 pt-5")}>
        <div role="group" aria-label="Measure" className="relative isolate flex gap-x-6 sm:gap-x-10">
          {measures.map(([k, x]) => (
            <button key={k} aria-pressed={k === shown} onClick={() => show(k)} className={cx("press text-left", k === shown ? "text-ink" : "text-muted hover:text-ink")}>
              <span className="block text-sm text-muted">{x.label}</span><span className="tnum block text-lg font-semibold tracking-[-0.03em] whitespace-nowrap sm:text-[1.5625rem] sm:leading-[1.3]">{last ? <Tween value={x.pick(last)} format={x.format} /> : "–"}</span>
            </button>
          ))}
        </div>
        {extra && <div className="max-sm:hidden"><span className="block text-sm text-muted">{extra[0]}</span><span className="tnum block text-[1.5625rem] leading-[1.3] font-semibold tracking-[-0.03em]">{extra[1]}</span></div>}
        <div className="ml-auto self-start max-sm:ml-0"><Segments label="Time range" value={range} options={ranges} onChange={setRange} /></div>
      </div>
      {p.length < 2 ? <p className={cx("flex h-40 items-center text-muted", framed && "px-5.5")}>{data && "The chart appears about a minute after something starts running."}</p>
        : <AreaChart key={shown + range} className={cx("mt-4", !framed && "bleed")} title={m.label} times={p.map((u) => u.ts)} values={p.map(m.pick)} format={m.format} floor={m.floor} height={framed ? 170 : 200} markers={markers} />}
    </section>
  );
}

/** The last hour of all three, side by side. */
export function Trio({ subject }: { subject: string }) {
  const p = useMetrics(subject, "1h").data?.points ?? [];
  if (p.length < 2) return null;
  return (
    <section aria-label="Usage, last hour" className="mb-8 grid gap-x-8 gap-y-5 sm:grid-cols-3">
      {measures.map(([k, m]) => (
        <div key={k}>
          <div className="mb-3 flex justify-between"><span className="text-muted">{m.label}</span><span className="tnum font-medium"><Tween value={m.pick(p.at(-1)!)} format={m.format} /></span></div>
          <AreaChart quiet title={m.label} times={p.map((u) => u.ts)} values={p.map(m.pick)} format={m.format} floor={m.floor} height={58} />
        </div>
      ))}
    </section>
  );
}

/** The last hour of CPU use as a small line. */
export function CpuSpark({ subject, className }: { subject: string | null; className?: string }) {
  const { data } = useMetrics(subject, "1h");
  return <Spark className={className} values={(data?.points ?? []).map((p) => p.cpu)} />;
}
