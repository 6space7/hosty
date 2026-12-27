import { Check, ChevronDown, Copy, LoaderCircle, type LucideIcon } from "lucide-react";
import { AlertDialog, Dialog as RDialog, DropdownMenu, Switch as RSwitch } from "radix-ui";
import { createContext, useContext, useEffect, useId, useRef, useState, type ButtonHTMLAttributes, type ComponentProps, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { Link, NavLink, useLocation } from "react-router";
import { ago, cx, fullDate, useNow } from "../lib/format";
import type { DeployStatus } from "../lib/api";
import { useLook } from "../lib/look";
import { Glide } from "./motion";

// --- actions ---

const variants = {
  primary: "bg-primary text-primary-ink hover:opacity-88",
  secondary: "bg-sunken hover:bg-line-strong",
  ghost: "text-muted hover:bg-sunken hover:text-ink",
  danger: "bg-bad-soft text-bad hover:bg-bad/20",
};
export interface ButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: keyof typeof variants;
  size?: "sm" | "md";
  busy?: boolean;
  icon?: LucideIcon;
}
export const buttonClass = (variant: keyof typeof variants = "secondary", size: "sm" | "md" = "md") =>
  cx("inline-flex shrink-0 items-center justify-center gap-1.5 rounded-full font-medium whitespace-nowrap press disabled:opacity-45",
    size === "sm" ? "h-8 px-3.5 text-sm" : "h-9 px-4", variants[variant]);

export function Button({ variant, size, busy, icon: Icon, children, className, disabled, type = "button", ...rest }: ButtonProps) {
  return (
    <button type={type} disabled={disabled || busy} aria-busy={busy || undefined} className={cx(buttonClass(variant, size), className)} {...rest}>
      {busy ? <LoaderCircle size={15} className="animate-spin" /> : Icon && <Icon size={15} strokeWidth={1.8} />}
      {children}
    </button>
  );
}

export function IconButton({ label, icon: Icon, className, ...rest }: { label: string; icon: LucideIcon } & ButtonHTMLAttributes<HTMLButtonElement>) {
  return (
    <button type="button" aria-label={label} title={label} className={cx("inline-grid size-8 shrink-0 place-items-center rounded-full text-muted press hover:bg-sunken hover:text-ink disabled:opacity-40", className)} {...rest}>
      <Icon key={label} size={17} strokeWidth={1.6} className="animate-tick" />
    </button>
  );
}

export function CopyButton({ text, label = "Copy" }: { text: string; label?: string }) {
  const [done, setDone] = useState(false);
  const copy = async () => {
    // The Clipboard API needs HTTPS, which a fresh install may not have yet.
    if (navigator.clipboard) await navigator.clipboard.writeText(text);
    else {
      const area = document.createElement("textarea");
      area.value = text;
      document.body.append(area);
      area.select();
      document.execCommand("copy");
      area.remove();
    }
    setDone(true);
    setTimeout(() => setDone(false), 1500);
  };
  return <IconButton label={done ? "Copied" : label} icon={done ? Check : Copy} onClick={copy} />;
}

// --- forms ---

export const inputClass = "h-9 w-full min-w-0 rounded-lg border border-line-strong bg-surface px-3 text-base transition-colors placeholder:text-faint hover:border-faint focus-visible:border-accent focus-visible:outline-1 focus-visible:outline-offset-0 disabled:opacity-60 max-sm:text-[1rem]";
export const Input = ({ className, ...p }: ComponentProps<"input">) => <input autoComplete="off" className={cx(inputClass, className)} {...p} />;
export const Textarea = ({ className, ...p }: ComponentProps<"textarea">) => <textarea spellCheck={false} className={cx(inputClass, "h-auto py-2 font-mono text-sm leading-relaxed max-sm:text-[1rem]", className)} {...p} />;
export function Select({ className, children, ...p }: ComponentProps<"select">) {
  return (
    <span className={cx("relative inline-block w-full", className)}>
      <select className={cx(inputClass, "appearance-none pr-8")} {...p}>{children}</select>
      <ChevronDown size={14} className="pointer-events-none absolute top-1/2 right-2.5 -translate-y-1/2 text-faint" />
    </span>
  );
}

export function Field({ label, hint, children, className }: { label: string; hint?: ReactNode; children: (id: string) => ReactNode; className?: string }) {
  const id = useId();
  return (
    <div className={cx("min-w-0 space-y-1.5", className)}>
      <label htmlFor={id} className="block font-medium">{label}</label>
      {children(id)}
      {hint && <p className="text-sm text-muted">{hint}</p>}
    </div>
  );
}

