import { TeamField } from "./teams";
import { homeOf } from "../shell";
import { FolderPlus, Plus } from "lucide-react";
import { useState } from "react";
import { Link, useNavigate } from "react-router";
import { api, useAction, useApi, useCan, type Activity, type Deployment, type Project, type Server } from "../lib/api";
import { bytes, cx, plural } from "../lib/format";
import { useLook } from "../lib/look";
import { buttonClass, Empty, Facet, Field, Form, Input, inTrouble, List, Loading, Page, Section, serviceState, stateLabel, Status, Time, Well } from "../ui";
import { ServiceIcon } from "../ui/brand";
import { Meter } from "../ui/chart";
import { DeploymentList, Timeline, Visit } from "./shared";

interface OverviewData { projects: Project[]; deployments: Deployment[]; activity: Activity[]; servers: Server[] }

function ProjectItem({ p, row }: { p: Project; row?: boolean }) {
  const latest = p.services.map((s) => s.latest_deployment).filter((d) => d !== null).sort((a, b) => b.created_at - a.created_at)[0];
  const url = p.services.find((s) => s.url)?.url;
  const live = p.services.filter((s) => s.usage && s.health.state !== "stopped");
  const troubled = p.services.find((s) => inTrouble(s));
  const state = troubled ? <span className="text-warn">{troubled.name}: {stateLabel(serviceState(troubled)).toLowerCase()}</span> : live.length ? "All running" : p.services.length ? "Not running" : "Empty";
  const name = <Link to={homeOf(p)} className="block truncate text-xl font-semibold tracking-[-0.02em] after:absolute after:inset-0">{p.name}</Link>;
  const address = url ? <Visit url={url} className="relative z-1 text-muted hover:text-ink" /> : <p className="truncate text-muted">{p.description || (p.services.length ? plural(p.services.length, "service") : "No services yet")}</p>;
  const logos = <ul aria-label="Services" className="flex items-center gap-3">{p.services.slice(0, 7).map((s) => <li key={s.id} title={s.name}><ServiceIcon s={s} size={row ? 20 : 22} /><span className="sr-only">{s.name}</span></li>)}{p.services.length > 7 && <li className="text-sm text-muted">+{p.services.length - 7}</li>}</ul>;
  const when = p.deleting ? "Deleting" : latest ? <Time at={latest.created_at} /> : <Time at={p.created_at} />;
  if (row) return (
    <li className={cx("relative grid grid-cols-[minmax(0,1fr)_auto] items-center gap-x-6 py-4 hover:bg-hover md:grid-cols-[minmax(0,1fr)_minmax(0,14rem)_9rem_5.5rem]", p.deleting && "opacity-50")}>
      <div className="min-w-0">{name}{address}</div><div className="max-md:hidden">{logos}</div><span className="text-sm text-muted">{state}</span><span className="text-right text-sm text-muted max-md:hidden">{when}</span>
    </li>
  );
  return (
    <li className={cx("pane relative flex flex-col gap-6 p-5.5 float hover:bg-sunken", p.deleting && "opacity-50")}>
      <div className="min-w-0">{name}{address}</div>
      <div className="flex min-h-5.5 items-center">{logos}</div>
      <div className="flex justify-between gap-4 text-sm text-muted"><span className="truncate">{state}{live.length > 0 && !troubled && <>, {bytes(live.reduce((n, s) => n + s.usage!.mem, 0), 0)}</>}</span><span className="shrink-0">{when}</span></div>
    </li>
  );
}

