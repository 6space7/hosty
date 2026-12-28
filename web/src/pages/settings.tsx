import { Archive, Box, Check, GitBranch, KeyRound, Trash2 } from "lucide-react";
import { useState, type FormEvent, type ReactNode } from "react";
import { useParams } from "react-router";
import { Teams } from "./teams";
import { TwoFactor } from "./two-factor";
import { Notifications } from "./notifications";
import { Updates } from "./updates";
import { ConnectGithub, useGithubReturn } from "./github";
import { api, useAction, useApi, useCan, useMe, type Destination, type GitConnection, type GithubApp, type User } from "../lib/api";
import { cx } from "../lib/format";
import { buttonClass, Badge, Button, Confirm, Empty, Field, Form, IconButton, Input, List, Loading, Notice, Page, Section, Segments, Select, Tabs, Time } from "../ui";
import { setLook, STYLES, useLook, useMedia, type Mode, type Style } from "../lib/look";
import { Command } from "./new-service";

const TABS: [string, string, boolean, () => ReactNode][] = [
  ["general", "General", true, General], ["appearance", "Appearance", false, Appearance], ["account", "Account", false, Account], ["tokens", "API tokens", false, Tokens], ["git", "Git accounts", true, Git],
  ["users", "Users", true, Users], ["teams", "Teams", true, Teams], ["registries", "Registries", true, Registries], ["storage", "Backup storage", true, Storage], ["notifications", "Notifications", true, Notifications],
  ["updates", "Updates", true, Updates],
];

export function SettingsPage() {
  const can = useCan();
  const { tab } = useParams();
  const tabs = TABS.filter(([, , admin]) => !admin || can.admin);
  const [, , , View] = tabs.find(([id]) => id === (tab ?? tabs[0][0])) ?? tabs[0];
  return (
    <Page title="Settings">
      <Tabs items={tabs.map(([id, label], i) => ({ to: i === 0 ? "/settings" : `/settings/${id}`, label, end: true }))} />
      <div key={tab} className="enter max-w-3xl"><View /></div>
    </Page>
  );
}

function Appearance() {
  const { style, mode } = useLook();
  const system = useMedia("(prefers-color-scheme: dark)");
  const dark = mode === "dark" || (mode === "system" && system);
  return (
    <>
      <Section title="Theme" description="Each has its own layout as well as its own colours. Kept in this browser, so it does not change what others see.">
        <div role="radiogroup" aria-label="Theme" className="grid gap-4 sm:grid-cols-3">
          {STYLES.map(([id, name, text]) => (
            <label key={id} className={cx("pane relative flex cursor-pointer flex-col p-2.5 float has-focus-visible:outline-2 has-focus-visible:outline-accent", id === style ? "bg-sunken" : "hover:bg-hover")}>
              <input type="radio" name="style" checked={id === style} onChange={() => setLook({ style: id })} className="sr-only" />
              <Preview style={id} dark={dark} />
              <span className="flex items-center justify-between px-2 pt-3 font-semibold">{name}{id === style && <Check aria-hidden size={16} className="animate-tick" />}</span>
              <span className="px-2 pt-0.5 pb-2 text-sm text-muted">{text}</span>
            </label>
          ))}
        </div>
      </Section>
      <Section title="Light or dark"><Segments<Mode> label="Light or dark" value={mode} options={{ dark: "Dark", light: "Light", system: "Follow the system" }} onChange={(mode) => setLook({ mode })} /></Section>
    </>
  );
}

