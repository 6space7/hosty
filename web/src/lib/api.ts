import { QueryClient, useMutation, useQuery, type UseQueryOptions } from "@tanstack/react-query";
import { useEffect } from "react";
import { toast } from "../ui/toast";

export class ApiError extends Error {
  constructor(public status: number, message: string) {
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
  if (!res.ok) throw new ApiError(res.status, data?.error ?? `Request failed (${res.status})`);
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

export interface User { id: string; email: string; name: string; role: "admin" | "member" | "viewer"; created_at: number }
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
export interface Project { id: string; name: string; slug: string; description: string; created_at: number; services: Service[]; deleting: boolean }
export interface Activity { id: number; actor: string; action: string; message: string; project_id: string | null; project_name: string | null; service_id: string | null; created_at: number }
export interface Variable { key: string; value: string | null; target: "all" | "production" | "preview"; updated_at: number }
export interface Preview { id: string; number: number; title: string; branch: string; url: string | null; latest_deployment: Deployment | null }
export interface Backup {
  id: string; status: "queued" | "running" | "ready" | "failed"; method: string; trigger: string; file: string; size: number | null;
  destination_id: string | null; error: string | null; restored_at: number | null; created_at: number;
}
export interface Engine { id: string; name: string; description: string; versions: string[]; url_key: string }
export interface Template { id: string; name: string; description: string; category: string; website: string; variables: { key: string; description: string; default: string; generate: number | null }[] }
export interface GitConnection { id: string; provider: "github" | "gitlab"; name: string; base_url: string; account: string }
export interface Repo { name: string; url: string; branch: string; private: boolean; updated_at: string }
export interface Detection {
  framework: string; label: string; builder: "railpack" | "dockerfile" | "compose" | "unknown"; port: number | null;
  build_command: string | null; start_command: string | null; compose_file: string | null; env: { key: string; value: string }[]; roots: string[];
  commit: { sha: string; message: string; author: string; branch: string };
}
export interface Destination { id: string; name: string; endpoint: string; bucket: string; region: string; prefix: string }

export const useMe = () => useApi<User>("/me", { staleTime: 60_000, retry: false });
export function useCan() {
  const role = useMe().data?.role;
  return { write: role === "admin" || role === "member", admin: role === "admin" };
}
