import { TeamField } from "./teams";
import { Boxes, ChevronRight, Globe, Plus, ScrollText } from "lucide-react";
import { useState, type ReactNode } from "react";
import { Link, Outlet, useNavigate, useOutletContext, useParams, useSearchParams } from "react-router";
import { api, useAction, useApi, useCan, type Deployment, type Domain, type Project, type Service } from "../lib/api";
import { bytes, cx, plural } from "../lib/format";
import { useDock, useLook } from "../lib/look";
import { projectTabs } from "../shell";
import { Badge, Button, buttonClass, Confirm, Empty, Facts, Field, Form, Input, Inspector, inTrouble, List, Loading, Notice, Page, PageTabs, Section, Select, serviceState, Status, Tabs, Textarea } from "../ui";
import { ServiceIcon } from "../ui/brand";
import { Glide } from "../ui/motion";
import { CpuSpark, Glance, MetricsView, percent, Trio } from "./metrics";
import { RuntimeLogs } from "./runtime-logs";
import { DomainDialog, ServiceActions, useServiceLog } from "./service";
import { DeploymentList, Releases, Visit } from "./shared";
import { VariableList } from "./variables";

export const useProject = () => useOutletContext<Project>();
/** The way back up from a page that covers the whole project. */
const above = (p: Project): [string, string][] => [["/", "Projects"], [`/p/${p.slug}`, p.name]];

export function ProjectLayout() {
  const { data, error } = useApi<Project>(`/projects/${useParams().project}`);
  const { style } = useLook();
  if (error) return <Page title="Project not found"><Link to="/" className={buttonClass()}>All projects</Link></Page>;
  if (!data) return <Loading />;
  // Focus keeps the sidebar for services, so the pages of the project are tabs.
  return <PageTabs value={style === "focus" && <Tabs items={projectTabs(data.slug)} />}><Outlet context={data} /></PageTabs>;
}

export function originOf(s: Service) {
  const src = s.config.source;
  return s.config.template ? "Template" : src.type === "git" ? src.repo ?? src.url.replace(/^https?:\/\/|\.git$/g, "") : src.type === "image" ? src.image : src.type === "upload" ? "Uploaded" : "Compose file";
}

/** `onPick` selects the row instead of opening the service; a new tab or a double click still opens it. */
export function ServiceRow({ s, picked, onPick }: { s: Service; picked?: boolean; onPick?: () => void }) {
  const { style } = useLook();
  const go = useNavigate();
  const state = serviceState(s);
  const running = s.usage && s.health.state !== "stopped";
  const ledger = style === "ledger";
  return (
    <li onDoubleClick={() => go(`/s/${s.id}`)} className={cx("relative grid items-center gap-x-4 transition-colors duration-200", ledger ? "min-h-18 grid-cols-[2rem_minmax(0,1fr)_auto] py-2 hover:bg-hover md:grid-cols-[2rem_minmax(0,1fr)_7.5rem_4rem_5rem]" : "min-h-15 grid-cols-[1.5rem_minmax(0,1fr)_auto] px-4.5 py-2 md:grid-cols-[1.5rem_minmax(0,1fr)_7rem_5.75rem_4.5rem]", !ledger && (picked ? "is-on" : "hover:bg-hover"))}>
      <ServiceIcon s={s} size={ledger ? 26 : 21} />
      <div className="min-w-0">
        <Link to={`/s/${s.id}`} aria-current={picked || undefined} onClick={(e) => { if (onPick && !e.metaKey && !e.ctrlKey && !e.shiftKey) { e.preventDefault(); onPick(); } }} className={cx("block truncate font-medium after:absolute after:inset-0", ledger && "text-xl tracking-[-0.02em]")}>{s.name}</Link>
        <div className="flex text-sm text-muted">{s.url ? <Visit url={s.url} className="relative z-1 hover:text-ink" /> : <span className="truncate">{originOf(s)}</span>}</div>
      </div>
      <Status state={state} />
      {ledger ? <span className="tnum text-right text-muted max-md:hidden">{running && percent(s.usage!.cpu)}</span> : <span className={cx("max-md:hidden", inTrouble(s) ? "text-warn" : "text-muted")}>{running && <CpuSpark subject={s.id} className="h-5.5 w-23" />}</span>}
      <span className={cx("tnum text-right max-md:hidden", !ledger && "text-sm text-muted")}>{running && bytes(s.usage!.mem, 0)}</span>
    </li>
  );
}

