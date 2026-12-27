import { Activity, Boxes, ChevronsUpDown, Database, Globe, KeyRound, LayoutGrid, Layers, LineChart, LogOut, Menu as MenuIcon, Monitor, Moon, Palette as PaletteIcon, Plus, Rocket, Search, Server as ServerIcon, Settings, SquareTerminal, Sun, X, type LucideIcon } from "lucide-react";
import { Dialog as RDialog } from "radix-ui";
import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { Link, NavLink, Outlet, useLocation, useNavigate } from "react-router";
import { api, queryClient, useApi, useCan, useLiveUpdates, useMe, type Project, type Server, type Service } from "./lib/api";
import { bytes, cx } from "./lib/format";
import { setLook, STYLES, useLook } from "./lib/look";
import { CpuSpark } from "./pages/metrics";
import { IconButton, InspectorSlot, Menu, MenuItem, MenuSeparator, serviceState, stateLabel } from "./ui";
import { ServiceIcon } from "./ui/brand";
import { Glide } from "./ui/motion";

const kindIcon: Record<Service["kind"], LucideIcon> = { app: Rocket, database: Database, compose: Layers };

/** The project on screen, whether we are on its pages, on a service or on a deployment. */
function useCurrentProject() {
  const { pathname } = useLocation();
  const [, area, id] = pathname.split("/");
  const projects = useApi<Project[]>("/projects");
  const deployment = useApi<{ project_id: string; service_id: string }>(area === "d" ? `/deployments/${id}` : null);
  const project = projects.data?.find((p) =>
    area === "p" ? p.id === id || p.slug === id : area === "s" ? p.services.some((s) => s.id === id) : area === "d" ? p.id === deployment.data?.project_id : false);
  const serviceId = area === "s" ? id : area === "d" ? deployment.data?.service_id : undefined;
  return { project, projects: projects.data ?? [], service: project?.services.find((s) => s.id === serviceId) };
}

// --- navigation ---

type Place = [to: string, label: string, icon: LucideIcon];
const places = (base: string): Place[] => [
  [base, "Overview", LayoutGrid], [`${base}/deployments`, "Deployments", Rocket], [`${base}/logs`, "Logs", SquareTerminal], [`${base}/metrics`, "Metrics", LineChart],
  [`${base}/domains`, "Domains", Globe], [`${base}/variables`, "Variables", KeyRound], [`${base}/settings`, "Settings", Settings],
];
/** The pages of a project, also shown as tabs where the sidebar lists services instead. */
export const projectTabs = (slug: string) => places(`/p/${slug}`).map(([to, label], i) => ({ to, label, end: i === 0 }));
const BOTTOM: Place[] = [["/activity", "Activity", Activity], ["/templates", "Templates", Boxes], ["/settings", "Settings", Settings]];

interface NavProps { project?: Project; projects: Project[]; service?: Service; search: () => void }

function Item({ to, icon: Icon, children, end, active }: { to: string; icon?: LucideIcon; children: ReactNode; end?: boolean; active?: boolean }) {
  return (
    <NavLink to={to} end={end} className={({ isActive }) => cx("flex h-9 shrink-0 items-center gap-2.5 rounded-lg px-3 transition-colors duration-200 focus-visible:-outline-offset-2", (active ?? isActive) ? "is-on font-medium text-ink" : "text-muted hover:bg-hover hover:text-ink")}>
      {Icon && <Icon size={17} className="shrink-0" strokeWidth={1.6} />}{children}
    </NavLink>
  );
}
const Heading = ({ children }: { children: ReactNode }) => <div className="px-3 pt-5 pb-1.5 text-xs text-muted">{children}</div>;

function ProjectMenu({ projects, trigger }: { projects: Project[]; trigger: ReactNode }) {
  const go = useNavigate();
  const can = useCan();
  return (
    <Menu align="start" trigger={trigger}>
      <MenuItem icon={LayoutGrid} onSelect={() => go("/")}>All projects</MenuItem>
      {can.write && <MenuItem icon={Plus} onSelect={() => go("/new")}>New project</MenuItem>}
      {projects.length > 0 && <MenuSeparator />}
      {projects.map((p) => <MenuItem key={p.id} onSelect={() => go(`/p/${p.slug}`)}><span className="max-w-56 truncate">{p.name}</span></MenuItem>)}
    </Menu>
  );
}

