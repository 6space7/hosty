// Upgrades a server that is in use: an older release sets up projects, services, a database with
// data, a backup, variables and a domain; then the build under test takes over the same data.
//
//   HOSTY_BIN=target/debug/hosty node tests/e2e/upgrade.mjs <binary of an older release>
import { rmSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { BIN, Hosty, check, cleanup, containersOf, docker, equal, hostOf, run, until, web } from "./lib.mjs";

const old = resolve(process.argv[2] ?? "");
const sql = (container, query) => docker("exec", container, "psql", "-U", "app", "-tAc", query);
const version = async (bin) => (await run(bin, ["--version"])).stdout.trim();
const h = new Hosty();
let failed = false;

await cleanup();
try {
  h.bin = old;
  console.log(`from ${await version(old)}`);
  await h.setup();
  const p = await h.project("Shop");
  await h.put(`/projects/${p.id}/variables`, { raw: "SHARED=from-project\n" });
  const site = await h.post(`/projects/${p.id}/services`, {
    name: "site",
    config: { source: { type: "image", image: "nginx:alpine" } },
    variables: [{ key: "SECRET", value: "kept" }, { key: "S", value: "${{shared.SHARED}}" }],
  });
  const db = await h.post(`/projects/${p.id}/services`, { engine: "postgres" });
  const first = await h.live(site);
  await h.live(db);
  await h.post(`/services/${site.id}/domains`, { host: "shop.example.test", tls: "off" });
  await until("the domain", async () => (await web("shop.example.test")).status === 200);
  const [c] = await containersOf(db);
  await sql(c, "create table t(v text); insert into t values ('before')");
  const backup = await h.backedUp(db);
  const [app] = await containersOf(site);
  await until("a quiet queue", async () => (await h.get(`/services/${site.id}/deployments`)).every((d) => d.finished_at));

  // Applications keep answering while Hosty itself is replaced.
  await h.kill();
  equal((await web(hostOf(site))).status, 200, "the site while Hosty is down");
  h.bin = BIN;
  console.log(`to   ${await version(h.bin)}`);
  await h.start();

  equal((await h.get("/me")).email, "admin@example.com", "the token still works");
  const signIn = await h.raw("POST", "/login", { email: "admin@example.com", password: "correct horse battery" }, { origin: h.base });
  equal(signIn.status, 200, "the password still works");
  equal((await h.get("/projects")).map((x) => x.name), ["Shop"], "projects");
  const { services } = await h.get(`/projects/${p.id}`);
  equal(services.map((s) => s.name).sort(), ["postgres", "site"], "services");
  equal((await h.get(`/services/${site.id}`)).active_deployment_id, first.id, "the live deployment");
  const variables = await h.get(`/services/${site.id}/variables`);
  equal(variables.find((v) => v.key === "SECRET")?.value, "kept", "secrets still decrypt");
  equal((await h.get(`/projects/${p.id}/variables`))[0].value, "from-project", "shared variables");
  check((await h.get(`/projects/${p.id}/domains`)).some((d) => d.host === "shop.example.test"), "domains");
  check((await h.get(`/services/${db.id}/backups`)).some((b) => b.id === backup.id && b.status === "ready"), "backups");

  // Nothing that was running got restarted or replaced, and the proxy still routes to it.
  await until("the proxy", async () => (await h.get("/servers"))[0].status === "online", 60);
  await until("the address", async () => (await web(hostOf(site))).status === 200);
  equal((await web("shop.example.test")).status, 200, "the custom domain");
  equal(await containersOf(site), [app], "the application's container");
  equal(await containersOf(db), [c], "the database's container");
  equal(await sql(c, "select v from t"), "before", "the data");

  // And the new version can work with what the old one left: restore, redeploy, delete.
  await sql(c, "update t set v='after'");
  await h.restored(db, backup);
  equal(await sql(c, "select v from t"), "before", "a backup of the old version restores");
  const next = await h.deployed((await h.post(`/services/${site.id}/deploy`)).id);
  check(next.id !== first.id, "a new deployment");
  const env = await docker("inspect", "-f", "{{json .Config.Env}}", (await containersOf(site))[0]);
  check(env.includes("SECRET=kept") && env.includes("S=from-project"), `variables reach the new container: ${env}`);
  equal((await web("shop.example.test")).status, 200, "the custom domain after a deployment");
  await h.deployed((await h.post(`/services/${db.id}/deploy`)).id);
  equal(await sql((await containersOf(db))[0], "select v from t"), "before", "the data after a redeploy");
  await h.del(`/projects/${p.id}`);
  await until("everything gone", async () => !(await containersOf(site)).length && !(await containersOf(db)).length);
  console.log("  ok    upgrade");
} catch (e) {
  failed = true;
  console.log(`  FAIL  upgrade\n${e.stack.replace(/^/gm, "        ")}\n\nLast lines of the Hosty log:`);
  console.log(readFileSync(join(h.dir, "hosty.log"), "utf8").split("\n").slice(-30).join("\n"));
}
await h.kill().catch(() => {});
await cleanup();
rmSync(h.dir, { recursive: true, force: true });
process.exit(failed ? 1 : 0);
