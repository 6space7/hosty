/** Teams decide who sees a project. */
import { useState } from "react";
import { UsersRound, X } from "lucide-react";
import { api, useAction, useApi, useMe, type Team, type User } from "../lib/api";
import { plural } from "../lib/format";
import { Button, Empty, Field, IconButton, Input, List, Loading, Section, Select } from "../ui";
import { NewItem, Remove } from "./settings";

export function Teams() {
  const teams = useApi<Team[]>("/teams").data;
  const users = useApi<User[]>("/users").data;
  if (!teams || !users) return <Loading />;
  return (
    <>
      <Section title="Teams" description="A project that belongs to a team is hidden from everyone else. Administrators always see everything.">
        {teams.length === 0 ? <Empty icon={UsersRound} title="No teams">Everyone sees every project. Create a team to change that for some of them.</Empty> : <List>{teams.map((t) => <TeamRow key={t.id} t={t} users={users} />)}</List>}
      </Section>
      <NewItem title="Create a team" action="Create team" path="/teams" done="Team created"><Field label="Name">{(id) => <Input id={id} name="name" required placeholder="Backend" />}</Field></NewItem>
    </>
  );
}

function TeamRow({ t, users }: { t: Team; users: User[] }) {
  const [user, setUser] = useState("");
  const set = useAction(({ id, role }: { id: string; role: string }) => api("PUT", `/teams/${t.id}/members/${id}`, { role }), () => setUser(""));
  const drop = useAction((id: string) => api("DELETE", `/teams/${t.id}/members/${id}`));
  const others = users.filter((u) => u.role !== "admin" && !t.members.some((m) => m.user_id === u.id));
  return (
    <li className="space-y-3 px-4 py-4">
      <div className="flex items-center justify-between gap-4">
        <div className="min-w-0"><p className="truncate font-medium">{t.name}</p><p className="text-sm text-muted">{plural(t.projects, "project")}, {plural(t.members.length, "member")}</p></div>
        <Remove path={`/teams/${t.id}`} name={t.name}>Only possible while no project belongs to it.</Remove>
      </div>
      {t.members.length > 0 && <ul aria-label={`Members of ${t.name}`} className="space-y-1.5">{t.members.map((m) => (
        <li key={m.user_id} className="flex items-center gap-2">
          <span className="min-w-0 flex-1 truncate">{m.name}<span className="ml-2 text-sm text-muted">{m.email}</span></span>
          <Select aria-label={`Role of ${m.name} in ${t.name}`} className="w-32" value={m.role} onChange={(e) => set.mutate({ id: m.user_id, role: e.target.value })}><option value="member">Member</option><option value="viewer">Viewer</option></Select>
          <IconButton label={`Remove ${m.name} from ${t.name}`} icon={X} onClick={() => drop.mutate(m.user_id)} />
        </li>
      ))}</ul>}
      {others.length > 0 && <div className="flex gap-2">
        <Select aria-label={`Add someone to ${t.name}`} className="max-w-72" value={user} onChange={(e) => setUser(e.target.value)}><option value="">Add someone…</option>{others.map((u) => <option key={u.id} value={u.id}>{u.name}</option>)}</Select>
        <Button disabled={!user} busy={set.isPending} onClick={() => set.mutate({ id: user, role: "member" })}>Add</Button>
      </div>}
    </li>
  );
}

/** Lets someone choose who sees a project. Nothing to choose without teams. */
export function TeamField({ value, onChange }: { value: string; onChange: (v: string) => void }) {
  const me = useMe().data;
  const admin = me?.role === "admin";
  const all = useApi<Team[]>(admin ? "/teams" : null).data;
  const teams = admin ? all : me?.teams?.filter((t) => t.role === "member");
  if (!teams?.length) return null;
  return <Field label="Visible to">{(id) => <Select id={id} value={value} onChange={(e) => onChange(e.target.value)}><option value="">Everyone</option>{teams.map((t) => <option key={t.id} value={t.id}>{t.name}</option>)}</Select>}</Field>;
}
