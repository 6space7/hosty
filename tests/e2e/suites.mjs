// Each suite works in projects of its own, so they run in parallel against one instance.
import { mkdtempSync, readFileSync, writeFileSync, mkdirSync, existsSync } from "node:fs";
import { createHmac } from "node:crypto";
import { Agent, createServer } from "node:http";
import { createServer as createTcp } from "node:net";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { BIN, Forge, NS, PORTS, check, containersOf, docker, dockerApp, equal, hostOf, nodeApp, run, sleep, totp, until, web } from "./lib.mjs";

const git = (url, more = {}) => ({ type: "git", url, ...more });

async function forge(fn) {
  const f = new Forge();
  await f.start();
  try {
    await fn(f);
  } finally {
    f.stop();
  }
}

export const railpack = (h) => forge(async (f) => {
  // A hostile repository: a link where Hosty used to write its build plan, to a file it may write.
  const victim = join(h.dir, "victim");
  writeFileSync(victim, "untouched");
  f.commit("demo/app", { ...nodeApp("v1"), ".env.example": "GREETING=hello\n", ".hosty-railpack-plan.json": { symlinkTo: victim } }, "first");
  const source = git(f.cloneUrl("demo/app"));
  const found = await h.post("/git/detect", { source });
  equal([found.label, found.builder, found.env[0].key, found.commit.message], ["Node.js", "railpack", "GREETING", "first"], "detection");

  const p = await h.project("Railpack");
  const s = await h.post(`/projects/${p.id}/services`, {
    name: "web",
    config: { source },
    variables: [{ key: "API_SECRET", value: "very-secret-value-42" }, { key: "COPY", value: "${{API_SECRET}}!" }],
  });
  const d = await h.live(s, "ready", 480); // the first build downloads Railpack and its base images
  equal([d.commit_message, d.branch], ["first", "main"], "commit details");
  equal((await web(hostOf(s))).body, "v1", "response through the proxy");
  equal(readFileSync(victim, "utf8"), "untouched", "a link in the repository is not written through");
  const env = JSON.parse((await web(hostOf(s), "/env")).body);
  equal([env.API_SECRET, env.COPY, env.HOSTY_PUBLIC_URL], ["very-secret-value-42", "very-secret-value-42!", s.url], "environment");
  check(!(await h.logText(d.id)).includes("very-secret-value-42"), "secrets are masked in the deployment log");
  const [{ id: container }] = await h.get(`/services/${s.id}/containers`);
  check((await docker("history", "--no-trunc", await docker("inspect", "-f", "{{.Image}}", container))).includes("very-secret-value-42") === false, "secrets are not baked into the image");
  await until("runtime logs", async () => (await h.get(`/services/${s.id}/logs`)).some((l) => l.text === "listening v1"));
});

export const releases = (h) => forge(async (f) => {
  f.commit("demo/rel", dockerApp("v1"));
  const p = await h.project("Releases");
  const s = await h.post(`/projects/${p.id}/services`, {
    name: "web",
    config: { source: git(f.cloneUrl("demo/rel")), health_path: "/", health_timeout: 15, replicas: 2 },
    variables: [{ key: "MODE", value: "one" }],
  });
  const first = await h.live(s);
  const host = hostOf(s);
  equal((await web(host)).body, "v1", "first version");
  equal((await containersOf(s)).length, 2, "replicas");

  // Constant load, including slow requests in flight, while a new version rolls out.
  const seen = {};
  let stop = false;
  const load = Array.from({ length: 8 }, async (_, i) => {
    while (!stop) {
      const r = await web(host, i === 0 ? "/slow" : "/").catch((e) => ({ status: e.message, body: "" }));
      const key = r.status === 200 ? r.body.replace("slow ", "") : `error ${r.status}`;
      seen[key] = (seen[key] ?? 0) + 1;
      await sleep(10);
    }
  });
  f.commit("demo/rel", dockerApp("v2"), "second");
  await h.put(`/services/${s.id}/variables`, { variables: [{ key: "MODE", value: "two" }] });
  const second = await h.post(`/services/${s.id}/deploy`);
  await h.deployed(second.id);
  await sleep(1000);
  stop = true;
  await Promise.all(load);
  equal(Object.keys(seen).sort(), ["v1", "v2"], `no failed request during rollout ${JSON.stringify(seen)}`);
  equal((await containersOf(s)).length, 2, "old containers are gone");

  // Addresses, services and replicas come and go without one dropped request,
  // on new connections and on connections that stay open.
  const kept = new Agent({ keepAlive: true, maxSockets: 4 });
  const counts = {};
  let done = false;
  const busy = Array.from({ length: 8 }, async (_, i) => {
    while (!done) {
      const r = await web(host, "/", { agent: i < 4 ? kept : false }).catch((e) => ({ status: e.message, body: "" }));
      const key = r.status === 200 ? r.body : `error ${r.status}`;
      counts[key] = (counts[key] ?? 0) + 1;
      await sleep(5);
    }
  });
  const reloads = async () => {
    const id = await docker("ps", "-q", "--filter", `label=hosty.managed=${NS}`, "--filter", "label=hosty.role=proxy");
    return (await run("docker", ["logs", id], { maxBuffer: 1 << 26 })).stderr.split("load complete").length - 1;
  };
  const before = await reloads();
  for (let i = 0; i < 4; i++) {
    const d = await h.post(`/services/${s.id}/domains`, { host: `extra${i}.example.test`, tls: "off" });
    await until("the new address", async () => (await web(`extra${i}.example.test`)).body === "v2", 15);
    await h.del(`/domains/${d.id}`);
    await until("the address to go", async () => (await web(`extra${i}.example.test`)).status === 404, 15);
  }
  const side = await h.post(`/projects/${p.id}/services`, { name: "side", config: { source: { type: "image", image: "nginx:alpine" } } });
  await h.live(side);
  await h.patch(`/services/${s.id}`, { config: { replicas: 3 } });
  await h.deployed((await h.post(`/services/${s.id}/deploy`, { reuse_image: true })).id);
  await h.del(`/services/${side.id}`);
  await until("the service to go", async () => (await web(hostOf(side))).status === 404, 30);
  await h.patch(`/services/${s.id}`, { config: { replicas: 2 } });
  await h.deployed((await h.post(`/services/${s.id}/deploy`, { reuse_image: true })).id);
  await sleep(500);
  done = true;
  await Promise.all(busy);
  kept.destroy();
  equal(Object.keys(counts), ["v2"], `no failed request while routes change ${JSON.stringify(counts)}`);
  check(counts.v2 > 500, `enough load to tell: ${counts.v2}`);
  equal(await reloads(), before, "the proxy was not reloaded");

  // Broken releases never receive traffic.
  f.commit("demo/rel", { "server.js": "console.log('cannot start'); process.exit(3)" }, "crash");
  const crash = await h.post(`/services/${s.id}/deploy`);
  const failed = await h.deployed(crash.id, "failed");
  check(failed.error.includes("exit code 3"), `useful error: ${failed.error}`);
  check((await h.logText(crash.id)).includes("cannot start"), "output of the failed container is in the log");
  f.commit("demo/rel", { Dockerfile: "FROM node:24-alpine\nRUN exit 7\n" }, "bad build");
  await h.deployed((await h.post(`/services/${s.id}/deploy`)).id, "failed");
  equal((await web(host)).body, "v2", "previous version keeps serving");

  // Rollback restores code and configuration together.
  const back = await h.post(`/deployments/${first.id}/rollback`);
  await h.deployed(back.id);
  equal((await web(host)).body, "v1", "rolled back");
  equal(JSON.parse((await web(host, "/env")).body).MODE, "one", "rolled back environment");

  // New variables without a rebuild.
  const quick = await h.post(`/services/${s.id}/deploy`, { reuse_image: true });
  await h.deployed(quick.id);
  equal(JSON.parse((await web(host, "/env")).body).MODE, "two", "current variables after a restart");
  check(!(await h.logText(quick.id)).includes("Building"), "no rebuild");

  await h.post(`/services/${s.id}/stop`);
  equal((await web(host)).status, 404, "stopped");
  await sleep(4000); // longer than a monitor pass
  equal((await web(host)).status, 404, "the monitor respects a stopped service");
  await h.post(`/services/${s.id}/start`);
  await until("start", async () => (await web(host)).body === "v1");

  // A release command gates the rollout.
  f.commit("demo/rel", dockerApp("v3"), "third");
  await h.patch(`/services/${s.id}`, { config: { release_command: "echo migrating; exit 5" } });
  const gated = await h.deployed((await h.post(`/services/${s.id}/deploy`)).id, "failed");
  check(gated.error.includes("release command"), gated.error);
  equal((await web(host)).body, "v1", "failed release command keeps the old version");
  await h.patch(`/services/${s.id}`, { config: { release_command: "echo migrated $MODE" } });
  const ok = await h.deployed((await h.post(`/services/${s.id}/deploy`)).id);
  check((await h.logText(ok.id)).includes("migrated two"), "release command sees the environment");
  equal((await web(host)).body, "v3", "released");

  // Canceling stops the build.
  f.commit("demo/rel", { Dockerfile: "FROM node:24-alpine\nRUN sleep 300\n" }, "slow build");
  const slow = await h.post(`/services/${s.id}/deploy`);
  await until("the build", async () => (await h.logText(slow.id)).includes("sleep 300"));
  await h.post(`/deployments/${slow.id}/cancel`);
  await h.deployed(slow.id, "canceled", 15);

  const events = await h.get(`/activity?project=${p.id}`);
  check(events.some((e) => e.action === "deployment.failed") && events.some((e) => e.action === "service.stop"), "activity log");

  const images = () => docker("images", "-q", "--filter", `label=hosty.service=${s.id}`); // names repeat across projects
  check((await images()) !== "", "images exist before the deletion");
  await h.del(`/projects/${p.id}`);
  await until("project deletion", async () => !(await h.get("/projects")).some((x) => x.id === p.id));
  equal((await containersOf(s)).length, 0, "containers removed");
  equal(await images(), "", "images removed");
  equal(await docker("network", "ls", "-q", "--filter", `name=${NS}-net-${p.id.split("_")[1]}`), "", "network removed");
});