export function Toggle({ label, hint, checked, onChange, disabled }: { label: string; hint?: ReactNode; checked: boolean; onChange: (v: boolean) => void; disabled?: boolean }) {
  const id = useId();
  return (
    <div className="flex items-start justify-between gap-6">
      <div>
        <label htmlFor={id} className="font-medium">{label}</label>
        {hint && <p className="text-sm text-muted">{hint}</p>}
      </div>
      <RSwitch.Root id={id} checked={checked} onCheckedChange={onChange} disabled={disabled} className="mt-0.5 h-5 w-9 shrink-0 rounded-full bg-line-strong transition-colors duration-300 data-[state=checked]:bg-(--chart) disabled:opacity-50">
        <RSwitch.Thumb className="block size-4 translate-x-0.5 rounded-full bg-white shadow-sm in-data-[style=ledger]:data-[state=checked]:bg-bg transition-transform duration-400 ease-(--spring) data-[state=checked]:translate-x-4.5" />
      </RSwitch.Root>
    </div>
  );
}

// --- status ---

type Tone = "ok" | "warn" | "bad" | "busy" | "idle";
const STATES: Record<string, [Tone, string]> = {
  ready: ["ok", "Ready"], succeeded: ["ok", "Succeeded"], failed: ["bad", "Failed"], canceled: ["idle", "Canceled"], queued: ["idle", "Queued"], building: ["busy", "Building"], deploying: ["busy", "Deploying"],
  running: ["ok", "Running"], degraded: ["warn", "Degraded"], crashed: ["bad", "Crashed"], stopped: ["idle", "Stopped"], new: ["idle", "Not deployed"], unknown: ["idle", "Checking"],
  live: ["ok", "Live"], replaced: ["idle", "Replaced"],
  online: ["ok", "Online"], offline: ["bad", "Offline"], provisioning: ["busy", "Preparing"], pending: ["busy", "Connecting"],
};
const dotTone: Record<Tone, string> = { ok: "bg-ok", warn: "bg-warn", bad: "bg-bad", busy: "bg-(--chart) animate-ripple", idle: "border-[1.5px] border-faint" };

export const stateLabel = (state: string) => STATES[state]?.[1] ?? state;
export const Dot = ({ state, className }: { state: string; className?: string }) => (
  <span aria-hidden className={cx("inline-block size-1.5 shrink-0 rounded-full transition-colors duration-500", dotTone[STATES[state]?.[0] ?? "idle"], className)} />
);
export function Status({ state, className }: { state: string; className?: string }) {
  const [tone, label] = STATES[state] ?? ["idle", state];
  return <span className={cx("inline-flex items-center gap-2.5 text-sm whitespace-nowrap", { ok: "text-muted", idle: "text-muted", busy: "text-ink", warn: "text-warn", bad: "text-bad" }[tone], className)}><Dot state={state} />{label}</span>;
}
/** What a service is doing right now: a running deployment outranks container state. */
export function serviceState(s: { health: { state: string }; latest_deployment: { status: DeployStatus } | null; active_deployment_id: string | null }): string {
  const d = s.latest_deployment?.status;
  if (d === "queued" || d === "building" || d === "deploying") return d;
  if (!s.active_deployment_id) return d === "failed" ? "failed" : "new";
  return s.health.state;
}
type HasState = Parameters<typeof serviceState>[0];
/** Down, or its newest release did not make it. */
export const inTrouble = (s: HasState) => /crashed|degraded|failed/.test(serviceState(s));
export const Badge = ({ children, tone = "idle" }: { children: ReactNode; tone?: Tone }) => (
  <span className={cx("inline-flex h-5.5 items-center gap-2 rounded-full px-2.5 text-xs font-medium whitespace-nowrap",
    { ok: "bg-ok-soft text-ok", warn: "bg-warn-soft text-warn", bad: "bg-bad-soft text-bad", busy: "bg-accent-soft text-accent", idle: "bg-sunken text-muted" }[tone])}>{children}</span>
);

/** Status as a filled label, for the thing a page is about. */
export function StatusBadge({ state }: { state: string }) {
  const [tone, label] = STATES[state] ?? ["idle", state];
  return <Badge tone={tone}><Dot state={state} />{label}</Badge>;
}

export function Time({ at }: { at: number }) {
  const now = useNow();
  return <time dateTime={new Date(at).toISOString()} title={fullDate(at)} className="tnum whitespace-nowrap">{ago(at, now)}</time>;
}

// --- layout ---

const Slot = createContext<HTMLElement | null>(null);
export const InspectorSlot = Slot.Provider;
/**
 * The column beside the page. Below the page on screens without room for it, and always there in Focus.
 * With `onClose` it shows one picked item and becomes a sheet when there is no column.
 */
