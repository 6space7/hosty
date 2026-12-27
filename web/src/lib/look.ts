// How the dashboard looks in this browser: one of three styles, each dark and light.
import { useSyncExternalStore } from "react";
import { flushSync } from "react-dom";
import { reveal } from "../ui/motion";

export type Style = "modern" | "focus" | "ledger";
export type Mode = "dark" | "light" | "system";
export const STYLES: [Style, string, string][] = [
  ["modern", "Modern", "Clear glass and a full menu. Pick a service to see it beside the list."],
  ["focus", "Focus", "Teal glass. Services in the sidebar, and the open one fills the page."],
  ["ledger", "Ledger", "Black, white and large type. A slim icon bar, with releases beside your services."],
];

const root = document.documentElement;
const system = matchMedia("(prefers-color-scheme: dark)");
const read = () => ({ style: (root.dataset.style ?? "modern") as Style, mode: (localStorage.getItem("theme") ?? "dark") as Mode });
let look = read();
const listeners = new Set<() => void>();

export function setLook(next: { style?: Style; mode?: Mode }) {
  if (next.style) localStorage.setItem("style", next.style);
  if (next.mode) localStorage.setItem("theme", next.mode);
  reveal(() => flushSync(() => apply({ ...look, ...next })));
}
function apply(next: typeof look) {
  look = next;
  root.dataset.style = look.style;
  root.classList.toggle("dark", look.mode === "dark" || (look.mode === "system" && system.matches));
  listeners.forEach((l) => l());
}
system.addEventListener("change", () => apply(look));
// Other tabs follow.
addEventListener("storage", (e) => (e.key === "style" || e.key === "theme") && apply({ style: (localStorage.getItem("style") ?? "modern") as Style, mode: read().mode }));

const subscribe = (l: () => void) => (listeners.add(l), () => void listeners.delete(l));
export const useLook = () => useSyncExternalStore(subscribe, () => look);

export function useMedia(query: string) {
  return useSyncExternalStore((l) => { const m = matchMedia(query); m.addEventListener("change", l); return () => m.removeEventListener("change", l); }, () => matchMedia(query).matches);
}
/** Wide enough for a column beside the page. Matches --breakpoint-dock. */
export const useDock = () => useMedia("(min-width: 76rem)");
