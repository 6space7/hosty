import { X } from "lucide-react";
import { useSyncExternalStore } from "react";
import { cx } from "../lib/format";

interface Item { id: number; text: string; tone: "ok" | "bad"; leaving?: boolean }
let items: Item[] = [];
let next = 1;
const listeners = new Set<() => void>();
const set = (v: Item[]) => {
  items = v;
  listeners.forEach((l) => l());
};
const dismiss = (id: number) => {
  set(items.map((i) => (i.id === id ? { ...i, leaving: true } : i)));
  setTimeout(() => set(items.filter((i) => i.id !== id)), 200);
};

export function toast(text: string, tone: Item["tone"] = "ok") {
  const id = next++;
  set([...items.slice(-2), { id, text, tone }]);
  setTimeout(() => dismiss(id), tone === "bad" ? 9000 : 4000);
}

export function Toasts() {
  const list = useSyncExternalStore((l) => (listeners.add(l), () => listeners.delete(l)), () => items);
  return (
    <div role="status" aria-live="polite" className="pointer-events-none fixed inset-x-4 bottom-4 z-60 flex flex-col items-end gap-2">
      {list.map((i) => (
        <div key={i.id} data-leaving={i.leaving || undefined} className={cx("animate-toast pointer-events-auto flex max-w-md items-start gap-3 lift rounded-2xl py-2.5 pr-2 pl-3.5")}>
          <span className={cx("min-w-0 break-words whitespace-pre-wrap", i.tone === "bad" && "text-bad")}>{i.text}</span>
          <button onClick={() => dismiss(i.id)} aria-label="Dismiss" className="rounded p-0.5 text-faint hover:text-ink"><X size={15} /></button>
        </div>
      ))}
    </div>
  );
}