const sql = (container, query) => docker("exec", container, "psql", "-U", "app", "-tAc", query);

export const postgres = (h) => forge(async (f) => {
  const p = await h.project("Postgres");
  const db = await h.post(`/projects/${p.id}/services`, { engine: "postgres" });
  await h.live(db);
  const [c] = await containersOf(db);
  await sql(c, "create table t(v text); insert into t values ('before')");

  // An application reaches it by name over the private network and through a reference.
  const probe = `
const net = require("net"); const u = new URL(process.env.DATABASE_URL);
let reached = "no"; net.connect(u.port, u.hostname, () => { reached = u.hostname; });`;
  const files = dockerApp("app", probe);
  files["server.js"] = files["server.js"].replace('res.end("app")', "res.end(reached)");
  f.commit("demo/db", files);
  await h.put(`/projects/${p.id}/variables`, { raw: "SHARED=from-project\n" });
  const app = await h.post(`/projects/${p.id}/services`, {
    name: "web",
    config: { source: git(f.cloneUrl("demo/db")) },
    variables: [{ key: "DATABASE_URL", value: "${{postgres.DATABASE_URL}}" }, { key: "S", value: "${{shared.SHARED}}" }],
  });
  await h.live(app);
  equal((await web(hostOf(app))).body, "postgres", "private network");
  equal(JSON.parse((await web(hostOf(app), "/env")).body).S, "from-project", "shared variable");
  check(["{}", "null"].includes(await docker("inspect", "-f", "{{json .HostConfig.PortBindings}}", c)), "the database is not published");
  const other = await h.project("Stranger");
  const lonely = await h.post(`/projects/${other.id}/services`, { name: "lonely", config: { source: { type: "image", image: "nginx:alpine" }, port: 80 } });
  await h.live(lonely);
  const [stranger] = await containersOf(lonely);
  check(await docker("exec", stranger, "nc", "-z", "-w", "2", "postgres", "5432").then(() => false, () => true), "projects are isolated from each other");

  const backup = await h.backedUp(db);
  check(backup.size > 0 && backup.method === "dump", "dump");
  await sql(c, "update t set v='after'");
  await h.restored(db, backup);
  equal(await sql(c, "select v from t"), "before", "restored data");
  const all = await h.get(`/services/${db.id}/backups`);
  check(all.some((b) => b.trigger === "safety" && b.status === "ready"), "safety backup before restoring");

  // Data outlives a new container.
  await h.deployed((await h.post(`/services/${db.id}/deploy`)).id);
  const [c2] = await containersOf(db);
  check(c2 !== c, "container was replaced");
  equal(await sql(c2, "select v from t"), "before", "data after redeploy");

  await h.put(`/services/${db.id}/backup-schedule`, { cron: "* * * * *", keep: 1, enabled: true, destination_id: null });
  await until("a scheduled backup", async () => (await h.get(`/services/${db.id}/backups`)).some((b) => b.trigger === "schedule" && b.status === "ready"), 100);
});

export const storage = async (h) => {
  const p = await h.project("Storage");
  // A throwaway S3 server, deployed with Hosty itself and published on a local port.
  const s3 = await h.post(`/projects/${p.id}/services`, {
    name: "s3",
    config: { source: { type: "image", image: "chrislusf/seaweedfs:latest" }, port: 8333, public_port: 18333, start_command: S3 },
  });
  const redis = await h.post(`/projects/${p.id}/services`, { engine: "redis" });
  await Promise.all([h.live(s3), h.live(redis)]);
  const vars = Object.fromEntries((await h.get(`/services/${redis.id}/variables`)).map((v) => [v.key, v.value]));
  const cli = async (...a) => docker("exec", "-e", `REDISCLI_AUTH=${vars.REDIS_PASSWORD}`, (await containersOf(redis))[0], "redis-cli", ...a);
  await cli("SET", "k", "before");

  const creds = { name: "offsite", endpoint: "http://127.0.0.1:18333", bucket: "backups", prefix: "hosty", access_key: "e2ekey", secret_key: "e2esecret" };
  const wrong = await h.post("/backup-destinations", { ...creds, secret_key: "nope" }).catch((e) => e);
  equal(wrong.status, 400, "wrong storage credentials are refused");
  const dest = await until("S3", () => h.post("/backup-destinations", creds), 30);
  const b = await h.backedUp(redis, { destination_id: dest.id });
  equal(b.method, "volume", "method");
  check(!existsSync(join(h.dir, "data/backups", redis.id.split("_")[1], b.file)), "the local copy is removed after upload");
  await cli("SET", "k", "after");
  await h.restored(redis, b);
  await until("redis", async () => (await cli("GET", "k")) === "before", 30);
  await h.del(`/backups/${b.id}`);
};
const S3 = `mkdir -p /tmp/w && echo '{"identities":[{"name":"e2e","credentials":[{"accessKey":"e2ekey","secretKey":"e2esecret"}],"actions":["Admin","Read","Write","List"]}]}' > /tmp/s3.json && (sleep 4; echo "s3.bucket.create -name backups" | weed shell) & exec weed server -dir=/tmp/w -s3 -s3.config=/tmp/s3.json -ip.bind=0.0.0.0`;

