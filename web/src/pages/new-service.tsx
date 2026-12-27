import { useQuery } from "@tanstack/react-query";
import { ArrowLeft, Box, Database, FileCode2, GitBranch, Layers, Lock, Search, Terminal, type LucideIcon } from "lucide-react";
import { useDeferredValue, useEffect, useState, type ReactNode } from "react";
import { Link, useNavigate, useSearchParams } from "react-router";
import { ConnectGithub } from "./github";
import { api, useAction, useApi, useCan, type Config, type Detection, type Engine, type GitConnection, type Repo, type Server, type Service, type Source, type Template } from "../lib/api";
import { cx } from "../lib/format";
import { Button, buttonClass, cardClass, CopyButton, Empty, Field, Form, Input, List, Notice, Page, Select, Skeleton, Textarea, Toggle } from "../ui";
import { TemplateIcon } from "../ui/brand";
import { toast } from "../ui/toast";
import { BuildFields, defaults, LimitFields, RuntimeFields } from "./config";
import { useProject } from "./project";
import { PairEditor, type Pair } from "./variables";

type Kind = "git" | "image" | "database" | "template" | "compose" | "upload";
const KINDS: [Kind, LucideIcon, string, string][] = [
  ["git", GitBranch, "Git repository", "Builds your code and redeploys when you push"],
  ["database", Database, "Database", "PostgreSQL, MySQL, Redis and others, with backups"],
  ["template", Layers, "Template", "Ready-made services such as n8n or Ghost"],
  ["image", Box, "Container image", "Runs an image from any registry"],
  ["compose", FileCode2, "Compose file", "Runs a stack of containers together"],
  ["upload", Terminal, "Local directory", "Deploys from your computer with the CLI"],
];

interface NewBody { name?: string; kind?: string; server_id?: string; config?: Partial<Config>; variables?: Pair[]; volumes?: string[]; engine?: string; version?: string; template?: string }

function useCreate() {
  const project = useProject();
  const go = useNavigate();
  return useAction((b: NewBody) => api<Service>("POST", `/projects/${project.id}/services`, { ...b, variables: b.variables?.filter((v) => v.key.trim()) }), (s) => {
    if (s.warning) toast(s.warning, "bad");
    go(s.latest_deployment ? `/d/${s.latest_deployment.id}` : `/s/${s.id}`);
  });
}

/** Only worth asking once there is a choice. */
function ServerField({ value, onChange }: { value: string; onChange: (v: string) => void }) {
  const servers = useApi<Server[]>("/servers").data ?? [];
  if (servers.length < 2) return null;
  return (
    <Field label="Server" hint="Services reach each other privately only on the same server.">{(id) => (
      <Select id={id} value={value} onChange={(e) => onChange(e.target.value)}>
        {servers.map((s) => <option key={s.id} value={s.is_local ? "" : s.id} disabled={s.status !== "online"}>{s.name}{s.status !== "online" && ` (${s.status})`}</option>)}
      </Select>
    )}</Field>
  );
}

const Advanced = ({ children, label = "Advanced settings" }: { children: ReactNode; label?: string }) => (
  <details className="group border-t pt-4">
    <summary className="w-fit font-medium text-muted select-none hover:text-ink">{label}</summary>
    <div className="mt-5 space-y-5">{children}</div>
  </details>
);

export function NewService() {
  const [params, setParams] = useSearchParams();
  const project = useProject();
  const kind = (params.get("template") ? "template" : params.get("type")) as Kind | null;
  const current = KINDS.find(([k]) => k === kind);
  if (!current) {
    return (
      <Page title={project.services.length ? "Add a service" : `What should ${project.name} run?`}>
        <ul className="grid gap-4 sm:grid-cols-2 xl:grid-cols-3">
          {KINDS.map(([k, Icon, label, text]) => (
            <li key={k}>
              <Link to={`?type=${k}`} className="flex h-full items-start gap-4 pane p-5 float hover:bg-sunken">
                <Icon aria-hidden size={22} strokeWidth={1.5} className="mt-0.5 shrink-0" />
                <span><span className="block font-semibold">{label}</span><span className="text-muted">{text}</span></span>
              </Link>
            </li>
          ))}
        </ul>
      </Page>
    );
  }
  const Step = { git: FromGit, image: FromImage, database: FromEngine, template: FromTemplate, compose: FromCompose, upload: FromUpload }[current[0]];
  return (
    <Page title={current[2]} description={current[3]} actions={<Button variant="ghost" icon={ArrowLeft} onClick={() => setParams({})}>Other sources</Button>}>
      <div className="max-w-3xl"><Step /></div>
    </Page>
  );
}