/** A small drawing of the project page. It carries the theme's own colours, whatever is active around it. */
function Preview({ style, dark }: { style: Style; dark: boolean }) {
  const bar = (w: string, c = "bg-muted/50") => <i className={cx("block h-1 shrink-0 rounded-full", c)} style={{ width: w }} />;
  const line = <svg viewBox="0 0 100 30" preserveAspectRatio="none" className="block h-full w-full"><path d="M0 22C10 20 14 24 22 18S34 6 42 14S58 24 68 17S86 8 100 15V30H0Z" fill="var(--chart)" opacity="0.22" /><path d="M0 22C10 20 14 24 22 18S34 6 42 14S58 24 68 17S86 8 100 15" fill="none" stroke="var(--chart)" strokeWidth="1.5" vectorEffect="non-scaling-stroke" /></svg>;
  const rows = [0, 1, 2].map((i) => <span key={i} className="flex items-center gap-1.5 py-1.5"><i className="size-1.5 shrink-0 rounded-sm bg-ink/70" />{bar(`${38 - i * 7}%`)}<i className="ml-auto size-1 rounded-full bg-ok" /></span>);
  return (
    <span aria-hidden data-style={style} className={cx("backdrop flex h-36 overflow-hidden rounded-[12px] border", dark && "dark")}>
      {style === "ledger" ? <>
        <span className="flex w-4 flex-col items-center gap-2 border-r pt-3">{[0, 1, 2, 3].map((i) => <i key={i} className={cx("size-1.5 rounded-[2px]", i ? "bg-muted/50" : "bg-ink")} />)}</span>
        <span className="flex flex-1 flex-col p-3"><i className="mb-3 block h-2.5 w-3/5 rounded-full bg-ink" /><span className="mb-2 grid h-5 grid-cols-3 gap-1.5">{[0, 1, 2].map((i) => <span key={i} className="min-w-0">{line}</span>)}</span><span className="divide-y border-t">{rows}</span></span>
        <span className="w-1/4 space-y-2.5 border-l p-2 pt-3">{bar("80%", "bg-ink/70")}{bar("60%")}{bar("75%", "bg-ink/70")}{bar("50%")}</span>
      </> : style === "focus" ? <>
        <span className="flex w-[28%] flex-col gap-1 border-r p-1.5 pt-3">{[0, 1, 2, 3].map((i) => <span key={i} className={cx("flex items-center gap-1.5 rounded-[4px] p-1.5", !i && "bg-sunken")}><i className="size-1.5 shrink-0 rounded-sm bg-ink/70" />{bar("60%")}</span>)}</span>
        <span className="flex flex-1 flex-col"><span className="px-3 pt-3"><i className="mb-2 block h-2 w-1/2 rounded-full bg-ink" />{bar("70%")}</span><span className="mt-2 h-12">{line}</span><span className="flex-1 space-y-1.5 border-t bg-(--band) p-3 pt-2">{bar("80%")}{bar("65%")}{bar("72%")}</span></span>
      </> : <>
        <span className="flex w-[22%] flex-col gap-2.5 border-r p-2 pt-3">{bar("70%", "bg-ink")}{bar("80%")}{bar("60%")}{bar("70%")}{bar("50%")}</span>
        <span className="flex flex-1 flex-col gap-1.5 p-2"><span className="h-11 overflow-hidden rounded-[6px] bg-surface pt-2">{line}</span><span className="flex-1 rounded-[6px] bg-surface px-1.5">{rows}</span></span>
        <span className="w-1/4 space-y-2 border-l [background:var(--aside)] p-2 pt-3">{bar("80%", "bg-ink/70")}<i className="block h-6 rounded-[4px] bg-surface" />{bar("60%")}{bar("75%")}</span>
      </>}
    </span>
  );
}

/** Submits named inputs and clears them once the server accepts. */
function useNewItem(path: string, done: string) {
  const add = useAction((body: Record<string, unknown>) => api("POST", path, body), done);
  const submit = (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    const form = e.currentTarget;
    add.mutate(Object.fromEntries(new FormData(form)), { onSuccess: () => form.reset() });
  };
  return { submit, busy: add.isPending };
}
export function NewItem({ title, description, action, path, done, children }: { title: string; description?: ReactNode; action: string; path: string; done: string; children: ReactNode }) {
  const { submit, busy } = useNewItem(path, done);
  return (
    <form onSubmit={submit} className="pane mb-6">
      <div className="space-y-5 p-5"><div><h2 className="text-lg font-semibold">{title}</h2>{description && <p className="mt-0.5 text-muted">{description}</p>}</div>{children}</div>
      <div className="flex justify-end border-t px-5 py-3.5"><Button type="submit" variant="primary" busy={busy}>{action}</Button></div>
    </form>
  );
}
export function Remove({ path, name, children }: { path: string; name: string; children: ReactNode }) {
  const remove = useAction(() => api("DELETE", path), `${name} removed`);
  return <Confirm title={`Remove ${name}?`} action="Remove" onConfirm={() => remove.mutate()} trigger={<IconButton label={`Remove ${name}`} icon={Trash2} />}>{children}</Confirm>;
}
export const Row = ({ title, text, children }: { title: ReactNode; text: ReactNode; children?: ReactNode }) => (
  <li className="flex items-center justify-between gap-4 px-4 py-3"><div className="min-w-0"><p className="truncate font-medium">{title}</p><p className="truncate text-sm text-muted">{text}</p></div><div className="flex shrink-0 items-center gap-2">{children}</div></li>
);

interface Instance { dashboard_domain: string; base_domain: string; acme_email: string; version: string; dashboard_url: string }

