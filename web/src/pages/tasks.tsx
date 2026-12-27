/** Commands that run inside a service on a schedule. */
import { useState } from "react";
import { CalendarClock, Pencil, Play, Trash2 } from "lucide-react";
import { useOutletContext } from "react-router";
import { api, useAction, useApi, useCan, type Service, type Task, type TaskRun } from "../lib/api";
import { cx } from "../lib/format";
import { Badge, Button, Confirm, Dialog, Empty, Field, IconButton, Input, List, Loading, Section, Select, Status, Textarea, Time, Toggle } from "../ui";

export const SCHEDULES: Record<string, string> = { "* * * * *": "Every minute", "*/5 * * * *": "Every 5 minutes", "*/15 * * * *": "Every 15 minutes", "0 * * * *": "Every hour", "0 */6 * * *": "Every 6 hours", "0 3 * * *": "Every day at 03:00 UTC", "0 3 * * 1": "Every Monday at 03:00 UTC", "0 3 1 * *": "The first of every month" };

const outcome = (r: TaskRun) => (r.status === "ready" ? "succeeded" : r.status);

export function Tasks() {
  const s = useOutletContext<Service>();
  const can = useCan();
  const tasks = useApi<Task[]>(`/services/${s.id}/tasks`).data;
  const [editing, setEditing] = useState<Task | "new" | null>(null);
  const [reading, setReading] = useState<Task | null>(null);
  if (!tasks) return <Loading />;
  const add = can.write && <Button variant="primary" onClick={() => setEditing("new")}>Schedule a command</Button>;
  return (
    <Section title="Scheduled commands" description="Run inside this service's container, with its variables." actions={tasks.length > 0 && add}>
      {tasks.length === 0 ? <Empty icon={CalendarClock} title="Nothing is scheduled" action={add}>Clean up old records, send a report or warm a cache, without a cron job on the server.</Empty> : (
        <List>{tasks.map((t) => <TaskRow key={t.id} t={t} edit={() => setEditing(t)} read={() => setReading(t)} />)}</List>
      )}
      <Dialog title={editing === "new" ? "Schedule a command" : "Change scheduled command"} open={!!editing} onOpenChange={(o) => !o && setEditing(null)} wide>
        {editing && <TaskForm s={s} initial={editing === "new" ? null : editing} done={() => setEditing(null)} />}
      </Dialog>
      <Dialog title={reading?.name ?? ""} open={!!reading} onOpenChange={(o) => !o && setReading(null)} wide>{reading && <Runs id={reading.id} />}</Dialog>
    </Section>
  );
}

function TaskRow({ t, edit, read }: { t: Task; edit: () => void; read: () => void }) {
  const can = useCan();
  const run = useAction(() => api("POST", `/tasks/${t.id}/run`), "Started");
  const remove = useAction(() => api("DELETE", `/tasks/${t.id}`), `${t.name} deleted`);
  const last = t.last_run;
  return (
    <li className="flex flex-wrap items-center gap-x-5 gap-y-2 px-4 py-3">
      <div className="min-w-0 flex-1 basis-60">
        <p className="flex items-center gap-2 font-medium"><span className="truncate">{t.name}</span>{!t.enabled && <Badge>Paused</Badge>}</p>
        <p className="truncate font-mono text-sm text-muted" title={t.command}>{t.command}</p>
        <p className="text-sm text-muted">{SCHEDULES[t.cron] ?? <span className="font-mono">{t.cron}</span>}{t.next_run_at && <> · Next <time dateTime={new Date(t.next_run_at).toISOString()}>{new Date(t.next_run_at).toLocaleString([], { dateStyle: "medium", timeStyle: "short" })}</time></>}</p>
      </div>
      {last ? <button className="flex items-center gap-2 text-sm hover:underline" onClick={read}><Status state={outcome(last)} /><Time at={last.created_at} /></button> : <span className="text-sm text-muted">Never ran</span>}
      {can.write && <span className="flex items-center gap-1">
        <IconButton label={`Run ${t.name} now`} icon={Play} disabled={run.isPending || last?.status === "running"} onClick={() => run.mutate()} />
        <IconButton label={`Edit ${t.name}`} icon={Pencil} onClick={edit} />
        <Confirm title={`Delete ${t.name}?`} action="Delete" onConfirm={() => remove.mutate()} trigger={<IconButton label={`Delete ${t.name}`} icon={Trash2} />}>Its past runs and their output are deleted too.</Confirm>
      </span>}
    </li>
  );
}