// --- repository ---

function FromGit() {
  const [source, setSource] = useState<Extract<Source, { type: "git" }> | null>(null);
  return source ? <Review initial={source} back={() => setSource(null)} /> : <PickRepo onPick={setSource} />;
}

function PickRepo({ onPick }: { onPick: (s: Extract<Source, { type: "git" }>) => void }) {
  const can = useCan();
  const connections = useApi<GitConnection[]>("/git/connections").data;
  const [connection, setConnection] = useState("");
  const [query, setQuery] = useState("");
  const [url, setUrl] = useState("");
  const q = useDeferredValue(query);
  const active = connection || connections?.[0]?.id;
  const repos = useApi<Repo[]>(active ? `/git/connections/${active}/repositories?q=${encodeURIComponent(q)}` : null, { placeholderData: (p) => p, staleTime: 60_000 });
  return (
    <div className="space-y-8">
      {connections?.length === 0 && (
        <div className="pane p-5">
          <h2 className="font-medium">Deploy your own repositories</h2>
          <p className="mt-1 mb-4 text-muted">Connect GitHub to pick from your repositories, deploy on every push and preview pull requests.</p>
          <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
            {can.admin ? <><ConnectGithub /><Link to="/settings/git" className="text-muted hover:text-ink hover:underline">Use GitLab or a token</Link></> : <span className="text-muted">Ask an administrator to connect an account.</span>}
          </div>
        </div>
      )}
      {active && (
        <div>
          <div className="mb-3 flex gap-2 max-sm:flex-col">
            {connections!.length > 1 && <Select aria-label="Account" className="sm:w-56" value={active} onChange={(e) => setConnection(e.target.value)}>{connections!.map((c) => <option key={c.id} value={c.id}>{c.name}</option>)}</Select>}
            <div className="relative flex-1"><Search size={15} className="absolute top-2.5 left-3 text-faint" /><Input aria-label="Search repositories" placeholder="Search repositories" className="pl-9" autoFocus value={query} onChange={(e) => setQuery(e.target.value)} /></div>
          </div>
          {repos.error ? <Notice tone="bad">{repos.error.message}</Notice> : !repos.data ? <Skeleton className="h-56" /> : (
            <List className="max-h-96 overflow-y-auto">
              {repos.data.map((r) => (
                <li key={r.name}>
                  <button className="flex w-full items-center gap-2 px-4 py-2.5 text-left hover:bg-sunken focus-visible:-outline-offset-2" onClick={() => onPick({ type: "git", url: r.url, branch: r.branch, root: "", connection_id: active, repo: r.name })}>
                    <span className="truncate font-medium">{r.name}</span>{r.private && <Lock size={13} className="shrink-0 text-faint" aria-label="Private" />}
                    <span className="ml-auto text-sm text-muted">{r.branch}</span>
                  </button>
                </li>
              ))}
              {repos.data.length === 0 && <li className="px-4 py-6 text-center text-muted">No repository matches.</li>}
            </List>
          )}
        </div>
      )}
      <Form action="Continue" disabled={!url.trim()} onSubmit={() => onPick({ type: "git", url: url.trim(), branch: "", root: "", connection_id: null, repo: null })}>
        <Field label={active ? "Or use any public repository" : "Public repository"}>{(id) => <Input id={id} type="url" placeholder="https://github.com/owner/repository" value={url} onChange={(e) => setUrl(e.target.value)} />}</Field>
      </Form>
    </div>
  );
}