function General() {
  const { data } = useApi<Instance>("/settings");
  return data ? <GeneralForm initial={data} /> : <Loading />;
}
function GeneralForm({ initial }: { initial: Instance }) {
  const [v, setV] = useState(initial);
  const save = useAction(() => api("PATCH", "/settings", { dashboard_domain: v.dashboard_domain, base_domain: v.base_domain, acme_email: v.acme_email }), "Settings saved");
  const field = (key: "dashboard_domain" | "base_domain" | "acme_email", label: string, placeholder: string, hint: string) => (
    <Field label={label} hint={hint}>{(id) => <Input id={id} placeholder={placeholder} value={v[key]} onChange={(e) => setV({ ...v, [key]: e.target.value })} />}</Field>
  );
  return (
    <>
      <Form title="Domains" onSubmit={() => save.mutate()} busy={save.isPending} footer={`Hosty ${initial.version}`}>
        {field("dashboard_domain", "Dashboard domain", "hosty.example.com", "Point it at this server to open the dashboard over HTTPS. Webhooks use it too.")}
        {field("base_domain", "Application domain", "apps.example.com", "New applications get an address under this domain. Create a wildcard record for *.apps.example.com first.")}
        {field("acme_email", "Certificate email", "ops@example.com", "Let's Encrypt writes to it about problems with certificates.")}
      </Form>
      {!initial.dashboard_domain && location.protocol === "http:" && <Notice tone="warn">The dashboard is open over plain HTTP. Set a dashboard domain so passwords and tokens travel encrypted.</Notice>}
    </>
  );
}

function Account() {
  const me = useMe().data!;
  const [name, setName] = useState(me.name);
  const save = useAction(() => api("PATCH", "/me", { name }), "Name saved");
  const [p, setP] = useState({ current_password: "", new_password: "" });
  const password = useAction(() => api("PATCH", "/me", p).then(() => setP({ current_password: "", new_password: "" })), "Password changed. Other sessions were signed out.");
  return (
    <>
      <Form title="Profile" onSubmit={() => save.mutate()} busy={save.isPending} disabled={!name.trim() || name === me.name} footer={me.email}><Field label="Name">{(id) => <Input id={id} autoComplete="name" value={name} onChange={(e) => setName(e.target.value)} />}</Field></Form>
      <Form title="Password" action="Change password" onSubmit={() => password.mutate()} busy={password.isPending}>
        <Field label="Current password">{(id) => <Input id={id} type="password" required autoComplete="current-password" value={p.current_password} onChange={(e) => setP({ ...p, current_password: e.target.value })} />}</Field>
        <Field label="New password" hint="At least 10 characters">{(id) => <Input id={id} type="password" required minLength={10} autoComplete="new-password" value={p.new_password} onChange={(e) => setP({ ...p, new_password: e.target.value })} />}</Field>
      </Form>
      <TwoFactor on={me.two_factor} />
    </>
  );
}

function Tokens() {
  const { data } = useApi<{ id: string; name: string; scope: string; created_at: number; last_used_at: number | null }[]>("/tokens");
  const [v, setV] = useState({ name: "", scope: "write" });
  const [created, setCreated] = useState("");
  const add = useAction(() => api<{ token: string }>("POST", "/tokens", v), (r) => { setCreated(r.token); setV({ ...v, name: "" }); });
  if (!data) return <Loading />;
  return (
    <>
      <Form title="Create a token" description="For the CLI, the REST API and AI assistants connected over MCP. A token can do what you can do." action="Create token" onSubmit={() => add.mutate()} busy={add.isPending} disabled={!v.name.trim()}>
        <div className="grid gap-5 sm:grid-cols-2">
          <Field label="Name">{(id) => <Input id={id} placeholder="Laptop" value={v.name} onChange={(e) => setV({ ...v, name: e.target.value })} />}</Field>
          <Field label="Access">{(id) => <Select id={id} value={v.scope} onChange={(e) => setV({ ...v, scope: e.target.value })}><option value="write">Read and write</option><option value="read">Read only</option></Select>}</Field>
        </div>
      </Form>
      {created && (
        <div className="mb-6 space-y-4 pane p-5" role="status">
          <div><h2 className="font-semibold">Copy your token now. It is not shown again.</h2></div>
          <Command>{created}</Command>
          <div><p className="mb-1.5 text-muted">Sign in with the CLI</p><Command>{`hosty login ${location.origin} --token ${created}`}</Command></div>
          <div><p className="mb-1.5 text-muted">Connect Claude Code</p><Command>{`claude mcp add --transport http hosty ${location.origin}/mcp --header "Authorization: Bearer ${created}"`}</Command></div>
        </div>
      )}
      <Section title="Tokens">{data.length === 0 ? <Empty icon={KeyRound} title="No tokens" /> : <List>{data.map((t) => (
        <Row key={t.id} title={t.name} text={t.last_used_at ? <>Used <Time at={t.last_used_at} /></> : "Never used"}><Badge>{t.scope === "read" ? "Read only" : "Read and write"}</Badge><Remove path={`/tokens/${t.id}`} name={t.name}>Whatever uses this token loses access at once.</Remove></Row>
      ))}</List>}</Section>
    </>
  );
}