function TaskForm({ s, initial, done }: { s: Service; initial: Task | null; done: () => void }) {
  const [v, setV] = useState({ name: initial?.name ?? "", command: initial?.command ?? "", cron: initial?.cron ?? "0 3 * * *", container: initial?.container ?? "", timeout: initial?.timeout ?? 3600, enabled: !!(initial?.enabled ?? 1) });
  const [custom, setCustom] = useState(!SCHEDULES[v.cron]);
  const set = (p: Partial<typeof v>) => setV({ ...v, ...p });
  const save = useAction(() => (initial ? api("PATCH", `/tasks/${initial.id}`, v) : api("POST", `/services/${s.id}/tasks`, v)), done);
  return (
    <form className="space-y-5" onSubmit={(e) => { e.preventDefault(); save.mutate(); }}>
      <Field label="Command" hint="Runs in a shell. Everything it prints is kept with the run.">{(id) => <Textarea id={id} rows={2} required placeholder="npm run cleanup" value={v.command} onChange={(e) => set({ command: e.target.value })} />}</Field>
      <div className="grid gap-5 sm:grid-cols-2">
        <Field label="Schedule">{(id) => <Select id={id} value={custom ? "custom" : v.cron} onChange={(e) => { setCustom(e.target.value === "custom"); if (e.target.value !== "custom") set({ cron: e.target.value }); }}>{Object.entries(SCHEDULES).map(([k, l]) => <option key={k} value={k}>{l}</option>)}<option value="custom">Custom</option></Select>}</Field>
        {custom && <Field label="Cron expression" hint="Minute, hour, day, month, weekday, in UTC">{(id) => <Input id={id} className="font-mono" required value={v.cron} onChange={(e) => set({ cron: e.target.value })} />}</Field>}
        <Field label="Name">{(id) => <Input id={id} placeholder="Same as the command" value={v.name} onChange={(e) => set({ name: e.target.value })} />}</Field>
        <Field label="Time limit in seconds">{(id) => <Input id={id} type="number" min={1} max={86400} required value={v.timeout} onChange={(e) => set({ timeout: Number(e.target.value) })} />}</Field>
        {s.kind === "compose" && <Field label="Container" hint="Name in the Compose file. Empty means the first.">{(id) => <Input id={id} className="font-mono" value={v.container} onChange={(e) => set({ container: e.target.value })} />}</Field>}
      </div>
      <Toggle label="Run on schedule" checked={v.enabled} onChange={(enabled) => set({ enabled })} />
      <div className="flex justify-end"><Button type="submit" variant="primary" busy={save.isPending}>{initial ? "Save" : "Schedule"}</Button></div>
    </form>
  );
}

function Runs({ id }: { id: string }) {
  const runs = useApi<TaskRun[]>(`/tasks/${id}/runs`).data;
  const [open, setOpen] = useState<string | null>(null);
  if (!runs) return <Loading />;
  const current = runs.find((r) => r.id === open) ?? runs[0];
  if (!current) return <p className="text-muted">It has not run yet.</p>;
  return (
    <div className="space-y-4">
      <pre tabIndex={0} aria-label="Output" className="max-h-80 overflow-auto rounded-lg bg-sunken p-4 font-mono text-sm break-words whitespace-pre-wrap">{current.output || <span className="text-muted">{current.status === "running" ? "Still running. The output appears when it is done." : "It printed nothing."}</span>}{current.error && <span className="block pt-2 text-bad">{current.error}</span>}</pre>
      <ul aria-label="Runs" className="max-h-52 divide-y overflow-y-auto">{runs.map((r) => (
        <li key={r.id}><button aria-pressed={r === current} onClick={() => setOpen(r.id)} className={cx("flex w-full items-center gap-4 rounded-md px-3 py-2 text-left hover:bg-hover", r === current && "bg-sunken")}>
          <Status state={outcome(r)} /><Time at={r.created_at} />
          <span className="ml-auto text-sm text-muted">{r.trigger === "manual" && "Started by hand"}{r.finished_at && ` · ${Math.max(1, Math.round((r.finished_at - r.created_at) / 1000))} s`}</span>
        </button></li>
      ))}</ul>
    </div>
  );
}
