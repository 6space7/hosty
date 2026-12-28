import { Archive, Download, Ellipsis, GitPullRequest, Globe, HardDrive, LoaderCircle, Pencil, Play, Plus, RefreshCw, RotateCcw, Square, Trash2 } from "lucide-react";
import { useState, type ReactNode } from "react";
import { Link, Outlet, useLocation, useNavigate, useOutletContext, useParams } from "react-router";
import { api, useAction, useApi, useCan, type Backup, type Config, type Deployment, type Destination, type Domain, type Engine, type Preview, type Service } from "../lib/api";
import { bytes } from "../lib/format";
import { useLook } from "../lib/look";
import { Badge, Button, Confirm, CopyButton, Dialog, Empty, Facet, Facts, Field, Form, IconButton, Input, List, Loading, Menu, MenuItem, Notice, Page, Section, Select, serviceState, Status, StatusBadge, Tabs, Textarea, Time, Toggle } from "../ui";
import { clock, LogView, message, plain, useLogStream } from "../ui/logs";
import { toast } from "../ui/toast";
import { BuildFields, LimitFields, RuntimeFields } from "./config";
import { Glance, MetricsView } from "./metrics";
import { Command } from "./new-service";
import { RuntimeLogs } from "./runtime-logs";
import { DeploymentList, Visit } from "./shared";
import { VariableList } from "./variables";

const useService = () => useOutletContext<Service>();

/** Deploy, and everything else that acts on the whole service. */
export function ServiceActions({ s, rollback }: { s: Service; rollback?: Deployment }) {
  const can = useCan();
  const go = useNavigate();
  const open = (d: Deployment) => go(`/d/${d.id}`);
  const deploy = useAction((reuse_image: boolean) => api<Deployment>("POST", `/services/${s.id}/deploy`, { reuse_image }), open);
  const act = useAction((a: "start" | "stop" | "restart") => api("POST", `/services/${s.id}/${a}`), "Done");
  const back = useAction((id: string) => api<Deployment>("POST", `/deployments/${id}/rollback`), open);
  if (!can.write) return null;
  const deployed = !!s.active_deployment_id;
  return (
    <>
      {deployed && (
        <Menu trigger={<IconButton label="More actions" icon={Ellipsis} className="size-9 bg-sunken text-ink hover:bg-line-strong" />}>
          {s.health.state === "stopped" ? <MenuItem icon={Play} onSelect={() => act.mutate("start")}>Start</MenuItem> : <>
            <MenuItem icon={RefreshCw} onSelect={() => act.mutate("restart")}>Restart</MenuItem>
            <MenuItem icon={Square} onSelect={() => act.mutate("stop")}>Stop</MenuItem>
          </>}
          {s.config.source.type === "git" && <MenuItem icon={RotateCcw} onSelect={() => deploy.mutate(true)}>Apply settings without building</MenuItem>}
        </Menu>
      )}
      {rollback && <Confirm danger={false} title="Return to the release before?" action="Roll back" onConfirm={() => back.mutate(rollback.id)} trigger={<Button busy={back.isPending}>Roll back</Button>}>{s.name} runs “{rollback.commit_message || rollback.id}” again, with the settings and variables it had then. Databases are not changed.</Confirm>}
      {(s.config.source.type !== "upload" || deployed) && <Button variant="primary" busy={deploy.isPending} onClick={() => deploy.mutate(false)}>Deploy</Button>}
    </>
  );
}

/** The newest lines of all containers of a service. */
export function useServiceLog(id: string, tail: number) {
  return useLogStream<{ ts: string; text: string; stderr: boolean }>(`/api/v1/services/${id}/logs/stream?tail=${tail}`, (l, key) => ({ key, ts: clock(new Date(l.ts)), text: message(plain(l.text)) }), true);
}

