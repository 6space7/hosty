// Explorer for what running containers write: histogram, levels, search and one line in detail.
import { ArrowDown, ChevronDown, ChevronUp, ListTree, ScrollText, Search, X } from "lucide-react";
import { useDeferredValue, useEffect, useMemo, useRef, useState, type KeyboardEvent } from "react";
import { useApi } from "../lib/api";
import { cx } from "../lib/format";
import { Badge, Button, cardClass, CopyButton, Empty, Facet, Facts, IconButton, Inspector, Select, Skeleton, Well, type Fact } from "../ui";
import { plain, useLogStream } from "../ui/logs";

interface Container { id: string; name: string; state: string; service: string | null; preview: string | null }
type Level = "error" | "warn" | "info" | "debug";
interface Entry { key: number; at: number; level: Level; text: string; raw: string; container: string; stderr: boolean; fields: [string, unknown][] }

const LEVELS: [Level, string, string][] = [["error", "Error", "var(--bad)"], ["warn", "Warn", "var(--warn)"], ["info", "Info", "var(--series-1)"], ["debug", "Debug", "var(--faint)"]];
const tone = { error: "bad", warn: "warn", info: "busy", debug: "idle" } as const;

function named(v: unknown): Level | null {
  if (typeof v === "number") return v >= 50 ? "error" : v >= 40 ? "warn" : v >= 30 ? "info" : "debug"; // pino, bunyan
  const s = String(v ?? "").toLowerCase();
  return /^(err|fatal|crit|panic|alert|emerg)/.test(s) ? "error" : /^warn/.test(s) ? "warn" : /^(debug|trace|verbose)/.test(s) ? "debug" : s ? "info" : null;
}
/** Reads structured lines as they were meant, and finds the level in the others near their start. */
function parse(l: { ts: string; container: string; stderr: boolean; text: string }, key: number): Entry {
  const raw = plain(l.text);
  const base = { key, at: +new Date(l.ts), raw, container: l.container, stderr: l.stderr };
  if (raw.startsWith("{")) {
    try {
      const o = JSON.parse(raw) as Record<string, unknown>;
      const text = o.msg ?? o.message ?? o.event;
      return { ...base, level: named(o.level ?? o.severity ?? o.lvl) ?? "info", text: typeof text === "string" ? text : raw, fields: Object.entries(o) };
    } catch { /* not JSON after all */ }
  }
  const word = /\b(error|err|fatal|panic|critical|warn|warning|debug|trace)\b/i.exec(raw.slice(0, 100))?.[1];
  return { ...base, level: named(word) ?? "info", text: raw, fields: [] };
}

const time = (at: number) => (isNaN(at) ? "" : new Date(at).toLocaleTimeString(undefined, { hour12: false }));
const short = (at: number) => new Date(at).toLocaleTimeString(undefined, { hour12: false, hour: "2-digit", minute: "2-digit" });

