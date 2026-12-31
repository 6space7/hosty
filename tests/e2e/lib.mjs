// Shared helpers: a disposable Hosty instance, an API client and a mock Git forge.
import { spawn, execFileSync, execFile } from "node:child_process";
import { createServer } from "node:http";
import { createHmac, generateKeyPairSync, randomBytes, verify } from "node:crypto";
import { mkdtempSync, mkdirSync, writeFileSync, rmSync, openSync, symlinkSync } from "node:fs";
import { request } from "node:http";
import { request as requestTls } from "node:https";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { promisify } from "node:util";

export const run = promisify(execFile);
export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
// E2E_SLOT lets several runs share one machine.
const slot = Number(process.env.E2E_SLOT ?? 0);
export const NS = `hosty-e2e${slot || ""}`;
export const PORTS = { api: 18787 + slot * 10, http: 18080 + slot * 10, https: 18443 + slot * 10 };
export const BIN = resolve(process.env.HOSTY_BIN ?? "target/debug/hosty");

export function check(condition, message) {
  if (!condition) throw new Error(`Check failed: ${message}`);
}
export function equal(actual, expected, message) {
  check(JSON.stringify(actual) === JSON.stringify(expected), `${message}: got ${JSON.stringify(actual)}, want ${JSON.stringify(expected)}`);
}

export async function until(what, fn, seconds = 60) {
  const end = Date.now() + seconds * 1000;
  let last;
  while (Date.now() < end) {
    try {
      const v = await fn();
      if (v) return v;
    } catch (e) {
      last = e;
    }
    await sleep(250);
  }
  throw new Error(`Timed out waiting for ${what}${last ? ` (${last.message})` : ""}`);
}

export class Hosty {
  constructor() {
    this.dir = mkdtempSync(join(tmpdir(), "hosty-e2e-"));
    this.base = `http://127.0.0.1:${PORTS.api}`;
    this.bin = BIN; // the upgrade test starts an older release first
    this.env = {
      ...process.env,
      HOSTY_DATA_DIR: join(this.dir, "data"),
      HOSTY_LISTEN: `0.0.0.0:${PORTS.api}`,
      HOSTY_PROXY_BIND: "127.0.0.1",
      HOSTY_HTTP_PORT: String(PORTS.http),
      HOSTY_HTTPS_PORT: String(PORTS.https),
      HOSTY_NAMESPACE: NS,
      HOSTY_PUBLIC_HOST: "127.0.0.1",
      HOSTY_MONITOR_INTERVAL: "3",
      HOSTY_CLEAN_DISK_AT: "0", // the engine is shared with whoever runs the tests
      HOSTY_CONCURRENCY: "4",
      HOSTY_UPDATE_URL: `http://127.0.0.1:${PORTS.api + 5}`, // served by the suite about updates, and by nothing otherwise
    };
  }
  async start() {
    const log = openSync(join(this.dir, "hosty.log"), "a");
    this.child = spawn(this.bin, ["server"], { env: this.env, stdio: ["ignore", log, log] });
    await until("the API", async () => (await fetch(`${this.base}/api/v1/health`)).ok, 20);
  }
  async kill(signal = "SIGTERM") {
    const gone = new Promise((r) => this.child.once("exit", r));
    this.child.kill(signal);
    await gone;
  }
  async setup() {
    await this.start();
    const { stdout } = await run(this.bin, ["setup-url"], { env: this.env });
    const token = new URL(stdout.trim()).searchParams.get("token");
    const refused = await this.raw("POST", "/setup", { token: "wrong", email: "a@b.co", name: "x", password: "long enough pw" });
    equal(refused.status, 403, "setup with a wrong token");
    const res = await this.raw("POST", "/setup", { token, email: "admin@example.com", name: "Admin", password: "correct horse battery" });
    equal(res.status, 200, "setup");
    this.cookie = res.headers.get("set-cookie").split(";")[0];
    const made = await fetch(`${this.base}/api/v1/tokens`, {
      method: "POST",
      headers: { cookie: this.cookie, "content-type": "application/json", origin: this.base },
      body: JSON.stringify({ name: "e2e" }),
    });
    this.token = (await made.json()).token;
    await until("the proxy", async () => (await this.get("/servers"))[0].status === "online", 60);
  }
  raw(method, path, body, headers = {}) {
    const isJson = body !== undefined && !(body instanceof Uint8Array);
    return fetch(`${this.base}/api/v1${path}`, {
      method,
      headers: { ...(isJson && { "content-type": "application/json" }), ...headers },
      body: body === undefined ? undefined : isJson ? JSON.stringify(body) : body,
    });
  }
  async call(method, path, body, token = this.token) {
    const res = await this.raw(method, path, body, { authorization: `Bearer ${token}` });
    const text = await res.text();
    if (!res.ok) throw Object.assign(new Error(`${method} ${path}: ${res.status} ${text}`), { status: res.status });
    return text ? JSON.parse(text) : null;
  }
  get = (p) => this.call("GET", p);
  post = (p, b = {}) => this.call("POST", p, b);
  put = (p, b) => this.call("PUT", p, b);
  patch = (p, b) => this.call("PATCH", p, b);
  del = (p) => this.call("DELETE", p);