function Review({ initial, back }: { initial: Extract<Source, { type: "git" }>; back: () => void }) {
  const [source, setSource] = useState(initial);
  const [branch, setBranch] = useState(initial.branch);
  const [roots, setRoots] = useState<string[]>([]);
  const found = useQuery<Detection>({ queryKey: ["/git/detect", source], queryFn: () => api("POST", "/git/detect", { source }), staleTime: Infinity, retry: false });
  const [c, setC] = useState<Config>({ ...defaults, source, auto_deploy: !!initial.connection_id });
  const set = (patch: Partial<Config>) => setC((o) => ({ ...o, ...patch }));
  const [name, setName] = useState(initial.url.replace(/\/$/, "").replace(/\.git$/, "").split("/").pop() ?? "app");
  const [vars, setVars] = useState<Pair[]>([]);
  const [volume, setVolume] = useState("");
  const [server, setServer] = useState("");
  const create = useCreate();
  const d = found.data;
  useEffect(() => {
    if (!d) return;
    if (!source.root) setRoots(d.roots);
    if (!source.branch) setBranch(d.commit.branch);
    // Example files show which variables matter; the user decides the values.
    setVars((v) => (v.some((p) => p.key) ? v : d.env));
  }, [d, source]);
  const compose = d?.builder === "compose";
  const submit = () => create.mutate({
    name, server_id: server || undefined, kind: compose ? "compose" : "app", variables: vars, volumes: volume ? [volume] : [],
    config: { ...c, source: { ...source, branch: branch || d?.commit.branch || "" }, framework: d?.framework ?? null, compose_file: compose ? d.compose_file : null },
  });
  return (
    <Form onSubmit={submit} action="Deploy" busy={create.isPending} disabled={!d} footer={<button type="button" onClick={back} className="hover:text-ink hover:underline">Choose another repository</button>}>
      <div aria-live="polite">
        {found.isFetching ? <Notice tone="idle">Reading the repository…</Notice>
          : found.error ? <Notice tone="bad"><p className="break-words whitespace-pre-wrap">{found.error.message}</p><Button size="sm" className="mt-3 text-ink" onClick={() => found.refetch()}>Try again</Button></Notice>
          : d && (
            <div className="flex flex-wrap items-baseline justify-between gap-x-4">
              <p className="text-lg font-semibold">{d.builder === "unknown" ? "No framework recognized" : d.label}{d.builder !== "unknown" && <span className="ml-2 text-base font-normal text-muted">Builds with {{ dockerfile: "your Dockerfile", compose: "Docker Compose", railpack: "Railpack" }[d.builder]}</span>}</p>
              <p className="max-w-full truncate text-sm text-muted">{d.commit.message}</p>
              {d.builder === "unknown" && <p className="w-full text-muted">Choose the directory that holds the application, or set a start command below.</p>}
            </div>
          )}
      </div>
      <div className="grid gap-5 sm:grid-cols-3">
        <Field label="Name">{(id) => <Input id={id} required value={name} onChange={(e) => setName(e.target.value)} />}</Field>
        <Field label="Branch">{(id) => <Input id={id} placeholder="Default" value={branch} onChange={(e) => setBranch(e.target.value)} onBlur={() => branch !== (source.branch || d?.commit.branch) && setSource({ ...source, branch })} />}</Field>
        <Field label="Directory">{(id) => <><Input id={id} list={`${id}-roots`} placeholder="Repository root" defaultValue={source.root} onBlur={(e) => e.target.value.trim() !== source.root && setSource({ ...source, root: e.target.value.trim() })} /><datalist id={`${id}-roots`}>{roots.map((r) => <option key={r} value={r} />)}</datalist></>}</Field>
      </div>
      {roots.length > 0 && (
        <div className="flex flex-wrap items-center gap-1.5 text-sm"><span className="mr-1 text-muted">Applications found in</span>
          {roots.map((r) => <button key={r} type="button" aria-pressed={r === source.root} onClick={() => setSource({ ...source, root: r })} className={cx("rounded-lg border px-2 py-0.5 font-mono", r === source.root ? "border-accent bg-accent-soft" : "text-muted hover:border-line-strong")}>{r}</button>)}
        </div>
      )}
      <ServerField value={server} onChange={setServer} />
      <div className="space-y-2"><h2 className="font-medium">Variables</h2><PairEditor pairs={vars} onChange={setVars} /></div>
      {initial.connection_id && <>
        <Toggle label="Deploy on push" checked={c.auto_deploy} onChange={(auto_deploy) => set({ auto_deploy })} />
        {!compose && <Toggle label="Preview pull requests" hint="Each open pull request gets its own address." checked={c.previews} onChange={(previews) => set({ previews })} />}
      </>}
      {compose ? <p className="text-muted">After the first deployment, add a domain to choose which container receives web traffic.</p> : (
        <Advanced>
          <BuildFields c={c} set={set} />
          <RuntimeFields c={c} set={set} />
          <Field label="Persistent directory" hint="Files here survive deployments">{(id) => <Input id={id} className="font-mono" placeholder="/data" value={volume} onChange={(e) => setVolume(e.target.value)} />}</Field>
        </Advanced>
      )}
    </Form>
  );
}

// --- other sources ---