export function ServiceLayout() {
  const { id } = useParams();
  const { pathname } = useLocation();
  const { style } = useLook();
  const { data: s, error } = useApi<Service>(`/services/${id}`);
  const deployments = useApi<Deployment[]>(`/services/${id}/deployments`).data;
  if (error) return <Page title="Service not found">It may have been deleted.</Page>;
  if (!s) return <Loading />;
  const base = `/s/${s.id}`;
  const overview = pathname === base;
  const state = serviceState(s);
  const tabs = [
    ["", "Overview"], ["/deployments", "Deployments"], ["/variables", "Variables"], ...(s.kind === "database" ? [] : [["/domains", "Domains"]]),
    ["/logs", "Logs"], ["/metrics", "Metrics"], ["/backups", "Backups"], ["/tasks", "Tasks"], ["/settings", "Settings"],
  ];
  return (
    <Page up={[["/", "Projects"], [`/p/${s.project.slug}`, s.project.name]]}
      aside={overview && <ServiceFacts s={s} />}
      title={s.name} badges={state !== "running" && <StatusBadge state={state} />}
      description={s.url ? <Visit url={s.url} className="text-accent" /> : <span className="data">{s.kind === "database" ? s.slug : s.server_name}</span>}
      actions={<ServiceActions s={s} rollback={style === "focus" ? deployments?.find((d) => d.can_rollback && !d.active && !d.preview_id && d.status === "ready") : undefined} />}>
      <Tabs items={tabs.map(([to, label]) => ({ to: base + to, label, end: !to }))} />
      <Outlet context={s} />
    </Page>
  );
}

function ServiceFacts({ s }: { s: Service }) {
  const src = s.config.source;
  const h = s.health;
  const { data: d } = useApi<Deployment>(s.active_deployment_id && `/deployments/${s.active_deployment_id}`);
  return (
    <>
      <Facet title="Details">
        <Facts items={[
          ["Source", src.type === "git" ? <Visit url={src.url} /> : src.type === "image" ? src.image : src.type === "upload" ? "Uploaded with the CLI" : s.config.template ? "Template" : "Compose file"],
          src.type === "git" && ["Branch", src.branch || "Default"],
          s.kind !== "compose" && ["Private host", <span key="h" className="data">{s.slug}{s.config.port ? `:${s.config.port}` : ""}</span>],
          ["Server", <Link key="s" to={`/servers/${s.server_id}`} className="hover:underline">{s.server_name}</Link>],
          ["Containers", h.total ? <>{h.running} of {h.total}{!!h.restarts && <span className="text-warn">, restarted {h.restarts}×</span>}</> : "None"],
          ["Created", <Time key="t" at={s.created_at} />],
        ]} />
      </Facet>
      {d && <Facet title="Live release">
        <Facts items={[!!d.commit_message && ["Message", <Link key="m" to={`/d/${d.id}`} className="hover:underline">{d.commit_message}</Link>], !!d.commit_sha && ["Commit", <span key="c" className="data">{d.commit_sha.slice(0, 7)}</span>], ["Released", <Time key="t" at={d.finished_at ?? d.created_at} />], !!d.created_by && ["By", d.created_by]]} />
      </Facet>}
    </>
  );
}

function Connection({ s }: { s: Service }) {
  const { data } = useApi<{ internal_url: string; public_url: string | null; reference: string; url_key: string }>(`/services/${s.id}/connection`);
  const [shown, setShown] = useState(false);
  if (!data) return null;
  const hide = (u: string) => (shown ? u : u.replace(/:([^:@/]+)@/, ":••••••••@"));
  const rows: [string, string, string][] = [
    ["From an application in this project", data.reference, `Set as ${data.url_key} on the application. It follows password changes.`],
    ["Private address", data.internal_url, "Reachable only inside the project's network."],
    ...(data.public_url ? [["Public address", data.public_url, "Reachable from the internet."] as [string, string, string]] : []),
  ];
  return (
    <Section title="Connect" actions={<Button size="sm" onClick={() => setShown(!shown)}>{shown ? "Hide password" : "Show password"}</Button>}>
      <List>{rows.map(([label, value, hint]) => (
        <li key={label} className="px-4 py-3">
          <div className="flex items-center gap-2"><div className="min-w-0 flex-1"><p className="font-medium">{label}</p><code className="data block truncate text-muted">{hide(value)}</code></div><CopyButton text={value} label={`Copy: ${label}`} /></div>
          <p className="text-sm text-muted">{hint}</p>
        </li>
      ))}</List>
    </Section>
  );
}

