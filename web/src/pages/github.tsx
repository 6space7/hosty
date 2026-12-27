/** Connecting GitHub: a trip to github.com that creates an app, installs it and comes back. */
import { useEffect, useRef, useState, type FormEvent, type ReactNode } from "react";
import { useNavigate, useSearchParams } from "react-router";
import { api, refresh, useAction, type GithubApp } from "../lib/api";
import { Button, Field, Input, Loading, Notice } from "../ui";
import { toast } from "../ui/toast";
import { GithubLogo } from "../ui/brand";

const RETURN = "hosty:github-return";

export function ConnectGithub() {
  const [options, setOptions] = useState(false);
  const start = useAction(
    (body: Record<string, string>) => api<{ url: string }>("POST", "/git/github-apps", body),
    ({ url }) => {
      // Someone who came from adding a service wants to continue there.
      sessionStorage.setItem(RETURN, location.pathname + location.search);
      location.href = url;
    },
  );
  const submit = (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    start.mutate(Object.fromEntries(new FormData(e.currentTarget)) as Record<string, string>);
  };
  return (
    <form onSubmit={submit} className="space-y-4 text-left">
      <div className="flex flex-wrap items-center gap-3">
        <Button type="submit" variant="primary" busy={start.isPending || start.isSuccess}><GithubLogo />Connect GitHub</Button>
        <Button type="button" variant="ghost" aria-expanded={options} onClick={() => setOptions(!options)}>Organization or Enterprise</Button>
      </div>
      {options && (
        <div className="enter grid gap-5 sm:grid-cols-2">
          <Field label="Organization" hint="Leave empty for your own account">{(id) => <Input id={id} name="organization" placeholder="acme" />}</Field>
          <Field label="GitHub Enterprise address" hint="Leave empty for github.com">{(id) => <Input id={id} name="base_url" placeholder="https://github.example.com" />}</Field>
        </div>
      )}
    </form>
  );
}

/** Handles both returns from GitHub. Shows what is happening until it is done. */
export function useGithubReturn(): ReactNode {
  const [query, setQuery] = useSearchParams();
  const navigate = useNavigate();
  const [error, setError] = useState("");
  const started = useRef("");
  const code = query.get("code");
  const state = query.get("state");
  const installed = query.has("installed");
  const active = !!(code && state) || installed;
  useEffect(() => {
    const step = code ?? "installed";
    if (!active || started.current === step) return;
    started.current = step;
    (async () => {
      try {
        if (code) {
          const app = await api<GithubApp>("POST", "/git/github-apps/finish", { code, state });
          location.replace(app.install_url);
          return;
        }
        await api("POST", "/git/github-apps/sync");
        refresh();
        toast(query.get("setup_action") === "request" ? "The organization's owner has to approve the app" : "GitHub connected");
        const back = sessionStorage.getItem(RETURN);
        sessionStorage.removeItem(RETURN);
        if (back && !back.startsWith("/settings/")) navigate(back, { replace: true });
        else setQuery({}, { replace: true });
      } catch (e) {
        setError((e as Error).message);
      }
    })();
  }, [active, code, state, query, navigate, setQuery]);
  if (!active) return null;
  if (error) return <Notice tone="bad"><p>{error}</p><Button size="sm" className="mt-3 text-ink" onClick={() => { setError(""); setQuery({}, { replace: true }); }}>Back to Git settings</Button></Notice>;
  return <div role="status"><p className="mb-6 text-muted">{code ? "Saving the app. Next, choose your repositories on GitHub…" : "Reading your repositories…"}</p><Loading /></div>;
}
