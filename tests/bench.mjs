// Measures what the control plane costs: node tests/bench.mjs   (HOSTY_BIN selects the binary)
import { readFileSync, rmSync, statSync } from "node:fs";
import { BIN, Hosty, cleanup, sleep, until } from "./e2e/lib.mjs";

const h = new Hosty();
h.env.HOSTY_MONITOR_INTERVAL = "30"; // the default
const mb = (n) => `${(n / 1048576).toFixed(1)} MB`;
const memory = () => {
  const s = readFileSync(`/proc/${h.child.pid}/status`, "utf8");
  const of = (k) => Number(new RegExp(`${k}:\\s+(\\d+)`).exec(s)?.[1] ?? 0) * 1024;
  return { total: of("VmRSS"), own: of("RssAnon"), peak: of("VmHWM") };
};
const ticks = () => {
  const f = readFileSync(`/proc/${h.child.pid}/stat`, "utf8").split(") ")[1].split(" ");
  return Number(f[11]) + Number(f[12]);
};
const report = (label, m) => console.log(`${label.padEnd(34)} ${mb(m.total).padStart(9)} resident, ${mb(m.own)} of it heap and stacks`);

await cleanup();
try {
  console.log(`${"Binary".padEnd(34)} ${mb(statSync(BIN).size).padStart(9)}`);
  await h.setup();
  await h.kill();
  const again = performance.now();
  await h.start();
  console.log(`${"Start until the API answers".padEnd(34)} ${Math.round(performance.now() - again)} ms (polled every 250 ms)`);
  await until("the proxy", async () => (await h.get("/servers"))[0].status === "online");
  await sleep(3000);
  report("Idle, no services", memory());

  const p = await h.project("Bench");
  const made = await Promise.all(Array.from({ length: 5 }, (_, i) => h.post(`/projects/${p.id}/services`, { name: `web${i}`, config: { source: { type: "image", image: "nginx:alpine" }, port: 80 } })));
  for (const s of made) await h.live(s);
  await sleep(3000);
  report("Idle, 5 running services", memory());

  const cpu = ticks();
  await sleep(30_000);
  console.log(`${"CPU while idle".padEnd(34)} ${((ticks() - cpu) / 30).toFixed(2)}% of one core over 30 s`);

  const paths = ["/overview", "/projects", `/services/${made[0].id}`, `/projects/${p.id}/deployments`];
  let n = 0;
  const t = performance.now();
  await Promise.all(Array.from({ length: 16 }, async () => {
    while (performance.now() - t < 5000) await h.get(paths[n++ % paths.length]);
  }));
  console.log(`${"API reads".padEnd(34)} ${Math.round(n / 5)} per second, 16 clients`);
  report("Right after that load", memory());
  console.log(`${"Peak".padEnd(34)} ${mb(memory().peak).padStart(9)}`);
} finally {
  await h.kill();
  await cleanup();
  rmSync(h.dir, { recursive: true, force: true });
}