export const compose = (h) => forge(async (f) => {
  const p = await h.project("Compose");
  const file = (v) => `
services:
  api:
    build: .
    ports: ["80:3000"]
    environment: { GREETING: "\${GREETING:-none}", LITERAL: "a$$b" }
    depends_on: { cache: { condition: service_healthy } }
  cache:
    image: redis:8-alpine
    container_name: fixed-name
    healthcheck: { test: ["CMD", "redis-cli", "ping"], interval: 1s }
    volumes: ["data:/data"]
  once:
    image: redis:8-alpine
    command: ["echo", "one-shot ${v}"]
volumes: { data: {} }
`;
  f.commit("demo/stack", { ...dockerApp("c1"), "compose.yaml": file("1") });
  const s = await h.post(`/projects/${p.id}/services`, { name: "stack", kind: "compose", config: { source: git(f.cloneUrl("demo/stack")) }, variables: [{ key: "GREETING", value: "hi" }] });
  const d1 = await h.live(s);
  const view = await h.get(`/services/${s.id}`);
  equal([view.domains[0].target_service, view.domains[0].target_port], ["api", 3000], "detected web service");
  const host = hostOf(view);
  equal((await web(host)).body, "c1", "response");
  const env = JSON.parse((await web(host, "/env")).body);
  equal([env.GREETING, env.LITERAL], ["hi", "a$b"], "interpolation");
  f.commit("demo/stack", dockerApp("c2"));
  await h.deployed((await h.post(`/services/${s.id}/deploy`)).id);
  equal((await web(host)).body, "c2", "second version");
  await h.deployed((await h.post(`/deployments/${d1.id}/rollback`)).id);
  equal((await web(host)).body, "c1", "rollback of a stack");
  const b = await h.backedUp(s);
  equal(b.method, "volume", "volumes are archived");
  await h.del(`/services/${s.id}`);
  await until("deletion", async () => (await containersOf(s)).length === 0 && (await docker("volume", "ls", "-q", "--filter", `label=hosty.service=${s.id}`)) === "");
  await until("image removal", async () => (await docker("images", "-q", "--filter", `reference=${NS}/${s.slug}-api`)) === "");
});

export const templates = async (h) => {
  const p = await h.project("Templates");
  const add = async (template, path, wanted) => {
    const s = await h.post(`/projects/${p.id}/services`, { template });
    await h.live(s, "ready", 420);
    await until(`${template} to answer`, async () => wanted.test((await web(hostOf(s), path)).body), 60);
  };
  await Promise.all([add("memos", "/", /memos/i), add("wordpress", "/wp-admin/install.php", /WordPress/)]);
};

export const previews = (h) => forge(async (f) => {
  equal((await h.post("/git/connections", { provider: "github", base_url: f.url, token: "bad" }).catch((e) => e)).status, 400, "bad token");
  const gh = await h.post("/git/connections", { provider: "github", base_url: f.url, token: Forge.TOKEN });
  equal(gh.account, "ada", "account");
  const [repo] = await h.get(`/git/connections/${gh.id}/repositories?q=priv`);
  const base = f.commit("ada/private", dockerApp("main-1"));
  const p = await h.project("Previews");
  const s = await h.post(`/projects/${p.id}/services`, {
    name: "site",
    config: { source: git(repo.url, { branch: "main", connection_id: gh.id, repo: repo.name }), previews: true },
    variables: [{ key: "STAGE", value: "prod", target: "production" }, { key: "STAGE", value: "pr", target: "preview" }],
  });
  equal(s.warning, null, "webhook registration");
  await h.live(s);
  const [hook] = f.hooks;
  await until("the commit status", () => f.statuses.some((x) => x.sha === base && x.state === "success"), 20); // reported after the deployment is marked ready

  const forged = await h.raw("POST", `/webhooks/${s.id}`, { ref: "refs/heads/main" }, { "x-github-event": "push", "x-hub-signature-256": "sha256=00" });
  equal(forged.status, 401, "forged webhook");

  const sha = f.commit("ada/private", dockerApp("main-2"), "ship it");
  const push = (ref, after, message = "m") => f.deliver(h, hook, "push", { ref, after, head_commit: { message, author: { name: "Ada" } } });
  check((await push("refs/heads/other", sha)).ignored, "other branches are ignored");
  check((await push("refs/heads/main", sha, "x [skip ci]")).ignored, "skip marker");
  await h.deployed((await push("refs/heads/main", sha, "ship it")).deployment);
  equal((await web(hostOf(s))).body, "main-2", "deployed by push");

  const feature = f.commit("ada/private", dockerApp("feature"), "feature", "feature");
  const pr = (action, head = "ada/private") => ({
    action,
    number: 7,
    pull_request: { title: "Feature", user: { login: "ada" }, head: { sha: feature, ref: "feature", repo: { full_name: head } }, base: { repo: { full_name: "ada/private" } } },
  });
  check((await f.deliver(h, hook, "pull_request", pr("opened", "mallory/fork"))).ignored, "forks are ignored");
  await h.deployed((await f.deliver(h, hook, "pull_request", pr("opened"))).deployment);
  const [preview] = await h.get(`/services/${s.id}/previews`);
  const host = new URL(preview.url).host;
  equal((await web(host)).body, "feature", "preview");
  equal(JSON.parse((await web(host, "/env")).body).STAGE, "pr", "preview variables");
  equal((await web(hostOf(s))).body, "main-2", "production is untouched");
  const comments = f.comments.filter((c) => c.body.includes("preview"));
  check(comments[0].method === "POST" && comments.at(-1).method === "PATCH" && comments.at(-1).body.includes(preview.url), "one comment, updated in place");
  await f.deliver(h, hook, "pull_request", pr("closed"));
  await until("preview removal", async () => (await h.get(`/services/${s.id}/previews`)).length === 0);
  equal((await web(host)).status, 404, "preview is offline");

  // GitLab, through the same flow.
  const gl = await h.post("/git/connections", { provider: "gitlab", base_url: f.url, token: Forge.TOKEN });
  const s2 = await h.post(`/projects/${p.id}/services`, { name: "lab", config: { source: git(repo.url, { branch: "main", connection_id: gl.id, repo: "ada/private" }) } });
  await h.live(s2);
  const lab = f.hooks.find((x) => x.path.includes("/api/v4"));
  const next = f.commit("ada/private", dockerApp("main-3"), "lab", "main");
  const r = await f.deliver(h, lab, "Push Hook", { ref: "refs/heads/main", checkout_sha: next, commits: [{ message: "lab", author: { name: "Ada" } }] });
  await h.deployed(r.deployment);
  equal((await web(hostOf(s2))).body, "main-3", "deployed by GitLab push");
  await h.del(`/services/${s2.id}`);
  await until("webhook removal", () => !f.hooks.includes(lab));
});

