import { Boxes, Plus, RefreshCw, Server as ServerIcon } from "lucide-react";
import { useState } from "react";
import { useNavigate, useParams } from "react-router";
import { api, useAction, useApi, useCan, type Activity, type Project, type Server, type Template } from "../lib/api";
import { bytes, cx, plural, useNow } from "../lib/format";
import { Button, cardClass, Confirm, Dialog, Dot, Empty, Facet, Facts, Field, Form, Input, List, Loading, Menu, MenuItem, Notice, Page, Section, Status, StatusBadge } from "../ui";
import { Meter } from "../ui/chart";
import { ServerUsage } from "./home";
import { CpuSpark, MetricsView } from "./metrics";
import { Command, TemplateGrid } from "./new-service";
import { ServiceRow } from "./project";
import { ActivityList } from "./shared";
import { Link } from "react-router";
import { toast } from "../ui/toast";

export function Servers() {
  const { data } = useApi<Server[]>("/servers", { refetchInterval: 30_000 });
  const can = useCan();
  const [adding, setAdding] = useState(false);
  if (!data) return <Loading />;
  return (
    <Page title="Servers" description="Other servers need only Docker and SSH; nothing is installed on them." actions={can.admin && <Button variant="primary" icon={Plus} onClick={() => setAdding(true)}>Add server</Button>}>
      <ul className="grid gap-4 md:grid-cols-2">
        {data.map((s) => (
          <li key={s.id} className={cx(cardClass, "relative p-5 transition-colors hover:bg-sunken")}>
            <div className="mb-5 flex items-center gap-3.5">
              <ServerIcon aria-hidden size={22} strokeWidth={1.5} className="shrink-0" />
              <div className="min-w-0 flex-1"><Link to={`/servers/${s.id}`} className="block truncate font-semibold after:absolute after:inset-0">{s.name}</Link><p className="truncate text-sm text-muted">{s.is_local ? "Runs Hosty" : s.host} · {plural(s.service_count, "service")}</p></div>
              <Status state={s.status} />
            </div>
            {s.usage && s.status === "online" && <CpuSpark subject={s.id} className="mb-5 h-12 w-full" />}
            <ServerUsage s={s} />
          </li>
        ))}
      </ul>
      {adding && <AddServer onClose={() => setAdding(false)} />}
    </Page>
  );
}

function AddServer({ onClose }: { onClose: () => void }) {
  const key = useApi<{ public_key: string }>("/ssh-key").data;
  const [v, setV] = useState({ name: "", host: "", ssh_user: "root", ssh_port: 22 });
  const go = useNavigate();
  const add = useAction(() => api<Server>("POST", "/servers", v), (s) => go(`/servers/${s.id}`));
  return (
    <Dialog wide open onOpenChange={onClose} title="Add a server">
      <form className="space-y-5" onSubmit={(e) => { e.preventDefault(); add.mutate(); }}>
        <div><p className="mb-2 font-medium">1. Allow Hosty to sign in</p><p className="mb-2 text-muted">Run this on the new server, as the user Hosty should use. That user must be able to run Docker.</p>
          {key ? <Command>{`mkdir -p ~/.ssh && echo '${key.public_key.trim()}' >> ~/.ssh/authorized_keys`}</Command> : <p className="text-muted">Preparing the key…</p>}</div>
        <div><p className="mb-3 font-medium">2. Tell Hosty where it is</p>
          <div className="grid gap-4 sm:grid-cols-2">
            <Field label="Address">{(id) => <Input id={id} required placeholder="203.0.113.10" value={v.host} onChange={(e) => setV({ ...v, host: e.target.value })} />}</Field>
            <Field label="Name">{(id) => <Input id={id} placeholder="Same as the address" value={v.name} onChange={(e) => setV({ ...v, name: e.target.value })} />}</Field>
            <Field label="SSH user">{(id) => <Input id={id} required value={v.ssh_user} onChange={(e) => setV({ ...v, ssh_user: e.target.value })} />}</Field>
            <Field label="SSH port">{(id) => <Input id={id} type="number" min={1} max={65535} required value={v.ssh_port} onChange={(e) => setV({ ...v, ssh_port: Number(e.target.value) })} />}</Field>
          </div></div>
        <div className="flex justify-end gap-2"><Button onClick={onClose}>Cancel</Button><Button type="submit" variant="primary" busy={add.isPending}>Add server</Button></div>
      </form>
    </Dialog>
  );
}

