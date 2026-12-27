import { QueryClient, useMutation, useQuery, type UseQueryOptions } from "@tanstack/react-query";
import { useEffect } from "react";
import { useLocation } from "react-router";
import { toast } from "../ui/toast";

export class ApiError extends Error {
  constructor(public status: number, message: string, public body?: Record<string, unknown>) {
    super(message);
  }
}

export async function api<T = unknown>(method: string, path: string, body?: unknown): Promise<T> {
  let res: Response;
  try {
    res = await fetch(`/api/v1${path}`, {
      method,
      headers: body === undefined ? {} : { "content-type": "application/json" },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
  } catch {
    throw new ApiError(0, "Hosty is not reachable. Check your connection.");
  }
  const data = await res.json().catch(() => null);
  if (res.status === 401 && !/^\/(login|setup|me)$/.test(path)) queryClient.invalidateQueries({ queryKey: ["/me"] });
  if (!res.ok) throw new ApiError(res.status, data?.error ?? `Request failed (${res.status})`, data);
  return data as T;
}

export const queryClient = new QueryClient({
  defaultOptions: {
    queries: {
      queryFn: ({ queryKey }) => api("GET", queryKey[0] as string),
      staleTime: 10_000,
      retry: (n, e) => n < 2 && !(e instanceof ApiError && e.status >= 400 && e.status < 500),
    },
  },
});

/** Queries are keyed by API path. */
export function useApi<T>(path: string | null, options?: Partial<UseQueryOptions<T>>) {
  return useQuery<T>({ queryKey: [path ?? "none"], enabled: path !== null, ...options });
}

export const refresh = () => queryClient.invalidateQueries({ predicate: (q) => !String(q.queryKey[0]).startsWith("/git/detect") });

/** Runs a change, refreshes what is on screen and reports failures. */
export function useAction<A = void, R = unknown>(fn: (arg: A) => Promise<R>, done?: string | ((r: R) => void)) {
  return useMutation({
    mutationFn: fn,
    onSuccess: (r) => {
      refresh();
      if (typeof done === "string") toast(done);
      else done?.(r);
    },
    onError: (e) => toast(e.message, "bad"),
  });
}

/** Refetches whenever the server says something changed. Hidden tabs let go of their connection. */
export function useLiveUpdates() {
  useEffect(() => {
    let source: EventSource | undefined;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const sync = () => {
      if (document.hidden) {
        source?.close();
        source = undefined;
      } else if (!source) {
        source = new EventSource("/api/v1/events");
        source.onopen = () => refresh();
        source.onmessage = () => {
          clearTimeout(timer);
          timer = setTimeout(refresh, 150);
        };
      }
    };
    sync();
    document.addEventListener("visibilitychange", sync);
    return () => {
      clearTimeout(timer);
      source?.close();
      document.removeEventListener("visibilitychange", sync);
    };
  }, []);
}

// --- types ---

export interface User { id: string; email: string; name: string; role: "admin" | "member" | "viewer"; two_factor: boolean; created_at: number; teams?: { id: string; name: string; role: "member" | "viewer" }[] }
export interface Team { id: string; name: string; projects: number; members: { user_id: string; name: string; email: string; role: "member" | "viewer" }[] }
export interface Usage { ts: number; cpu: number; mem: number; mem_limit: number; rx: number; tx: number; disk: number; disk_total: number; cpu_sys: number; load1: number; load5: number; load15: number; io: number }
export interface Server {
  id: string; name: string; is_local: boolean; host: string; ssh_port: number; ssh_user: string;
  status: "pending" | "provisioning" | "online" | "offline"; status_message: string | null;
  info: { docker?: string; os?: string; arch?: string; cpus?: number; memory?: number; kernel?: string; boot?: number; cpu?: string };
  service_count: number; usage: Usage | null; services?: Service[];
}
export type Source =
  | { type: "git"; url: string; branch: string; root: string; connection_id: string | null; repo: string | null }
  | { type: "image"; image: string }
  | { type: "upload" }
  | { type: "inline" };
export interface Config {
  source: Source; builder: "auto" | "railpack" | "dockerfile"; dockerfile: string | null; framework: string | null;
  build_command: string | null; start_command: string | null; release_command: string | null;
  port: number | null; http: boolean; health_path: string | null; health_timeout: number; replicas: number;
  memory_mb: number | null; cpus: number | null; strategy: "auto" | "rolling" | "recreate";
  auto_deploy: boolean; previews: boolean; engine: string | null; public_port: number | null;
  compose: string | null; compose_file: string | null; template: string | null; publish_ports: boolean;
}
export interface Domain {
  id: string; service_id: string; host: string; tls: "auto" | "internal" | "off"; redirect_to: string | null;
  target_service: string | null; target_port: number | null; generated: boolean; service_name?: string;
}
export type DeployStatus = "queued" | "building" | "deploying" | "ready" | "failed" | "canceled";
export interface Deployment {
  id: string; service_id: string; status: DeployStatus; trigger: string; created_by: string | null;
  branch: string | null; commit_sha: string | null; commit_message: string | null; commit_author: string | null;
  image: string | null; port: number | null; error: string | null; created_at: number; started_at: number | null; finished_at: number | null;
  service_name: string; project_id: string; project_name: string; preview_id: string | null; preview_number: number | null;
  active: boolean; can_rollback: boolean; url?: string | null; source_deployment_id: string | null;
}
export interface Service {
  id: string; project_id: string; server_id: string; server_name: string; name: string; slug: string;
  kind: "app" | "database" | "compose"; config: Config; url: string | null; domains: Domain[];
  volumes: { id: string; name: string; mount_path: string }[];
  active_deployment_id: string | null; latest_deployment: Deployment | null;
  health: { state: string; running?: number; total?: number; restarts?: number };
  usage: Usage | null; webhook: boolean; project: { id: string; name: string; slug: string }; warning?: string | null; created_at: number;
}
export interface Project { id: string; name: string; slug: string; description: string; created_at: number; services: Service[]; deleting: boolean; team_id: string | null }
export interface Activity { id: number; actor: string; action: string; message: string; project_id: string | null; project_name: string | null; service_id: string | null; created_at: number }
export interface Variable { key: string; value: string | null; target: "all" | "production" | "preview"; updated_at: number }
export interface Preview { id: string; number: number; title: string; branch: string; url: string | null; latest_deployment: Deployment | null }
export interface Backup {
  id: string; status: "queued" | "running" | "ready" | "failed"; method: string; trigger: string; file: string; size: number | null;
  destination_id: string | null; error: string | null; restored_at: number | null; created_at: number;
}
export interface Engine { id: string; name: string; description: string; versions: string[]; url_key: string }
export interface Template { id: string; name: string; description: string; category: string; website: string; variables: { key: string; description: string; default: string; generate: number | null }[] }
export interface GitConnection { id: string; provider: "github" | "gitlab"; name: string; base_url: string; account: string; app_id: string | null; manage_url: string | null }
export interface Task { id: string; name: string; cron: string; command: string; container: string | null; timeout: number; enabled: number; next_run_at: number | null; last_run: TaskRun | null }
export interface TaskRun { id: string; status: "running" | "ready" | "failed"; trigger: string; exit_code: number | null; error: string | null; output: string; created_at: number; finished_at: number | null }
export interface GithubApp { id: string; name: string; owner: string; html_url: string; install_url: string; settings_url: string; webhooks: number }
export interface Repo { name: string; url: string; branch: string; private: boolean; updated_at: string }
export interface Detection {
  framework: string; label: string; builder: "railpack" | "dockerfile" | "compose" | "unknown"; port: number | null;
  build_command: string | null; start_command: string | null; compose_file: string | null; env: { key: string; value: string }[]; roots: string[];
  commit: { sha: string; message: string; author: string; branch: string };
}
export interface Destination { id: string; name: string; endpoint: string; bucket: string; region: string; prefix: string }

export const useMe = () => useApi<User>("/me", { staleTime: 60_000, retry: false });
/** What the user may do here. Inside a project of a team, their role in that team counts. */
export function useCan() {
  const me = useMe().data;
  const { project } = useCurrentProject();
  const team = project?.team_id && me?.role !== "admin" ? me?.teams?.find((t) => t.id === project.team_id) : undefined;
  const role = team?.role ?? me?.role;
  return { write: role === "admin" || role === "member", admin: role === "admin" };
}

/** The project the address is about, directly or through one of its services or deployments. */
export function useCurrentProject() {
  const { pathname } = useLocation();
  const [, area, id] = pathname.split("/");
  const projects = useApi<Project[]>("/projects");
  const deployment = useApi<{ project_id: string; service_id: string }>(area === "d" ? `/deployments/${id}` : null);
  const project = projects.data?.find((p) =>
    area === "p" ? p.id === id || p.slug === id : area === "s" ? p.services.some((s) => s.id === id) : area === "d" ? p.id === deployment.data?.project_id : false);
  const serviceId = area === "s" ? id : area === "d" ? deployment.data?.service_id : undefined;
  return { project, projects: projects.data ?? [], service: project?.services.find((s) => s.id === serviceId) };
}
