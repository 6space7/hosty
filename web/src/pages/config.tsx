// Build and runtime options, shared by the review step of a new service and its settings.
import type { Config } from "../lib/api";
import { Field, Input, Select, Toggle } from "../ui";

export interface ConfigProps { c: Config; set: (patch: Partial<Config>) => void }
const text = (v: string) => v || null;
const num = (v: string) => (v === "" ? null : Number(v));
const mono = "font-mono";

export const defaults: Config = {
  source: { type: "inline" }, builder: "auto", dockerfile: null, framework: null, build_command: null, start_command: null, release_command: null,
  port: null, http: true, health_path: null, health_timeout: 90, replicas: 1, memory_mb: null, cpus: null, strategy: "auto", auto_deploy: true, previews: false,
  engine: null, public_port: null, compose: null, compose_file: null, template: null, publish_ports: false,
};

export function BuildFields({ c, set }: ConfigProps) {
  return (
    <>
      <div className="grid gap-5 sm:grid-cols-2">
        <Field label="Build with">{(id) => (
          <Select id={id} value={c.builder} onChange={(e) => set({ builder: e.target.value as Config["builder"] })}>
            <option value="auto">Automatic</option><option value="railpack">Railpack</option><option value="dockerfile">Dockerfile</option>
          </Select>
        )}</Field>
        {c.builder === "dockerfile" && <Field label="Dockerfile" hint="Relative to the root directory">{(id) => <Input id={id} className={mono} placeholder="Dockerfile" value={c.dockerfile ?? ""} onChange={(e) => set({ dockerfile: text(e.target.value) })} />}</Field>}
      </div>
      {c.builder !== "dockerfile" && (
        <div className="grid gap-5 sm:grid-cols-2">
          <Field label="Build command">{(id) => <Input id={id} className={mono} placeholder="Detected" value={c.build_command ?? ""} onChange={(e) => set({ build_command: text(e.target.value) })} />}</Field>
          <Field label="Start command">{(id) => <Input id={id} className={mono} placeholder="Detected" value={c.start_command ?? ""} onChange={(e) => set({ start_command: text(e.target.value) })} />}</Field>
        </div>
      )}
    </>
  );
}

export function RuntimeFields({ c, set }: ConfigProps) {
  return (
    <>
      <Toggle label="Receives web traffic" hint="Turn this off for workers and schedulers." checked={c.http} onChange={(http) => set({ http })} />
      {c.http && (
        <div className="grid gap-5 sm:grid-cols-3">
          <Field label="Port" hint="Also set as PORT">{(id) => <Input id={id} type="number" min={1} max={65535} placeholder="Detected" value={c.port ?? ""} onChange={(e) => set({ port: num(e.target.value) })} />}</Field>
          <Field label="Health check path" hint="Must answer below 400">{(id) => <Input id={id} className={mono} placeholder="Port only" value={c.health_path ?? ""} onChange={(e) => set({ health_path: text(e.target.value) })} />}</Field>
          <Field label="Start timeout" hint="Seconds">{(id) => <Input id={id} type="number" min={5} max={3600} value={c.health_timeout} onChange={(e) => set({ health_timeout: Number(e.target.value) })} />}</Field>
        </div>
      )}
      <Field label="Release command" hint="Runs once in the new image before traffic switches, for example database migrations. A failure stops the deployment.">{(id) => <Input id={id} className={mono} placeholder="npm run migrate" value={c.release_command ?? ""} onChange={(e) => set({ release_command: text(e.target.value) })} />}</Field>
      <div className="grid gap-5 sm:grid-cols-2">
        <Field label="Replicas">{(id) => <Input id={id} type="number" min={1} max={20} value={c.replicas} onChange={(e) => set({ replicas: Number(e.target.value) })} />}</Field>
        <Field label="Deployment strategy">{(id) => (
          <Select id={id} value={c.strategy} onChange={(e) => set({ strategy: e.target.value as Config["strategy"] })}>
            <option value="auto">Automatic</option><option value="rolling">Zero downtime</option><option value="recreate">Stop, then start</option>
          </Select>
        )}</Field>
      </div>
      <LimitFields c={c} set={set} />
    </>
  );
}

export function LimitFields({ c, set }: ConfigProps) {
  return (
    <div className="grid gap-5 sm:grid-cols-2">
      <Field label="Memory limit" hint="In MB">{(id) => <Input id={id} type="number" min={16} placeholder="Unlimited" value={c.memory_mb ?? ""} onChange={(e) => set({ memory_mb: num(e.target.value) })} />}</Field>
      <Field label="CPU limit" hint="In cores">{(id) => <Input id={id} type="number" min={0.05} step={0.05} placeholder="Unlimited" value={c.cpus ?? ""} onChange={(e) => set({ cpus: num(e.target.value) })} />}</Field>
    </div>
  );
}