/** Modern lists the pages of the project; Focus lists its services. */
function Sidebar({ project, projects, service, search, services }: NavProps & { services: boolean }) {
  const { pathname } = useLocation();
  return (
    <div className="flex min-h-0 flex-1 flex-col px-3 pt-4.5 pb-3">
      <div className="flex items-center pb-4 pl-3">
        <Link to="/" className="flex-1 text-[1.0625rem] font-[650] tracking-[-0.03em]">Hosty</Link>
        <IconButton label="Search" icon={Search} title={`Search (${shortcut})`} onClick={search} />
      </div>
      <ProjectMenu projects={projects} trigger={
        <button className="mb-3 flex h-10 w-full shrink-0 items-center gap-2 rounded-lg bg-sunken px-3 text-left press hover:bg-line-strong"><span className="min-w-0 flex-1 truncate font-medium">{project?.name ?? "All projects"}</span><ChevronsUpDown size={14} className="text-muted" /></button>
      } />
      <div className="relative isolate -mx-1 flex min-h-0 flex-1 flex-col overflow-y-auto px-1">
        <Glide name="sidebar" className="rounded-lg bg-sunken" />
        {!project ? <>
          <nav aria-label="Projects" className="flex flex-col gap-0.5"><Item to="/" end icon={LayoutGrid}>Projects</Item>
            {projects.length > 0 && <Heading>Open a project</Heading>}
            {projects.map((p) => <Item key={p.id} to={`/p/${p.slug}`}><span className="truncate">{p.name}</span></Item>)}</nav>
        </> : services ? <ServiceNav project={project} service={service} />
          : <nav aria-label="Project" className="flex flex-col gap-0.5">{places(`/p/${project.slug}`).map(([to, label, icon], i) => <Item key={to} to={to} end={i === 0} icon={icon} active={i === 0 && service && !pathname.startsWith("/d/") ? true : i === 1 && pathname.startsWith("/d/") ? true : undefined}>{label}</Item>)}</nav>}
        <div className="mt-auto pt-2">
          <Servers />
          <nav aria-label="Main" className="mt-2 flex flex-col gap-0.5">{BOTTOM.map(([to, label, icon]) => <Item key={to} to={to} icon={icon} active={pathname.startsWith(to)}>{label}</Item>)}</nav>
        </div>
      </div>
      <Account />
    </div>
  );
}

function Servers() {
  const servers = useApi<Server[]>("/servers", { refetchInterval: 30_000 }).data;
  return (
    <nav aria-label="Servers" className="flex flex-col gap-0.5">
      <Heading><Link to="/servers" className="hover:text-ink">Servers</Link></Heading>
      {servers?.slice(0, 4).map((s) => <Item key={s.id} to={`/servers/${s.id}`} icon={ServerIcon}><span className="min-w-0 flex-1 truncate">{s.name}</span><span className={cx("tnum text-sm font-normal", s.status === "offline" ? "text-bad" : "text-muted")}>{s.status === "online" ? s.usage && `${s.usage.cpu.toFixed(0)}%` : stateLabel(s.status)}</span></Item>)}
      {(servers?.length ?? 0) > 4 && <Item to="/servers" end>All {servers!.length} servers</Item>}
    </nav>
  );
}

const GROUPS: [Service["kind"], string][] = [["app", "Applications"], ["database", "Databases"], ["compose", "Services"]];