/** Modern's column: the selected service, what is wrong with it and what it writes. */
function ServicePane({ s }: { s: Service }) {
  const { data: live } = useApi<Deployment>(s.active_deployment_id && `/deployments/${s.active_deployment_id}`);
  const failed = s.latest_deployment?.status === "failed" && s.latest_deployment;
  const running = !!s.active_deployment_id && s.health.state !== "stopped";
  return (
    <div className="enter-side px-(--gutter) pt-6 pb-8 dock:flex dock:min-h-full dock:flex-col dock:px-5.5 dock:pt-(--top)">
      <div className="flex min-h-9 items-center gap-2">
        <h2 className="min-w-0 flex-1 text-xl font-semibold tracking-[-0.02em]"><Link to={`/s/${s.id}`} title={`Open ${s.name}`} className="flex min-w-0 items-center gap-1 hover:underline"><span className="truncate">{s.name}</span><ChevronRight size={16} strokeWidth={1.8} className="shrink-0 text-muted" /></Link></h2>
        <ServiceActions s={s} />
      </div>
      {s.url && <div className="mt-1 flex text-accent"><Visit url={s.url} /></div>}
      {failed && <div className="pane mt-4 p-4"><p className="font-medium text-bad">Last deployment failed</p><p className="mt-1 mb-3.5 max-h-32 overflow-y-auto break-words whitespace-pre-wrap text-muted">{failed.error}{running && " The version before it is still live."}</p>
        <div className="flex gap-2"><Link to={`/d/${failed.id}`} className={buttonClass("secondary", "sm")}>Open log</Link><Link to={`/s/${s.id}/variables`} className={buttonClass("secondary", "sm")}>Variables</Link></div></div>}
      <div className="mt-5"><Facts items={[
        !!live?.commit_message && ["Live", <Link key="l" to={`/d/${live.id}`} className="hover:underline">{live.commit_message}</Link>],
        !!live?.commit_sha && ["Commit", <span key="c" className="data">{live.commit_sha.slice(0, 7)}</span>],
        ["Source", originOf(s)],
        !!s.health.total && ["Containers", `${s.health.running} of ${s.health.total}`],
        s.kind !== "compose" && ["Private host", <span key="h" className="data">{s.slug}{s.config.port ? `:${s.config.port}` : ""}</span>],
        ["Server", s.server_name],
      ]} /></div>
      {running && <LogTail key={s.id} serviceId={s.id} />}
    </div>
  );
}

function LogTail({ serviceId }: { serviceId: string }) {
  const { lines, state } = useServiceLog(serviceId, 40);
  return (
    <section className="mt-7 flex min-h-0 flex-1 flex-col">
      <div className="mb-1.5 flex items-center justify-between"><h2 className="text-lg font-semibold tracking-[-0.014em]"><Link to={`/s/${serviceId}/logs`} className="hover:underline">Logs</Link></h2>{state === "live" && <Status state="live" />}</div>
      <ul className="data space-y-1.5 text-xs">{lines.slice(-14).map((l) => <li key={l.key} className="flex gap-3" title={l.text}><span className="shrink-0 text-faint">{l.ts}</span><span className="truncate">{l.text}</span></li>)}</ul>
      {lines.length === 0 && state === "live" && <p className="text-sm text-muted">Nothing has been written yet.</p>}
    </section>
  );
}

function health(services: Service[]): ReactNode {
  const bad = services.filter(inTrouble);
  if (!bad.length) return services.length === 1 ? "Its one service is healthy." : `All ${services.length} services are healthy.`;
  const [first] = bad;
  const what = { failed: "could not be deployed.", crashed: "has crashed.", degraded: "is not fully up." }[serviceState(first)] ?? "needs attention.";
  return <>{services.length - bad.length} of {services.length} services are healthy. <Link to={`/s/${first.id}`} className="text-warn hover:underline">{first.name} {what}</Link></>;
}