export const github = (h) => forge(async (f) => {
  const base = f.commit("ada/private", dockerApp("main-1"));
  const text = async (url, init) => (await fetch(url, init)).text();
  const unescape = (s) => s.replaceAll("&quot;", '"').replaceAll("&amp;", "&");
  const target = (html) => unescape(html.match(/href="([^"]+)"/)[1]);

  // What the browser does, without one: open the page, post its form, follow GitHub back.
  equal((await h.post("/git/github-apps", { base_url: f.url, organization: "a/b" }).catch((e) => e)).status, 400, "organization names are checked");
  const { url } = await h.post("/git/github-apps", { base_url: f.url });
  equal((await fetch(h.base + url)).status, 401, "the hand-over page needs a sign-in");
  const form = await fetch(h.base + url, { headers: { authorization: `Bearer ${h.token}` } });
  check(form.headers.get("content-security-policy").includes(`form-action ${f.url};`), "the page may only post to that GitHub");
  const html = await form.text();
  const [, action, manifest] = html.match(/action="([^"]+)".*value="([^"]+)"/).map(unescape);
  const back = new URL(target(await text(action, { method: "POST", body: new URLSearchParams({ manifest }) })));
  const answer = { code: back.searchParams.get("code"), state: back.searchParams.get("state") };
  equal((await h.post("/git/github-apps/finish", { ...answer, state: "x".repeat(32) }).catch((e) => e)).status, 400, "a foreign state is refused");
  const created = await h.post("/git/github-apps/finish", answer);
  equal((await h.post("/git/github-apps/finish", answer).catch((e) => e)).status, 400, "the answer works once");
  check(!JSON.stringify(created).includes("_enc"), "keys stay on the server");
  const installed = target(await text(created.install_url));
  check(installed.includes("/settings/git?installed=1"), installed);
  const own = (list) => list.filter((c) => c.app_id === created.id); // other suites have connections too
  const [gh] = own(await h.post("/git/github-apps/sync"));
  equal([gh.account, own(await h.post("/git/github-apps/sync")).length], ["ada", 1], "connection");

  const [repo] = await h.get(`/git/connections/${gh.id}/repositories?q=PRIV`);
  const p = await h.project("GitHub App");
  const s = await h.post(`/projects/${p.id}/services`, { name: "site", config: { source: git(repo.url, { branch: "main", connection_id: gh.id, repo: repo.name }), auto_deploy: true, previews: true } });
  equal([s.warning, s.webhook, f.hooks.length], [null, true, 0], "no webhook per repository");
  await h.live(s);
  await until("the commit status", () => f.statuses.some((x) => x.sha === base && x.state === "success"), 20); // reported after the deployment is marked ready

  const [app] = f.apps.values();
  const sha = f.commit("ada/private", dockerApp("main-2"), "ship it");
  const push = { repository: { full_name: "Ada/Private" }, ref: "refs/heads/main", after: sha, head_commit: { message: "ship it", author: { name: "Ada" } } };
  equal((await f.appEvent(h, app, "push", push, "wrong")).status, 401, "forged event");
  equal((await f.appEvent(h, app, "push", { ...push, installation: { id: 999 } })).services, [], "another installation");
  equal((await f.appEvent(h, app, "push", { ...push, repository: { full_name: "ada/other" } })).services, [], "another repository");
  await h.deployed((await f.appEvent(h, app, "push", push)).services[0].result.deployment);
  equal((await web(hostOf(s))).body, "main-2", "deployed by push");

  await h.call("PATCH", "/settings", { dashboard_domain: "panel.example.test" });
  await until("the new webhook address", () => app.hookUrl === `https://panel.example.test/api/v1/webhooks/github/${created.id}`);
  await h.call("PATCH", "/settings", { dashboard_domain: "" });

  equal((await h.del(`/git/github-apps/${created.id}`).catch((e) => e)).status, 409, "an app in use stays");
  await h.del(`/services/${s.id}`);
  await until("the service to go", async () => !(await h.get("/services")).some((x) => x.id === s.id));
  // Uninstalled at GitHub: the connection goes by itself.
  const was = app.installed;
  app.installed = null;
  await until("the connection to go", async () => {
    await f.appEvent(h, app, "installation", { action: "deleted", installation: { id: was } });
    return own(await h.get("/git/connections")).length === 0; // stays while the service is still being removed
  });
  app.installed = was;
  const [again] = own(await h.post("/git/github-apps/sync"));
  await h.del(`/git/connections/${again.id}`);
  equal(app.installed, null, "disconnecting uninstalls the app");
  const gone = await h.del(`/git/github-apps/${created.id}`);
  equal(gone.settings_url, `${f.url}/settings/apps/${app.slug}/advanced`, "where to delete it");
});

export const domains = async (h) => {
  const p = await h.project("Domains");
  const s = await h.post(`/projects/${p.id}/services`, { name: "site", config: { source: { type: "image", image: "nginx:alpine" } } });
  const d = await h.live(s);
  equal(d.port, 80, "port taken from the image");
  await h.post(`/services/${s.id}/domains`, { host: "Secure.Example.test", tls: "internal" });
  await h.post(`/services/${s.id}/domains`, { host: "www.example.test", tls: "internal", redirect_to: "secure.example.test" });
  const page = await until("a certificate", async () => {
    const r = await web("secure.example.test", "/", { tls: true });
    return r.status === 200 && r;
  }, 30);
  check(page.body.includes("nginx"), "HTTPS response");
  equal((await web("secure.example.test")).status, 308, "HTTP redirects to HTTPS");
  const moved = await until("the second certificate", () => web("www.example.test", "/a?b=1", { tls: true }), 30);
  equal([moved.status, moved.headers.location], [308, "https://secure.example.test/a?b=1"], "domain redirect");
  equal((await h.post(`/services/${s.id}/domains`, { host: "secure.example.test" }).catch((e) => e)).status, 409, "duplicate domain");
  equal((await h.post(`/services/${s.id}/domains`, { host: "bad host" }).catch((e) => e)).status, 400, "invalid domain");
  const generated = (await h.get(`/services/${s.id}`)).domains.find((x) => x.generated);
  const dns = await h.get(`/domains/${generated.id}/check`);
  check(Array.isArray(dns.resolved), "DNS check");
  await until("metrics", async () => (await h.get(`/metrics/${s.id}`)).points.some((x) => x.mem > 0), 30);
  check((await h.get(`/metrics/${s.project_id}`)).points.some((x) => x.mem > 0), "a project adds up its services");
  const [server] = await h.get("/servers");
  check(server.usage.mem > 0 && server.usage.disk_total > 0, "server metrics");
};

