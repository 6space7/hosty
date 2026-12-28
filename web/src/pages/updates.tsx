import { ArrowUpRight, RefreshCw } from "lucide-react";
import { useEffect, useState } from "react";
import { api, refresh, useAction, useApi } from "../lib/api";
import { Badge, Button, Card, Confirm, Facts, Loading, Notice, Section, Time, Toggle } from "../ui";
import { Command } from "./new-service";

interface Release { version: string; tag: string; build: number; notes: string | null }
interface Update {
  version: string; build: number; channel: string; channels: string[]; automatic: boolean; available: boolean; latest: Release | null;
  checked_at: number | null; error: string | null; can_apply: boolean; busy: number; status: { state: string; message: string } | null;
}

const CHANNELS: Record<string, [name: string, text: string]> = {
  stable: ["Stable", "Tested releases. The right choice for a server you depend on."],
  beta: ["Beta", "Candidates for the next release, a little earlier and a little less tested."],
  edge: ["Edge", "Built from the newest code every time its tests pass. For trying things out."],
};
const INSTALL = "curl -fsSL https://raw.githubusercontent.com/Oddworks-Labs/hosty/main/install.sh | sudo sh";

export function Updates() {
  // While an update runs, Hosty restarts: keep asking, and expect a few answers to be missing.
  const [since, setSince] = useState<string | null>(null);
  const { data } = useApi<Update>("/system/update", { refetchInterval: since ? 2000 : false, retry: since ? 30 : 1 });
  const check = useAction(() => api<Update>("POST", "/system/update/check"));
  const set = useAction((body: { channel?: string; automatic?: boolean }) => api<Update>("PATCH", "/system/update", body));
  const apply = useAction(() => api<Update>("POST", "/system/update/apply"), () => setSince(data?.version ?? ""));
  const updated = since !== null && data && data.version !== since;
  const failed = since !== null && data?.status?.state === "failed";
  useEffect(() => {
    if (updated || failed) {
      setSince(null);
      refresh();
    }
  }, [updated, failed]);
  if (!data) return <Loading />;
  const latest = data.latest;
  const running = since !== null;
  return (
    <>
      <Section title="Version">
        <Card className="p-5 sm:p-6">
          <div className="flex flex-wrap items-start justify-between gap-4">
            <div className="min-w-0">
              <p className="flex flex-wrap items-center gap-2.5 text-xl font-semibold tracking-[-0.02em]">Hosty {data.version}{data.available ? <Badge tone="warn">Update available</Badge> : latest && data.build > 0 && <Badge tone="ok">Up to date</Badge>}</p>
              <p className="mt-1 text-muted">
                {running ? data.status?.state === "running" ? `${data.status.message}…` : "Updating. Hosty restarts and this page comes back by itself."
                  : data.available && latest ? <>Version {latest.version} is ready on the {CHANNELS[data.channel][0].toLowerCase()} channel.</>
                    : data.error ? data.error
                      : data.build === 0 ? "This copy was built by hand, so it is not replaced by a release."
                        : data.checked_at ? <>Checked <Time at={data.checked_at} />.</> : "Not checked yet."}
              </p>
            </div>
            <div className="flex flex-wrap gap-2">
              <Button icon={RefreshCw} busy={check.isPending} disabled={running} onClick={() => check.mutate()}>Check now</Button>
              {data.available && latest && data.can_apply && (
                <Confirm title={`Update to ${latest.version}?`} action="Update" onConfirm={() => apply.mutate()} trigger={<Button variant="primary" busy={running || apply.isPending} disabled={data.busy > 0}>Update to {latest.version}</Button>}>
                  Hosty restarts, which takes a few seconds. Your applications keep running, and the previous version comes back if the new one does not start.
                </Confirm>
              )}
            </div>
          </div>
          {data.available && latest?.notes && <a href={latest.notes} target="_blank" rel="noreferrer" className="mt-3 inline-flex items-center gap-1 text-accent hover:underline">What is new in {latest.version}<ArrowUpRight size={14} /></a>}
          {data.available && data.busy > 0 && data.can_apply && <p className="mt-3 text-sm text-muted">A deployment is running. You can update once it has finished.</p>}
        </Card>
        {failed && <div className="mt-3"><Notice tone="bad">The update did not go through: {data.status?.message || "see journalctl -u hosty-update on the server"}. Hosty is still on {data.version}.</Notice></div>}
        {data.available && !data.can_apply && (
          <div className="mt-3"><Notice tone="idle"><p className="mb-2">This server was not set up to update from here. Run the install command on it again; that also turns this button on.</p><Command>{INSTALL}</Command></Notice></div>
        )}
      </Section>

      <Section title="Channel" description="Which releases this server is offered. Switching never installs an older version: you get the channel's next release once it is newer than yours.">
        <div role="radiogroup" aria-label="Channel" className="grid gap-3 sm:grid-cols-3">
          {data.channels.map((id) => (
            <label key={id} className={`pane flex cursor-pointer flex-col p-4 has-focus-visible:outline-2 has-focus-visible:outline-accent ${id === data.channel ? "bg-sunken" : "hover:bg-hover"}`}>
              <input type="radio" name="channel" className="sr-only" checked={id === data.channel} disabled={running || set.isPending} onChange={() => set.mutate({ channel: id })} />
              <span className="flex items-center justify-between font-semibold">{CHANNELS[id]?.[0] ?? id}{id === data.channel && <Badge tone="ok">Selected</Badge>}</span>
              <span className="mt-1 text-sm text-muted">{CHANNELS[id]?.[1]}</span>
            </label>
          ))}
        </div>
      </Section>

      <Section title="Automatic updates">
        <Card className="p-5 sm:p-6">
          <Toggle label="Install new versions automatically" hint="Hosty looks every few hours and updates when no deployment is running. Off, it only tells you here." checked={data.automatic} disabled={!data.can_apply || set.isPending} onChange={(automatic) => set.mutate({ automatic })} />
        </Card>
      </Section>

      <Section title="Details">
        <Card className="p-5 sm:p-6"><Facts items={[
          ["Version", <span key="v" className="data">{data.version}</span>],
          data.build > 0 && ["Build", <span key="b" className="data">{data.build}</span>],
          ["Channel", CHANNELS[data.channel]?.[0] ?? data.channel],
          !!latest && ["Newest on the channel", <span key="l" className="data">{latest.version}</span>],
        ]} /></Card>
      </Section>
    </>
  );
}