function FromImage() {
  const [image, setImage] = useState("");
  const [c, setC] = useState<Config>({ ...defaults, auto_deploy: false });
  const [vars, setVars] = useState<Pair[]>([]);
  const [volume, setVolume] = useState("");
  const [server, setServer] = useState("");
  const create = useCreate();
  const set = (patch: Partial<Config>) => setC({ ...c, ...patch });
  return (
    <Form action="Deploy" busy={create.isPending} disabled={!image.trim()} onSubmit={() => create.mutate({ server_id: server || undefined, variables: vars, volumes: volume ? [volume] : [], config: { ...c, source: { type: "image", image: image.trim() } } })}
      footer={<>Private image? <Link to="/settings/registries" className="text-ink hover:underline">Add its registry</Link></>}>
      <Field label="Image">{(id) => <Input id={id} autoFocus className="font-mono" placeholder="ghcr.io/owner/app:1.2" value={image} onChange={(e) => setImage(e.target.value)} />}</Field>
      <ServerField value={server} onChange={setServer} />
      <div className="space-y-2"><h2 className="font-medium">Variables</h2><PairEditor pairs={vars} onChange={setVars} /></div>
      <Field label="Persistent directory" hint="Files here survive deployments">{(id) => <Input id={id} className="font-mono" placeholder="/data" value={volume} onChange={(e) => setVolume(e.target.value)} />}</Field>
      <Advanced><RuntimeFields c={c} set={set} /></Advanced>
    </Form>
  );
}

function FromEngine() {
  const engines = useApi<Engine[]>("/engines").data;
  const [picked, pick] = useState<Engine | null>(null);
  const [name, setName] = useState("");
  const [version, setVersion] = useState("");
  const [server, setServer] = useState("");
  const [c, setC] = useState(defaults);
  const create = useCreate();
  if (!engines) return <Skeleton className="h-60" />;
  return (
    <Form action="Create database" busy={create.isPending} disabled={!picked} footer="Credentials are generated for you."
      onSubmit={() => create.mutate({ engine: picked!.id, version, name: name || undefined, server_id: server || undefined, config: { memory_mb: c.memory_mb, cpus: c.cpus, public_port: c.public_port } })}>
      <fieldset>
        <legend className="mb-2 font-medium">Engine</legend>
        <div className="grid gap-2 sm:grid-cols-2">
          {engines.map((e) => (
            <label key={e.id} className={cx("flex cursor-pointer gap-3 rounded-lg border p-3 has-focus-visible:outline-2 has-focus-visible:outline-accent", picked?.id === e.id ? "border-accent bg-accent-soft" : "hover:border-line-strong")}>
              <input type="radio" name="engine" className="mt-1 accent-(--chart)" checked={picked?.id === e.id} onChange={() => { pick(e); setVersion(e.versions[0]); }} />
              <span><span className="block font-medium">{e.name}</span><span className="text-sm text-muted">{e.description}</span></span>
            </label>
          ))}
        </div>
      </fieldset>
      {picked && <>
        <div className="grid gap-5 sm:grid-cols-2">
          <Field label="Name" hint="Also its hostname inside the project">{(id) => <Input id={id} placeholder={picked.id} value={name} onChange={(e) => setName(e.target.value)} />}</Field>
          <Field label="Version">{(id) => <Select id={id} value={version} onChange={(e) => setVersion(e.target.value)}>{picked.versions.map((v) => <option key={v}>{v}</option>)}</Select>}</Field>
        </div>
        <ServerField value={server} onChange={setServer} />
        <Advanced>
          <LimitFields c={c} set={(p) => setC({ ...c, ...p })} />
          <Field label="Public port" hint="Leave empty to keep the database reachable only from this project.">{(id) => <Input id={id} type="number" min={1} max={65535} placeholder="Private" value={c.public_port ?? ""} onChange={(e) => setC({ ...c, public_port: e.target.value ? Number(e.target.value) : null })} />}</Field>
        </Advanced>
      </>}
    </Form>
  );
}

function FromTemplate() {
  const list = useApi<Template[]>("/templates").data;
  const [params, setParams] = useSearchParams();
  const t = list?.find((x) => x.id === params.get("template"));
  if (!list) return <Skeleton className="h-60" />;
  return t ? <TemplateForm key={t.id} t={t} /> : <TemplateGrid list={list} action={(x) => <button className={buttonClass("secondary", "sm")} onClick={() => setParams({ template: x.id })}>Choose</button>} />;
}