function Git() {
  const { data } = useApi<GitConnection[]>("/git/connections");
  const apps = useApi<GithubApp[]>("/git/github-apps").data;
  const [provider, setProvider] = useState("gitlab");
  const returned = useGithubReturn();
  const forget = useAction((id: string) => api<{ settings_url: string }>("DELETE", `/git/github-apps/${id}`), "GitHub App removed");
  if (returned) return returned;
  if (!data || !apps) return <Loading />;
  const github = provider === "github";
  const waiting = apps.filter((a) => !data.some((c) => c.app_id === a.id));
  return (
    <>
      <Section title="Connected accounts">
        {data.length + waiting.length === 0 ? (
          <Empty icon={GitBranch} title="Connect GitHub in two clicks" action={<ConnectGithub />}>GitHub opens, you confirm, then choose which repositories Hosty may see. There is no token to create or renew.</Empty>
        ) : (
          <List>
            {data.map((c) => (
              <Row key={c.id} title={c.name} text={c.app_id ? `Through the app ${apps.find((a) => a.id === c.app_id)?.name ?? ""}` : c.base_url}>
                {c.manage_url && <a className={buttonClass("secondary", "sm")} href={c.manage_url}>Choose repositories</a>}
                <Remove path={`/git/connections/${c.id}`} name={c.name}>{c.app_id ? "The app is uninstalled from this account." : ""} Services that use it must be deleted or changed first.</Remove>
              </Row>
            ))}
            {waiting.map((a) => (
              <Row key={a.id} title={a.name} text="Created, but not installed on an account yet">
                <a className={buttonClass("primary", "sm")} href={a.install_url}>Install</a>
                <Button size="sm" variant="ghost" busy={forget.isPending} onClick={() => forget.mutate(a.id)}>Forget</Button>
              </Row>
            ))}
          </List>
        )}
        {apps.some((a) => !a.webhooks) && <Notice tone="warn">GitHub could not reach this dashboard when you connected it, so pushes do not deploy by themselves. Set a dashboard domain under General, then connect GitHub again.</Notice>}
      </Section>
      {data.length + waiting.length > 0 && <Section title="Connect GitHub" description="Add another account or an organization. Each gets its own private app."><ConnectGithub /></Section>}
      <NewItem title="GitLab, or an access token" description="For GitLab, or when you cannot create a GitHub App." action="Connect" path="/git/connections" done="Account connected">
        <div className="grid gap-5 sm:grid-cols-2">
          <Field label="Provider">{(id) => <Select id={id} name="provider" value={provider} onChange={(e) => setProvider(e.target.value)}><option value="gitlab">GitLab</option><option value="github">GitHub</option></Select>}</Field>
          <Field label="Server" hint="Only for self-hosted installations">{(id) => <Input id={id} name="base_url" placeholder={github ? "https://github.example.com" : "https://gitlab.com"} />}</Field>
        </div>
        <Field label="Access token" hint={github
          ? <>Create a <a className="text-accent underline" target="_blank" rel="noreferrer" href="https://github.com/settings/personal-access-tokens/new">fine-grained token</a> with read access to contents, and read and write access to webhooks, commit statuses and pull requests.</>
          : <>Create a <a className="text-accent underline" target="_blank" rel="noreferrer" href="https://gitlab.com/-/user_settings/personal_access_tokens">personal access token</a> with the api scope.</>}>{(id) => <Input id={id} name="token" type="password" required autoComplete="off" />}</Field>
      </NewItem>
    </>
  );
}

const roles = { admin: "Administrator", member: "Member", viewer: "Viewer" };

