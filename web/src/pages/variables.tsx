// Editing environment variables, for services and shared by a project.
import { Eye, EyeOff, KeyRound, Plus, Trash2 } from "lucide-react";
import { useState, type ClipboardEvent, type ReactNode } from "react";
import { api, useAction, useApi, useCan, type Variable } from "../lib/api";
import { Badge, Button, Confirm, CopyButton, Dialog, Empty, Field, IconButton, Input, List, Loading, Section, Select, Textarea, Time } from "../ui";

export interface Pair { key: string; value: string }

export function parseEnv(text: string): Pair[] {
  return text.split(/\r?\n/).flatMap((line) => {
    const m = /^\s*(?:export\s+)?([A-Za-z_]\w*)\s*=\s*(.*?)\s*$/.exec(line);
    if (!m) return [];
    const quoted = /^(["'])(.*)\1$/.exec(m[2]);
    return [{ key: m[1], value: quoted ? quoted[2] : m[2] }];
  });
}

/** Key and value inputs; pasting a .env file into a key fills in every row. */
export function PairEditor({ pairs, onChange }: { pairs: Pair[]; onChange: (p: Pair[]) => void }) {
  const rows = pairs.length ? pairs : [{ key: "", value: "" }];
  const set = (i: number, patch: Partial<Pair>) => onChange(rows.map((r, n) => (n === i ? { ...r, ...patch } : r)));
  const paste = (i: number) => (e: ClipboardEvent) => {
    const found = parseEnv(e.clipboardData.getData("text"));
    if (!found.length) return;
    e.preventDefault();
    onChange([...rows.slice(0, i).filter((r) => r.key), ...found, ...rows.slice(i + 1)]);
  };
  return (
    <div className="space-y-2">
      {rows.map((r, i) => (
        <div key={i} className="flex gap-2">
          <Input aria-label={`Name of variable ${i + 1}`} placeholder="KEY" className="flex-2 font-mono" value={r.key} onPaste={paste(i)} onChange={(e) => set(i, { key: e.target.value })} />
          <Input aria-label={`Value of variable ${i + 1}`} placeholder="Value" className="flex-3 font-mono" value={r.value} onChange={(e) => set(i, { value: e.target.value })} />
          <IconButton label={`Remove variable ${i + 1}`} icon={Trash2} className="mt-0.5" onClick={() => onChange(rows.filter((_, n) => n !== i))} />
        </div>
      ))}
      <div className="flex flex-wrap items-center gap-3">
        <Button size="sm" icon={Plus} onClick={() => onChange([...rows, { key: "", value: "" }])}>Add variable</Button>
        <span className="text-sm text-muted">Paste a .env file into a name to add everything at once.</span>
      </div>
    </div>
  );
}

const targets = { all: "All environments", production: "Production only", preview: "Previews only" };

function Editor({ path, initial, open, onClose }: { path: string; initial?: Variable; open: boolean; onClose: () => void }) {
  const [pairs, setPairs] = useState<Pair[]>(initial ? [{ key: initial.key, value: initial.value ?? "" }] : []);
  const [target, setTarget] = useState<string>(initial?.target ?? "all");
  const save = useAction(async () => {
    await api("PUT", path, { variables: pairs.filter((p) => p.key.trim()).map((p) => ({ key: p.key.trim(), value: p.value, target })) });
    if (initial && initial.target !== target) await api("DELETE", `${path}/${initial.key}?target=${initial.target}`);
  }, () => { onClose(); setPairs([]); });
  return (
    <Dialog wide open={open} onOpenChange={onClose} title={initial ? `Edit ${initial.key}` : "Add variables"} description="Values are encrypted on this server.">
      <form className="space-y-5" onSubmit={(e) => { e.preventDefault(); save.mutate(); }}>
        {initial
          ? <Field label="Value">{(id) => <Textarea id={id} rows={3} autoFocus value={pairs[0]?.value ?? ""} onChange={(e) => setPairs([{ key: initial.key, value: e.target.value }])} />}</Field>
          : <PairEditor pairs={pairs} onChange={setPairs} />}
        <Field label="Available in">{(id) => <Select id={id} value={target} onChange={(e) => setTarget(e.target.value)}>{Object.entries(targets).map(([k, v]) => <option key={k} value={k}>{v}</option>)}</Select>}</Field>
        <div className="flex justify-end gap-2"><Button onClick={onClose}>Cancel</Button><Button type="submit" variant="primary" busy={save.isPending} disabled={!pairs.some((p) => p.key.trim())}>Save</Button></div>
      </form>
    </Dialog>
  );
}

function Row({ v, path, onEdit }: { v: Variable; path: string; onEdit: () => void }) {
  const [shown, setShown] = useState(false);
  const can = useCan();
  const remove = useAction(() => api("DELETE", `${path}/${v.key}?target=${v.target}`), `${v.key} deleted`);
  return (
    <li className="flex flex-wrap items-center gap-x-4 gap-y-1 px-4 py-2.5">
      <div className="flex min-w-0 flex-1 basis-52 items-center gap-2">
        {can.write ? <button onClick={onEdit} className="truncate data font-medium hover:underline">{v.key}</button> : <span className="truncate data font-medium">{v.key}</span>}
        {v.target !== "all" && <Badge>{v.target === "production" ? "Production" : "Preview"}</Badge>}
      </div>
      <div className="flex min-w-0 flex-1 basis-64 items-center gap-1">
        <span className="min-w-0 flex-1 truncate data text-muted">{shown ? v.value || "(empty)" : "••••••••••"}</span>
        {v.value !== null && <><IconButton label={shown ? `Hide ${v.key}` : `Show ${v.key}`} icon={shown ? EyeOff : Eye} onClick={() => setShown(!shown)} /><CopyButton text={v.value} label={`Copy ${v.key}`} /></>}
        {can.write && <Confirm title={`Delete ${v.key}?`} action="Delete" onConfirm={() => remove.mutate()} trigger={<IconButton label={`Delete ${v.key}`} icon={Trash2} />}>Running containers keep it until the next deployment.</Confirm>}
      </div>
      <span className="w-20 text-right text-sm text-muted max-sm:hidden"><Time at={v.updated_at} /></span>
    </li>
  );
}

export function VariableList({ path, title, description, empty, actions }: { path: string; title: string; description: ReactNode; empty: string; actions?: ReactNode }) {
  const { data } = useApi<Variable[]>(path);
  const can = useCan();
  const [edit, setEdit] = useState<Variable | "new" | null>(null);
  if (!data) return <Loading />;
  const add = can.write && <Button variant={data.length ? "secondary" : "primary"} icon={Plus} onClick={() => setEdit("new")}>Add variables</Button>;
  return (
    <Section title={title} description={description} actions={data.length > 0 && <div className="flex gap-2">{actions}{add}</div>}>
      {data.length === 0 ? <Empty icon={KeyRound} title="No variables" action={add}>{empty}</Empty> : <List>{data.map((v) => <Row key={v.key + v.target} v={v} path={path} onEdit={() => setEdit(v)} />)}</List>}
      {edit && <Editor key={edit === "new" ? "new" : edit.key + edit.target} path={path} initial={edit === "new" ? undefined : edit} open onClose={() => setEdit(null)} />}
    </Section>
  );
}