function ServiceNav({ project, service }: { project: Project; service?: Service }) {
  const can = useCan();
  const base = `/p/${project.slug}`;
  const { pathname } = useLocation();
  return (
    <nav aria-label="Project" className="flex flex-col gap-0.5">
      <Item to={base} icon={LayoutGrid} active={!service && pathname !== `${base}/new`}>Project</Item>
      {GROUPS.map(([kind, label]) => {
        const list = project.services.filter((s) => s.kind === kind);
        return list.length > 0 && (
          <div key={kind} className="flex flex-col gap-0.5">
            <Heading>{label}</Heading>
            {list.map((s) => {
              const state = serviceState(s);
              const on = s.id === service?.id;
              const trouble = /crashed|failed|degraded/.test(state);
              return (
                <Link key={s.id} to={`/s/${s.id}`} aria-label={s.name} aria-current={on ? "page" : undefined} className={cx("flex h-13 shrink-0 items-center gap-3 rounded-lg px-3 transition-colors duration-200 focus-visible:-outline-offset-2", on ? "is-on font-medium" : "hover:bg-hover")}>
                  <ServiceIcon s={s} size={20} />
                  <span className="min-w-0 flex-1 leading-[1.32]"><span className="block truncate">{s.name}</span><span className={cx("block truncate text-xs font-normal", trouble ? "text-warn" : "text-muted")}>{state === "running" && s.usage ? bytes(s.usage.mem) : stateLabel(state)}</span></span>
                  {s.usage && s.health.state !== "stopped" && <CpuSpark subject={s.id} className={cx("h-4.5 w-11", trouble ? "text-warn" : "text-muted")} />}
                </Link>
              );
            })}
          </div>
        );
      })}
      {can.write && <Item to={`${base}/new`} icon={Plus}>Add service</Item>}
    </nav>
  );
}

/** Ledger: icons only, named for screen readers and on hover. */
function Rail({ project, projects, search }: NavProps) {
  const { pathname } = useLocation();
  const cell = (on: boolean) => cx("grid size-11 shrink-0 place-items-center rounded-[14px] press", on ? "is-on text-ink" : "text-muted hover:bg-hover hover:text-ink");
  const icon = ([to, label, Icon]: Place, on: boolean) => <Link key={to} to={to} aria-label={label} title={label} aria-current={on ? "page" : undefined} className={cell(on)}><Icon size={20} strokeWidth={1.5} /></Link>;
  const base = project && `/p/${project.slug}`;
  return (
    <div className="relative isolate flex min-h-0 flex-1 flex-col items-center gap-1.5 overflow-y-auto pt-5 pb-3 [scrollbar-width:none]">
      <Glide name="rail" className="rounded-[14px] bg-sunken" />
      <ProjectMenu projects={projects} trigger={<button aria-label="Projects" title="Projects" className="mb-3 grid size-11 shrink-0 place-items-center rounded-[14px] text-xl font-bold hover:bg-hover">H</button>} />
      <nav aria-label="Project" className="flex flex-col gap-1.5">
        {base ? places(base).map((p, i) => icon(p, i === 0 ? pathname === base || pathname.startsWith("/s/") : pathname === p[0] || (i === 1 && pathname.startsWith("/d/")))) : icon(["/", "Projects", LayoutGrid], pathname === "/")}
      </nav>
      <div className="mt-auto flex flex-col items-center gap-1.5 pt-4">
        <button aria-label="Search" title={`Search (${shortcut})`} onClick={search} className={cell(false)}><Search size={20} strokeWidth={1.5} /></button>
        <nav aria-label="Main" className="flex flex-col gap-1.5">{([["/servers", "Servers", ServerIcon], ...BOTTOM] as Place[]).map(([to, label, Icon]) => icon([to, base && to === "/settings" ? "Hosty settings" : label, base && to === "/settings" ? PaletteIcon : Icon], pathname.startsWith(to)))}</nav>
        <Account compact />
      </div>
    </div>
  );
}

function Account({ compact }: { compact?: boolean }) {
  const me = useMe().data!;
  const go = useNavigate();
  const { style, mode } = useLook();
  const next = mode === "dark" ? "light" : "dark";
  return (
    <Menu align="start" trigger={
      <button aria-label={compact ? `Account of ${me.name}` : undefined} title={compact ? me.name : undefined} className={cx("flex min-w-0 shrink-0 items-center gap-2.5 rounded-lg p-1.5 text-left hover:bg-hover", !compact && "mt-1 w-full pl-2")}>
        <span className="grid size-7 shrink-0 place-items-center rounded-full bg-sunken text-xs font-semibold">{me.name[0]?.toUpperCase()}</span>
        {!compact && <span className="truncate">{me.name}</span>}
      </button>
    }>
      <MenuItem icon={Settings} onSelect={() => go("/settings/account")}>Account</MenuItem>
      <MenuItem icon={KeyRound} onSelect={() => go("/settings/tokens")}>API tokens</MenuItem>
      <MenuSeparator />
      <MenuItem icon={PaletteIcon} onSelect={() => go("/settings/appearance")}>Theme: {STYLES.find(([id]) => id === style)![1]}</MenuItem>
      <MenuItem icon={mode === "system" ? Monitor : mode === "dark" ? Sun : Moon} onSelect={() => setLook({ mode: next })}>Switch to {next}</MenuItem>
      <MenuSeparator />
      <MenuItem icon={LogOut} onSelect={async () => { await api("POST", "/logout"); queryClient.clear(); location.href = "/login"; }}>Sign out</MenuItem>
    </Menu>
  );
}

