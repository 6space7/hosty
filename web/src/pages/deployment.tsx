import { ArrowUpRight, Ban, RotateCcw, Undo2 } from "lucide-react";
import { useNavigate, useParams } from "react-router";
import { api, useAction, useApi, useCan, type Deployment } from "../lib/api";
import { duration } from "../lib/format";
import { Badge, Button, buttonClass, Confirm, Dot, Facet, Facts, Loading, Notice, Page, StatusBadge, Time } from "../ui";
import { clock, plain, LogView, useLogStream } from "../ui/logs";
import { Elapsed, triggerLabel } from "./shared";

export function DeploymentPage() {
  const { id } = useParams();
  const { data: d, error } = useApi<Deployment>(`/deployments/${id}`);
  const can = useCan();
  const go = useNavigate();
  const log = useLogStream<{ ts: number; stream: string; text: string }>(`/api/v1/deployments/${id}/logs/stream`, (l, key) => ({
    key, at: l.ts, ts: clock(new Date(l.ts)), text: plain(l.text), tone: l.stream === "step" || l.stream === "error" ? l.stream : undefined,
  }));
  const act = (name: string) => () => api<Deployment>("POST", `/deployments/${id}/${name}`);
  const cancel = useAction(act("cancel"), "Deployment canceled");
  const next = (r: Deployment) => go(`/d/${r.id}`);
  const redeploy = useAction(act("redeploy"), next);
  const rollback = useAction(act("rollback"), next);
  if (error) return <Page title="Deployment not found">{error.message}</Page>;
  if (!d) return <Loading />;
  const running = !d.finished_at;
  const steps = log.lines.filter((l) => l.tone === "step");
  return (
    <Page long up={[[`/s/${d.service_id}`, d.service_name], [`/s/${d.service_id}/deployments`, "Deployments"]]}
      title={d.commit_message || `${d.service_name} deployment`}
      badges={<><span aria-live="polite" className="flex"><StatusBadge state={d.status} /></span>{d.active && <Badge tone="ok">Live</Badge>}{d.preview_number !== null && <Badge>Preview #{d.preview_number}</Badge>}</>}
      aside={<>
        <Facet title="Details">
          <Facts items={[
            ["Type", triggerLabel[d.trigger] ?? d.trigger], !!d.created_by && ["Started by", d.created_by], ["Created", <Time key="t" at={d.created_at} />],
            ["Duration", d.started_at ? <Elapsed key="e" d={d} /> : "Waiting"], !!d.branch && ["Branch", d.branch], !!d.commit_sha && ["Commit", d.commit_sha.slice(0, 7)], !!d.commit_author && ["Author", d.commit_author],
          ]} />
        </Facet>
        {steps.length > 0 && <Facet title="Steps" count={steps.length}>
          <ol className="-my-1.5">{steps.map((l, i) => {
            const state = i < steps.length - 1 || d.status === "ready" ? "ready" : running ? "building" : d.status;
            const end = steps[i + 1]?.at ?? d.finished_at;
            return <li key={l.key} className="flex items-center gap-3 py-1.5"><Dot state={state} /><span className="min-w-0 flex-1 truncate">{l.text}</span>{end && l.at && <span className="tnum text-sm text-muted">{duration(end - l.at)}</span>}</li>;
          })}</ol>
        </Facet>}
      </>}
      actions={<>
        {can.write && running && <Button icon={Ban} busy={cancel.isPending} onClick={() => cancel.mutate()}>Cancel</Button>}
        {can.write && !running && <Button icon={RotateCcw} busy={redeploy.isPending} onClick={() => redeploy.mutate()}>Redeploy</Button>}
        {can.write && d.can_rollback && <Confirm danger={false} title="Return to this release?" action="Roll back" onConfirm={() => rollback.mutate()} trigger={<Button icon={Undo2}>Roll back</Button>}>{d.service_name} runs this exact image again, with the settings and variables it had then. Databases are not changed.</Confirm>}
        {d.active && d.url && <a href={d.url} target="_blank" rel="noreferrer" className={buttonClass("primary")}>Visit<ArrowUpRight size={15} /></a>}
      </>}>
      {d.error && <div className="mb-6" role="alert"><Notice tone="bad"><p className="font-medium break-words whitespace-pre-wrap">{d.error}</p><p className="mt-1 text-ink">Whatever was live before stays live.</p></Notice></div>}
      <LogView lines={log.lines} empty={running ? "Waiting for the first step…" : "No log was kept."} toolbar={<h2 className="text-lg font-semibold">Log</h2>} />
    </Page>
  );
}
