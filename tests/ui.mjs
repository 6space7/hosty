// Walks through the dashboard in a browser: node tests/ui.mjs   (after npm install in tests/)
// Uses the installed Chrome, or a Playwright server when PLAYWRIGHT_WS is set.
import { readFileSync, rmSync, mkdirSync } from "node:fs";
import { createRequire } from "node:module";
import { chromium } from "playwright-core";
import { Forge, Hosty, check, cleanup, dockerApp, equal, run, totp, web, BIN } from "./e2e/lib.mjs";

const axe = readFileSync(createRequire(import.meta.url).resolve("axe-core/axe.min.js"), "utf8");
const h = new Hosty();
const f = new Forge();
const problems = [];
let browser;
let page;
// UI_ONLY=github runs the steps that match, after the two every other one builds on.
const only = process.env.UI_ONLY && new RegExp(process.env.UI_ONLY, "i");
let steps = 0;
const step = async (name, fn) => {
  if (steps++ > 1 && only && !only.test(name)) return;
  const t = Date.now();
  await fn();
  console.log(`  ok    ${name} (${((Date.now() - t) / 1000).toFixed(1)}s)`);
};
const button = (name, scope = page) => scope.getByRole("button", { name, exact: true });
const link = (name, scope = page) => scope.getByRole("link", { name, exact: true });
const field = (name, scope = page) => scope.getByLabel(name, { exact: true });
const heading = (name) => page.getByRole("heading", { name, exact: true }).waitFor();

/** The least favourable colour of each backdrop, because axe cannot judge text over a gradient. */
const WORST = { modern: { dark: "#26282d", light: "#eceef1" }, focus: { dark: "#153c41", light: "#c5ebe7" }, ledger: { dark: "#000", light: "#fff" } };
/** Fails on WCAG A and AA violations and on content wider than the screen. */
async function audit(where) {
  await page.evaluate((worst) => {
    const root = document.documentElement;
    root.style.setProperty("--backdrop", worst[root.dataset.style][root.classList.contains("dark") ? "dark" : "light"]);
  }, WORST);
  // Text that is still fading in has too little contrast for a moment.
  await page.evaluate(async () => {
    const moving = () => document.getAnimations().filter((a) => a.playState !== "finished" && a.effect.getComputedTiming().endTime !== Infinity);
    await document.activeViewTransition?.finished;
    for (let i = 0; i < 20 && moving().length; i++) await Promise.allSettled(moving().map((a) => a.finished));
  });
  await page.evaluate((source) => window.axe ?? (0, eval)(source), axe);
  const found = await page.evaluate(() => window.axe.run(document, { runOnly: ["wcag2a", "wcag2aa", "wcag21aa"] }));
  for (const v of found.violations) problems.push(`${where}: ${v.id}: ${v.nodes.slice(0, 3).map((n) => n.target.join(" ") + " " + (n.any[0]?.message ?? "")).join(" | ")}`);
  const wide = await page.evaluate(() => document.documentElement.scrollWidth - innerWidth);
  if (wide > 0) problems.push(`${where}: ${wide}px wider than the screen`);
}