const shortcut = /Mac|iP/.test(navigator.platform) ? "⌘ K" : "Ctrl K";

// --- search ---

interface Hit { label: string; hint: string; to: string; icon: LucideIcon }

function Palette({ open, onOpenChange }: { open: boolean; onOpenChange: (o: boolean) => void }) {
  const [q, setQ] = useState("");
  const [at, setAt] = useState(0);
  const go = useNavigate();
  const projects = useApi<Project[]>(open ? "/projects" : null).data;
  const servers = useApi<Server[]>(open ? "/servers" : null).data;
  const hits = useMemo(() => {
    const all: Hit[] = [
      ...(projects ?? []).flatMap((p) => [
        { label: p.name, hint: "Project", to: `/p/${p.slug}`, icon: LayoutGrid },
        ...p.services.flatMap((s) => [
          { label: s.name, hint: p.name, to: `/s/${s.id}`, icon: kindIcon[s.kind] },
          { label: `${s.name} logs`, hint: p.name, to: `/s/${s.id}/logs`, icon: SquareTerminal },
          { label: `${s.name} variables`, hint: p.name, to: `/s/${s.id}/variables`, icon: KeyRound },
        ]),
      ]),
      ...(servers ?? []).map((s) => ({ label: s.name, hint: "Server", to: `/servers/${s.id}`, icon: ServerIcon })),
      ...([["Appearance and themes", "/settings/appearance", PaletteIcon], ["New project", "/new", Plus], ["Servers", "/servers", ServerIcon], ["Activity", "/activity", Activity], ["Templates", "/templates", Boxes], ["Settings", "/settings", Settings], ["API tokens", "/settings/tokens", KeyRound], ["Git accounts", "/settings/git", Settings], ["Users", "/settings/users", Settings]] as const).map(([label, to, icon]) => ({ label, hint: "Go to", to, icon })),
    ];
    const words = q.toLowerCase().split(/\s+/).filter(Boolean);
    return all.filter((h) => words.every((w) => `${h.label} ${h.hint}`.toLowerCase().includes(w))).slice(0, 9);
  }, [projects, servers, q]);
  const pick = (h?: Hit) => {
    if (!h) return;
    onOpenChange(false);
    go(h.to);
  };
  return (
    <RDialog.Root open={open} onOpenChange={(o) => { onOpenChange(o); setQ(""); setAt(0); }}>
      <RDialog.Portal>
        <RDialog.Overlay className="animate-veil fixed inset-0 z-40 bg-black/50 backdrop-blur-[2px]" />
        <RDialog.Content aria-describedby={undefined} className="animate-pop lift fixed inset-x-3 top-[14vh] z-50 mx-auto max-w-xl overflow-hidden rounded-2xl">
          <RDialog.Title className="sr-only">Search</RDialog.Title>
          <div className="flex items-center gap-3 border-b px-4">
            <Search size={17} className="shrink-0 text-faint" />
            <input autoFocus role="combobox" aria-expanded aria-controls="hits" aria-activedescendant={`hit-${at}`} aria-label="Search" placeholder="Search projects, services and pages" value={q}
              onChange={(e) => { setQ(e.target.value); setAt(0); }}
              onKeyDown={(e) => {
                if (e.key === "ArrowDown" || e.key === "ArrowUp") { e.preventDefault(); setAt((a) => (a + (e.key === "ArrowDown" ? 1 : hits.length - 1)) % Math.max(1, hits.length)); }
                if (e.key === "Enter") pick(hits[at]);
              }}
              className="h-13 w-full bg-transparent text-base outline-none placeholder:text-faint max-sm:text-[1rem]" />
          </div>
          <div className="relative isolate"><Glide className="rounded-lg bg-sunken" /><ul id="hits" role="listbox" aria-label="Results" className="p-2">
            {hits.map((h, i) => (
              <li key={h.to + h.label} id={`hit-${i}`} role="option" aria-selected={i === at} onPointerMove={() => setAt(i)} onClick={() => pick(h)} className={cx("flex cursor-pointer items-center gap-3 rounded-lg px-3 py-2.5", i === at && "is-on")}>
                <h.icon size={16} strokeWidth={1.7} className="text-muted" /><span className="truncate">{h.label}</span><span className="ml-auto truncate text-sm text-muted">{h.hint}</span>
              </li>
            ))}
            {hits.length === 0 && <li className="px-3 py-6 text-center text-muted">Nothing matches “{q}”.</li>}
          </ul></div>
        </RDialog.Content>
      </RDialog.Portal>
    </RDialog.Root>
  );
}

