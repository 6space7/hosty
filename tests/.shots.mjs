import { chromium } from "playwright-core"; import { readFileSync } from "node:fs"; import { homedir } from "node:os";
const [email, password] = readFileSync(homedir() + "/hosty-live/login.txt", "utf8").trim().split(/\s+/).slice(-2);
const B = "https://hosty.185.176.228.124.sslip.io", out = process.argv[2];
const b = await chromium.connect("ws://127.0.0.1:3917/");
for (const look of ["modern", "focus", "ledger"]) {
  const c = await b.newContext({ viewport: { width: 1440, height: 900 } }); const p = await c.newPage();
  await p.goto(B + "/login"); await p.getByLabel("Email").fill(email); await p.getByLabel("Password", { exact: true }).fill(password); await p.getByRole("button", { name: "Sign in" }).click();
  await p.waitForTimeout(2500); console.log(look, new URL(p.url()).pathname);
  await p.evaluate((l) => localStorage.setItem("style", l), look);
  for (const [name, path] of [["home", "/"], ["project", "/p/test"], ["domains", "/p/test/domains"], ["service", "/s/svc_khx7hz8h2940"]]) { await p.goto(B + path); await p.waitForTimeout(2200); await p.screenshot({ path: `${out}/${look}-${name}.png` }); }
  await c.close();
}
await b.close();
