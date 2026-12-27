/** Setting up codes from an authenticator app. */
import { useState } from "react";
import { api, refresh, useAction } from "../lib/api";
import { Badge, Button, CopyButton, Field, Form, Input, Notice } from "../ui";

interface Start { secret: string; uri: string; qr: { size: number; path: string } }

export function TwoFactor({ on }: { on: boolean }) {
  const [password, setPassword] = useState("");
  const [code, setCode] = useState("");
  const [started, setStarted] = useState<Start | null>(null);
  const [codes, setCodes] = useState<string[] | null>(null);
  const start = useAction(() => api<Start>("POST", "/me/two-factor", { password }), (s) => { setStarted(s); setPassword(""); });
  const confirm = useAction(() => api<{ recovery_codes: string[] }>("POST", "/me/two-factor/confirm", { code }), (r) => { setCodes(r.recovery_codes); setStarted(null); setCode(""); refresh(); });
  const disable = useAction(() => api("POST", "/me/two-factor/disable", { password }).then(() => setPassword("")), "Two-factor sign-in turned off");
  if (codes) return (
    <section className="enter pane mb-6 space-y-4 p-5" role="status">
      <h2 className="text-lg font-semibold">Save your recovery codes</h2>
      <p className="text-muted">Each works once, when you do not have your phone. They are not shown again.</p>
      <ul className="grid grid-cols-2 gap-x-6 gap-y-1.5 rounded-lg bg-sunken p-4 font-mono sm:grid-cols-4">{codes.map((c) => <li key={c}>{c}</li>)}</ul>
      <div className="flex items-center gap-2"><Button variant="primary" onClick={() => setCodes(null)}>I saved them</Button><CopyButton text={codes.join("\n")} label="Copy codes" /></div>
    </section>
  );
  if (started) return (
    <Form title="Scan this with your authenticator app" action="Turn on" onSubmit={() => confirm.mutate()} busy={confirm.isPending} disabled={code.replace(/\s/g, "").length !== 6} footer={<button type="button" className="hover:text-ink hover:underline" onClick={() => setStarted(null)}>Cancel</button>}>
      <div className="flex gap-6 max-sm:flex-col">
        <svg role="img" aria-label="QR code" viewBox={`-3 -3 ${started.qr.size + 6} ${started.qr.size + 6}`} shapeRendering="crispEdges" className="size-48 shrink-0 rounded-xl bg-white"><path d={started.qr.path} fill="#000" /></svg>
        <div className="min-w-0 space-y-5">
          <div><p className="text-sm text-muted">Or type this key</p><p className="flex items-center gap-1 font-mono text-sm break-all">{started.secret.match(/.{4}/g)!.join(" ")}<CopyButton text={started.secret} label="Copy key" /></p></div>
          <Field label="Code from the app">{(id) => <Input id={id} inputMode="numeric" autoComplete="one-time-code" autoFocus required className="font-mono" value={code} onChange={(e) => setCode(e.target.value)} />}</Field>
        </div>
      </div>
    </Form>
  );
  return (
    <Form title="Two-factor sign-in" description="Asks for a code from your phone after your password, so a stolen password is not enough." action={on ? "Turn off" : "Set up"} onSubmit={() => (on ? disable : start).mutate()} busy={start.isPending || disable.isPending} disabled={!password} footer={on ? <Badge>On</Badge> : "Works with any authenticator app"}>
      {!on && location.protocol === "http:" && location.hostname !== "localhost" && <Notice tone="warn">This page is not encrypted. Set a dashboard domain first, so the key cannot be read on its way to you.</Notice>}
      <Field label="Your password">{(id) => <Input id={id} type="password" autoComplete="current-password" value={password} onChange={(e) => setPassword(e.target.value)} />}</Field>
    </Form>
  );
}