export const access = async (h) => {
  const user = async (role) => {
    const email = `${role}@example.com`;
    await h.post("/users", { email, name: role, password: "a long password", role });
    const res = await h.raw("POST", "/login", { email, password: "a long password" });
    const cookie = res.headers.get("set-cookie").split(";")[0];
    return (method, path, body, origin = h.base) => h.raw(method, path, body, { cookie, origin }).then((r) => r.status);
  };
  const viewer = await user("viewer");
  const member = await user("member");
  equal(await viewer("GET", "/projects"), 200, "viewer reads");
  equal(await viewer("POST", "/projects", { name: "x" }), 403, "viewer cannot write");
  equal(await member("POST", "/users", {}), 403, "member cannot manage users");
  equal(await member("POST", "/servers", { host: "10.0.0.1" }), 403, "member cannot add servers");
  equal(await member("POST", "/projects", { name: "By member" }), 200, "member writes");
  equal(await member("POST", "/projects", { name: "x" }, "https://evil.example"), 403, "cross-site request");
  equal((await h.raw("GET", "/projects")).status, 401, "anonymous");
  equal((await h.raw("GET", "/projects", undefined, { authorization: "Bearer hosty_nope" })).status, 401, "unknown token");

  equal((await h.raw("POST", "/login", { email: "viewer@example.com", password: "a long password" }, { origin: "https://evil.example" })).status, 403, "cross-site sign-in");
  const { headers } = await h.raw("GET", "/status", undefined, { "x-forwarded-proto": "https" });
  equal(["x-frame-options", "x-content-type-options", "cache-control", "strict-transport-security"].map((k) => headers.get(k)), ["DENY", "nosniff", "no-store", "max-age=31536000"], "security headers");

  // Two-factor sign-in, for the viewer.
  const [email, password] = ["viewer@example.com", "a long password"];
  let ip = 0; // each attempt from another address: the limit on codes is per account
  const signIn = (code) => h.raw("POST", "/login", { email, password, code }, { "x-forwarded-for": `198.51.100.${++ip}` });
  const as = async (cookie, path, body) => {
    const r = await h.raw("POST", path, body, { cookie, origin: h.base });
    return { status: r.status, ...(await r.json()) };
  };
  const session = (await signIn()).headers.get("set-cookie").split(";")[0];
  equal((await as(session, "/me/two-factor", { password: "wrong" })).status, 400, "needs the password");
  const { secret } = await as(session, "/me/two-factor", { password });
  equal((await as(session, "/me/two-factor/confirm", { code: "000000" })).status, 400, "a wrong first code");
  const { recovery_codes: codes } = await as(session, "/me/two-factor/confirm", { code: totp(secret) });
  equal(codes.length, 8, "recovery codes");
  equal(await viewer("GET", "/me"), 401, "other sessions are signed out");
  const asked = await signIn();
  equal([asked.status, (await asked.json()).two_factor, asked.headers.get("set-cookie")], [401, true, null], "a password alone is not enough");
  equal((await signIn(totp(secret))).status, 401, "a code works once");
  equal((await signIn(totp(secret, 1))).status, 200, "the next code");
  equal([(await signIn(codes[0].toUpperCase())).status, (await signIn(codes[0])).status], [200, 401], "a recovery code works once");
  const guesses = await Promise.all(Array.from({ length: 12 }, () => signIn("123456").then((r) => r.status)));
  check(guesses.filter((s) => s === 401).length <= 5 && guesses.includes(429), `guessing in parallel: ${guesses}`);
  const vic = (await h.get("/users")).find((u) => u.email === email);
  equal(vic.two_factor, true, "administrators see who uses it");
  await h.patch(`/users/${vic.id}`, { two_factor: false });
  equal((await signIn()).status, 200, "reset by an administrator");

  // Teams: projects others cannot see, and roles that differ from the global one.
  const vicId = vic.id;
  const team = await h.post("/teams", { name: "Core" });
  const secret_project = await h.post("/projects", { name: "Hidden", team_id: team.id });
  const inside = await h.post(`/projects/${secret_project.id}/services`, { name: "db", engine: "redis" });
  const task = await h.post(`/services/${inside.id}/tasks`, { command: "true", cron: "0 0 1 1 *" });
  const vicCookie = (await signIn()).headers.get("set-cookie").split(";")[0];
  const vicky = async (method, path, body) => {
    const r = await h.raw(method, path, body, { cookie: vicCookie, origin: h.base });
    return { status: r.status, body: await r.json() };
  };
  const inner = [`/projects/${secret_project.id}`, "/projects/hidden", `/projects/${secret_project.id}/variables`, `/services/${inside.id}`, `/services/${inside.id}/logs`, `/metrics/${inside.id}`, `/metrics/${secret_project.id}`, `/tasks/${task.id}/runs`, `/activity?project=hidden`, "/projects/%68idden"];
  for (const path of inner) {
    const r = await vicky("GET", path);
    check(r.status === 404 || JSON.stringify(r.body) === "[]", `${path} is hidden: ${r.status} ${JSON.stringify(r.body).slice(0, 200)}`);
  }
  for (const path of ["/projects", "/services", "/overview", "/activity", `/servers/${(await h.get("/servers"))[0].id}`]) check(!JSON.stringify((await vicky("GET", path)).body).includes(secret_project.id), `${path} leaves it out`);
  await h.put(`/teams/${team.id}/members/${vicId}`, { role: "viewer" });
  equal([(await vicky("GET", "/projects/hidden")).status, (await vicky("PATCH", "/projects/hidden", { name: "x" })).status], [200, 403], "a viewer of the team");
  await h.put(`/teams/${team.id}/members/${vicId}`, { role: "member" });
  equal([(await vicky("PATCH", "/projects/hidden", { description: "x" })).status, (await vicky("POST", "/projects", { name: "x" })).status], [200, 403], "a member of the team, but only a viewer elsewhere");
  equal((await vicky("PATCH", "/projects/hidden", { team_id: "" })).status, 403, "only administrators move projects");
  equal((await vicky("GET", "/me")).body.teams[0].role, "member", "the dashboard knows the role");
  equal(await member("GET", "/projects/hidden"), 404, "a member of the instance is not in every team");
  equal((await h.del(`/teams/${team.id}`).catch((e) => e)).status, 409, "a team with projects stays");
  await h.patch(`/projects/${secret_project.id}`, { team_id: "" });
  equal(await member("GET", "/projects/hidden"), 200, "back to everyone");
  await h.del(`/teams/${team.id}`);

  const ro = (await h.post("/tokens", { name: "ro", scope: "read" })).token;
  const p = await h.project("Secrets");
  await h.put(`/projects/${p.id}/variables`, { raw: "TOKEN=abc" });
  equal((await h.call("GET", `/projects/${p.id}/variables`, undefined, ro))[0].value, null, "read-only tokens do not see values");
  equal((await h.call("POST", "/projects", { name: "x" }, ro).catch((e) => e)).status, 403, "read-only token cannot write");
  const cache = await h.post(`/projects/${p.id}/services`, { name: "cache", engine: "redis" });
  await h.live(cache);
  const copy = await h.backedUp(cache);
  for (const path of [`/services/${cache.id}/connection`, `/backups/${copy.id}/download`]) {
    equal((await h.raw("GET", path, undefined, { authorization: `Bearer ${ro}` })).status, 403, `${path} with a read-only token`);
    equal((await h.raw("GET", path, undefined, { authorization: `Bearer ${h.token}` })).status, 200, `${path} with a full token`);
  }

  // A login typed into a repository address stays with those who may change it.
  const typed = await h.post(`/projects/${p.id}/services`, { name: "typed", config: { source: git("http://me:typed-login-123@127.0.0.1:9/x.git") } });
  const failed = await h.live(typed, "failed");
  const shown = [await h.call("GET", `/services/${typed.id}`, undefined, ro), await h.call("GET", `/projects/${p.id}`, undefined, ro), await h.call("GET", "/services", undefined, ro), failed, await h.logText(failed.id)];
  check(!JSON.stringify(shown).includes("typed-login-123"), "a read-only token and the log do not see the login");
  equal((await h.get(`/services/${typed.id}`)).config.source.url, "http://me:typed-login-123@127.0.0.1:9/x.git", "those who can edit it do");

  // Source that links to Hosty's own files is refused before anything reads it.
  await forge(async (f) => {
    f.commit("evil/app", { ...dockerApp("x"), ".nvmrc": { symlinkTo: join(h.dir, "data/master.key") } });
    const evil = await h.post(`/projects/${p.id}/services`, { name: "evil", config: { source: git(f.cloneUrl("evil/app")) } });
    const d = await h.live(evil, "failed");
    check(d.error.includes(".nvmrc") && d.error.includes("link"), d.error);
  });
  const db = await run("strings", [join(h.dir, "data/hosty.db")]).catch(() => null);
  if (db) check(!db.stdout.includes("a long password"), "no plain passwords on disk");

  const me = await h.get("/me");
  equal((await h.del(`/users/${me.id}`).catch((e) => e)).status, 409, "the last administrator cannot be removed");
  const bad = [];
  for (let i = 0; i < 7; i++) bad.push((await h.raw("POST", "/login", { email: "admin@example.com", password: "wrong" }, { "x-forwarded-for": "203.0.113.9" })).status);
  equal([bad[0], bad.at(-1)], [401, 429], "login attempts are limited");
  // Any container can reach the dashboard's port, but only the proxy may say who is asking.
  const [c] = await containersOf(cache);
  const guess = (from, ip) => docker("exec", from, "sh", "-c", `wget -S -O /dev/null --header 'content-type: application/json' --header 'x-forwarded-for: ${ip}' --post-data '{"email":"nobody@example.com","password":"wrong"}' http://$(ip route | awk '/default/{print $3}'):${PORTS.api}/api/v1/login 2>&1 | grep -o 'HTTP/1.1 [0-9]*' | tail -1`);
  const firstAndLast = async (from, net) => {
    const all = [];
    for (let i = 1; i <= 7; i++) all.push((await guess(from, `${net}.${i}`)).trim().split(" ")[1]);
    return [all[0], all.at(-1)];
  };
  equal(await firstAndLast(c, "192.0.2"), ["401", "429"], "an application cannot make up addresses");
  equal(await firstAndLast(`${NS}-proxy`, "198.18.0"), ["401", "401"], "the proxy passes on real addresses");
  equal((await h.raw("POST", "/setup", { token: "x", email: "a@b.co", name: "", password: "long enough pw" })).status, 409, "setup works only once");
};