  project = (name) => this.post("/projects", { name });

  /** Waits for a deployment to finish and expects the given status. */
  async deployed(id, status = "ready", seconds = 240) {
    const d = await until(`deployment ${id}`, async () => {
      const d = await this.get(`/deployments/${id}`);
      return d.finished_at && d;
    }, seconds);
    if (d.status !== status) {
      const log = await this.get(`/deployments/${id}/logs?tail=40`);
      throw new Error(`Deployment is ${d.status}, expected ${status}: ${d.error}\n${log.lines.map((l) => "    " + l.text).join("\n")}`);
    }
    return d;
  }
  /** Waits for the newest deployment of a service. */
  async live(service, status = "ready", seconds) {
    const [d] = await this.get(`/services/${service.id}/deployments`);
    return this.deployed(d.id, status, seconds);
  }
  async logText(id) {
    return (await this.get(`/deployments/${id}/logs`)).lines.map((l) => l.text).join("\n");
  }
  async backedUp(service, body = {}) {
    const b = await this.post(`/services/${service.id}/backups`, body);
    return until("backup", async () => {
      const x = (await this.get(`/services/${service.id}/backups`)).find((x) => x.id === b.id);
      if (x.status === "failed") throw new Error(x.error);
      return x.status === "ready" && x;
    }, 90);
  }
  async restored(service, backup) {
    await this.post(`/backups/${backup.id}/restore`);
    await until("restore", async () => (await this.get(`/services/${service.id}/backups`)).find((x) => x.id === backup.id)?.restored_at, 90);
  }
}

/** Requests a host through the reverse proxy. */
export function web(host, path = "/", { tls = false, headers = {}, agent = false } = {}) {
  return new Promise((ok, fail) => {
    const options = { host: "127.0.0.1", port: tls ? PORTS.https : PORTS.http, path, headers: { host, ...headers }, agent, timeout: 15000 };
    const req = (tls ? requestTls : request)({ ...options, servername: host, rejectUnauthorized: false }, (res) => {
      let body = "";
      res.setEncoding("utf8");
      res.on("data", (c) => (body += c));
      res.on("end", () => ok({ status: res.statusCode, body, headers: res.headers }));
    });
    req.on("error", fail);
    req.on("timeout", () => req.destroy(new Error("timeout")));
    req.end();
  });
}
export const hostOf = (service) => new URL(service.url).host;

export const docker = async (...args) => (await run("docker", args, { maxBuffer: 1 << 26 })).stdout.trim();
export const containersOf = async (service) =>
  (await docker("ps", "-aq", "--filter", `label=hosty.service=${service.id}`)).split("\n").filter(Boolean);

export async function cleanup() {
  const list = async (...a) => (await docker(...a)).split("\n").filter(Boolean);
  const filter = ["--filter", `label=hosty.managed=${NS}`];
  const containers = await list("ps", "-aq", ...filter);
  if (containers.length) await docker("rm", "-fv", ...containers);
  const volumes = await list("volume", "ls", "-q", ...filter);
  if (volumes.length) await docker("volume", "rm", "-f", ...volumes);
  // The own network of a Compose stack carries no label of ours either.
  const networks = [...(await list("network", "ls", "-q", ...filter)), ...(await list("network", "ls", "-q", "--filter", `name=^${NS}-`))];
  for (const n of new Set(networks)) await docker("network", "rm", n);
  // Images built by Compose carry no label of ours, only the name.
  const images = [...(await list("images", "-q", ...filter)), ...(await list("images", "-q", "--filter", `reference=${NS}/*`))];
  if (images.length) await docker("rmi", "-f", ...new Set(images));
}