export function Overview() {
  const s = useService();
  const can = useCan();
  const deployments = useApi<Deployment[]>(`/services/${s.id}/deployments`).data;
  const previews = useApi<Preview[]>(s.config.previews ? `/services/${s.id}/previews` : null).data;
  const src = s.config.source;
  const failed = s.latest_deployment?.status === "failed" && s.latest_deployment;
  const { style } = useLook();
  const on = !!s.active_deployment_id && s.health.state !== "stopped";
  return (
    <>
      {src.type === "upload" && !s.active_deployment_id && <Section title="Deploy from your computer"><Command>{`hosty up --project ${s.project.slug} --name ${s.slug}`}</Command></Section>}
      {failed && <div className="mb-7"><Notice tone="bad"><Link to={`/d/${failed.id}`} className="font-medium underline">The last deployment failed</Link>{s.active_deployment_id && <span className="text-ink"> The version before it is still live.</span>}<p className="mt-1 break-words whitespace-pre-wrap text-ink">{failed.error}</p></Notice></div>}
      {on && <Glance subject={s.id} releases={deployments} framed={style === "modern"} extra={s.health.total ? ["Containers", `${s.health.running} of ${s.health.total}`] : undefined} />}
      {s.kind === "database" && can.write && <Connection s={s} />}
      {s.config.previews && <Section title="Previews">{previews?.length ? <PreviewList items={previews} /> : <Empty icon={GitPullRequest} title="No open pull requests">Each pull request against this repository gets its own address here.</Empty>}</Section>}
      {on ? <div className="mb-8 flex flex-col"><Tail id={s.id} floor={style !== "modern"} /></div> : <Section title="Deployments"><DeploymentList items={deployments?.slice(0, 5)} plain /></Section>}
    </>
  );
}

function Tail({ id, floor }: { id: string; floor: boolean }) {
  const { lines, state } = useServiceLog(id, 200);
  return <LogView floor={floor} className="h-88" lines={lines} empty="Nothing has been written yet." toolbar={<><h2 className="text-lg font-semibold tracking-[-0.014em]"><Link to="logs" className="hover:underline">Logs</Link></h2>{state === "live" && <Status state="live" />}</>} />;
}

function PreviewList({ items }: { items: Preview[] }) {
  const can = useCan();
  const remove = useAction((id: string) => api("DELETE", `/previews/${id}`), "Preview is being removed");
  return (
    <List>{items.map((p) => (
      <li key={p.id} className="flex flex-wrap items-center gap-x-5 gap-y-1 px-4 py-3">
        {p.latest_deployment && <Link to={`/d/${p.latest_deployment.id}`} className="w-28 hover:underline"><Status state={p.latest_deployment.status} /></Link>}
        <div className="min-w-0 flex-1 basis-56"><p className="truncate font-medium">#{p.number} {p.title}</p>{p.url && <Visit url={p.url} className="text-muted" />}</div>
        {can.write && <Confirm title={`Remove preview #${p.number}?`} action="Remove" onConfirm={() => remove.mutate(p.id)} trigger={<IconButton label={`Remove preview ${p.number}`} icon={Trash2} />}>The next push to the pull request creates it again.</Confirm>}
      </li>
    ))}</List>
  );
}

export function Deployments() {
  const { data } = useApi<Deployment[]>(`/services/${useService().id}/deployments`);
  return data ? <DeploymentList items={data} /> : <Loading />;
}
export function Variables() {
  const s = useService();
  return (
    <VariableList path={`/services/${s.id}/variables`} title="Variables" empty="Configuration and secrets for this service go here."
      description={<>Changes apply with the next deployment. Refer to another service with <code className="data">{"${{name.KEY}}"}</code>.{s.kind === "database" && " Changing a password here does not change it inside an existing database."}</>} />
  );
}
export const Logs = () => { const s = useService(); return <RuntimeLogs key={s.id} serviceId={s.id} />; };
export const Metrics = () => { const s = useService(); return <MetricsView key={s.id} subject={s.id} />; };

// --- domains ---

export function Domains() {
  const s = useService();
  const can = useCan();
  const [edit, setEdit] = useState<Domain | "new" | null>(null);
  const add = can.write && <Button variant={s.domains.length ? "secondary" : "primary"} icon={Plus} onClick={() => setEdit("new")}>Add domain</Button>;
  return (
    <Section title="Domains" description="Certificates are issued and renewed automatically." actions={s.domains.length > 0 && add}>
      {s.domains.length === 0 ? <Empty icon={Globe} title="No domains" action={add}>Point a domain at this server to reach the service.</Empty> : <List>{s.domains.map((d) => <DomainRow key={d.id} d={d} onEdit={() => setEdit(d)} />)}</List>}
      {edit && <DomainDialog s={s} d={edit === "new" ? null : edit} onClose={() => setEdit(null)} />}
    </Section>
  );
}