export function RuntimeLogs({ serviceId }: { serviceId: string }) {
  const containers = useApi<Container[]>(`/services/${serviceId}/containers`).data ?? [];
  const [only, setOnly] = useState("");
  const [query, setQuery] = useState("");
  const [hidden, setHidden] = useState<Level[]>([]);
  const [follow, setFollow] = useState(true);
  const [picked, pick] = useState<number | null>(null);
  const box = useRef<HTMLDivElement>(null);
  // When a person last scrolled. Rows get their real height late, which moves the list too.
  const touched = useRef(0);
  const hand = () => void (touched.current = Date.now());
  const search = useRef<HTMLInputElement>(null);
  const several = containers.length > 1;
  const one = containers.some((c) => c.name === only) ? only : "";
  const { lines: received, state } = useLogStream<Parameters<typeof parse>[0], Entry>(`/api/v1/services/${serviceId}/logs/stream?tail=1000${one && `&container=${encodeURIComponent(one)}`}`, parse, true);
  // Each container sends its own history first.
  const lines = useMemo(() => (several && !one ? [...received].sort((a, b) => a.at - b.at) : received), [received, several, one]);
  const q = useDeferredValue(query).toLowerCase();
  const found = useMemo(() => (q ? lines.filter((l) => q.split(/\s+/).every((w) => (w.length > 1 && w[0] === "-" ? !l.raw.toLowerCase().includes(w.slice(1)) : l.raw.toLowerCase().includes(w)))) : lines), [lines, q]);
  const shown = useMemo(() => (hidden.length ? found.filter((l) => !hidden.includes(l.level)) : found), [found, hidden]);
  const at = picked === null ? -1 : shown.findIndex((l) => l.key === picked);
  const line = shown[at];

  useEffect(() => {
    if (follow && box.current) box.current.scrollTop = box.current.scrollHeight;
  }, [shown, follow]);
  useEffect(() => {
    const key = (e: globalThis.KeyboardEvent) => {
      if (e.key !== "/" || /^(INPUT|TEXTAREA|SELECT)$/.test(document.activeElement?.tagName ?? "")) return;
      e.preventDefault();
      search.current?.focus();
    };
    addEventListener("keydown", key);
    return () => removeEventListener("keydown", key);
  }, []);
  const show = (i: number) => {
    const next = shown[Math.max(0, Math.min(shown.length - 1, i))];
    if (!next) return;
    setFollow(false);
    pick(next.key);
    requestAnimationFrame(() => document.getElementById(`line-${next.key}`)?.scrollIntoView({ block: "nearest" }));
  };
  const keys = (e: KeyboardEvent) => {
    hand();
    const step = { ArrowDown: 1, ArrowUp: -1, PageDown: 20, PageUp: -20 }[e.key];
    if (!step) return;
    e.preventDefault();
    show(at < 0 ? shown.length - 1 : at + step);
  };

  return (
    <>
      <div className="mb-4 flex flex-wrap items-center gap-2.5">
        <div className="relative min-w-56 flex-1">
          <Search size={15} className="absolute top-1/2 left-3.5 -translate-y-1/2 text-faint" />
          <input ref={search} aria-label="Search lines" autoComplete="off" spellCheck={false} placeholder="Search lines, -word leaves lines out" value={query} onChange={(e) => setQuery(e.target.value)} className="data h-9 w-full rounded-full bg-sunken pr-10 pl-10 placeholder:font-sans placeholder:text-faint max-sm:text-[1rem]" />
          <kbd className="absolute top-1/2 right-3 -translate-y-1/2 rounded border px-1.5 font-sans text-2xs text-muted max-sm:hidden">/</kbd>
        </div>
        {several && (
          <Select aria-label="Container" className="max-w-52" value={one} onChange={(e) => setOnly(e.target.value)}>
            <option value="">All containers</option>
            {containers.map((c) => <option key={c.id} value={c.name}>{label(c.name, containers)}{c.preview ? " (preview)" : ""}</option>)}
          </Select>
        )}
        <Button aria-pressed={follow} onClick={() => setFollow(!follow)} title={follow ? "Stop following new lines" : "Follow new lines"}><span aria-hidden className={cx("size-1.5 rounded-full", follow && state === "live" ? "bg-ok" : "border-[1.5px] border-faint")} />Live</Button>
        <CopyButton label="Copy shown lines" text={shown.map((l) => l.raw).join("\n")} />
      </div>
      {lines.length === 0 ? (state === "connecting" ? <Skeleton className="h-80" /> : <Empty icon={ScrollText} title={containers.length ? "Nothing has been written yet" : "Nothing is running"}>{containers.length ? "New lines appear here the moment they are written." : "Deploy or start the service to see its output."}</Empty>) : <>
        <div className={cx(cardClass, "mb-4 p-4")}>
          <div className="mb-3 flex flex-wrap items-center justify-between gap-x-4 gap-y-2">
            <p className="text-sm text-muted"><span className="data font-medium text-ink">{shown.length.toLocaleString("en")}</span> {shown.length === 1 ? "line" : "lines"} since {time(lines[0].at)}</p>
            <div role="group" aria-label="Levels" className="-mr-1.5 flex flex-wrap gap-1">
              {LEVELS.map(([level, name, color]) => {
                const off = hidden.includes(level);
                return (
                  <button key={level} aria-pressed={!off} onClick={() => setHidden(off ? hidden.filter((l) => l !== level) : [...hidden, level])} className={cx("flex h-7 items-center gap-2 rounded-lg px-2 text-sm text-muted hover:bg-sunken", off && "line-through decoration-faint")}>
                    <i className="size-2.5 rounded-[3px]" style={off ? { boxShadow: "inset 0 0 0 1.5px var(--faint)" } : { background: color }} />{name}<span className="data">{found.reduce((n, l) => n + +(l.level === level), 0)}</span>
                  </button>
                );
              })}
            </div>
          </div>
          <Histogram lines={shown} />
        </div>
        <div className="relative">
          <div ref={box} role="listbox" aria-label="Lines" tabIndex={0} aria-activedescendant={line ? `line-${line.key}` : undefined} onKeyDown={keys}
            onWheel={hand} onTouchMove={hand} onPointerDown={hand}
            onScroll={({ currentTarget: b }) => { if (follow && b.scrollHeight - b.scrollTop - b.clientHeight > 40) { if (Date.now() - touched.current < 1000) setFollow(false); else b.scrollTop = b.scrollHeight; } }}
            className={cx(cardClass, "h-[calc(100dvh-34rem)] min-h-96 overflow-y-auto py-1.5 focus-visible:-outline-offset-2")}>
            {shown.length === 0 && <div role="option" aria-selected={false} className="px-4 py-3 text-muted">No line matches.</div>}
            {shown.map((l) => (
              <div key={l.key} id={`line-${l.key}`} role="option" aria-selected={l.key === picked} onClick={() => getSelection()?.isCollapsed !== false && (setFollow(false), pick(l.key))}
                className={cx("data relative flex cursor-pointer items-baseline gap-4 px-4 py-1 [contain-intrinsic-height:auto_28px] [content-visibility:auto] max-sm:flex-wrap max-sm:gap-x-3 max-sm:gap-y-0",
                  l.key === picked ? "bg-accent-soft " : l.level === "error" ? "bg-bad-soft/60 hover:bg-bad-soft" : "hover:bg-hover")}>
                <span className="shrink-0 text-muted">{time(l.at)}</span>
                <span className="w-13 shrink-0"><Level level={l.level} /></span>
                {several && !one && <span className="w-24 shrink-0 truncate text-muted" title={label(l.container, containers)}>{label(l.container, containers)}</span>}
                <span className="min-w-0 flex-1 truncate max-sm:basis-full max-sm:whitespace-normal">{l.text || " "}</span>
              </div>
            ))}
          </div>
          {!follow && <button onClick={() => setFollow(true)} className="lift absolute right-5 bottom-4 flex items-center gap-1.5 rounded-full px-3 py-1 text-sm"><ArrowDown size={13} />Latest</button>}
        </div>
      </>}
      {line && (
        <Inspector label="Selected line" onClose={() => pick(null)}>
          <div>
            <div className="mb-4 flex items-center gap-1">
              <Level level={line.level} /><span className="data ml-2 truncate font-medium">{time(line.at)}</span>
              <span className="data mr-1 ml-auto text-sm whitespace-nowrap text-muted">{at + 1} / {shown.length}</span>
              <IconButton label="Previous line" icon={ChevronUp} disabled={at === 0} onClick={() => show(at - 1)} />
              <IconButton label="Next line" icon={ChevronDown} disabled={at === shown.length - 1} onClick={() => show(at + 1)} />
              <IconButton label="Close" icon={X} onClick={() => pick(null)} />
            </div>
            {(q || hidden.length > 0) && <Button size="sm" icon={ListTree} onClick={() => { setQuery(""); setHidden([]); setTimeout(() => document.getElementById(`line-${line.key}`)?.scrollIntoView({ block: "center" }), 60); }}>Show lines around it</Button>}
          </div>
          <Facet title="Message" actions={<CopyButton text={line.raw} label="Copy line" />}><Well className="data max-h-80 overflow-y-auto px-3.5 py-3 break-words whitespace-pre-wrap">{line.text}</Well></Facet>
          <Facet title="Fields"><Facts items={[["Time", new Date(line.at).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "medium", hour12: false })], ["Container", label(line.container, containers)], ["Stream", line.stderr ? "stderr" : "stdout"]]} /></Facet>
          {line.fields.length > 0 && <Facet title="Attributes" count={line.fields.length}><Facts items={line.fields.map(([k, v]): Fact => [k, typeof v === "string" ? v || '""' : JSON.stringify(v)])} /></Facet>}
        </Inspector>
      )}
    </>
  );
}

