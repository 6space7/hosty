// Movement that CSS alone cannot do. Timing and character live in index.css, one set per theme.
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { cx } from "../lib/format";

const still = matchMedia("(prefers-reduced-motion: reduce)");

interface Spot { x: number; y: number; w: number; h: number }
/** Where each named highlight was last, so it can carry on when its list is rebuilt on another page. */
const spots = new Map<string, Spot>();

/**
 * One highlight that travels to whichever sibling carries `is-on`, instead of blinking from item to item.
 * Its parent has to be positioned and `isolate`.
 */
export function Glide({ name, className }: { name?: string; className?: string }) {
  const ref = useRef<HTMLSpanElement>(null);
  useLayoutEffect(() => {
    const el = ref.current!;
    const box = el.parentElement!;
    let shown = false;
    const put = ({ x, y, w, h }: Spot) => Object.assign(el.style, { transform: `translate(${x}px, ${y}px)`, width: `${w}px`, height: `${h}px` });
    const jump = (to: Spot) => {
      el.style.transition = "none";
      put(to);
      void el.offsetWidth;
      el.style.transition = "";
    };
    const place = () => {
      const on = box.querySelector<HTMLElement>(".is-on");
      if (!on?.offsetParent) {
        shown = false;
        el.style.opacity = "0";
        return;
      }
      // Offsets instead of client rects: those would include an entrance that is still running.
      const to: Spot = { x: 0, y: 0, w: on.offsetWidth, h: on.offsetHeight };
      for (let n: HTMLElement | null = on; n && n !== box; n = n.offsetParent as HTMLElement | null) {
        to.x += n.offsetLeft;
        to.y += n.offsetTop;
      }
      if (!shown) jump((name && spots.get(name)) || to);
      shown = true;
      el.style.opacity = "1";
      put(to);
      if (name) spots.set(name, to);
    };
    place();
    const changes = new MutationObserver(place);
    changes.observe(box, { subtree: true, childList: true, attributes: true, attributeFilter: ["class"] });
    const size = new ResizeObserver(place);
    size.observe(box);
    let gone = false;
    document.fonts.ready.then(() => gone || place());
    return () => {
      gone = true;
      changes.disconnect();
      size.disconnect();
    };
  }, [name]);
  return <span ref={ref} aria-hidden className={cx("glide pointer-events-none absolute top-0 left-0 -z-1 opacity-0", className)} />;
}

/** A measurement that counts to its next value. */
export function Tween({ value, format }: { value: number; format: (n: number) => string }) {
  const [shown, setShown] = useState(value);
  const now = useRef(value);
  useEffect(() => {
    const from = now.current;
    if (from === value) return;
    const start = performance.now();
    let frame = 0;
    const tick = (t: number) => {
      const p = still.matches ? 1 : Math.min(1, Math.max(0, (t - start) / 700));
      now.current = p === 1 ? value : from + (value - from) * (1 - (1 - p) ** 4);
      setShown(now.current);
      if (p < 1) frame = requestAnimationFrame(tick);
    };
    frame = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(frame);
  }, [value]);
  return <>{format(shown)}</>;
}

let pointer: [number, number] | null = null;
addEventListener("pointerdown", (e) => { pointer = [e.clientX, e.clientY]; }, { capture: true, passive: true });
addEventListener("keydown", () => { pointer = null; }, { capture: true, passive: true });

/** Uncovers the changed page in a circle that grows from where the person clicked. */
export function reveal(change: () => void) {
  if (still.matches || !document.startViewTransition) return change();
  const [x, y] = pointer ?? [innerWidth / 2, innerHeight / 2];
  const root = document.documentElement;
  root.style.setProperty("--from-x", `${x}px`);
  root.style.setProperty("--from-y", `${y}px`);
  root.style.setProperty("--reach", `${Math.hypot(Math.max(x, innerWidth - x), Math.max(y, innerHeight - y))}px`);
  document.startViewTransition(change);
}