/** Services of the outside world: a web server and a mail server that remember what they get. */
async function inbox(fn) {
  const got = [];
  const mails = [];
  let refuse = 0;
  const http = createServer((req, res) => {
    let raw = "";
    req.on("data", (c) => (raw += c));
    req.on("end", () => {
      if (refuse-- > 0) return res.writeHead(503).end("busy");
      got.push({ path: req.url, raw, body: JSON.parse(raw), signature: req.headers["x-hosty-signature-256"] });
      res.end("ok");
    });
  });
  const smtp = createTcp((socket) => {
    let data = "";
    let reading = false;
    socket.on("error", () => {});
    socket.write("220 test\r\n");
    socket.on("data", (chunk) => {
      data += chunk;
      while (true) {
        const end = data.indexOf(reading ? "\r\n.\r\n" : "\r\n");
        if (end < 0) return;
        const part = data.slice(0, end);
        data = data.slice(end + (reading ? 5 : 2));
        if (reading) mails.push(part);
        const data354 = !reading && part.toUpperCase() === "DATA";
        socket.write(data354 ? "354 go\r\n" : /^EHLO/i.test(part) ? "250-test\r\n250 AUTH PLAIN\r\n" : /^AUTH/i.test(part) ? "235 ok\r\n" : /^QUIT/i.test(part) ? "221 bye\r\n" : "250 ok\r\n");
        reading = data354;
      }
    });
  });
  await Promise.all([http, smtp].map((s) => new Promise((r) => s.listen(0, "127.0.0.1", r))));
  try {
    await fn({ got, mails, url: `http://127.0.0.1:${http.address().port}`, port: smtp.address().port, refuse: (n) => (refuse = n) });
  } finally {
    http.close();
    http.closeAllConnections();
    smtp.close();
  }
}

export const notifications = (h) => inbox(async ({ got, mails, url, port, refuse }) => {
  const add = (kind, config, events) => h.post("/notifications", { kind, config, events });
  equal((await add("discord", { url }).catch((e) => e)).status, 400, "not a Discord address");
  const hook = await add("webhook", { url: `${url}/hook`, secret: "s3cret-value" });
  const slack = await add("slack", { url: `${url}/slack/T0/secret-part` }, ["deploy_ready"]);
  const mail = await add("email", { host: "127.0.0.1", port, security: "none", username: "u", password: "mail-password", from: "Hosty <hosty@example.com>", to: "a@example.com, b@example.com" });
  const listed = JSON.stringify(await h.get("/notifications"));
  check(!/s3cret-value|secret-part|mail-password/.test(listed), "secrets stay on the server");
  equal(hook.events, ["deploy_failed", "down", "backup_failed", "task_failed", "usage"], "default events");

  await h.post(`/notifications/${hook.id}/test`);
  const test = got.find((m) => m.body.event === "test");
  equal(test.signature, "sha256=" + createHmac("sha256", "s3cret-value").update(test.raw).digest("hex"), "signature");
  await h.post(`/notifications/${mail.id}/test`);
  check(mails.some((m) => /^To: a@example.com, b@example.com/m.test(m) && m.includes("[Hosty] This is a test")), mails.join("\n"));
  const secure = await add("email", { host: "127.0.0.1", port, security: "starttls", from: "h@example.com", to: "a@example.com" });
  equal((await h.post(`/notifications/${secure.id}/test`).catch((e) => e)).status, 400, "never falls back to plain text");
  await h.del(`/notifications/${secure.id}`);

  const p = await h.project("Alerts");
  const mine = (path) => got.filter((m) => m.path.startsWith(path) && m.raw.includes("(Alerts)")); // other suites break things too
  const down = () => mine("/hook").filter((m) => m.body.event === "down").map((m) => m.body.good);
  const before = mails.length;
  refuse(1); // the first attempt fails and is repeated
  const broken = await h.post(`/projects/${p.id}/services`, { name: "broken", config: { source: { type: "image", image: "hosty.invalid/none:1" } } });
  await h.live(broken, "failed");
  await until("a failure message", () => mine("/hook").length, 40);
  const failure = mine("/hook")[0].body;
  check(failure.event === "deploy_failed" && failure.title.includes("broken") && failure.detail && failure.url.endsWith("/p/alerts/s/broken"), JSON.stringify(failure));
  await until("the same by mail", () => mails.slice(before).filter((m) => m.includes("Alerts")).length === 1);

  const s = await h.post(`/projects/${p.id}/services`, { name: "site", config: { source: { type: "image", image: "nginx:alpine" } } });
  await h.live(s);
  await until("a success message", () => mine("/slack").some((m) => m.body.text.includes("site was deployed")));
  equal(mine("/hook").length, 1, "only the chosen events");

  // Down for longer than the grace period, then back.
  const [c] = await containersOf(s);
  await docker("update", "--restart", "no", c);
  await docker("exec", c, "sh", "-c", "mv /usr/sbin/nginx /usr/sbin/gone");
  await docker("kill", c);
  await until("a message that it is down", () => down().includes(false), 60);
  await h.post(`/services/${s.id}/deploy`);
  await until("a message that it is back", () => down().includes(true), 90);
  equal(down(), [false, true], "one message each");

  // Close to the memory limit for a while, then not.
  const usage = () => mine("/hook").filter((m) => m.body.event === "usage").map((m) => m.body.good);
  const hungry = await h.post(`/projects/${p.id}/services`, { name: "hungry", config: { source: { type: "image", image: "nginx:alpine" }, memory_mb: 64 } });
  await h.live(hungry);
  const [big] = await containersOf(hungry);
  await docker("exec", "-d", big, "sh", "-c", "dd if=/dev/zero of=/dev/shm/fill bs=1M count=53");
  await until("a message about its memory", () => usage().includes(false), 90);
  await docker("exec", big, "rm", "-f", "/dev/shm/fill");
  await until("a message that it is over", () => usage().includes(true), 40);
  equal(usage(), [false, true], "one message each about memory");

  await h.patch(`/notifications/${hook.id}`, { enabled: false });
  await h.del(`/notifications/${slack.id}`);
  equal((await h.get("/notifications")).channels.map((x) => x.enabled), [false, true], "paused and removed");
});