export function Inspector({ children, onClose, label, bare }: { children: ReactNode; onClose?: () => void; label?: string; bare?: boolean }) {
  const slot = useContext(Slot);
  const below = useLook().style === "focus" && !onClose;
  useEffect(() => {
    if (!onClose) return;
    const key = (e: KeyboardEvent) => e.key === "Escape" && onClose();
    addEventListener("keydown", key);
    return () => removeEventListener("keydown", key);
  }, [onClose]);
  if (below) return <div className="enter grid items-start gap-x-6 gap-y-8 md:grid-cols-2 dock:grid-cols-3">{children}</div>;
  if (!slot) return null;
  return createPortal(
    <div role={label ? "group" : undefined} aria-label={label} className={cx(!bare && "enter-side space-y-8 px-(--gutter) pt-7 pb-10 dock:px-5.5 dock:pt-(--top)",
      onClose && "animate-sheet max-dock:lift max-dock:fixed max-dock:inset-y-2 max-dock:right-2 max-dock:z-30 max-dock:w-[min(25rem,calc(100vw-1rem))] max-dock:overflow-y-auto max-dock:rounded-2xl max-dock:px-5")}>{children}</div>, slot);
}
export function Facet({ title, count, actions, children }: { title: string; count?: number; actions?: ReactNode; children: ReactNode }) {
  return (
    <section className="min-w-0">
      <div className="mb-2.5 flex min-h-6 items-center gap-2">
        <h2 className="text-lg font-semibold tracking-[-0.014em]">{title}</h2>
        {count !== undefined && <span className="tnum text-sm text-muted">{count}</span>}
        {actions && <div className="ml-auto text-sm">{actions}</div>}
      </div>
      {children}
    </section>
  );
}
/** A pane for the inspector. */
export const Well = ({ children, className }: { children: ReactNode; className?: string }) => <div className={cx("pane overflow-hidden", className)}>{children}</div>;
export type Fact = [label: string, value: ReactNode];
export const Facts = ({ items }: { items: (Fact | false | null | undefined)[] }) => (
  <dl className="space-y-2.5">
    {items.map((f) => f && f[1] != null && f[1] !== "" && (
      <div key={f[0]} className="grid grid-cols-[6.5rem_minmax(0,1fr)] gap-x-2">
        <dt className="text-muted">{f[0]}</dt>
        <dd className="min-w-0 break-words">{f[1]}</dd>
      </div>
    ))}
  </dl>
);

/** Tabs that belong to a whole group of pages, shown under each page's title. */
const SharedTabs = createContext<ReactNode>(null);
export const PageTabs = SharedTabs.Provider;

export function Page({ title, description, badges, actions, children, aside, up, long }: { title: ReactNode; badges?: ReactNode; description?: ReactNode; actions?: ReactNode; children: ReactNode; aside?: ReactNode; up?: [to: string, label: string][]; long?: boolean }) {
  const tabs = useContext(SharedTabs);
  return (
    <div className="enter gutter mx-auto flex min-h-full w-full max-w-[110rem] flex-col pt-5 pb-12 lg:pt-(--top)">
      <header className="mb-6 flex flex-wrap items-start justify-between gap-x-6 gap-y-4 in-data-[style=ledger]:lg:mb-8">
        <div className="min-w-0 lg:min-h-9">
          {up && <nav aria-label="Breadcrumb" className="mb-1.5 flex flex-wrap items-center gap-x-2 text-muted">{up.map(([to, label], i) => <span key={to} className="flex items-center gap-2">{i > 0 && <span aria-hidden className="text-faint">/</span>}<Link to={to} className="hover:text-ink">{label}</Link></span>)}</nav>}
          <div className="flex flex-wrap items-center gap-x-3.5 gap-y-1.5"><h1 className={cx("title min-w-0 break-words", long && "!text-[min(var(--title),1.75rem)] !leading-tight")}>{title}</h1>{badges}</div>
          {description && <div className="mt-1.5 max-w-prose text-muted in-data-[style=ledger]:lg:text-[1.0625rem]">{description}</div>}
        </div>
        {actions && <div className="flex flex-wrap items-center gap-2">{actions}</div>}
      </header>
      {tabs}
      {children}
      {aside && <Inspector>{aside}</Inspector>}
    </div>
  );
}