await cleanup();
try {
  await f.start();
  f.commit("acme/shop", { ...dockerApp("one"), ".env.example": "GREETING=hello\n" }, "Open the shop");
  await h.start();
  const { stdout } = await run(BIN, ["setup-url"], { env: h.env });
  browser = process.env.PLAYWRIGHT_WS ? await chromium.connect(process.env.PLAYWRIGHT_WS, { exposeNetwork: "<loopback>" }) : await chromium.launch({ channel: "chrome" });
  // The page has a strict content security policy; only the audit script needs it lifted.
  const context = await browser.newContext({ viewport: { width: 1280, height: 800 }, bypassCSP: true, colorScheme: "light" });
  await context.addInitScript(() => { localStorage.theme ??= "light"; }); // the default is dark, which has its own pass below
  context.setDefaultTimeout(15_000);
  page = await context.newPage();
  page.on("pageerror", (e) => problems.push(`script error on ${page.url()}: ${e.message}`));
  page.on("console", (m) => m.type() === "error" && !/40[013]/.test(m.text()) && problems.push(`console on ${page.url()}: ${m.text()}`));

  await step("create the first account", async () => {
    await page.goto(`${h.base}/setup${new URL(stdout.trim()).search}`);
    await audit("setup");
    await field("Name").fill("Ada");
    await field("Email").fill("ada@example.com");
    await field("Password").fill("correct horse battery");
    await button("Create account").click();
    await heading("Projects");
    await audit("empty dashboard");
  });

  await step("deploy a repository", async () => {
    await link("New project").first().click();
    await field("Name").fill("Shop");
    await button("Continue").click();
    await link("Git repository Builds your code and redeploys when you push").click();
    await field("Public repository").fill(f.cloneUrl("acme/shop"));
    await button("Continue").click();
    await page.getByText("Builds with your Dockerfile").waitFor();
    equal(await field("Name").inputValue(), "shop", "suggested name");
    equal(await field("Name of variable 1").inputValue(), "GREETING", "variables from the example file");
    equal(await field("Branch").inputValue(), "main", "detected branch");
    await field("Value of variable 1").fill("hi");
    await audit("review");
    await button("Deploy").click();
    await heading("Log");
    await link("Visit").waitFor({ timeout: 180_000 });
    await page.getByText("Switching traffic").first().waitFor();
    await audit("deployment");
  });

  await step("inspect the service", async () => {
    await link("shop").first().click();
    await heading("Logs");
    await audit("service");
    for (const [tab, wait] of [["Deployments", "Open the shop"], ["Variables", "GREETING"], ["Domains", "Generated"], ["Logs", "listening one"], ["Metrics", "CPU"], ["Backups", "Nothing to back up"], ["Settings", "Delete service"]]) {
      await link(tab, page.getByLabel("Sections")).click();
      await page.getByText(wait, { exact: true }).first().waitFor({ timeout: 90_000 }); // charts need two measurements, 30 s apart
      await audit(tab);
    }
  });

  await step("change a variable and add a domain", async () => {
    await link("Variables", page.getByLabel("Sections")).click();
    await button("Add variables").click();
    await audit("variables dialog");
    await field("Name of variable 1").focus();
    await page.evaluate(() => {
      const data = new DataTransfer();
      data.setData("text", "A=1\nB=\"two words\"\n");
      document.activeElement.dispatchEvent(new ClipboardEvent("paste", { clipboardData: data, bubbles: true, cancelable: true }));
    });
    equal(await field("Value of variable 2").inputValue(), "two words", "pasted .env");
    await button("Save").click();
    await button("B").waitFor();
    await link("Domains", page.getByLabel("Sections")).click();
    await button("Add domain").click();
    await field("Domain").fill("not a domain");
    await button("Add domain", page.getByRole("dialog")).click();
    await page.getByText("Enter a domain such as app.example.com").waitFor();
    await field("Domain").fill("shop.test.example");
    await button("Add domain", page.getByRole("dialog")).click();
    await page.getByText("It does not resolve yet.").waitFor();
    await button("Check again").click();
    await button("Checking").waitFor();
    await page.getByRole("status").getByText("still does not resolve").waitFor();
    await button("Check again").waitFor();
    // Behind Cloudflare's proxy the record may well be right, so there is nothing to warn about.
    await page.route("**/domains/*/check", (r) => r.fulfill({ json: { ok: false, cloudflare: true, resolved: ["104.21.52.164"], expected: "203.0.113.10" } }));
    await button("Check again").click();
    await page.getByText("Through Cloudflare", { exact: true }).waitFor();
    await audit("domain behind Cloudflare");
    await page.unroute("**/domains/*/check");
    await audit("unresolved domain");
  });

  await step("a project with one service opens on it, and takes domains too", async () => {
    await page.goto(h.base);
    await page.getByRole("main").getByRole("link", { name: "Shop", exact: true }).click();
    await page.waitForURL(/\/s\/[^/]+$/);
    await link("Shop", page.getByLabel("Breadcrumb")).click();
    await heading("Shop");
    await link("All domains").click();
    await heading("All domains");
    await button("Add domain").click();
    await field("Domain").fill("www.test.example");
    await button("Add domain", page.getByRole("dialog")).click();
    await page.waitForURL(/\/s\/[^/]+\/domains$/);
    await page.getByText("www.test.example").first().waitFor();
    await audit("domain added from the project");
  });

  await step("release a second version and roll back", async () => {
    f.commit("acme/shop", dockerApp("two"), "Second version");
    await button("Deploy").click();
    await heading("Second version");
    await link("Visit").waitFor({ timeout: 180_000 });
    const [project] = (await page.evaluate(() => fetch("/api/v1/projects").then((r) => r.json())));
    const host = project.services[0].domains.find((d) => d.generated).host;
    equal((await web(host)).body, "two", "second version is live");
    await link("Deployments").first().click();
    await link("Open the shop").click();
    await button("Roll back").click();
    await audit("confirmation");
    await button("Roll back", page.getByRole("alertdialog")).click();
    await page.getByText("Rollback", { exact: true }).waitFor();
    await link("Visit").waitFor({ timeout: 60_000 });
    equal((await web(host)).body, "one", "first version is back");
  });

  await step("find things with the keyboard", async () => {
    await page.keyboard.press("Control+k");
    await page.keyboard.type("shop logs");
    await page.keyboard.press("Enter");
    await page.waitForURL(/\/s\/.*\/logs$/);
    await page.getByRole("dialog").waitFor({ state: "detached" }); // it holds the focus until it has faded out
    await page.keyboard.press("Tab");
    equal(await page.evaluate(() => document.activeElement?.textContent), "Skip to content", "first tab stop");
  });

  await step("manage a token and users", async () => {
    await page.goto(`${h.base}/settings/tokens`);
    await field("Name").fill("laptop");
    await button("Create token").click();
    await page.getByText("Copy your token now. It is not shown again.").waitFor();
    await audit("tokens");
    await page.goto(`${h.base}/settings/users`);
    await field("Name").fill("Vic");
    await field("Email").fill("vic@example.com");
    await field("Password").fill("a viewer password");
    await field("Role").selectOption("viewer");
    await button("Add user").click();
    await page.getByText("vic@example.com").waitFor();
    await audit("users");
  });

  await step("connect GitHub through an app", async () => {
    f.commit("ada/private", dockerApp("one"));
    await page.goto(`${h.base}/settings/git`);
    await heading("Connect GitHub in two clicks");
    await audit("git, nothing connected");
    // This page may only post to GitHub, so here the security policy has to stay in place.
    const strict = await browser.newContext({ viewport: { width: 1280, height: 800 }, storageState: await context.storageState() });
    const main = page;
    page = await strict.newPage();
    page.on("console", (m) => /Content Security Policy/.test(m.text()) && problems.push(`policy: ${m.text()}`));
    await page.goto(`${h.base}/p/shop/new?type=git`);
    await button("Organization or Enterprise").click();
    await field("GitHub Enterprise address").fill(f.url);
    await button("Connect GitHub").click();
    await link("Create GitHub App").click();
    await link("Install").click();
    await page.getByText("GitHub connected", { exact: true }).waitFor();
    await page.getByRole("button", { name: /ada\/private/ }).waitFor(); // back where it started, with repositories
    equal(new URL(page.url()).pathname, "/p/shop/new", "returns to adding a service");
    await strict.close();
    page = main;
    await page.goto(`${h.base}/settings/git`);
    await page.getByText("GitHub · ada", { exact: true }).waitFor();
    await audit("git, connected");
  });

  await step("set up two-factor sign-in", async () => {
    await page.goto(`${h.base}/settings/account`);
    await field("Your password").fill("correct horse battery");
    await button("Set up").click();
    await page.getByRole("img", { name: "QR code" }).waitFor();
    await audit("scan the code");
    const secret = (await page.getByText(/^([A-Z2-7]{4} ){7}[A-Z2-7]{4}$/).innerText()).replaceAll(" ", "");
    await field("Code from the app").fill(totp(secret));
    await button("Turn on").click();
    await heading("Save your recovery codes");
    const [code] = await page.getByRole("listitem").filter({ hasText: /^[a-z0-9]{5}-[a-z0-9]{5}$/ }).allInnerTexts();
    await audit("recovery codes");
    await button("I saved them").click();
    await context.clearCookies();
    await page.goto(`${h.base}/`);
    await field("Email").fill("ada@example.com");
    await field("Password").fill("correct horse battery");
    await button("Sign in").click();
    await field("Code").waitFor();
    await audit("sign in with a code");
    await field("Code").fill(code);
    await button("Sign in").click();
    await heading("Projects");
    await page.goto(`${h.base}/settings/account`);
    await field("Your password").fill("correct horse battery");
    await button("Turn off").click();
    await button("Set up").waitFor();
  });

  await step("add a notification channel", async () => {
    await page.goto(`${h.base}/settings/notifications`);
    for (const kind of ["Slack", "Discord", "Telegram", "Email"]) {
      await field("Send to").selectOption(kind);
      await audit(`notifications by ${kind}`);
    }
    await field("Send to").selectOption("Webhook");
    await field("Address").fill(`${f.url}/nowhere`);
    await button("Add channel").click();
    await button("Send test").click();
    await page.getByRole("main").getByRole("status").filter({ hasText: "Answered 401" }).waitFor();
    await page.getByText("Events", { exact: true }).click();
    await page.getByRole("switch", { name: "A deployment succeeded" }).first().click();
    await audit("a channel with an error");
  });

  await step("schedule a command", async () => {
    await page.goto(`${h.base}/p/shop`);
    await page.getByRole("main").getByRole("link", { name: "shop", exact: true }).click();
    await link("Tasks", page.getByLabel("Sections")).click();
    await heading("Nothing is scheduled");
    await audit("no tasks");
    await button("Schedule a command").click();
    await field("Command").fill("echo cleaned up");
    await audit("schedule a command");
    await button("Schedule").click();
    await page.getByRole("dialog").waitFor({ state: "detached" });
    await button("Run echo cleaned up now").click();
    await page.getByRole("button", { name: /Succeeded/ }).click();
    await page.getByLabel("Output").filter({ hasText: "cleaned up" }).waitFor();
    await audit("output of a task");
    await page.keyboard.press("Escape");
  });

  await step("look at updates and switch the channel", async () => {
    await page.goto(`${h.base}/settings/updates`);
    await heading("Channel");
    await button("Check now").click();
    await page.getByText("the update server could not be reached").waitFor();
    await page.getByRole("radiogroup").getByText("Beta", { exact: true }).click(); // the radio itself is hidden; its card is what people click
    await page.getByRole("radio", { name: /^Beta/, checked: true }).waitFor();
    await audit("updates");
    await page.getByRole("radiogroup").getByText("Stable", { exact: true }).click(); // the radio itself is hidden; its card is what people click
    await page.getByRole("radio", { name: /^Stable/, checked: true }).waitFor();
  });

  await step("make a team", async () => {
    await page.goto(`${h.base}/settings/teams`);
    await audit("no teams");
    await field("Name").fill("Core");
    await button("Create team").click();
    await page.getByLabel("Add someone to Core").selectOption({ index: 1 });
    await button("Add").click();
    await page.getByRole("list", { name: "Members of Core" }).waitFor();
    await page.getByLabel("Role of Vic in Core").selectOption("Viewer"); // matters in the last step
    await audit("a team");
    await page.goto(`${h.base}/p/shop/settings`);
    await field("Visible to").selectOption("Core");
    await button("Save").click();
    await page.getByText("Project saved", { exact: true }).waitFor();
  });

  await step("switch between the three themes", async () => {
    const service = await page.evaluate(() => fetch("/api/v1/projects").then((r) => r.json()).then((p) => p[0].services[0]));
    for (const [name, style] of [["Focus", "focus"], ["Ledger", "ledger"], ["Modern", "modern"]]) {
      for (const mode of ["Dark", "Light"]) {
        await page.goto(`${h.base}/settings/appearance`);
        await page.getByText(name, { exact: true }).last().click();
        await button(mode).click();
        await page.reload();
        equal(await page.evaluate(() => document.documentElement.dataset.style + document.documentElement.classList.contains("dark")), `${style}${mode === "Dark"}`, "the choice survives a reload");
        for (const path of ["/settings/appearance", "/", "/p/shop", `/s/${service.id}`, `/d/${service.active_deployment_id}`, "/servers", "/p/shop/new?type=database"]) {
          if (path !== "/settings/appearance") await page.goto(h.base + path);
          await page.getByRole("heading", { level: 1 }).waitFor();
          await page.waitForLoadState("networkidle", { timeout: 1000 }).catch(() => {});
          await audit(`${path} (${style}, ${mode})`);
        }
      }
    }
    // Modern shows the service under the pointer beside the list, and one click opens it.
    await page.goto(`${h.base}/p/shop`);
    await page.getByRole("main").getByRole("link", { name: "shop", exact: true }).hover();
    await page.waitForURL(/service=shop/);
    await page.getByLabel("Details").getByRole("link", { name: "shop", exact: true }).waitFor();
    await page.getByRole("main").getByRole("link", { name: "shop", exact: true }).click();
    await page.waitForURL(/\/s\//);
  });

  await step("check remaining pages, dark and on a phone", async () => {
    await page.evaluate(() => { localStorage.theme = "dark"; });
    await page.setViewportSize({ width: 390, height: 844 });
    for (const path of ["/", "/p/shop", "/p/shop/new", "/p/shop/new?type=database", "/p/shop/new?type=compose", "/p/shop/new?type=upload", "/p/shop/new?type=image", "/p/shop/new?template=ghost", "/p/shop/deployments", "/p/shop/domains", "/p/shop/variables", "/p/shop/logs", "/p/shop/metrics", "/p/shop/settings", "/servers", "/activity", "/templates", "/settings", "/settings/appearance", "/settings/account", "/settings/git", "/settings/registries", "/settings/storage", "/settings/notifications", "/settings/teams"]) {
      await page.goto(h.base + path);
      await page.getByRole("heading", { level: 1 }).waitFor();
      await page.waitForLoadState("networkidle", { timeout: 1500 }).catch(() => {}); // live updates keep a connection open
      await audit(`${path} (phone, dark)`);
    }
  });

  await step("a viewer cannot change anything", async () => {
    await context.clearCookies();
    await page.goto(`${h.base}/p/shop`);
    await heading("Sign in to Hosty");
    await audit("sign in");
    await field("Email").fill("vic@example.com");
    await field("Password").fill("a viewer password");
    await button("Sign in").click();
    await heading("Shop");
    equal(await link("Add service").count(), 0, "no way to add services");
    await page.getByRole("main").getByRole("link", { name: "shop", exact: true }).click();
    await heading("Details");
    equal(await button("Deploy").count(), 0, "no way to deploy");
  });
  check(problems.length === 0, `${problems.length} problems:\n  ${[...new Set(problems)].join("\n  ")}`);
} catch (e) {
  process.exitCode = 1;
  console.log(`  FAIL  ${e.stack}`);
  if (problems.length) console.log([...new Set(problems)].join("\n"));
  mkdirSync("target", { recursive: true });
  await page?.screenshot({ path: "target/ui-failure.png" }).catch(() => {});
} finally {
  await browser?.close();
  f.stop();
  await h.kill();
  await cleanup();
  rmSync(h.dir, { recursive: true, force: true });
}
process.exit();