function DomainRow({ d, onEdit }: { d: Domain; onEdit: () => void }) {
  const can = useCan();
  const check = useApi<{ ok: boolean; cloudflare: boolean; resolved: string[]; expected: string }>(d.generated ? null : `/domains/${d.id}/check`, { staleTime: 60_000 });
  const [checking, setChecking] = useState(false);
  const again = async () => {
    setChecking(true);
    // A lookup often takes no time at all; the pause makes it visible that one took place.
    const [now] = await Promise.all([check.refetch(), new Promise((done) => setTimeout(done, 700))]);
    setChecking(false);
    if (now.error) toast(now.error.message, "bad");
    else if (now.data?.ok) toast(`${d.host} points to this server`);
    else toast(now.data?.cloudflare ? `${d.host} still goes through Cloudflare` : now.data?.resolved.length ? `${d.host} still points somewhere else` : `${d.host} still does not resolve`, "bad");
  };
  const remove = useAction(() => api("DELETE", `/domains/${d.id}`), `${d.host} removed`);
  return (
    <li className="px-4 py-3">
      <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
        <Visit url={`${d.tls === "off" ? "http" : "https"}://${d.host}`} className="font-medium" />
        {d.generated && <Badge>Generated</Badge>}{d.tls === "off" && <Badge tone="warn">HTTP only</Badge>}{d.tls === "internal" && <Badge>Self-signed</Badge>}
        {check.data?.ok && <Badge tone="ok">DNS ready</Badge>}{check.data?.cloudflare && <Badge>Through Cloudflare</Badge>}
        <span className="flex-1" />
        {can.write && <span className="flex">
          <IconButton label={`Edit ${d.host}`} icon={Pencil} onClick={onEdit} />
          <Confirm title={`Remove ${d.host}?`} action="Remove" onConfirm={() => remove.mutate()} trigger={<IconButton label={`Remove ${d.host}`} icon={Trash2} />}>Visitors to this address will see an error.</Confirm>
        </span>}
      </div>
      {d.redirect_to && <p className="text-sm text-muted">Redirects to {d.redirect_to}</p>}
      {d.target_service && <p className="text-sm text-muted">Served by {d.target_service}{d.target_port && ` on port ${d.target_port}`}</p>}
      {check.data && !check.data.ok && (
        <div className="mt-2"><Notice tone={check.data.cloudflare ? "idle" : "warn"}>
          {check.data.cloudflare ? <p>Cloudflare's proxy hides where this record points. In Cloudflare, make sure it points to <code className="font-mono">{check.data.expected}</code> and that the SSL/TLS mode is Full.</p>
          : <p>Create an A record for <strong className="font-semibold">{d.host}</strong> pointing to <code className="font-mono">{check.data.expected}</code>.</p>}
          <p className="mt-0.5 flex flex-wrap items-center gap-x-3 text-sm">{check.data.cloudflare ? null : check.data.resolved.length ? `It points to ${check.data.resolved.join(", ")} now.` : "It does not resolve yet."}<button type="button" disabled={checking} aria-busy={checking || undefined} className="inline-flex items-center gap-1.5 font-medium underline disabled:no-underline" onClick={again}>{checking && <LoaderCircle size={14} className="animate-spin" />}{checking ? "Checking" : "Check again"}</button></p>
        </Notice></div>
      )}
    </li>
  );
}