export function TemplateGrid({ list, action }: { list: Template[]; action: (t: Template) => ReactNode }) {
  const [q, setQ] = useState("");
  const shown = list.filter((t) => `${t.name} ${t.description} ${t.category}`.toLowerCase().includes(q.toLowerCase()));
  return (
    <>
      <Input aria-label="Search templates" placeholder="Search templates" className="mb-4 max-w-sm" value={q} onChange={(e) => setQ(e.target.value)} />
      {shown.length === 0 ? <Empty icon={Layers} title="No template matches">You can also paste any Compose file.</Empty> : (
        <ul className="grid gap-4 [grid-template-columns:repeat(auto-fill,minmax(min(100%,18rem),1fr))]">
          {shown.map((t) => (
            <li key={t.id} className={cx(cardClass, "flex flex-col p-4")}>
              <div className="flex items-center gap-3"><TemplateIcon id={t.id} /><div className="min-w-0"><p className="truncate font-medium">{t.name}</p><p className="text-sm text-muted">{t.category}</p></div></div>
              <p className="mt-3 mb-4 flex-1 text-muted">{t.description}</p>
              <div className="flex">{action(t)}</div>
            </li>
          ))}
        </ul>
      )}
    </>
  );
}

function TemplateForm({ t }: { t: Template }) {
  const create = useCreate();
  const [name, setName] = useState(t.name);
  const [server, setServer] = useState("");
  const [vars, setVars] = useState<Record<string, string>>(() => Object.fromEntries(t.variables.filter((v) => !v.generate).map((v) => [v.key, v.default])));
  const secrets = t.variables.filter((v) => v.generate).length;
  return (
    <Form title={t.name} description={<>{t.description}. <a href={t.website} target="_blank" rel="noreferrer" className="text-accent underline">Website</a></>} action="Deploy" busy={create.isPending}
      footer={secrets > 0 && "Passwords are generated for you."}
      onSubmit={() => create.mutate({ template: t.id, name, server_id: server || undefined, variables: Object.entries(vars).map(([key, value]) => ({ key, value })) })}>
      <Field label="Name">{(id) => <Input id={id} value={name} onChange={(e) => setName(e.target.value)} />}</Field>
      <ServerField value={server} onChange={setServer} />
      {t.variables.filter((v) => !v.generate).map((v) => <Field key={v.key} label={v.description || v.key}>{(id) => <Input id={id} value={vars[v.key]} onChange={(e) => setVars({ ...vars, [v.key]: e.target.value })} />}</Field>)}
    </Form>
  );
}

function FromCompose() {
  const [compose, setCompose] = useState("");
  const [name, setName] = useState("");
  const [vars, setVars] = useState<Pair[]>([]);
  const [server, setServer] = useState("");
  const create = useCreate();
  return (
    <Form action="Deploy" busy={create.isPending} disabled={!compose.trim() || !name.trim()} footer="File in a repository? Choose Git repository instead."
      onSubmit={() => create.mutate({ kind: "compose", name, server_id: server || undefined, variables: vars, config: { source: { type: "inline" }, compose, auto_deploy: false, health_timeout: 300 } })}>
      <Field label="Name">{(id) => <Input id={id} autoFocus value={name} onChange={(e) => setName(e.target.value)} />}</Field>
      <Field label="Compose file" hint="Published ports are left out; add a domain after the first deployment to choose which container receives web traffic.">{(id) => <Textarea id={id} rows={14} placeholder={"services:\n  web:\n    image: nginx:alpine"} value={compose} onChange={(e) => setCompose(e.target.value)} />}</Field>
      <ServerField value={server} onChange={setServer} />
      <div className="space-y-2"><h2 className="font-medium">Variables</h2><PairEditor pairs={vars} onChange={setVars} /></div>
    </Form>
  );
}

export const Command = ({ children }: { children: string }) => (
  <div className="flex items-center gap-2 rounded-lg border bg-sunken py-1 pr-1 pl-3"><code tabIndex={0} className="min-w-0 flex-1 overflow-x-auto data whitespace-nowrap">{children}</code><CopyButton text={children} label="Copy command" /></div>
);

function FromUpload() {
  const project = useProject();
  return (
    <ol className="space-y-6">
      <li><p className="mb-2 font-medium">1. Sign in with an API token</p><Command>{`hosty login ${location.origin}`}</Command><p className="mt-1.5 text-muted">Create the token under <Link to="/settings/tokens" className="text-accent underline">Settings, API tokens</Link>.</p></li>
      <li><p className="mb-2 font-medium">2. Deploy from the application's directory</p><Command>{`hosty up --project ${project.slug}`}</Command><p className="mt-1.5 text-muted">Files listed in .gitignore are left out.</p></li>
    </ol>
  );
}