export function ServerUsage({ s }: { s: Server }) {
  const u = s.usage;
  if (s.status !== "online" || !u) return <p className="text-sm text-muted">{s.status_message ?? "Waiting for the first measurement"}</p>;
  const rows: [string, number, string][] = [
    ["CPU", u.cpu / 100, `${u.cpu.toFixed(0)}%`],
    ["Memory", u.mem / u.mem_limit, `${bytes(u.mem)} / ${bytes(u.mem_limit, 0)}`],
    ["Disk", u.disk / u.disk_total, `${bytes(u.disk, 0)} / ${bytes(u.disk_total, 0)}`],
  ];
  return (
    <dl className="space-y-3">
      {rows.map(([label, value, text]) => (
        <div key={label} className="flex flex-wrap items-baseline justify-between gap-y-1.5 text-sm">
          <dt className="text-muted">{label}</dt>
          <dd className="tnum">{text}</dd>
          <dd className="w-full"><Meter value={value} label={label} /></dd>
        </div>
      ))}
    </dl>
  );
}

export function Home() {
  const { data } = useApi<OverviewData>("/overview", { refetchInterval: 30_000 });
  const can = useCan();
  const { style } = useLook();
  if (!data) return <Loading />;
  const create = can.write && <Link to="/new" className={buttonClass("primary")}><Plus size={15} />New project</Link>;
  const services = data.projects.flatMap((p) => p.services);
  const troubled = services.filter(inTrouble);
  return (
    <Page title="Projects" actions={data.projects.length > 0 && create}
      description={services.length > 0 && (troubled.length ? <span className="text-warn">{plural(troubled.length, "service needs", "services need")} attention: {troubled.slice(0, 3).map((s, i) => <span key={s.id}>{i > 0 && ", "}<Link to={`/s/${s.id}`} className="underline">{s.name}</Link></span>)}</span> : `${plural(services.length, "service")} in ${plural(data.projects.length, "project")}, no problems`)}
      aside={<>
        <Facet title="Servers" count={data.servers.length} actions={<Link to="/servers" className="text-muted hover:text-ink">View all</Link>}>
          <ul className="space-y-2.5">
            {data.servers.map((s) => (
              <li key={s.id}><Well className="relative p-4 hover:bg-sunken">
                <div className="mb-3 flex items-center justify-between gap-3">
                  <Link to={`/servers/${s.id}`} className="truncate font-medium after:absolute after:inset-0">{s.name}</Link>
                  <span className="text-sm text-muted"><Status state={s.status} /></span>
                </div>
                <ServerUsage s={s} />
              </Well></li>
            ))}
          </ul>
        </Facet>
        <Facet title="Activity" actions={<Link to="/activity" className="text-muted hover:text-ink">View all activity</Link>}><Timeline items={data.activity.slice(0, 8)} /></Facet>
      </>}>
      {data.projects.length === 0 ? (
        <Section><Empty icon={FolderPlus} title="Deploy your first project" action={create}>A project groups an application with the databases and services it needs.</Empty></Section>
      ) : (
        style === "ledger" ? <List className="mb-9">{data.projects.map((p) => <ProjectItem key={p.id} p={p} row />)}</List>
          : <ul className={cx("mb-9 grid gap-4 md:grid-cols-2", style === "focus" && "xl:grid-cols-3")}>{data.projects.map((p) => <ProjectItem key={p.id} p={p} />)}</ul>
      )}
      {data.deployments.length > 0 && <Section title="Recent deployments"><DeploymentList items={data.deployments} showService plain /></Section>}
    </Page>
  );
}

export function NewProject() {
  const go = useNavigate();
  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const [team, setTeam] = useState("");
  const create = useAction(() => api<Project>("POST", "/projects", { name, description, team_id: team }), (p) => go(`/p/${p.slug}/new`));
  return (
    <Page title="New project" description="Everything in a project shares a private network and variables.">
      <div className="max-w-xl">
        <Form onSubmit={() => create.mutate()} busy={create.isPending} action="Continue" disabled={!name.trim()}>
          <Field label="Name">{(id) => <Input id={id} autoFocus value={name} onChange={(e) => setName(e.target.value)} placeholder="Acme shop" />}</Field>
          <Field label="Description" hint="Optional">{(id) => <Input id={id} value={description} onChange={(e) => setDescription(e.target.value)} />}</Field>
          <TeamField value={team} onChange={setTeam} />
        </Form>
      </div>
    </Page>
  );
}