export function ServerPage() {
  const { id } = useParams();
  const { data: s, error } = useApi<Server>(`/servers/${id}`, { refetchInterval: 30_000 });
  const can = useCan();
  const go = useNavigate();
  const now = useNow(60_000);
  const check = useAction(() => api("POST", `/servers/${id}/provision`), "Checking the server");
  const prune = useAction(() => api<{ freed: number }>("POST", `/servers/${id}/prune`), (r) => toast(`${bytes(r.freed)} freed`));
  const remove = useAction(() => api("DELETE", `/servers/${id}`), () => go("/servers"));
  if (error) return <Page title="Server not found">{error.message}</Page>;
  if (!s) return <Loading />;
  const u = s.usage;
  const up = s.info.boot && now - s.info.boot * 1000;
  return (
    <Page up={[["/servers", "Servers"]]}
      title={s.name} badges={s.status !== "online" && <StatusBadge state={s.status} />}
      description={[s.info.os, s.info.arch, s.info.docker && `Docker ${s.info.docker}`].filter(Boolean).join(" · ")}
      aside={<>
        <Facet title="System">
          <Facts items={[
            ["Address", s.is_local ? s.host : `${s.ssh_user}@${s.host}:${s.ssh_port}`], ["System", s.info.os], ["Kernel", s.info.kernel],
            !!s.info.cpus && ["CPU", <>{s.info.cpu || s.info.arch}<span className="text-muted"> · {plural(s.info.cpus, "core")}</span></>],
            !!s.info.memory && ["Memory", bytes(s.info.memory)], ["Docker", s.info.docker],
            !!up && ["Up for", up > 86_400_000 ? `${Math.floor(up / 86_400_000)}d ${Math.floor((up % 86_400_000) / 3_600_000)}h` : `${Math.floor(up / 3_600_000)}h ${Math.floor((up % 3_600_000) / 60_000)}m`],
          ]} />
        </Facet>
        {u && s.status === "online" && <Facet title="Disk"><div><div className="tnum mb-2 flex justify-between"><span>/</span><span className="text-muted">{bytes(u.disk, 0)} / {bytes(u.disk_total, 0)} · {Math.round((u.disk / u.disk_total) * 100)}%</span></div><Meter value={u.disk / u.disk_total} label="Disk" /></div></Facet>}
        {!!s.services?.length && <Facet title="Busiest services" count={s.services.length}>
          <div className="-my-1.5">{[...s.services].sort((a, b) => (b.usage?.cpu ?? 0) - (a.usage?.cpu ?? 0)).slice(0, 6).map((x) => (
            <Link key={x.id} to={`/s/${x.id}`} className="flex items-center gap-3 py-1.5 hover:underline"><Dot state={x.health.state} /><span className="min-w-0 flex-1 truncate">{x.name}</span><span className="text-muted">{(x.usage?.cpu ?? 0).toFixed(1)}%</span></Link>
          ))}</div>
        </Facet>}
      </>}
      actions={can.admin && <>
        <Button icon={RefreshCw} busy={check.isPending} onClick={() => check.mutate()}>Check again</Button>
        <Menu trigger={<Button>More</Button>}><MenuItem onSelect={() => prune.mutate()}>Clear build cache</MenuItem></Menu>
      </>}>
      {s.status_message && s.status !== "online" && <div className="mb-6"><Notice tone={s.status === "offline" ? "bad" : "busy"}><p className="break-words whitespace-pre-wrap">{s.status_message}</p></Notice></div>}
      <MetricsView subject={s.id} server title="Usage" />
      <Section title="Services">{s.services?.length ? <List>{s.services.map((x) => <ServiceRow key={x.id} s={x} />)}</List> : <Empty icon={ServerIcon} title="Nothing runs here yet">Choose this server when you add a service.</Empty>}</Section>
      {can.admin && !s.is_local && (
        <div className="flex flex-wrap items-center justify-between gap-4 pane p-5 sm:p-6">
          <div><h2 className="text-lg font-semibold">Remove server</h2><p className="text-muted">Its services have to be deleted first.</p></div>
          <Confirm title={`Remove ${s.name}?`} action="Remove server" onConfirm={() => remove.mutate()} trigger={<Button variant="danger" disabled={s.service_count > 0}>Remove server</Button>}>Hosty stops managing it and removes its proxy.</Confirm>
        </div>
      )}
    </Page>
  );
}

export function ActivityPage() {
  const [pages, setPages] = useState(1);
  const { data } = useApi<Activity[]>(`/activity?limit=${Math.min(200, pages * 50)}`, { placeholderData: (p) => p });
  return (
    <Page title="Activity">
      <ActivityList items={data} showProject />
      {data && data.length === pages * 50 && pages < 4 && <div className="mt-4 text-center"><Button onClick={() => setPages(pages + 1)}>Show older</Button></div>}
    </Page>
  );
}

export function TemplatesPage() {
  const list = useApi<Template[]>("/templates").data;
  const projects = useApi<Project[]>("/projects").data;
  const can = useCan();
  const go = useNavigate();
  const [picked, pick] = useState<Template | null>(null);
  const [name, setName] = useState("");
  const create = useAction(() => api<Project>("POST", "/projects", { name }), (p) => go(`/p/${p.slug}/new?template=${picked!.id}`));
  if (!list || !projects) return <Loading />;
  return (
    <Page title="Templates" description="Services you can run with one click.">
      <TemplateGrid list={list} action={(t) => can.write && <Button size="sm" icon={Boxes} aria-label={`Deploy ${t.name}`} onClick={() => { pick(t); setName(t.name); }}>Deploy</Button>} />
      <Dialog open={!!picked} onOpenChange={() => pick(null)} title={`Where should ${picked?.name} run?`}>
        {projects.length > 0 && <List className="mb-6 max-h-60 overflow-y-auto">{projects.map((p) => <li key={p.id}><button className="w-full px-4 py-2.5 text-left hover:bg-sunken focus-visible:-outline-offset-2" onClick={() => go(`/p/${p.slug}/new?template=${picked!.id}`)}>{p.name}</button></li>)}</List>}
        <Form action="Create project" busy={create.isPending} disabled={!name.trim()} onSubmit={() => create.mutate()}><Field label="New project">{(id) => <Input id={id} value={name} onChange={(e) => setName(e.target.value)} />}</Field></Form>
      </Dialog>
    </Page>
  );
}