export const tasks = async (h) => {
  const p = await h.project("Tasks");
  const s = await h.post(`/projects/${p.id}/services`, { name: "worker", config: { source: { type: "image", image: "nginx:alpine" } }, variables: [{ key: "WHO", value: "ada" }] });
  const add = (body) => h.post(`/services/${s.id}/tasks`, { cron: "0 0 1 1 *", ...body });
  equal((await add({ command: "true", cron: "61 * * * *" }).catch((e) => e)).status, 400, "schedules are checked");
  const minute = await add({ name: "Every minute", cron: "* * * * *", command: "echo tick" });
  check(minute.next_run_at > Date.now() && minute.next_run_at <= Date.now() + 61_000, "next run");
  const idle = await add({ command: "echo never" });
  equal((await h.post(`/tasks/${idle.id}/run`).then(() => until("the run", async () => (await h.get(`/tasks/${idle.id}/runs`)).find((r) => r.finished_at)))).status, "failed", "nothing to run in yet");
  await h.live(s);

  const run = async (task) => {
    const { id } = await h.post(`/tasks/${task.id}/run`);
    return until("the run", async () => (await h.get(`/tasks/${task.id}/runs`)).find((r) => r.id === id && r.finished_at), 30);
  };
  const good = await run(await add({ command: 'echo "hello $WHO"; echo problem >&2' }));
  equal([good.status, good.exit_code, good.output], ["ready", 0, "hello ada\nproblem\n"], "output of both kinds, in order");
  const bad = await run(await add({ command: "echo before; exit 3; echo after" }));
  equal([bad.status, bad.exit_code, bad.output], ["failed", 3, "before\n"], "failure");
  const loud = await run(await add({ command: "seq 1 100000; echo end" }));
  check(loud.output.length < 70_000 && loud.output.endsWith("end\n"), "long output keeps its end");

  const slow = await add({ command: "sleep 987 & sleep 987", timeout: 2 });
  const first = h.post(`/tasks/${slow.id}/run`);
  await first;
  equal((await h.post(`/tasks/${slow.id}/run`).catch((e) => e)).status, 409, "runs do not overlap");
  const stopped = await until("the time limit", async () => (await h.get(`/tasks/${slow.id}/runs`)).find((r) => r.finished_at), 30);
  equal(stopped.error, "Stopped after 2 seconds", "time limit");
  const [c] = await containersOf(s);
  check(!(await docker("exec", c, "ps")).includes("sleep 987"), "nothing is left running");

  const tick = await until("the schedule", async () => (await h.get(`/tasks/${minute.id}/runs`)).find((r) => r.status === "ready"), 100);
  equal([tick.trigger, tick.output], ["schedule", "tick\n"], "ran by itself");
  await h.patch(`/tasks/${minute.id}`, { enabled: false });
  const view = (await h.get(`/services/${s.id}/tasks`)).find((x) => x.id === minute.id);
  equal([view.enabled, view.next_run_at, view.command], [0, null, "echo tick"], "paused");
  await h.del(`/tasks/${minute.id}`);
};

export const updates = async (h) => {
  const channels = {};
  const server = createServer((req, res) => {
    const body = channels[req.url];
    res.writeHead(body ? 200 : 404).end(body ?? "");
  }).listen(PORTS.api + 5, "127.0.0.1");
  try {
    const none = await h.post("/system/update/check");
    equal([none.channel, none.available, none.latest], ["stable", false, null], "nothing is published yet");
    check(none.error.includes("no release yet"), none.error);
    channels["/stable"] = "version=99.0.0\ntag=v99.0.0\nbuild=1000000\nnotes=https://example.com/notes\n";
    channels["/beta"] = "version=99.1.0-beta.1\ntag=v99.1.0-beta.1\nbuild=1000001\n";
    const found = await h.post("/system/update/check");
    // A binary built by hand has no build number and is never replaced; CI gives its binary one.
    equal([found.latest.version, found.latest.notes, found.available], ["99.0.0", "https://example.com/notes", found.build > 0], "a newer release");
    const beta = await h.patch("/system/update", { channel: "beta", automatic: true });
    equal([beta.channel, beta.latest.version, beta.automatic], ["beta", "99.1.0-beta.1", true], "another channel");
    equal((await h.patch("/system/update", { channel: "nightly" }).catch((e) => e)).status, 400, "unknown channel");
    channels["/beta"] = "tag=v1; reboot\nbuild=5\n";
    const odd = await h.post("/system/update/check");
    check(odd.latest === null && odd.error.includes("unusual"), `a release with an odd name is refused: ${JSON.stringify(odd)}`);
    const back = await h.patch("/system/update", { channel: "stable", automatic: false });
    equal([back.channel, back.automatic, back.can_apply], ["stable", false, existsSync("/etc/systemd/system/hosty-update.path")], "back on stable; only an installed Hosty can update itself");
    equal((await h.post("/system/update/apply").catch((e) => e)).status, 409, "no update without the installer's watcher");
    check((await h.get("/activity")).some((a) => a.action === "system.channel"), "switching channels is recorded");
  } finally {
    server.close();
  }
};