/** A git server over real smart HTTP, with the parts of the GitHub and GitLab APIs Hosty uses. */
export class Forge {
  static TOKEN = "forge-token-123456";
  constructor() {
    this.dir = mkdtempSync(join(tmpdir(), "hosty-forge-"));
    this.hooks = [];
    this.statuses = [];
    this.comments = [];
    this.nextId = 1;
    this.apps = new Map(); // GitHub Apps by id
  }
  async start() {
    this.server = createServer((req, res) => this.handle(req, res));
    await new Promise((r) => this.server.listen(0, "127.0.0.1", r));
    this.url = `http://127.0.0.1:${this.server.address().port}`;
  }
  stop() {
    this.server.close();
    this.server.closeAllConnections();
    rmSync(this.dir, { recursive: true, force: true });
  }
  git(repo, ...args) {
    const env = { ...process.env, GIT_AUTHOR_NAME: "Ada", GIT_AUTHOR_EMAIL: "ada@example.com", GIT_COMMITTER_NAME: "Ada", GIT_COMMITTER_EMAIL: "ada@example.com" };
    return execFileSync("git", ["-C", join(this.dir, "work", repo), ...args], { encoding: "utf8", env, stdio: ["ignore", "pipe", "pipe"] }).trim();
  }
  /** Commits files (null deletes) and publishes them. Returns the commit id. */
  commit(repo, files, message = "update", branch = "main") {
    const work = join(this.dir, "work", repo);
    const bare = join(this.dir, "repos", `${repo}.git`);
    try {
      this.git(repo, "rev-parse");
    } catch {
      mkdirSync(work, { recursive: true });
      mkdirSync(bare, { recursive: true });
      execFileSync("git", ["init", "-q", "--bare", "-b", "main", bare]);
      execFileSync("git", ["init", "-q", "-b", "main", work]);
      this.git(repo, "remote", "add", "origin", bare);
    }
    const current = this.git(repo, "symbolic-ref", "--short", "HEAD");
    if (current !== branch) {
      try {
        this.git(repo, "checkout", "-q", branch);
      } catch {
        this.git(repo, "checkout", "-q", "-b", branch);
      }
    }
    for (const [name, content] of Object.entries(files)) {
      const path = join(work, name);
      if (content?.symlinkTo) {
        symlinkSync(content.symlinkTo, path);
        continue;
      }
      if (content === null) rmSync(path);
      else {
        mkdirSync(dirname(path), { recursive: true });
        writeFileSync(path, content);
      }
    }
    this.git(repo, "add", "-A");
    this.git(repo, "commit", "-q", "--allow-empty", "-m", message);
    this.git(repo, "push", "-q", "origin", branch);
    return this.git(repo, "rev-parse", "HEAD");
  }
  cloneUrl = (repo) => `${this.url}/${repo}.git`;