export function Section({ title, description, actions, children, className }: { title?: ReactNode; description?: ReactNode; actions?: ReactNode; children: ReactNode; className?: string }) {
  return (
    <section className={cx("mb-8", className)}>
      {(title || actions) && (
        <div className="mb-2.5 flex flex-wrap items-end justify-between gap-3">
          <div className="min-w-0 sm:flex-1">
            {title && <h2 className="text-lg font-semibold tracking-[-0.01em]">{title}</h2>}
            {description && <p className="mt-0.5 max-w-prose text-muted">{description}</p>}
          </div>
          {actions}
        </div>
      )}
      {children}
    </section>
  );
}
export const cardClass = "pane";
export const Card = ({ children, className }: { children: ReactNode; className?: string }) => <div className={cx(cardClass, className)}>{children}</div>;
export const List = ({ children, className }: { children: ReactNode; className?: string }) => <ul className={cx("list divide-y overflow-hidden", cardClass, className)}>{children}</ul>;

/** One of a few views of the same thing. */
export function Segments<T extends string>({ label, value, options, onChange }: { label: string; value: T; options: Record<T, string>; onChange: (v: T) => void }) {
  return (
    <div role="group" aria-label={label} className="relative isolate inline-flex gap-0.5"><Glide className="rounded-full bg-sunken" />
      {(Object.entries(options) as [T, string][]).map(([k, text]) => <button key={k} type="button" aria-pressed={value === k} onClick={() => onChange(k)} className={cx("rounded-full px-3 py-1 text-sm transition-colors duration-200", value === k ? "is-on font-medium" : "text-muted hover:text-ink")}>{text}</button>)}
    </div>
  );
}

/** A settings block with its own save button. */
export function Form({ title, description, onSubmit, busy, children, footer, action = "Save", disabled }: { title?: string; description?: ReactNode; onSubmit: () => void; busy?: boolean; children: ReactNode; footer?: ReactNode; action?: string; disabled?: boolean }) {
  return (
    <form className={cx("mb-6", cardClass)} onSubmit={(e) => { e.preventDefault(); onSubmit(); }}>
      <div className="space-y-5 p-5 sm:p-6">
        {title && <div><h2 className="text-lg font-semibold tracking-[-0.01em]">{title}</h2>{description && <p className="mt-0.5 max-w-prose text-muted">{description}</p>}</div>}
        {children}
      </div>
      <div className="flex items-center justify-between gap-4 border-t px-5 py-3.5 sm:px-6">
        <div className="text-sm text-muted">{footer}</div>
        <Button type="submit" variant="primary" busy={busy} disabled={disabled}>{action}</Button>
      </div>
    </form>
  );
}

export function Empty({ icon: Icon, title, children, action }: { icon: LucideIcon; title: string; children?: ReactNode; action?: ReactNode }) {
  return (
    <div className="flex flex-col items-center pane px-6 py-14 text-center">
      <Icon aria-hidden size={28} strokeWidth={1.4} className="mb-4 text-muted" />
      <h3 className="font-semibold">{title}</h3>
      {children && <p className="mt-1 max-w-sm text-muted">{children}</p>}
      {action && <div className="mt-5">{action}</div>}
    </div>
  );
}
export const Skeleton = ({ className }: { className?: string }) => <div className={cx("shimmer rounded-xl bg-surface", className)} />;
export const Loading = () => <div className="gutter space-y-4 pt-(--top)" aria-busy="true" aria-label="Loading"><Skeleton className="h-7 w-48" /><Skeleton className="h-40" /><Skeleton className="h-24" /></div>;
export const Notice = ({ tone = "busy", children }: { tone?: Tone; children: ReactNode }) => (
  <div className={cx("rounded-xl px-4 py-3.5", { ok: "bg-ok-soft text-ok", warn: "bg-warn-soft text-warn", bad: "bg-bad-soft text-bad", busy: "bg-accent-soft", idle: "bg-sunken" }[tone])}>{children}</div>
);

export function Tabs({ items }: { items: { to: string; label: string; end?: boolean }[] }) {
  const { pathname } = useLocation();
  const nav = useRef<HTMLElement>(null);
  useEffect(() => {
    // On a phone the tab that is open may start outside the scrolling row.
    document.fonts.ready.then(() => {
      const [row, tab] = [nav.current, nav.current?.querySelector<HTMLElement>("[aria-current=page]")];
      if (row && tab) row.scrollLeft = tab.offsetLeft - (row.clientWidth - tab.clientWidth) / 2;
    });
  }, [pathname]);
  return (
    <nav ref={nav} aria-label="Sections" className="bleed gutter relative isolate mb-6 flex shrink-0 gap-6 overflow-x-auto [scrollbar-width:none]">
      <Glide name={items[0]?.to} className="border-b-2 border-ink" />
      {items.map((t) => (
        <NavLink key={t.to} to={t.to} end={t.end} className={({ isActive }) => cx("rounded-sm py-1.5 whitespace-nowrap transition-colors duration-200 focus-visible:-outline-offset-2", isActive ? "is-on font-semibold" : "text-muted hover:text-ink")}>{t.label}</NavLink>
      ))}
    </nav>
  );
}

