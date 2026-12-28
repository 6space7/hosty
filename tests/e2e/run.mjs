// Usage: node tests/e2e/run.mjs [suite …]      KEEP=1 leaves everything running afterwards.
import { rmSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { Hosty, NS, cleanup, docker, run } from "./lib.mjs";
import * as suites from "./suites.mjs";

// Recovery kills Hosty. Domains reloads the proxy for its certificates, which can fail a request of a
// suite beside it, and releases counts both.
const alone = ["releases", "recovery", "domains"];
const wanted = process.argv.slice(2);
const names = Object.keys(suites).filter((n) => !wanted.length || wanted.includes(n));
const h = new Hosty();
let failed = 0;

async function execute(name) {
  const start = Date.now();
  try {
    await suites[name](h);
    console.log(`  ok    ${name} (${((Date.now() - start) / 1000).toFixed(1)}s)`);
  } catch (e) {
    failed++;
    console.log(`  FAIL  ${name} (${((Date.now() - start) / 1000).toFixed(1)}s)\n${e.stack.replace(/^/gm, "        ")}`);
  }
}

await cleanup();
try {
  await h.setup();
  await Promise.all(names.filter((n) => !alone.includes(n)).map(execute));
  for (const n of names.filter((n) => alone.includes(n))) await execute(n);
} catch (e) {
  failed++;
  console.log(e.stack);
}
if (failed) {
  console.log("\nLast lines of the Hosty log:");
  console.log(readFileSync(join(h.dir, "hosty.log"), "utf8").split("\n").slice(-25).join("\n"));
  const proxy = (await docker("ps", "-q", "--filter", `label=hosty.managed=${NS}`, "--filter", "label=hosty.role=proxy")).trim();
  if (proxy) console.log("Errors in the proxy log:\n" + (await run("docker", ["logs", proxy], { maxBuffer: 1 << 26 })).stderr.split("\n").filter((l) => l.includes('"level":"error"') || l.includes("http.log.error")).slice(-20).join("\n"));
}
if (process.env.KEEP) {
  console.log(`\nStill running: ${h.base}\ntoken ${h.token}\npid ${h.child.pid}\ndata ${h.dir}`);
  h.child.unref();
} else {
  await h.kill();
  await cleanup();
  rmSync(h.dir, { recursive: true, force: true });
}
process.exit(failed ? 1 : 0);