/** Adds or changes a domain. With `choose`, the service that answers it is picked first. */
export function DomainDialog({ s: first, d, onClose, choose }: { s: Service; d: Domain | null; onClose: (added?: Service) => void; choose?: Service[] }) {
  const [s, setS] = useState(first);
  const [host, setHost] = useState("");
  const [tls, setTls] = useState<string>(d?.tls ?? "auto");
  const [redirect, setRedirect] = useState(d?.redirect_to ?? "");
  const known = d ?? s.domains?.find((x) => x.target_service);
  const [service, setService] = useState(known?.target_service ?? "");
  const [port, setPort] = useState(String(known?.target_port ?? ""));
  const save = useAction(() => {
    const body = { tls, redirect_to: redirect, target_service: service || undefined, target_port: port ? Number(port) : undefined };
    return d ? api("PATCH", `/domains/${d.id}`, body) : api("POST", `/services/${s.id}/domains`, { ...body, host });
  }, () => onClose(s));
  return (
    <Dialog open onOpenChange={() => onClose()} title={d ? d.host : "Add domain"}>
      <form className="space-y-5" onSubmit={(e) => { e.preventDefault(); save.mutate(); }}>
        {choose && choose.length > 1 && <Field label="Service" hint="The service that answers this domain.">{(id) => <Select id={id} value={s.id} onChange={(e) => setS(choose.find((x) => x.id === e.target.value) ?? s)}>{choose.map((x) => <option key={x.id} value={x.id}>{x.name}</option>)}</Select>}</Field>}
        {!d && <Field label="Domain">{(id) => <Input id={id} autoFocus required placeholder="app.example.com" value={host} onChange={(e) => setHost(e.target.value)} />}</Field>}
        {s.kind === "compose" && <div className="grid gap-4 sm:grid-cols-2">
          <Field label="Container" hint="Name in the Compose file">{(id) => <Input id={id} required value={service} onChange={(e) => setService(e.target.value)} />}</Field>
          <Field label="Port">{(id) => <Input id={id} type="number" min={1} max={65535} required value={port} onChange={(e) => setPort(e.target.value)} />}</Field>
        </div>}
        <Field label="HTTPS">{(id) => <Select id={id} value={tls} onChange={(e) => setTls(e.target.value)}><option value="auto">Automatic certificate</option><option value="internal">Self-signed certificate</option><option value="off">HTTP only</option></Select>}</Field>
        <Field label="Redirect to" hint="Optional. Sends visitors to another address instead.">{(id) => <Input id={id} placeholder="example.com" value={redirect} onChange={(e) => setRedirect(e.target.value)} />}</Field>
        <div className="flex justify-end gap-2"><Button onClick={() => onClose()}>Cancel</Button><Button type="submit" variant="primary" busy={save.isPending}>{d ? "Save" : "Add domain"}</Button></div>
      </form>
    </Dialog>
  );
}

// --- backups ---

interface Schedule { cron: string; keep: number; destination_id: string | null; enabled: boolean }
const crons: Record<string, string> = { "0 * * * *": "Every hour", "0 */6 * * *": "Every 6 hours", "0 3 * * *": "Every day at 03:00", "0 3 * * 0": "Every Sunday at 03:00" };

export function Backups() {
  const s = useService();
  const can = useCan();
  const backups = useApi<Backup[]>(`/services/${s.id}/backups`).data;
  const schedule = useApi<Schedule>(`/services/${s.id}/backup-schedule`).data;
  const stores = useApi<Destination[]>("/backup-destinations").data;
  const [to, setTo] = useState("");
  const run = useAction(() => api("POST", `/services/${s.id}/backups`, { destination_id: to || null }), "Backup started");
  if (!backups || !schedule || !stores) return <Loading />;
  if (s.kind === "app" && s.volumes.length === 0) {
    return <Empty icon={HardDrive} title="Nothing to back up" action={can.write && <Link to="../settings" className="font-medium text-accent hover:underline">Add a volume</Link>}>This application keeps no files between deployments. Its database is backed up on the database's own page.</Empty>;
  }
  const where = (id: string | null) => (id ? stores.find((d) => d.id === id)?.name ?? "Removed storage" : "This server");
  return (
    <>
      <Section title="Backups" actions={can.write && (
        <div className="flex gap-2">
          {stores.length > 0 && <Select aria-label="Store in" className="w-44" value={to} onChange={(e) => setTo(e.target.value)}><option value="">This server</option>{stores.map((d) => <option key={d.id} value={d.id}>{d.name}</option>)}</Select>}
          <Button icon={Archive} busy={run.isPending} disabled={!s.active_deployment_id} onClick={() => run.mutate()}>Back up now</Button>
        </div>
      )}>
        {backups.length === 0 ? <Empty icon={Archive} title="No backups yet">Take one now, or turn on the schedule below.</Empty> : <List>{backups.map((b) => <BackupRow key={b.id} b={b} name={s.name} where={where(b.destination_id)} />)}</List>}
      </Section>
      {can.write && <ScheduleForm s={s} initial={schedule} stores={stores} />}
    </>
  );
}