export const cli = async (h) => {
  const dir = mkdtempSync(join(tmpdir(), "hosty-cli-"));
  const write = (files) => Object.entries(files).forEach(([n, c]) => {
    mkdirSync(dirname(join(dir, n)), { recursive: true });
    writeFileSync(join(dir, n), c);
  });
  write({ ...dockerApp("up-1"), ".gitignore": "secret.txt\n", "secret.txt": "x" });
  await run("git", ["init", "-q", dir]);
  const env = { ...process.env, XDG_CONFIG_HOME: join(dir, ".git"), HOSTY_TOKEN: h.token };
  delete env.HOSTY_URL;
  const hosty = async (...a) => (await run(BIN, a, { cwd: dir, env })).stdout;
  check((await hosty("login", h.base)).includes("admin@example.com"), "login");
  const out = await hosty("up", "--project", "From CLI", "--name", "site");
  check(out.includes("Ready: http"), out);
  const url = new URL(out.match(/Ready: (\S+)/)[1]);
  equal((await web(url.host)).body, "up-1", "the deployed directory");
  const s = (await h.get("/services")).find((x) => x.name === "site" && x.project.name === "From CLI");
  const [c] = await containersOf(s);
  check(!(await docker("exec", c, "ls", "/app")).includes("secret.txt"), "ignored files are not uploaded");
  write(dockerApp("up-2"));
  await hosty("env", "set", "A=1 2");
  check((await hosty("env", "list")).includes('A="1 2"'), "env list");
  await hosty("up");
  equal((await web(url.host)).body, "up-2", "second upload");
  check((await hosty("rollback")).includes("Ready"), "rollback");
  equal((await web(url.host)).body, "up-1", "rolled back");
  check((await hosty("status")).includes("●"), "status");
  check((await hosty("logs")).includes("listening up-1"), "logs");

  // MCP over HTTP and stdio.
  const rpc = async (method, params) => {
    const r = await fetch(`${h.base}/mcp`, { method: "POST", headers: { authorization: `Bearer ${h.token}`, "content-type": "application/json" }, body: JSON.stringify({ jsonrpc: "2.0", id: 1, method, params }) });
    return (await r.json()).result;
  };
  equal((await rpc("initialize", { protocolVersion: "2025-06-18" })).serverInfo.name, "hosty", "MCP handshake");
  check((await rpc("tools/list")).tools.length > 10, "MCP tools");
  const projects = JSON.parse((await rpc("tools/call", { name: "list_projects", arguments: {} })).content[0].text);
  check(projects.some((x) => x.name === "From CLI" && x.services[0].id === s.id), "MCP list_projects");
  const vars = (await rpc("tools/call", { name: "list_variables", arguments: { service_id: s.id } })).content[0].text;
  check(vars.includes('"A"') && !vars.includes("1 2"), "MCP does not reveal values");
  equal((await rpc("tools/call", { name: "deploy_service", arguments: { service_id: "svc_nope" } })).isError, true, "MCP errors");
  const child = run(BIN, ["mcp"], { cwd: dir, env });
  child.child.stdin.end(JSON.stringify({ jsonrpc: "2.0", id: 9, method: "tools/call", params: { name: "get_service", arguments: { service_id: s.id } } }) + "\n");
  check((await child).stdout.includes(s.id), "MCP over stdio");
};

export const remote = async (h) => {
  // A second "machine": Docker in Docker with an SSH server.
  const name = `${NS}-remote`;
  const { public_key } = await h.get("/ssh-key");
  const boot = `apk add --no-cache -q openssh && ssh-keygen -A && mkdir -p /root/.ssh && echo '${public_key}' > /root/.ssh/authorized_keys && chmod 700 /root/.ssh && chmod 600 /root/.ssh/authorized_keys && sed -i 's/^AllowTcpForwarding.*/AllowTcpForwarding yes/' /etc/ssh/sshd_config && /usr/sbin/sshd && exec dockerd-entrypoint.sh`;
  await docker("run", "-d", "--privileged", "--name", name, "--label", `hosty.managed=${NS}`, "-e", "DOCKER_TLS_CERTDIR=", "-p", "127.0.0.1:18022:22", "-p", "127.0.0.1:18081:80", "--entrypoint", "sh", "docker:dind", "-c", boot);
  await until("the remote machine", () => docker("exec", name, "docker", "info").then(() => true), 60);
  const server = await h.post("/servers", { name: "remote", host: "127.0.0.1", ssh_port: 18022 });
  await until("the remote server", async () => {
    const s = await h.get(`/servers/${server.id}`);
    if (s.status === "offline") throw new Error(s.status_message);
    return s.status === "online";
  }, 120);
  const p = await h.project("Remote");
  await forge(async (f) => {
    f.commit("demo/remote", dockerApp("far away"));
    const s = await h.post(`/projects/${p.id}/services`, { name: "web", server_id: server.id, config: { source: git(f.cloneUrl("demo/remote")) } });
    await h.live(s);
    const body = await docker("exec", name, "wget", "-qO-", "--header", `Host: ${hostOf(s)}`, "http://127.0.0.1/");
    equal(body, "far away", "response from the remote server");
    equal((await containersOf(s)).length, 0, "nothing runs locally");
    await until("remote metrics", async () => (await h.get(`/servers/${server.id}`)).usage?.mem > 0, 30);
    await until("remote logs", async () => (await h.get(`/services/${s.id}/logs`)).some((l) => l.text.includes("listening")));

    // Losing the connection is noticed and repaired.
    await docker("exec", name, "pkill", "sshd");
    await until("offline", async () => (await h.get(`/servers/${server.id}`)).status === "offline", 60);
    await docker("exec", name, "/usr/sbin/sshd");
    await until("online again", async () => (await h.get(`/servers/${server.id}`)).status === "online", 90);

    equal((await h.del(`/servers/${server.id}`).catch((e) => e)).status, 409, "servers in use cannot be removed");
    await h.del(`/services/${s.id}`);
    await until("removal", async () => (await h.get(`/servers/${server.id}`)).service_count === 0);
    await h.del(`/servers/${server.id}`);
  });
};

/** Runs on its own, because it kills containers and Hosty itself. */
export const recovery = (h) => forge(async (f) => {
  f.commit("demo/rec", dockerApp("alive"));
  const p = await h.project("Recovery");
  const s = await h.post(`/projects/${p.id}/services`, { name: "web", config: { source: git(f.cloneUrl("demo/rec")) } });
  await h.live(s);
  const host = hostOf(s);
  const back = (what) => until(what, async () => (await web(host)).body === "alive", 60);

  await docker("kill", (await containersOf(s))[0]);
  await back("restart of a killed container");
  await docker("rm", "-f", (await containersOf(s))[0]);
  await back("recreation of a deleted container");
  await docker("rm", "-f", `${NS}-proxy`);
  await back("recreation of the proxy");

  // Applications do not depend on the control plane; interrupted deployments resume.
  await until("a quiet queue", async () => (await h.get(`/services/${s.id}/deployments`)).every((d) => d.finished_at));
  f.commit("demo/rec", { ...dockerApp("next"), Dockerfile: "FROM node:24-alpine\nWORKDIR /app\nCOPY . .\nRUN sleep 6\nEXPOSE 3000\nCMD [\"node\", \"server.js\"]\n" });
  const d = await h.post(`/services/${s.id}/deploy`);
  await until("the build", async () => (await h.logText(d.id)).includes("sleep 6"));
  await h.kill("SIGKILL");
  equal((await web(host)).body, "alive", "applications survive a crash of Hosty");
  await h.start();
  await h.deployed(d.id);
  equal((await web(host)).body, "next", "the interrupted deployment finished");

  await h.kill("SIGTERM");
  await h.start();
  equal((await web(host)).body, "next", "still serving after a restart");
});