export function Overview() {
  const p = useProject();
  const can = useCan();
  const { style } = useLook();
  const dock = useDock();
  const [params, setParams] = useSearchParams();
  const deployments = useApi<Deployment[]>(`/projects/${p.id}/deployments`).data;
  const add = can.write && !p.deleting && <Link to="new" className={buttonClass(p.services.length ? "secondary" : "primary")}><Plus size={15} strokeWidth={1.8} />Add service</Link>;
  const selects = style === "modern" && dock;
  const order: Service["kind"][] = ["app", "compose", "database"];
  const services = [...p.services].sort((a, b) => order.indexOf(a.kind) - order.indexOf(b.kind));
  const picked = services.find((s) => s.slug === params.get("service")) ?? services.find(inTrouble) ?? services[0];
  const list = <div className="relative isolate mb-7 overflow-hidden rounded-xl in-data-[style=ledger]:rounded-none"><Glide className="bg-sunken" /><List>{services.map((s) => <ServiceRow key={s.id} s={s} picked={selects && s === picked} onPick={selects ? () => setParams({ service: s.slug }, { replace: true, preventScrollReset: true }) : undefined} />)}</List></div>;
  const recent = <Section title={<Link to="deployments" className="hover:underline">Deployments</Link>} actions={<Link to="deployments" className="text-muted hover:text-ink">See all</Link>}><DeploymentList items={deployments?.slice(0, 6)} showService plain /></Section>;
  return (
    <Page up={[["/", "Projects"]]} title={p.name} description={style === "ledger" && services.length > 0 ? health(services) : p.description} actions={services.length > 0 && add}
      aside={style === "ledger" && !!deployments?.length && <Releases items={deployments.slice(0, 7)} />}>
      {p.deleting && <div className="mb-6"><Notice tone="warn">This project is being deleted.</Notice></div>}
      {services.length === 0 ? <Empty icon={Boxes} title="Nothing here yet" action={add}>Add an application from a repository, a database or a ready-made service.</Empty>
        : style === "ledger" ? <><Trio subject={p.id} />{list}</>
          : style === "focus" ? <><Glance subject={p.id} releases={deployments} named /><div className="lg:hidden">{list}</div>{recent}</>
            : <><Glance subject={p.id} framed />{list}{recent}</>}
      {selects && picked && <Inspector bare><ServicePane key={picked.id} s={picked} /></Inspector>}
    </Page>
  );
}

export function Deployments() {
  const { data } = useApi<Deployment[]>(`/projects/${useProject().id}/deployments`);
  const p = useProject();
  return <Page up={above(p)} title="All deployments" description="Every service of this project.">{data ? <DeploymentList items={data} showService /> : <Loading />}</Page>;
}

export function Domains() {
  const p = useProject();
  const { data } = useApi<Domain[]>(`/projects/${p.id}/domains`);
  const can = useCan();
  const navigate = useNavigate();
  const [adding, setAdding] = useState(false);
  if (!data) return <Loading />;
  const apps = p.services.filter((s) => s.kind !== "database");
  const add = can.write && apps.length > 0 && <Button variant={data.length ? "secondary" : "primary"} icon={Plus} onClick={() => setAdding(true)}>Add domain</Button>;
  return (
    <Page up={above(p)} title="All domains" description="Your own domains and the addresses Hosty generated. Certificates are issued and renewed automatically." actions={data.length > 0 && add}>
      {/* The service's page shows which DNS record the new domain needs. */}
      {adding && <DomainDialog s={apps[0]} d={null} choose={apps} onClose={(s) => { setAdding(false); if (s) navigate(`/s/${s.id}/domains`); }} />}
      {data.length === 0 ? <Empty icon={Globe} title="No domains" action={add}>{apps.length ? "Point a domain at this server to reach a service." : "Applications get an address with their first deployment."}</Empty> : (
        <List>{data.map((d) => (
          <li key={d.id} className="flex flex-wrap items-center justify-between gap-x-6 gap-y-1 px-4 py-3">
            <Visit url={`${d.tls === "off" ? "http" : "https"}://${d.host}`} className="font-medium" />
            <span className="flex items-center gap-3 text-muted">{d.redirect_to && <Badge>Redirect</Badge>}<Link to={`/s/${d.service_id}/domains`} className="hover:text-ink hover:underline">{d.service_name}</Link></span>
          </li>
        ))}</List>
      )}
    </Page>
  );
}