  handle(req, res) {
    const url = new URL(req.url, this.url);
    if (/\.git\//.test(url.pathname)) return this.smartHttp(req, res, url);
    let raw = "";
    req.on("data", (c) => (raw += c));
    req.on("end", () => {
      if (this.githubApp(req, res, url, raw)) return;
      const send = (status, v) => {
        res.writeHead(status, { "content-type": "application/json" });
        res.end(JSON.stringify(v));
      };
      if (!this.valid((req.headers.authorization ?? "").replace("Bearer ", ""))) return send(401, { message: "Bad credentials" });
      const body = raw ? JSON.parse(raw) : {};
      const p = decodeURIComponent(url.pathname);
      if (p.endsWith("/user")) return send(200, { login: "ada", username: "ada" });
      if (p.endsWith("/user/repos"))
        return send(200, [{ full_name: "ada/private", clone_url: this.cloneUrl("ada/private"), default_branch: "main", private: true }]);
      if (p.endsWith("/hooks") && req.method === "POST") {
        const hook = { id: this.nextId++, body, path: p };
        this.hooks.push(hook);
        return send(201, { id: hook.id });
      }
      if (p.includes("/hooks/") && req.method === "DELETE") {
        this.hooks = this.hooks.filter((h) => h.id !== Number(p.split("/").pop()));
        return send(200, {});
      }
      if (p.includes("/statuses/")) {
        this.statuses.push({ sha: p.split("/").pop(), ...body });
        return send(201, {});
      }
      if (/\/(comments|notes)(\/\d+)?$/.test(p)) {
        const comment = { id: this.nextId++, path: p, method: req.method, body: body.body };
        this.comments.push(comment);
        return send(201, { id: comment.id });
      }
      send(404, { message: "Not Found" });
    });
  }
  /**
   * GitHub's side of the app manifest flow and the API apps use. Pages answer like a person who
   * confirms everything. App tokens are verified for real.
   */
  githubApp(req, res, url, raw) {
    const p = url.pathname;
    const json = (status, v) => {
      res.writeHead(status, { "content-type": "application/json" });
      res.end(v === undefined ? "" : JSON.stringify(v));
      return true;
    };
    const page = (label, target) => {
      res.writeHead(200, { "content-type": "text/html" });
      res.end(`<!doctype html><title>Fake GitHub</title><a href="${target.replaceAll("&", "&amp;")}">${label}</a>`);
      return true;
    };
    const create = p.match(/^(?:\/organizations\/([^/]+))?\/settings\/apps\/new$/);
    if (create && req.method === "POST") {
      const manifest = JSON.parse(new URLSearchParams(raw).get("manifest"));
      const { publicKey, privateKey } = generateKeyPairSync("rsa", { modulusLength: 2048 });
      const id = this.nextId++;
      const slug = manifest.name.toLowerCase();
      const app = { id, slug, manifest, publicKey, code: `code${id}`, secret: `hook-secret-${id}`, installed: null, owner: create[1] ?? "ada", isOrg: !!create[1], pem: privateKey.export({ type: "pkcs1", format: "pem" }) };
      this.apps.set(id, app);
      return page("Create GitHub App", `${manifest.redirect_url}?code=${app.code}&state=${url.searchParams.get("state")}`);
    }
    const install = p.match(/^\/github-apps\/([^/]+)\/installations\/new$/);
    if (install) {
      const app = [...this.apps.values()].find((a) => a.slug === install[1]);
      app.installed = this.nextId++;
      return page("Install", `${app.manifest.setup_url}&installation_id=${app.installed}&setup_action=install`);
    }
    const api = p.replace("/api/v3", "");
    const convert = api.match(/^\/app-manifests\/(\w+)\/conversions$/);
    if (convert) {
      const app = [...this.apps.values()].find((a) => a.code === convert[1]);
      if (!app) return json(404, { message: "Not Found" });
      app.code = null; // works once
      return json(201, { id: app.id, slug: app.slug, name: app.manifest.name, owner: { login: app.owner, type: app.isOrg ? "Organization" : "User" }, html_url: `${this.url}/github-apps/${app.slug}`, pem: app.pem, webhook_secret: app.secret });
    }
    const token = (req.headers.authorization ?? "").replace("Bearer ", "");
    if (api === "/installation/repositories") {
      const app = [...this.apps.values()].find((a) => a.token === token);
      if (!app) return json(401, { message: "Bad credentials" });
      return json(200, { total_count: 1, repositories: [{ full_name: "ada/private", clone_url: this.cloneUrl("ada/private"), default_branch: "main", private: true, pushed_at: "2026-01-01T00:00:00Z" }] });
    }
    if (api !== "/app" && !api.startsWith("/app/")) return false;
    const [head, claims, signature] = token.split(".");
    const { iss, iat, exp } = JSON.parse(Buffer.from(claims ?? "", "base64url").toString() || "{}");
    const app = this.apps.get(Number(iss));
    const now = Date.now() / 1000;
    if (!app || iat > now || exp < now || exp - iat > 600 || !verify("sha256", Buffer.from(`${head}.${claims}`), app.publicKey, Buffer.from(signature, "base64url"))) return json(401, { message: "A JSON web token could not be decoded" });
    if (api === "/app/hook/config" && req.method === "PATCH") {
      app.hookUrl = JSON.parse(raw).url;
      return json(200, {});
    }
    if (api === "/app/installations") return json(200, app.installed ? [{ id: app.installed, account: { login: app.owner }, html_url: `${this.url}/settings/installations/${app.installed}` }] : []);
    if (api === `/app/installations/${app.installed}/access_tokens`) {
      app.token = `ghs_${randomBytes(12).toString("hex")}`;
      return json(201, { token: app.token, expires_at: new Date(Date.now() + 3_600_000).toISOString() });
    }
    if (api === `/app/installations/${app.installed}` && req.method === "DELETE") {
      app.installed = app.token = null;
      return json(204);
    }
    return json(404, { message: "Not Found" });
  }
  /** Is this a token some client may use: the personal one, or one of an installed app. */
  valid = (token) => token === Forge.TOKEN || [...this.apps.values()].some((a) => a.token && a.token === token);
  /** Delivers an event of an app to the address in its manifest. */
  async appEvent(hosty, app, event, payload, secret = app.secret) {
    const body = JSON.stringify({ installation: { id: app.installed }, ...payload });
    const signature = "sha256=" + createHmac("sha256", secret).update(body).digest("hex");
    const res = await fetch(hosty.base + new URL(app.manifest.hook_attributes.url).pathname, { method: "POST", headers: { "content-type": "application/json", "x-github-event": event, "x-hub-signature-256": signature }, body });
    return { status: res.status, ...(await res.json()) };
  }
  smartHttp(req, res, url) {
    if (url.pathname.startsWith("/ada/private")) {
      const user = Buffer.from((req.headers.authorization ?? "").replace("Basic ", ""), "base64").toString();
      if (!this.valid(user.split(":")[1])) {
        res.writeHead(401, { "www-authenticate": "Basic" });
        return res.end();
      }
    }
    const child = spawn("git", ["http-backend"], {
      env: {
        ...process.env,
        GIT_PROJECT_ROOT: join(this.dir, "repos"),
        GIT_HTTP_EXPORT_ALL: "1",
        PATH_INFO: decodeURIComponent(url.pathname),
        QUERY_STRING: url.search.slice(1),
        REQUEST_METHOD: req.method,
        CONTENT_TYPE: req.headers["content-type"] ?? "",
        HTTP_CONTENT_ENCODING: req.headers["content-encoding"] ?? "",
        GIT_PROTOCOL: req.headers["git-protocol"] ?? "",
        GIT_CONFIG_COUNT: "2",
        GIT_CONFIG_KEY_0: "uploadpack.allowAnySHA1InWant",
        GIT_CONFIG_VALUE_0: "true",
        GIT_CONFIG_KEY_1: "safe.directory",
        GIT_CONFIG_VALUE_1: "*",
      },
    });
    req.pipe(child.stdin);
    child.stdin.on("error", () => {});
    const chunks = [];
    child.stdout.on("data", (c) => chunks.push(c));
    child.on("close", () => {
      const out = Buffer.concat(chunks);
      const split = out.indexOf("\r\n\r\n");
      const headers = {};
      let status = 200;
      for (const line of out.subarray(0, split).toString().split("\r\n")) {
        const [k, v] = line.split(/:\s*/, 2);
        if (k.toLowerCase() === "status") status = parseInt(v);
        else headers[k] = v;
      }
      res.writeHead(status, headers);
      res.end(out.subarray(split + 4));
    });
  }

  /** Delivers an event the way the provider would. */
  async deliver(hosty, hook, event, payload) {
    const gitlab = hook.path.includes("/api/v4");
    const body = JSON.stringify(payload);
    const secret = gitlab ? hook.body.token : hook.body.config.secret;
    const target = new URL(gitlab ? hook.body.url : hook.body.config.url).pathname;
    const headers = gitlab
      ? { "x-gitlab-event": event, "x-gitlab-token": secret }
      : { "x-github-event": event, "x-hub-signature-256": "sha256=" + createHmac("sha256", secret).update(body).digest("hex") };
    const res = await fetch(hosty.base + target, { method: "POST", headers: { "content-type": "application/json", ...headers }, body });
    check(res.ok, `webhook delivery answered ${res.status}`);
    return res.json();
  }
}

/** A dependency-free Node application. */
export const nodeApp = (version, extra = "") => ({
  "package.json": JSON.stringify({ name: "demo", version: "1.0.0", scripts: { start: "node server.js" } }),
  "server.js": `
const http = require("http");
${extra}
http.createServer((req, res) => {
  if (req.url === "/env") return res.end(JSON.stringify(process.env));
  if (req.url === "/slow") return setTimeout(() => res.end("slow ${version}"), 2000);
  res.end("${version}");
}).listen(process.env.PORT ?? 3000, () => console.log("listening ${version}"));
`,
});
/** The same as a small image, for tests that are not about Railpack. */
export const dockerApp = (version, extra = "") => ({
  ...nodeApp(version, extra),
  Dockerfile: "FROM node:24-alpine\nWORKDIR /app\nCOPY . .\nEXPOSE 3000\nCMD [\"node\", \"server.js\"]\n",
});

/** The current code of an authenticator app, or a later one. */
export function totp(secret, ahead = 0) {
  const bits = [...secret].map((c) => "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567".indexOf(c).toString(2).padStart(5, "0")).join("");
  const step = Buffer.alloc(8);
  step.writeBigUInt64BE(BigInt(Math.floor(Date.now() / 30_000) + ahead));
  const mac = createHmac("sha1", Buffer.from(bits.match(/.{8}/g).map((b) => parseInt(b, 2)))).update(step).digest();
  return String((mac.readUInt32BE(mac[19] & 15) & 0x7fffffff) % 1_000_000).padStart(6, "0");
}