function BackupRow({ b, name, where }: { b: Backup; name: string; where: string }) {
  const can = useCan();
  const restore = useAction(() => api("POST", `/backups/${b.id}/restore`), "Restore started");
  const remove = useAction(() => api("DELETE", `/backups/${b.id}`), "Backup deleted");
  return (
    <li className="flex flex-wrap items-center gap-x-5 gap-y-1 px-4 py-3">
      <span className="w-24"><Status state={b.status} /></span>
      <div className="min-w-0 flex-1 basis-52">
        <p><Time at={b.created_at} />{b.size !== null && <span className="tnum text-muted"> · {bytes(b.size)}</span>}</p>
        <p className="truncate text-sm text-muted">{b.error ? <span className="text-bad">{b.error}</span> : <>{where}{b.trigger !== "manual" && ` · ${{ schedule: "Scheduled", safety: "Taken before a restore" }[b.trigger] ?? b.trigger}`}{b.restored_at && <> · Restored <Time at={b.restored_at} /></>}</>}</p>
      </div>
      {can.write && b.status !== "running" && b.status !== "queued" && <span className="flex items-center gap-1">
        {b.status === "ready" && <>
          <Confirm title={`Restore ${name}?`} action="Restore" onConfirm={() => restore.mutate()} trigger={<Button size="sm">Restore</Button>}>Current data is replaced with this backup. Hosty backs up the current state first, so you can go back.</Confirm>
          {!b.destination_id && <a href={`/api/v1/backups/${b.id}/download`} download aria-label="Download backup" title="Download" className="inline-grid size-8 place-items-center rounded-md text-muted hover:bg-sunken hover:text-ink"><Download size={16} /></a>}
        </>}
        <Confirm title="Delete this backup?" action="Delete" onConfirm={() => remove.mutate()} trigger={<IconButton label="Delete backup" icon={Trash2} />}>It cannot be restored afterwards.</Confirm>
      </span>}
    </li>
  );
}

function ScheduleForm({ s, initial, stores }: { s: Service; initial: Schedule; stores: Destination[] }) {
  const [v, setV] = useState(initial);
  const [custom, setCustom] = useState(!crons[initial.cron]);
  const save = useAction(() => api("PUT", `/services/${s.id}/backup-schedule`, v), "Schedule saved");
  const set = (p: Partial<Schedule>) => setV({ ...v, ...p });
  return (
    <Form title="Schedule" onSubmit={() => save.mutate()} busy={save.isPending} footer={stores.length === 0 && <>Keep copies off this server: <Link to="/settings/storage" className="text-ink underline">add S3 storage</Link></>}>
      <Toggle label="Back up automatically" checked={v.enabled} onChange={(enabled) => set({ enabled })} />
      {v.enabled && <div className="grid gap-5 sm:grid-cols-3">
        <Field label="Frequency">{(id) => <Select id={id} value={custom ? "custom" : v.cron} onChange={(e) => { setCustom(e.target.value === "custom"); if (e.target.value !== "custom") set({ cron: e.target.value }); }}>{Object.entries(crons).map(([k, l]) => <option key={k} value={k}>{l}</option>)}<option value="custom">Custom</option></Select>}</Field>
        {custom && <Field label="Cron expression" hint="In UTC">{(id) => <Input id={id} className="font-mono" value={v.cron} onChange={(e) => set({ cron: e.target.value })} />}</Field>}
        <Field label="Backups to keep">{(id) => <Input id={id} type="number" min={1} max={365} value={v.keep} onChange={(e) => set({ keep: Number(e.target.value) })} />}</Field>
        <Field label="Store in">{(id) => <Select id={id} value={v.destination_id ?? ""} onChange={(e) => set({ destination_id: e.target.value || null })}><option value="">This server</option>{stores.map((d) => <option key={d.id} value={d.id}>{d.name}</option>)}</Select>}</Field>
      </div>}
    </Form>
  );
}

// --- settings ---

