import { ArrowDown, Search } from "lucide-react";
import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { cx } from "../lib/format";
import { CopyButton, Input } from "./index";

export interface Line { key: number; ts: string; at?: number; text: string; tone?: "step" | "error"; tag?: string }
const LIMIT = 5000;

/**
 * Collects server-sent log lines, flushing once per frame so floods stay smooth.
 * Streams without event ids start over when they reconnect, so `restarts` replaces what is shown.
 */
export function useLogStream<T, L extends { key: number } = Line>(url: string | null, parse: (data: T, key: number) => L, restarts = false) {
  const [lines, setLines] = useState<L[]>([]);
  const [state, setState] = useState<"connecting" | "live" | "ended">("connecting");
  const parser = useRef(parse);
  parser.current = parse;
  useEffect(() => {
    setLines([]);
    setState("connecting");
    if (!url) return;
    let pending: L[] = [];
    let frame = 0;
    let key = 0;
    let replace = false;
    const flush = () => {
      frame = 0;
      const batch = pending;
      pending = [];
      const keep = !replace;
      replace = false;
      setLines((l) => [...(keep ? l : []), ...batch].slice(-LIMIT));
    };
    const source = new EventSource(url);
    let opened = false;
    source.onopen = () => {
      replace = restarts && opened;
      opened = true;
      setState("live");
    };
    source.onmessage = (e) => {
      pending.push(parser.current(JSON.parse(e.data), key++));
      frame ||= requestAnimationFrame(flush);
    };
    source.addEventListener("end", () => {
      setState("ended");
      source.close();
    });
    source.onerror = () => source.readyState === EventSource.CLOSED && setState("ended");
    return () => {
      cancelAnimationFrame(frame);
      source.close();
    };
  }, [url, restarts]);
  return { lines, state };
}

/** `floor` lets it be the end of the page instead of a pane. */
export function LogView({ lines, empty, toolbar, className, floor }: { lines: Line[]; empty: string; toolbar?: ReactNode; className?: string; floor?: boolean }) {
  const [query, setQuery] = useState("");
  const [follow, setFollow] = useState(true);
  const box = useRef<HTMLDivElement>(null);
  const seen = useRef(0);
  const shown = useMemo(() => {
    const q = query.toLowerCase();
    return q ? lines.filter((l) => l.text.toLowerCase().includes(q)) : lines;
  }, [lines, query]);
  useEffect(() => {
    if (follow && box.current) box.current.scrollTop = box.current.scrollHeight;
  }, [shown, follow]);
  const onScroll = () => {
    // Only a person scrolls up; new lines and late layout only move the end further down.
    const b = box.current!;
    if (b.scrollHeight - b.scrollTop - b.clientHeight < 40) setFollow(true);
    else if (b.scrollTop < seen.current - 4) setFollow(false);
    seen.current = b.scrollTop;
  };
  return (
    <div className={cx("relative", floor ? "bleed flex flex-1 flex-col border-t bg-(--band)" : "pane overflow-hidden")}>
      <div className={cx("flex flex-wrap items-center gap-3", floor ? "gutter pt-4 pb-2" : "border-b py-2.5 pr-3 pl-5")}>
        {toolbar}
        <div className="relative ml-auto min-w-32 max-w-60 flex-1 basis-32">
          <Search size={14} className="absolute top-1/2 left-3.5 -translate-y-1/2 text-faint" />
          <Input aria-label="Search log" placeholder="Search" value={query} onChange={(e) => setQuery(e.target.value)} className="h-8 rounded-full border-transparent bg-sunken pl-9" />
        </div>
        <CopyButton label="Copy log" text={shown.map((l) => l.text).join("\n")} />
      </div>
      <div ref={box} onScroll={onScroll} tabIndex={0} role="log" aria-label="Log output" className={cx("overflow-auto py-3 font-mono text-xs leading-[1.9] focus-visible:-outline-offset-2", className ?? "h-[calc(100dvh-20rem)] min-h-80")}>
        {shown.length === 0 && <p className="gutter py-3 font-sans text-base text-muted">{query ? "No line contains this text." : empty}</p>}
        {shown.map((l) => (
          <div key={l.key} className={cx("flex gap-5 py-px nth-last-[-n+3]:animate-fade hover:bg-hover", floor ? "gutter" : "px-5", l.tone === "step" && "mt-3 font-semibold text-ink first:mt-0", l.tone === "error" && "bg-bad-soft text-bad")}>
            <span className="shrink-0 text-faint select-none max-sm:hidden">{l.ts}</span>
            {l.tag && <span className="w-24 shrink-0 truncate text-faint select-none" title={l.tag}>{l.tag}</span>}
            <span className="min-w-0 break-words whitespace-pre-wrap">{l.text || " "}</span>
          </div>
        ))}
      </div>
      {!follow && (
        <button onClick={() => setFollow(true)} className="animate-pop press absolute right-4 bottom-4 flex items-center gap-1.5 lift rounded-full px-3 py-1 text-sm"><ArrowDown size={13} />Latest</button>
      )}
    </div>
  );
}
/** The message of a structured line, or the line itself. */
export function message(text: string): string {
  if (!text.startsWith("{")) return text;
  try {
    const o = JSON.parse(text) as Record<string, unknown>;
    const m = o.msg ?? o.message ?? o.event;
    return typeof m === "string" ? m : text;
  } catch {
    return text;
  }
}
/** Colour codes meant for a terminal. */
export const plain = (s: string) => s.replace(/\x1b\[[0-9;?]*[A-Za-z]/g, "");
export const clock = (d: Date) => (isNaN(+d) ? "" : d.toLocaleTimeString(undefined, { hour12: false }));