export function Variables() {
  const p = useProject();
  return (
    <Page up={above(p)} title="Shared variables">
      <VariableList path={`/projects/${p.id}/variables`} title="Shared by this project" empty="Values that several services need belong here."
        description={<>Every application gets these. A service's own variable with the same name wins. Refer to one elsewhere with <code className="data">{"${{shared.NAME}}"}</code>.</>} />
      {p.services.length > 0 && <Section title="By service"><List>{p.services.map((s) => <li key={s.id}><Link to={`/s/${s.id}/variables`} className="flex justify-between px-4 py-2.5 hover:bg-hover">{s.name}<span className="text-muted">Variables</span></Link></li>)}</List></Section>}
    </Page>
  );
}

function usePicked(p: Project) {
  const [params, set] = useSearchParams();
  const s = p.services.find((x) => x.slug === params.get("service")) ?? p.services[0];
  const select = p.services.length > 1 && (
    <Select aria-label="Service" className="w-52" value={s?.slug} onChange={(e) => set({ service: e.target.value }, { replace: true })}>{p.services.map((x) => <option key={x.id} value={x.slug}>{x.name}</option>)}</Select>
  );
  return { s, select };
}

export function Logs() {
  const p = useProject();
  const { s, select } = usePicked(p);
  return <Page up={above(p)} title="All logs" description={s && <Link to={`/s/${s.id}`} className="hover:text-ink hover:underline">{s.name}</Link>} actions={select}>{s ? <RuntimeLogs key={s.id} serviceId={s.id} /> : <Empty icon={ScrollText} title="No services">Logs appear once something runs.</Empty>}</Page>;
}

export function Metrics() {
  const p = useProject();
  const { s, select } = usePicked(p);
  const running = p.services.filter((x) => x.usage && x.health.state !== "stopped");
  return (
    <Page up={above(p)} title="All metrics">
      {running.length > 0 && (
        <Section title="Right now">
          <div className="pane overflow-x-auto">
            <table className="w-full text-right">
              <thead className="border-b text-sm text-muted"><tr><th className="px-4 py-2 text-left font-normal">Service</th><th className="px-4 font-normal">CPU</th><th className="px-4 font-normal">Memory</th><th className="px-4 font-normal">Received</th><th className="px-4 font-normal">Sent</th></tr></thead>
              <tbody className="divide-y">{running.map((x) => (
                <tr key={x.id}><td className="px-4 py-2.5 text-left font-medium"><Link to={`/s/${x.id}/metrics`} className="hover:underline">{x.name}</Link></td><td className="tnum px-4">{x.usage!.cpu.toFixed(1)}%</td><td className="tnum px-4 whitespace-nowrap">{bytes(x.usage!.mem)}</td><td className="tnum px-4 whitespace-nowrap">{bytes(x.usage!.rx)}/s</td><td className="tnum px-4 whitespace-nowrap">{bytes(x.usage!.tx)}/s</td></tr>
              ))}</tbody>
            </table>
          </div>
        </Section>
      )}
      {s ? <MetricsView key={s.id} subject={s.id} title={select || s.name} /> : <Empty icon={ScrollText} title="No services">Measurements appear once something runs.</Empty>}
    </Page>
  );
}

export function Settings() {
  const p = useProject();
  const can = useCan();
  const go = useNavigate();
  const [name, setName] = useState(p.name);
  const [description, setDescription] = useState(p.description);
  const [team, setTeam] = useState(p.team_id ?? "");
  const save = useAction(() => api("PATCH", `/projects/${p.id}`, { name, description, ...(can.admin && { team_id: team }) }), "Project saved");
  const remove = useAction(() => api("DELETE", `/projects/${p.id}`), () => go("/"));
  if (!can.write) return <Page up={above(p)} title="Project settings"><Notice tone="idle">Your role can view this project but not change it.</Notice></Page>;
  return (
    <Page up={above(p)} title="Project settings">
      <div className="max-w-3xl">
        <Form onSubmit={() => save.mutate()} busy={save.isPending} disabled={!name.trim()}>
          <Field label="Name">{(id) => <Input id={id} value={name} onChange={(e) => setName(e.target.value)} />}</Field>
          <Field label="Description">{(id) => <Textarea id={id} rows={2} className="font-sans" value={description} onChange={(e) => setDescription(e.target.value)} />}</Field>
          {can.admin && <TeamField value={team} onChange={setTeam} />}
        </Form>
        <div className="flex flex-wrap items-center justify-between gap-4 pane p-5 sm:p-6">
          <div><h2 className="text-lg font-semibold">Delete project</h2><p className="text-muted">Removes every service with its data and local backups.</p></div>
          <Confirm title={`Delete ${p.name}?`} type={p.name} action="Delete project" onConfirm={() => remove.mutate()} trigger={<Button variant="danger">Delete project</Button>}>This deletes {plural(p.services.length, "service")} including databases and volumes. It cannot be undone.</Confirm>
        </div>
      </div>
    </Page>
  );
}