/** One block of configuration that saves only its own fields. */
function ConfigForm({ s, title, description, keys, children }: { s: Service; title: string; description?: ReactNode; keys: (keyof Config)[]; children: (c: Config, set: (p: Partial<Config>) => void) => ReactNode }) {
  const [c, setC] = useState(s.config);
  const save = useAction(() => api("PATCH", `/services/${s.id}`, { config: Object.fromEntries(keys.map((k) => [k, c[k]])) }), "Saved. Deploy to apply it.");
  const changed = keys.some((k) => JSON.stringify(c[k]) !== JSON.stringify(s.config[k]));
  return <Form title={title} description={description} onSubmit={() => save.mutate()} busy={save.isPending} disabled={!changed} footer="Applies with the next deployment.">{children(c, (p) => setC((o) => ({ ...o, ...p })))}</Form>;
}

export function Settings() {
  const s = useService();
  const can = useCan();
  if (!can.write) return <Notice tone="idle">Your role can view this service but not change it.</Notice>;
  return <div className="max-w-3xl" key={s.id}><SettingsForms s={s} /></div>;
}

function SettingsForms({ s }: { s: Service }) {
  const go = useNavigate();
  const engines = useApi<Engine[]>(s.kind === "database" ? "/engines" : null).data;
  const [name, setName] = useState(s.name);
  const rename = useAction(() => api("PATCH", `/services/${s.id}`, { name }), "Name saved");
  const remove = useAction(() => api("DELETE", `/services/${s.id}`), () => go(`/p/${s.project.slug}`));
  const type = s.config.source.type;
  const engine = engines?.find((e) => e.id === s.config.engine);
  return (
    <>
      <Form title="Name" onSubmit={() => rename.mutate()} busy={rename.isPending} disabled={!name.trim() || name === s.name} footer={<>Private hostname stays <code className="font-mono">{s.slug}</code></>}>
        <Field label="Service name">{(id) => <Input id={id} value={name} onChange={(e) => setName(e.target.value)} />}</Field>
      </Form>
      {type === "git" && (
        <ConfigForm s={s} title="Repository" keys={["source", "auto_deploy", "previews", "compose_file"]}>{(c, set) => {
          const src = c.source as Extract<Config["source"], { type: "git" }>;
          const edit = (p: Partial<typeof src>) => set({ source: { ...src, ...p } });
          return <>
            <Field label="Address">{(id) => <Input id={id} value={src.url} disabled={!!src.connection_id} onChange={(e) => edit({ url: e.target.value })} />}</Field>
            <div className="grid gap-5 sm:grid-cols-2">
              <Field label="Branch">{(id) => <Input id={id} placeholder="Default" value={src.branch} onChange={(e) => edit({ branch: e.target.value })} />}</Field>
              <Field label="Directory">{(id) => <Input id={id} placeholder="Repository root" value={src.root} onChange={(e) => edit({ root: e.target.value })} />}</Field>
              {s.kind === "compose" && <Field label="Compose file">{(id) => <Input id={id} className="font-mono" value={c.compose_file ?? ""} onChange={(e) => set({ compose_file: e.target.value || null })} />}</Field>}
            </div>
            {src.connection_id ? <>
              <Toggle label="Deploy on push" checked={c.auto_deploy} onChange={(auto_deploy) => set({ auto_deploy })} />
              {s.kind === "app" && <Toggle label="Preview pull requests" hint="Pull requests from forks are never deployed." checked={c.previews} onChange={(previews) => set({ previews })} />}
            </> : <p className="text-muted">Public repositories are deployed by hand or through the API. Choose the repository from a connected account to deploy on push.</p>}
          </>;
        }}</ConfigForm>
      )}
      {type === "image" && s.kind === "app" && (
        <ConfigForm s={s} title="Image" keys={["source"]}>{(c, set) => <Field label="Reference">{(id) => <Input id={id} className="font-mono" value={c.source.type === "image" ? c.source.image : ""} onChange={(e) => set({ source: { type: "image", image: e.target.value } })} />}</Field>}</ConfigForm>
      )}
      {s.kind === "database" && engine && (
        <ConfigForm s={s} title="Version" description="Take a backup first. Major versions of PostgreSQL cannot read each other's files; restore a backup into a new database instead." keys={["source"]}>{(c, set) => {
          const image = c.source.type === "image" ? c.source.image : "";
          const [repo, tag] = [image.slice(0, image.lastIndexOf(":")), image.slice(image.lastIndexOf(":") + 1)];
          return <Field label={engine.name}>{(id) => <Select id={id} value={tag} onChange={(e) => set({ source: { type: "image", image: `${repo}:${e.target.value}` } })}>{[...new Set([tag, ...engine.versions])].map((v) => <option key={v}>{v}</option>)}</Select>}</Field>;
        }}</ConfigForm>
      )}
      {type === "inline" && (
        <ConfigForm s={s} title="Compose file" keys={["compose", "publish_ports"]}>{(c, set) => <>
          <Textarea aria-label="Compose file" rows={16} value={c.compose ?? ""} onChange={(e) => set({ compose: e.target.value })} />
          <Toggle label="Publish ports from the file" hint="Needed only for traffic that is not web traffic, such as Git over SSH." checked={c.publish_ports} onChange={(publish_ports) => set({ publish_ports })} />
        </>}</ConfigForm>
      )}
      {s.kind === "app" && (type === "git" || type === "upload") && <ConfigForm s={s} title="Build" keys={["builder", "dockerfile", "build_command", "start_command"]}>{(c, set) => <BuildFields c={c} set={set} />}</ConfigForm>}
      {s.kind === "app" && <ConfigForm s={s} title="Runtime" keys={["http", "port", "health_path", "health_timeout", "release_command", "replicas", "strategy", "memory_mb", "cpus", ...(type === "image" ? ["start_command" as const] : [])]}>{(c, set) => <>
        {type === "image" && <Field label="Command" hint="Replaces the image's own command">{(id) => <Input id={id} className="font-mono" value={c.start_command ?? ""} onChange={(e) => set({ start_command: e.target.value || null })} />}</Field>}
        <RuntimeFields c={c} set={set} />
      </>}</ConfigForm>}
      {s.kind === "database" && <ConfigForm s={s} title="Limits" keys={["memory_mb", "cpus"]}>{(c, set) => <LimitFields c={c} set={set} />}</ConfigForm>}
      {s.kind !== "compose" && (
        <ConfigForm s={s} title="Public port" description="Opens a port on the server for direct connections. Anyone on the internet can reach it, so keep it closed unless you need it." keys={["public_port"]}>{(c, set) => (
          <Field label="Port">{(id) => <Input id={id} type="number" min={1} max={65535} placeholder="Closed" value={c.public_port ?? ""} onChange={(e) => set({ public_port: e.target.value ? Number(e.target.value) : null })} />}</Field>
        )}</ConfigForm>
      )}
      <Volumes s={s} />
      <div className="flex flex-wrap items-center justify-between gap-4 pane p-5 sm:p-6">
        <div><h2 className="text-lg font-semibold">Delete service</h2><p className="text-muted">Removes its containers, data and local backups.</p></div>
        <Confirm title={`Delete ${s.name}?`} type={s.name} action="Delete service" onConfirm={() => remove.mutate()} trigger={<Button variant="danger">Delete service</Button>}>{s.volumes.length || s.kind !== "app" ? "All data stored by this service is deleted. " : ""}This cannot be undone.</Confirm>
      </div>
    </>
  );
}

