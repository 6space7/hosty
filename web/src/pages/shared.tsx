// Lists that appear on several pages.
import { ArrowUpRight, Rocket } from "lucide-react";
import { Link } from "react-router";
import type { Activity, Deployment } from "../lib/api";
import { cx, duration, useNow } from "../lib/format";
import { Badge, buttonClass, Dot, Empty, List, Status, Time } from "../ui";

export const triggerLabel: Record<string, string> = {
  manual: "Manual deployment", push: "Push", pull_request: "Pull request", rollback: "Rollback", redeploy: "Redeployment", upload: "Upload",
};
export const Elapsed = ({ d }: { d: Deployment }) => {
  const now = useNow(1000);
  return d.started_at ? <span className="tnum">{duration((d.finished_at ?? now) - d.started_at)}</span> : null;
};

export const releaseState = (d: Deployment) => (d.active ? "live" : d.status === "ready" ? "replaced" : d.status);
const Sha = ({ d }: { d: Deployment }) => (d.commit_sha ? <span className="data">{d.commit_sha.slice(0, 7)}</span> : null);

export function DeploymentList({ items, showService, plain }: { items: Deployment[] | undefined; showService?: boolean; plain?: boolean }) {
  if (items?.length === 0) return <Empty icon={Rocket} title="No deployments yet">Every release appears here with its log.</Empty>;
  const rows = items?.map((d) => (
    <li key={d.id} className={cx("relative grid grid-cols-[minmax(0,1fr)_auto] items-center gap-x-5 gap-y-1 py-2.5 transition-colors duration-200 hover:bg-hover sm:grid-cols-[minmax(0,1fr)_6.5rem_4.5rem_6rem]", plain ? "rounded-lg px-1.5" : "px-4.5")}>
      <div className="min-w-0">
        <Link to={`/d/${d.id}`} className="block truncate after:absolute after:inset-0">{d.commit_message || triggerLabel[d.trigger] || d.trigger}</Link>
        <div className="flex min-w-0 items-center gap-x-3 text-sm text-muted">
          {showService && <span className="max-w-40 shrink-0 truncate pr-0.5">{d.service_name}</span>}
          {!plain && d.commit_message && <span className="whitespace-nowrap max-sm:hidden">{triggerLabel[d.trigger] ?? d.trigger}</span>}
          {!plain && d.branch && <span className="data max-w-40 truncate max-sm:hidden">{d.branch}</span>}
          <Sha d={d} />
          {d.preview_number !== null && <Badge>Preview #{d.preview_number}</Badge>}
          {d.error && <span className="min-w-0 truncate max-sm:hidden">{d.error}</span>}
        </div>
      </div>
      <Status state={releaseState(d)} />
      <span className="text-right text-sm text-muted max-sm:hidden"><Elapsed d={d} /></span>
      <span className="text-right text-sm text-muted max-sm:hidden"><Time at={d.created_at} /></span>
    </li>
  ));
  return plain ? <ul className="-mx-1.5">{rows}</ul> : <List>{rows}</List>;
}

/** Ledger's column: every release in turn, and what to do about the one that failed. */
export function Releases({ items }: { items: Deployment[] }) {
  const newest = new Set<string>();
  return (
    <section>
      <h2 className="mb-1 text-[1.1875rem] font-semibold tracking-[-0.02em]">Releases</h2>
      <ul className="divide-y">
        {items.map((d) => {
          const current = !newest.has(d.service_id);
          newest.add(d.service_id);
          return (
            <li key={d.id} className="py-4">
              <div className="flex items-baseline justify-between gap-4"><Link to={`/d/${d.id}`} className="min-w-0 truncate text-lg font-medium hover:underline">{d.commit_message || triggerLabel[d.trigger] || d.trigger}</Link><span className="text-sm text-muted"><Time at={d.created_at} /></span></div>
              <div className="mt-1 flex items-center gap-3 text-sm text-muted"><Status state={releaseState(d)} /><span className="truncate">{d.service_name}</span><Sha d={d} /></div>
              {current && d.status === "failed" && <Failure d={d} className="mt-3" />}
            </li>
          );
        })}
      </ul>
    </section>
  );
}

export const Failure = ({ d, className }: { d: Deployment; className?: string }) => (
  <div className={className}>
    <p className="pane data mb-3 !rounded-lg px-3.5 py-3 leading-relaxed break-words whitespace-pre-wrap">{d.error}</p>
    <div className="flex gap-2"><Link to={`/d/${d.id}`} className={buttonClass("primary", "sm")}>Open log</Link><Link to={`/s/${d.service_id}/variables`} className={buttonClass("secondary", "sm")}>Variables</Link></div>
  </div>
);

const lineOf = (a: Activity) => ({ to: a.service_id ? `/s/${a.service_id}` : a.project_id ? `/p/${a.project_id}` : null, failed: /failed|crashed/.test(a.action) });

export function ActivityList({ items, showProject }: { items: Activity[] | undefined; showProject?: boolean }) {
  return (
    <List>
      {items?.length === 0 && <li className="px-4 py-6 text-center text-muted">Nothing has happened yet.</li>}
      {items?.map((a) => {
        const { to, failed } = lineOf(a);
        return (
          <li key={a.id} className="flex items-baseline justify-between gap-4 px-4.5 py-3">
            <span className="min-w-0">
              {to ? <Link to={to} className={cx("hover:underline", failed && "text-bad")}>{a.message}</Link> : <span className={cx(failed && "text-bad")}>{a.message}</span>}
              <span className="text-muted"> by {a.actor}{showProject && a.project_name && <> in {a.project_name}</>}</span>
            </span>
            <span className="text-sm text-muted"><Time at={a.created_at} /></span>
          </li>
        );
      })}
    </List>
  );
}

/** The same events, narrow enough for the inspector. */
export function Timeline({ items }: { items: Activity[] | undefined }) {
  return (
    <div className="-my-1.5">
      {items?.length === 0 && <p className="py-2 text-muted">Nothing has happened yet.</p>}
      <ul>
        {items?.map((a) => {
          const { to, failed } = lineOf(a);
          return (
            <li key={a.id} className="flex items-baseline gap-3 py-1.5">
              <Dot state={failed ? "failed" : /deployed|recovered|restored|ready/.test(a.message + a.action) ? "ready" : "idle"} className="relative -top-px" />
              <span className="min-w-0 flex-1 break-words">{to ? <Link to={to} className={cx("hover:underline", failed && "text-bad")}>{a.message}</Link> : a.message}<span className="block text-sm text-muted">{a.actor} · <Time at={a.created_at} /></span></span>
            </li>
          );
        })}
      </ul>
    </div>
  );
}

export const Visit = ({ url, className }: { url: string; className?: string }) => (
  <a href={url} target="_blank" rel="noreferrer" className={cx("inline-flex max-w-full min-w-0 items-center gap-1 hover:underline", className)}>
    <span className="truncate">{url.replace(/^https?:\/\//, "")}</span><ArrowUpRight size={13} className="shrink-0 text-faint" />
  </a>
);
