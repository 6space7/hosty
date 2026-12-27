/** Who hears about failures, and how. */
import { useState, type FormEvent } from "react";
import { Bell } from "lucide-react";
import { api, useAction, useApi } from "../lib/api";
import { Badge, Button, Empty, Field, Input, List, Loading, Notice, Section, Select, Time, Toggle } from "../ui";
import { Remove } from "./settings";

interface Channel { id: string; kind: Kind; name: string; target: string; events: string[]; enabled: boolean; last_sent_at: number | null; last_error: string | null }
interface Data { events: { id: string; default: boolean; label: string }[]; channels: Channel[] }
const KINDS = { email: "Email", slack: "Slack", discord: "Discord", telegram: "Telegram", webhook: "Webhook" };
type Kind = keyof typeof KINDS;

export function Notifications() {
  const { data } = useApi<Data>("/notifications");
  if (!data) return <Loading />;
  return (
    <>
      <Section title="Channels" description="Hosty writes when something fails or stays down for two minutes, and again when it is back.">
        {data.channels.length === 0 ? <Empty icon={Bell} title="Nobody is told yet">Add a channel below to hear about failures without watching the dashboard.</Empty> : <List>{data.channels.map((c) => <ChannelRow key={c.id} c={c} events={data.events} />)}</List>}
      </Section>
      <NewChannel events={data.events} />
    </>
  );
}

function ChannelRow({ c, events }: { c: Channel; events: Data["events"] }) {
  const change = useAction((body: Partial<Channel>) => api("PATCH", `/notifications/${c.id}`, body));
  const test = useAction(() => api("POST", `/notifications/${c.id}/test`), "Test message sent");
  return (
    <li className="px-4 py-3">
      <div className="flex items-center justify-between gap-4 max-sm:flex-wrap">
        <div className="min-w-0">
          <p className="flex items-center gap-2 font-medium"><span className="truncate">{c.name}</span>{!c.enabled && <Badge>Paused</Badge>}</p>
          <p className="truncate text-sm text-muted">{c.target}{c.last_sent_at && <> · Last message <Time at={c.last_sent_at} /></>}</p>
        </div>
        <div className="flex shrink-0 items-center gap-2">
          <Button size="sm" busy={test.isPending} onClick={() => test.mutate()}>Send test</Button>
          <Remove path={`/notifications/${c.id}`} name={c.name}>Nothing is sent there anymore.</Remove>
        </div>
      </div>
      {c.last_error && <p role="status" className="mt-2 text-sm break-words text-bad">{c.last_error}</p>}
      <details className="mt-2">
        <summary className="w-fit text-sm text-muted select-none hover:text-ink">Events</summary>
        <div className="space-y-3 pt-3 pb-1">
          <Toggle label="Send messages" checked={c.enabled} onChange={(enabled) => change.mutate({ enabled })} />
          {events.map((e) => <Toggle key={e.id} label={e.label} checked={c.events.includes(e.id)} disabled={!c.enabled} onChange={(on) => change.mutate({ events: on ? [...c.events, e.id] : c.events.filter((x) => x !== e.id) })} />)}
        </div>
      </details>
    </li>
  );
}

const PORTS: Record<string, string> = { tls: "465", starttls: "587", none: "25" };