function Volumes({ s }: { s: Service }) {
  const [path, setPath] = useState("");
  const add = useAction(() => api("POST", `/services/${s.id}/volumes`, { mount_path: path }), () => setPath(""));
  const remove = useAction((id: string) => api("DELETE", `/volumes/${id}`), "Volume deleted");
  if (s.kind !== "app") return null;
  return (
    <Form title="Volumes" description="Directories that keep their files between deployments. An application with a volume is stopped before its next version starts." action="Add volume" onSubmit={() => add.mutate()} busy={add.isPending} disabled={!path.trim()} footer="Applies with the next deployment.">
      {s.volumes.length > 0 && <List>{s.volumes.map((v) => (
        <li key={v.id} className="flex items-center justify-between gap-4 px-4 py-2"><code className="min-w-0 truncate data">{v.mount_path}</code>
          <Confirm title={`Delete the volume at ${v.mount_path}?`} type={v.mount_path} action="Delete volume" onConfirm={() => remove.mutate(v.id)} trigger={<IconButton label={`Delete volume ${v.mount_path}`} icon={Trash2} />}>All files in it are deleted. Stop the service first.</Confirm></li>
      ))}</List>}
      <Field label="Directory in the container">{(id) => <Input id={id} className="font-mono" placeholder="/data" value={path} onChange={(e) => setPath(e.target.value)} />}</Field>
    </Form>
  );
}
