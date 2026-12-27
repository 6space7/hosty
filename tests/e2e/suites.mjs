// Each suite works in projects of its own, so they run in parallel against one instance.
import { mkdtempSync, writeFileSync, mkdirSync, existsSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { BIN, Forge, NS, PORTS, check, containersOf, docker, dockerApp, equal, hostOf, nodeApp, run, sleep, until, web } from "./lib.mjs";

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
  f.commit("demo/app", { ...nodeApp("v1"), ".env.example": "GREETING=hello\n" }, "first");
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
  equal(await docker("inspect", "-f", "{{json .HostConfig.PortBindings}}", c), "{}", "the database is not published");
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
  check(f.statuses.some((x) => x.sha === base && x.state === "success"), "commit status");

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
  const moved = await web("www.example.test", "/a?b=1", { tls: true });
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

  const ro = (await h.post("/tokens", { name: "ro", scope: "read" })).token;
  const p = await h.project("Secrets");
  await h.put(`/projects/${p.id}/variables`, { raw: "TOKEN=abc" });
  equal((await h.call("GET", `/projects/${p.id}/variables`, undefined, ro))[0].value, null, "read-only tokens do not see values");
  equal((await h.call("POST", "/projects", { name: "x" }, ro).catch((e) => e)).status, 403, "read-only token cannot write");
  const db = await run("strings", [join(h.dir, "data/hosty.db")]).catch(() => null);
  if (db) check(!db.stdout.includes("a long password"), "no plain passwords on disk");

  const me = await h.get("/me");
  equal((await h.del(`/users/${me.id}`).catch((e) => e)).status, 409, "the last administrator cannot be removed");
  const bad = [];
  for (let i = 0; i < 7; i++) bad.push((await h.raw("POST", "/login", { email: "admin@example.com", password: "wrong" }, { "x-forwarded-for": "203.0.113.9" })).status);
  equal([bad[0], bad.at(-1)], [401, 429], "login attempts are limited");
  equal((await h.raw("POST", "/setup", { token: "x", email: "a@b.co", name: "", password: "long enough pw" })).status, 409, "setup works only once");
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
  equal((await web(url.host)).body, "up-1", "deployed directory");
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