function Users() {
  const me = useMe().data!;
  const { data } = useApi<User[]>("/users");
  const reset = useAction((id: string) => api("PATCH", `/users/${id}`, { two_factor: false }), "Two-factor sign-in turned off");
  const change = useAction(({ id, role }: { id: string; role: string }) => api("PATCH", `/users/${id}`, { role }), "Role changed");
  if (!data) return <Loading />;
  return (
    <>
      <Section title="Users" description="Viewers can look but not see secrets. Members can deploy and change services. Administrators also manage servers, users and settings.">
        <List>{data.map((u) => (
          <Row key={u.id} title={<>{u.name}{u.id === me.id && <span className="font-normal text-muted"> (you)</span>}</>} text={u.email}>
            <Select aria-label={`Role of ${u.name}`} className="w-36" value={u.role} disabled={u.id === me.id} onChange={(e) => change.mutate({ id: u.id, role: e.target.value })}>{Object.entries(roles).map(([k, l]) => <option key={k} value={k}>{l}</option>)}</Select>
            {u.two_factor && u.id !== me.id && <Confirm title={`Turn off two-factor sign-in for ${u.name}?`} action="Turn off" onConfirm={() => reset.mutate(u.id)} trigger={<Button size="sm">Reset two-factor</Button>}>For someone who lost their phone. They can sign in with only their password until they set it up again.</Confirm>}
            {u.id !== me.id && <Remove path={`/users/${u.id}`} name={u.name}>Their sessions and API tokens stop working at once.</Remove>}
          </Row>
        ))}</List>
      </Section>
      <NewItem title="Add a user" description="Share the password with them; they can change it under Account. Members can start containers with full access to the server, so give that role only to people you trust with it." action="Add user" path="/users" done="User added">
        <div className="grid gap-5 sm:grid-cols-2">
          <Field label="Name">{(id) => <Input id={id} name="name" required />}</Field>
          <Field label="Email">{(id) => <Input id={id} name="email" type="email" required />}</Field>
          <Field label="Password" hint="At least 10 characters">{(id) => <Input id={id} name="password" type="password" minLength={10} required autoComplete="new-password" />}</Field>
          <Field label="Role">{(id) => <Select id={id} name="role" defaultValue="member">{Object.entries(roles).map(([k, l]) => <option key={k} value={k}>{l}</option>)}</Select>}</Field>
        </div>
      </NewItem>
    </>
  );
}

function Registries() {
  const { data } = useApi<{ id: string; host: string; username: string }[]>("/registries");
  if (!data) return <Loading />;
  return (
    <>
      <Section title="Private registries">{data.length === 0 ? <Empty icon={Box} title="No registries">Public images work without one.</Empty> : <List>{data.map((r) => <Row key={r.id} title={r.host} text={r.username}><Remove path={`/registries/${r.id}`} name={r.host}>Private images from it can no longer be pulled.</Remove></Row>)}</List>}</Section>
      <NewItem title="Add a registry" action="Add registry" path="/registries" done="Registry added">
        <Field label="Host">{(id) => <Input id={id} name="host" required placeholder="ghcr.io" />}</Field>
        <div className="grid gap-5 sm:grid-cols-2"><Field label="User name">{(id) => <Input id={id} name="username" required />}</Field><Field label="Password or token">{(id) => <Input id={id} name="password" type="password" required />}</Field></div>
      </NewItem>
    </>
  );
}

function Storage() {
  const { data } = useApi<Destination[]>("/backup-destinations");
  if (!data) return <Loading />;
  return (
    <>
      <Section title="Backup storage">{data.length === 0 ? <Empty icon={Archive} title="Backups stay on this server">Add S3-compatible storage so they survive losing it.</Empty> : <List>{data.map((d) => <Row key={d.id} title={d.name} text={`${d.endpoint}/${d.bucket}`}><Remove path={`/backup-destinations/${d.id}`} name={d.name}>Schedules that use it stop working.</Remove></Row>)}</List>}</Section>
      <NewItem title="Add storage" description="Amazon S3, Cloudflare R2, Backblaze B2, MinIO and others. Hosty writes a test file before saving." action="Add storage" path="/backup-destinations" done="Storage added">
        <div className="grid gap-5 sm:grid-cols-2">
          <Field label="Name">{(id) => <Input id={id} name="name" placeholder="Offsite" />}</Field>
          <Field label="Endpoint">{(id) => <Input id={id} name="endpoint" type="url" required placeholder="https://s3.eu-central-1.amazonaws.com" />}</Field>
          <Field label="Bucket">{(id) => <Input id={id} name="bucket" required />}</Field>
          <Field label="Region">{(id) => <Input id={id} name="region" placeholder="us-east-1" />}</Field>
          <Field label="Access key">{(id) => <Input id={id} name="access_key" required />}</Field>
          <Field label="Secret key">{(id) => <Input id={id} name="secret_key" type="password" required />}</Field>
          <Field label="Folder" hint="Optional">{(id) => <Input id={id} name="prefix" placeholder="hosty" />}</Field>
        </div>
      </NewItem>
    </>
  );
}
