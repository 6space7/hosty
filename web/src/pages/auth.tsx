import { useState, type ReactNode } from "react";
import { Navigate, useLocation, useNavigate, useSearchParams } from "react-router";
import { api, type ApiError, queryClient, useApi } from "../lib/api";
import { Button, Field, Input, Notice } from "../ui";

function Frame({ title, text, children }: { title: string; text: string; children: ReactNode }) {
  return (
    <main className="backdrop grid min-h-dvh place-items-center px-4 py-10">
      <div className="enter pane w-full max-w-md p-7 sm:p-10">
        <img src="/favicon.svg" alt="" className="mb-7 size-11" />
        <h1 className="text-2xl font-semibold tracking-[-0.03em]">{title}</h1>
        <p className="mt-1 mb-7 text-muted">{text}</p>
        {children}
      </div>
    </main>
  );
}

function useSubmit(path: string, to: string) {
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [needsCode, setNeedsCode] = useState(false);
  const go = useNavigate();
  const submit = async (body: unknown) => {
    setBusy(true);
    setError("");
    try {
      queryClient.setQueryData(["/me"], await api("POST", path, body));
      await queryClient.invalidateQueries({ queryKey: ["/status"] });
      go(to, { replace: true });
    } catch (e) {
      const again = (e as ApiError).body?.two_factor === true;
      // The first request for a code is a question, not a mistake.
      setError(again && !needsCode ? "" : (e as Error).message);
      setNeedsCode(again);
      setBusy(false);
    }
  };
  return { error, busy, submit, needsCode };
}

export function Login() {
  const from = (useLocation().state as { from?: string } | null)?.from ?? "/";
  const status = useApi<{ needs_setup: boolean }>("/status");
  const { error, busy, submit, needsCode } = useSubmit("/login", from);
  if (status.data?.needs_setup) return <Navigate to="/setup" replace />;
  return (
    <Frame title="Sign in to Hosty" text="Use the account your administrator created.">
      <form className="space-y-4" onSubmit={(e) => { e.preventDefault(); submit(Object.fromEntries(new FormData(e.currentTarget))); }}>
        <Field label="Email">{(id) => <Input id={id} name="email" type="email" required autoFocus autoComplete="username" />}</Field>
        <Field label="Password">{(id) => <Input id={id} name="password" type="password" required autoComplete="current-password" />}</Field>
        {needsCode && <div className="enter"><Field label="Code" hint="From your authenticator app, or one of your recovery codes">{(id) => <Input id={id} name="code" required autoFocus autoComplete="one-time-code" className="font-mono" />}</Field></div>}
        {error && <div role="alert"><Notice tone="bad">{error}</Notice></div>}
        <Button type="submit" variant="primary" busy={busy} className="w-full">Sign in</Button>
      </form>
    </Frame>
  );
}

export function Setup() {
  const token = useSearchParams()[0].get("token") ?? "";
  const status = useApi<{ needs_setup: boolean }>("/status");
  const { error, busy, submit } = useSubmit("/setup", "/");
  if (status.data && !status.data.needs_setup && !busy) return <Navigate to="/" replace />;
  return (
    <Frame title="Set up Hosty" text="Create the administrator account. You can invite others later.">
      <form className="space-y-4" onSubmit={(e) => { e.preventDefault(); submit(Object.fromEntries(new FormData(e.currentTarget))); }}>
        {token ? <input type="hidden" name="token" value={token} /> : (
          <Field label="Setup token" hint={<>Run <code className="font-mono">hosty setup-url</code> on the server to get it.</>}>{(id) => <Input id={id} name="token" required />}</Field>
        )}
        <Field label="Name">{(id) => <Input id={id} name="name" required autoFocus autoComplete="name" />}</Field>
        <Field label="Email">{(id) => <Input id={id} name="email" type="email" required autoComplete="username" />}</Field>
        <Field label="Password" hint="At least 10 characters">{(id) => <Input id={id} name="password" type="password" minLength={10} required autoComplete="new-password" />}</Field>
        {error && <div role="alert"><Notice tone="bad">{error}</Notice></div>}
        <Button type="submit" variant="primary" busy={busy} className="w-full">Create account</Button>
      </form>
    </Frame>
  );
}
