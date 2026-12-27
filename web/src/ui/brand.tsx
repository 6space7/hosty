// Logos of what services run, flat and in their own colour. The shapes are in logos.svg.
import { Box, Boxes, Database, StickyNote, Table2, type LucideIcon } from "lucide-react";
import type { Service } from "../lib/api";
import { cx } from "../lib/format";
import sprite from "./logos.svg";

/** Colour on light, then on dark when it differs. Logos that are black in print take the text colour. */
const COLORS: Record<string, string> = Object.fromEntries(`
next|nuxt #00a35c #00dc82|astro #d9380b #ff7a45|remix|reactrouter #ca4245 #f0686c|svelte #ff3e00|gatsby #663399 #b07be0|vite #6b5cf0 #9a8cff|angular #dd0031 #ff4d6d|nestjs #e0234e #ff5277|react #087ea4 #61dafb|hono #e36002 #ff7a26|fastify|express|node #3f7f35 #5fa04e
django #0c4b33 #44b78b|fastapi #00806f #14b8a6|flask #2b7083 #5fb3c8|streamlit #e03c3c #ff6b6b|python #3776ab #6aa9e0|laravel #e6281c #ff5a4f|php #5d628f #9ba0d6|rails #cc0000 #ff5a5a|ruby #b52a20 #ff6257|go #007d9c #3cc5e8|rust|elixir #4b275f #a884c8|deno|bun|java #c1440e #ff8a4c|html #d8431b #ff7348
docker #1d63ed #4c9dff|nginx #00802f #2fbf60|postgres #336791 #6ba3e0|mysql #33657f #6fb0cc|mariadb #003545 #5f9fbd|redis #d92d20 #ff4438|mongodb #2f8a35 #53bb5a|adminer #34567c #7fa8d6|directus #6644ff #9b85ff|ghost|gitea #4f7d1f #8dc149|grafana #c84d0a #ff8a3d
meilisearch #d6207f #ff5caa|metabase #3a74c4 #6fa8f0|n8n #d9365c #ff6d8f|umami|uptimekuma #1f8a4c #5cdd8b|vaultwarden|wordpress #21759b #56a9cf`.trim().split(/[|\n]/).map((l) => { const [n, a, b] = l.split(" "); return [n, a ? `light-dark(${a}, ${b ?? a})` : "currentColor"]; }));

const ALSO: Record<string, string> = {
  nextjs: "next", sveltekit: "svelte", "react-router": "reactrouter", "tanstack-start": "react", cra: "react", static: "html", postgresql: "postgres", pgvector: "postgres", postgis: "postgres",
  valkey: "redis", mongo: "mongodb", "uptime-kuma": "uptimekuma", golang: "go", openjdk: "java", httpd: "html", compose: "docker", dockerfile: "docker",
};
const PLAIN: Record<string, LucideIcon> = { memos: StickyNote, nocodb: Table2 };
type Mark = string | LucideIcon;
const known = (id?: string | null): Mark | undefined => {
  if (!id) return;
  const name = ALSO[id] ?? id;
  return name in COLORS ? name : PLAIN[name];
};

/** The last part of an image's name, without its tag: ghcr.io/umami-software/umami:latest is umami. */
const imageName = (image: string) => image.split("@")[0].split("/").at(-1)!.split(":")[0].toLowerCase();

function Logo({ mark, size, className }: { mark: Mark; size: number; className?: string }) {
  if (typeof mark !== "string") { const Icon = mark; return <Icon aria-hidden size={size} strokeWidth={1.5} className={cx("shrink-0 text-muted", className)} />; }
  return <svg aria-hidden width={size} height={size} fill="currentColor" className={cx("shrink-0", className)} style={{ color: COLORS[mark] }}><use href={`${sprite}#${mark}`} /></svg>;
}

export function ServiceIcon({ s, size = 21, className }: { s: Pick<Service, "kind" | "config">; size?: number; className?: string }) {
  const c = s.config;
  const mark = known(c.engine) ?? known(c.template) ?? known(c.framework) ?? (c.source.type === "image" ? known(imageName(c.source.image)) : undefined);
  return <Logo mark={mark ?? { database: Database, compose: Boxes, app: Box }[s.kind]} size={size} className={className} />;
}
export const TemplateIcon = ({ id, size = 26 }: { id: string; size?: number }) => <Logo mark={known(id) ?? Boxes} size={size} />;
export const GithubLogo = () => <svg aria-hidden width={16} height={16} fill="currentColor" className="shrink-0"><use href={`${sprite}#github`} /></svg>;