// --- overlays ---

export function Dialog({ title, description, children, open, onOpenChange, wide }: { title: string; description?: ReactNode; children: ReactNode; open: boolean; onOpenChange: (o: boolean) => void; wide?: boolean }) {
  return (
    <RDialog.Root open={open} onOpenChange={onOpenChange}>
      <RDialog.Portal>
        <RDialog.Overlay className="animate-veil fixed inset-0 z-40 bg-black/50 backdrop-blur-[2px]" />
        <RDialog.Content aria-describedby={undefined} className={cx("animate-pop fixed inset-x-3 top-[8vh] z-50 mx-auto max-h-[84vh] overflow-y-auto lift rounded-2xl p-6", wide ? "max-w-2xl" : "max-w-md")}>
          <RDialog.Title className="text-lg font-semibold">{title}</RDialog.Title>
          {description && <div className="mt-1 text-muted">{description}</div>}
          <div className="mt-5">{children}</div>
        </RDialog.Content>
      </RDialog.Portal>
    </RDialog.Root>
  );
}

/** Asks before something irreversible; `type` requires typing a name. */
export function Confirm({ trigger, title, children, action, type, onConfirm, danger = true }: { trigger: ReactNode; title: string; children: ReactNode; action: string; type?: string; onConfirm: () => void; danger?: boolean }) {
  const [typed, setTyped] = useState("");
  const id = useId();
  return (
    <AlertDialog.Root onOpenChange={() => setTyped("")}>
      <AlertDialog.Trigger asChild>{trigger}</AlertDialog.Trigger>
      <AlertDialog.Portal>
        <AlertDialog.Overlay className="animate-veil fixed inset-0 z-40 bg-black/50 backdrop-blur-[2px]" />
        <AlertDialog.Content className="animate-pop fixed inset-x-3 top-[14vh] z-50 mx-auto max-w-md lift rounded-2xl p-6">
          <AlertDialog.Title className="text-lg font-semibold">{title}</AlertDialog.Title>
          <AlertDialog.Description asChild><div className="mt-2 text-muted">{children}</div></AlertDialog.Description>
          {type && (
            <div className="mt-4 space-y-1.5">
              <label htmlFor={id}>Type <strong className="font-semibold break-all">{type}</strong> to confirm</label>
              <Input id={id} value={typed} onChange={(e) => setTyped(e.target.value)} />
            </div>
          )}
          <div className="mt-6 flex justify-end gap-2">
            <AlertDialog.Cancel asChild><Button>Cancel</Button></AlertDialog.Cancel>
            <AlertDialog.Action asChild><Button variant={danger ? "danger" : "primary"} disabled={!!type && typed !== type} onClick={onConfirm}>{action}</Button></AlertDialog.Action>
          </div>
        </AlertDialog.Content>
      </AlertDialog.Portal>
    </AlertDialog.Root>
  );
}

export function Menu({ trigger, children, align = "end" }: { trigger: ReactNode; children: ReactNode; align?: "start" | "end" }) {
  return (
    <DropdownMenu.Root>
      <DropdownMenu.Trigger asChild>{trigger}</DropdownMenu.Trigger>
      <DropdownMenu.Portal>
        <DropdownMenu.Content align={align} sideOffset={6} className="animate-menu z-50 max-h-96 lift min-w-52 overflow-y-auto rounded-2xl p-1.5">{children}</DropdownMenu.Content>
      </DropdownMenu.Portal>
    </DropdownMenu.Root>
  );
}
export function MenuItem({ icon: Icon, children, onSelect, tone, disabled }: { icon?: LucideIcon; children: ReactNode; onSelect: () => void; tone?: "bad"; disabled?: boolean }) {
  return (
    <DropdownMenu.Item disabled={disabled} onSelect={onSelect} className={cx("flex cursor-pointer items-center gap-2.5 rounded-lg px-3 py-2 transition-colors duration-150 outline-none select-none data-[disabled]:opacity-40 data-[highlighted]:bg-sunken", tone === "bad" && "text-bad")}>
      {Icon && <Icon size={15} className="shrink-0 opacity-70" />}{children}
    </DropdownMenu.Item>
  );
}
export const MenuSeparator = () => <DropdownMenu.Separator className="my-1 h-px bg-line" />;