const Level = ({ level }: { level: Level }) => <Badge tone={tone[level]}>{level.toUpperCase()}</Badge>;

/** How much was written when, by level. Bars sit 2px apart and stack from the calmest level up. */
function Histogram({ lines }: { lines: Entry[] }) {
  const BINS = 48;
  const { bins, from, width, top } = useMemo(() => {
    const at = lines.map((l) => l.at).filter((n) => !isNaN(n));
    const from = Math.min(...at), width = Math.max(1000, (Math.max(...at) - from + 1) / BINS);
    const bins = Array.from({ length: BINS }, () => ({ error: 0, warn: 0, info: 0, debug: 0 }));
    for (const t of lines) if (!isNaN(t.at)) bins[Math.min(BINS - 1, Math.floor((t.at - from) / width))][t.level]++;
    return { bins, from, width, top: Math.max(1, ...bins.map((b) => b.error + b.warn + b.info + b.debug)) };
  }, [lines]);
  if (lines.length === 0) return <div className="h-24" />;
  return (
    <div role="img" aria-label={`Lines over time, at most ${top} in ${Math.round(width / 1000)} seconds`}>
      <div className="flex h-20 items-end gap-[2px] border-b">
        {bins.map((b, i) => {
          const total = b.error + b.warn + b.info + b.debug;
          return (
            <div key={i} className="group flex h-full min-w-0 flex-1 flex-col justify-end hover:bg-sunken" title={`${time(from + i * width)}: ${total} ${total === 1 ? "line" : "lines"}${b.error ? `, ${b.error} errors` : ""}${b.warn ? `, ${b.warn} warnings` : ""}`}>
              {total > 0 && <div className="flex flex-col gap-px overflow-hidden rounded-t-[3px]" style={{ height: `${Math.max(4, (total / top) * 100)}%` }}>{LEVELS.map(([l, , color]) => b[l] > 0 && <i key={l} style={{ flex: b[l], background: color }} />)}</div>}
            </div>
          );
        })}
      </div>
      <div className="data mt-2 flex justify-between text-2xs text-faint">{[0, 0.25, 0.5, 0.75, 1].map((f) => <span key={f}>{width * BINS < 300_000 ? time(from + f * width * BINS) : short(from + f * width * BINS)}</span>)}</div>
    </div>
  );
}

/** Compose containers go by their service; replicas by their number. */
function label(name: string, all: Container[]) {
  const c = all.find((x) => x.name === name);
  return c?.service ?? `Replica ${Number(name.split("-").at(-1)) + 1}`;
}