function NewChannel({ events }: { events: Data["events"] }) {
  const defaults = events.filter((e) => e.default).map((e) => e.id);
  const [kind, setKind] = useState<Kind>("email");
  const [wanted, setWanted] = useState(defaults);
  const [security, setSecurity] = useState("tls");
  const add = useAction((body: unknown) => api("POST", "/notifications", body), "Channel added. Send a test to check it.");
  const submit = (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    const form = e.currentTarget;
    const { name, port, ...config } = Object.fromEntries(new FormData(form)) as Record<string, string>;
    add.mutate({ kind, name, events: wanted, config: { ...config, ...(port && { port: Number(port) }) } }, { onSuccess: () => { form.reset(); setWanted(defaults); } });
  };
  return (
    <form onSubmit={submit} className="pane mb-6">
      <div className="space-y-5 p-5">
        <h2 className="text-lg font-semibold">Add a channel</h2>
        <div className="grid gap-5 sm:grid-cols-2">
          <Field label="Send to">{(id) => <Select id={id} value={kind} onChange={(e) => setKind(e.target.value as Kind)}>{Object.entries(KINDS).map(([k, l]) => <option key={k} value={k}>{l}</option>)}</Select>}</Field>
          <Field label="Name">{(id) => <Input id={id} name="name" placeholder={KINDS[kind]} />}</Field>
        </div>
        <div key={kind} className="enter space-y-5">
          {kind === "email" && <>
            <Field label="Recipients" hint="Separate several with commas">{(id) => <Input id={id} name="to" required placeholder="you@example.com" />}</Field>
            <div className="grid gap-5 sm:grid-cols-2">
              <Field label="Mail server">{(id) => <Input id={id} name="host" required placeholder="smtp.example.com" />}</Field>
              <Field label="Sender">{(id) => <Input id={id} name="from" required placeholder="Hosty <hosty@example.com>" />}</Field>
              <Field label="Encryption">{(id) => <Select id={id} name="security" value={security} onChange={(e) => setSecurity(e.target.value)}><option value="tls">TLS</option><option value="starttls">STARTTLS</option><option value="none">None</option></Select>}</Field>
              <Field label="Port">{(id) => <Input key={security} id={id} name="port" type="number" min={1} max={65535} required defaultValue={PORTS[security]} />}</Field>
              <Field label="User name">{(id) => <Input id={id} name="username" />}</Field>
              <Field label="Mail password">{(id) => <Input id={id} name="password" type="password" autoComplete="off" />}</Field>
            </div>
            {security === "none" && <Notice tone="warn">The password and messages travel unprotected. Use this only for a mail server on the same machine or network.</Notice>}
          </>}
          {kind === "slack" && <Field label="Webhook address" hint={<>Create an <a className="text-accent underline" target="_blank" rel="noreferrer" href="https://api.slack.com/messaging/webhooks">incoming webhook</a>. Mattermost works too.</>}>{(id) => <Input id={id} name="url" type="url" required placeholder="https://hooks.slack.com/services/…" />}</Field>}
          {kind === "discord" && <Field label="Webhook address" hint="In Discord: channel settings, Integrations, Webhooks">{(id) => <Input id={id} name="url" type="url" required placeholder="https://discord.com/api/webhooks/…" />}</Field>}
          {kind === "telegram" && <div className="grid gap-5 sm:grid-cols-2">
            <Field label="Bot token" hint="From @BotFather">{(id) => <Input id={id} name="token" type="password" required />}</Field>
            <Field label="Chat" hint="A chat number, or @name of a channel the bot is in">{(id) => <Input id={id} name="chat" required placeholder="123456789" />}</Field>
          </div>}
          {kind === "webhook" && <div className="grid gap-5 sm:grid-cols-2">
            <Field label="Address" hint="Receives a JSON message">{(id) => <Input id={id} name="url" type="url" required placeholder="https://example.com/hosty" />}</Field>
            <Field label="Secret" hint="Optional. Signs each message in X-Hosty-Signature-256">{(id) => <Input id={id} name="secret" type="password" />}</Field>
          </div>}
        </div>
        <fieldset className="space-y-3"><legend className="mb-3 font-medium">Tell me when</legend>{events.map((e) => <Toggle key={e.id} label={e.label} checked={wanted.includes(e.id)} onChange={(on) => setWanted(on ? [...wanted, e.id] : wanted.filter((x) => x !== e.id))} />)}</fieldset>
      </div>
      <div className="flex justify-end border-t px-5 py-3.5"><Button type="submit" variant="primary" busy={add.isPending}>Add channel</Button></div>
    </form>
  );
}