export function Shell() {
  useLiveUpdates();
  const [drawer, setDrawer] = useState(false);
  const [search, setSearch] = useState(false);
  const [slot, setSlot] = useState<HTMLElement | null>(null);
  const panel = useRef<HTMLDivElement>(null);
  const page = useRef<HTMLDivElement>(null);
  const { pathname } = useLocation();
  const { project, projects, service } = useCurrentProject();
  useEffect(() => {
    setDrawer(false);
    panel.current?.scrollTo(0, 0);
    page.current?.scrollTo(0, 0);
    if (innerWidth < 1024) scrollTo(0, 0);
  }, [pathname]);
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        setSearch((s) => !s);
      }
    };
    addEventListener("keydown", key);
    return () => removeEventListener("keydown", key);
  }, []);
  const { style } = useLook();
  const nav = { project, projects, service, search: () => { setDrawer(false); setSearch(true); } };
  return (
    <InspectorSlot value={slot}>
      <div aria-hidden className="backdrop fixed inset-0 -z-10" />
      <a href="#main" className="sr-only z-50 rounded-full bg-primary px-4 py-2 text-primary-ink focus:not-sr-only focus:fixed focus:top-3 focus:left-3">Skip to content</a>
      <div className="flex min-h-dvh lg:h-dvh lg:min-h-0">
        <div className="hidden w-(--side-w) shrink-0 flex-col border-r bg-(--side) lg:flex">{style === "ledger" ? <Rail {...nav} /> : <Sidebar {...nav} services={style === "focus"} />}</div>
        <div ref={panel} className="flex min-w-0 flex-1 flex-col lg:max-dock:overflow-y-auto dock:flex-row">
          <div ref={page} className="flex min-w-0 flex-1 flex-col dock:overflow-y-auto">
            <header className="sticky top-0 z-20 flex h-14 shrink-0 items-center gap-2 border-b bg-bg px-2.5 lg:hidden">
              <IconButton label="Open navigation" icon={MenuIcon} onClick={() => setDrawer(true)} />
              <Link to={project ? `/p/${project.slug}` : "/"} className="min-w-0 truncate font-semibold">{project?.name ?? "Hosty"}</Link>
              <IconButton label="Search" icon={Search} onClick={() => setSearch(true)} className="ml-auto" />
            </header>
            <main id="main" className="flex-1"><Outlet /></main>
          </div>
          <aside ref={setSlot} aria-label="Details" className="shrink-0 empty:hidden max-dock:border-t dock:w-(--aside-w) dock:overflow-x-hidden dock:overflow-y-auto dock:border-l dock:[background:var(--aside)]" />
        </div>
      </div>
      <RDialog.Root open={drawer} onOpenChange={setDrawer}>
        <RDialog.Portal>
          <RDialog.Overlay className="animate-veil fixed inset-0 z-30 bg-black/50 lg:hidden" />
          <RDialog.Content aria-describedby={undefined} className="animate-drawer fixed inset-y-0 left-0 z-40 flex w-72 max-w-[85vw] flex-col bg-pop shadow-2xl lg:hidden">
            <RDialog.Title className="sr-only">Navigation</RDialog.Title>
            <RDialog.Close asChild><IconButton label="Close navigation" icon={X} className="absolute top-3 -right-11 bg-pop" /></RDialog.Close>
            <Sidebar {...nav} services={style === "focus"} />
          </RDialog.Content>
        </RDialog.Portal>
      </RDialog.Root>
      <Palette open={search} onOpenChange={setSearch} />
    </InspectorSlot>
  );
}
