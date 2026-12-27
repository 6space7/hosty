// Shared helpers: a disposable Hosty instance, an API client and a mock Git forge.
import { spawn, execFileSync, execFile } from "node:child_process";
import { createServer } from "node:http";
import { createHmac } from "node:crypto";
import { mkdtempSync, mkdirSync, writeFileSync, rmSync, openSync } from "node:fs";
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
      HOSTY_CONCURRENCY: "4",
    };
  }
  async start() {
    const log = openSync(join(this.dir, "hosty.log"), "a");
    this.child = spawn(BIN, ["server"], { env: this.env, stdio: ["ignore", log, log] });
    await until("the API", async () => (await fetch(`${this.base}/api/v1/health`)).ok, 20);
  }
  async kill(signal = "SIGTERM") {
    const gone = new Promise((r) => this.child.once("exit", r));
    this.child.kill(signal);
    await gone;
  }
  async setup() {
    await this.start();
    const { stdout } = await run(BIN, ["setup-url"], { env: this.env });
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
export function web(host, path = "/", { tls = false, headers = {} } = {}) {
  return new Promise((ok, fail) => {
    const options = { host: "127.0.0.1", port: tls ? PORTS.https : PORTS.http, path, headers: { host, ...headers }, agent: false, timeout: 15000 };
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
  for (const n of await list("network", "ls", "-q", ...filter)) await docker("network", "rm", n);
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
      const send = (status, v) => {
        res.writeHead(status, { "content-type": "application/json" });
        res.end(JSON.stringify(v));
      };
      if (req.headers.authorization !== `Bearer ${Forge.TOKEN}`) return send(401, { message: "Bad credentials" });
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
  smartHttp(req, res, url) {
    if (url.pathname.startsWith("/ada/private")) {
      const user = Buffer.from((req.headers.authorization ?? "").replace("Basic ", ""), "base64").toString();
      if (user.split(":")[1] !== Forge.TOKEN) {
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
