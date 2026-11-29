// Takes the screenshots of the website's guides, from a real OpSkills server.
//
// Each guide starts its own throwaway server from the published container image, sets
// up example data through the API (made-up Acme names), drives the web app in Chrome,
// and saves each screenshot as WebP under public/guides/img/<guide>/.
//
// Needs Docker, Google Chrome and playwright-core (not a dependency of the site):
//
//   PLAYWRIGHT_CORE=/path/to/node_modules/playwright-core \
//   node web/scripts/guide-screenshots.mjs [guide ...]
//
// Optional: OPSKILLS_IMAGE (default opskills/opskills:latest), CHROME (the browser).

import { createRequire } from "node:module";
import { execFileSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const require = createRequire(import.meta.url);
const { chromium } = require(process.env.PLAYWRIGHT_CORE || "playwright-core");
const IMAGE = process.env.OPSKILLS_IMAGE || "opskills/opskills:latest";
const CHROME = process.env.CHROME || "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
const OUT = join(dirname(fileURLToPath(import.meta.url)), "..", "public", "guides", "img");
const H = { "X-OpSkills-Request": "1" };
export const PASSWORD = "guide-password-123456";

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const docker = (...args) => execFileSync("docker", args, { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] }).trim();
/** A container's log, stdout and stderr together (the first-start banner is on stderr). */
const logs = (name) => execFileSync("sh", ["-c", `docker logs ${name} 2>&1`], { encoding: "utf8" });

/** A fresh server in a container: its address and first admin password. */
async function startServer(name, port, extra = []) {
  try {
    docker("rm", "-f", name);
  } catch {}
  docker("run", "-d", "--name", name, "-p", `127.0.0.1:${port}:8080`, ...extra, IMAGE);
  const base = `http://127.0.0.1:${port}`;
  for (let i = 0; i < 60; i++) {
    const m = logs(name).match(/Admin password: (\S+?)["\s]/);
    if (m) {
      for (let j = 0; j < 40; j++) {
        try {
          if ((await fetch(`${base}/healthz`)).ok) return { base, password: m[1], stop: () => docker("rm", "-f", name) };
        } catch {}
        await sleep(250);
      }
    }
    await sleep(500);
  }
  throw new Error(`${name} didn't start`);
}

/** Sign a browser context in as admin, choosing the guide password on the way. */
async function signIn(ctx, base, password) {
  await ctx.request.post(`${base}/api/v1/auth/login`, { data: { username: "admin", password }, headers: H });
  await ctx.request.post(`${base}/api/v1/auth/password`, { data: { current_password: password, new_password: PASSWORD }, headers: H });
  const r = await ctx.request.post(`${base}/api/v1/auth/login`, { data: { username: "admin", password: PASSWORD }, headers: H });
  if (!r.ok()) throw new Error(`sign-in failed: ${r.status()}`);
}

async function api(ctx, base, method, path, data) {
  const r = await ctx.request.fetch(`${base}/api/v1${path}`, { method, data, headers: H });
  if (!r.ok()) throw new Error(`${method} ${path}: ${r.status()} ${await r.text()}`);
  const text = await r.text();
  return text ? JSON.parse(text) : null;
}

async function waitRun(ctx, base, id) {
  for (let i = 0; i < 120; i++) {
    const r = await api(ctx, base, "GET", `/runs/${id}`);
    if (!["pending", "queued", "running", "waiting"].includes(r.status)) return r;
    await sleep(250);
  }
  throw new Error(`run ${id} didn't finish`);
}

/** Save a PNG screenshot as WebP, at most 1600 pixels wide, using the browser to encode it. */
async function save(encoder, png, guide, name) {
  const dataUrl = "data:image/png;base64," + png.toString("base64");
  const webp = await encoder.evaluate(async (src) => {
    const img = new Image();
    img.src = src;
    await img.decode();
    const scale = Math.min(1, 1600 / img.width);
    const c = document.createElement("canvas");
    c.width = Math.round(img.width * scale);
    c.height = Math.round(img.height * scale);
    const g = c.getContext("2d");
    g.imageSmoothingQuality = "high";
    g.drawImage(img, 0, 0, c.width, c.height);
    return c.toDataURL("image/webp", 0.86);
  }, dataUrl);
  const dir = join(OUT, guide);
  mkdirSync(dir, { recursive: true });
  const file = join(dir, `${name}.webp`);
  writeFileSync(file, Buffer.from(webp.split(",")[1], "base64"));
  console.log(`  ${guide}/${name}.webp`);
}

/** Screenshot the viewport, or an element with some room around it. */
async function shoot(encoder, page, guide, name, target) {
  await page.waitForTimeout(350);
  let png;
  if (target) {
    const box = await target.boundingBox();
    const pad = 16;
    const vp = page.viewportSize();
    const x = Math.max(0, box.x - pad);
    const y = Math.max(0, box.y - pad);
    png = await page.screenshot({ clip: { x, y, width: Math.min(vp.width - x, box.width + pad * 2), height: Math.min(vp.height - y, box.height + pad * 2) } });
  } else {
    png = await page.screenshot();
  }
  await save(encoder, png, guide, name);
}

// The guides, each a function of (tools) that takes its screenshots.
const guides = {
  async install({ browser, encoder, port }) {
    const s = await startServer("guide-install", port);
    try {
      const ctx = await browser.newContext({ viewport: { width: 1280, height: 800 }, deviceScaleFactor: 2, colorScheme: "light" });
      const page = await ctx.newPage();
      await page.goto(`${s.base}/`);
      await page.waitForSelector("text=Where is the password?");
      await shoot(encoder, page, "install", "sign-in");
      await page.fill("#username", "admin");
      await page.fill("#password", s.password);
      await page.click('button[type="submit"]');
      await page.waitForSelector("text=Choose your password");
      await page.fill("#current-password", s.password);
      await page.fill("#new-password", PASSWORD);
      await page.fill("#new-password-again", PASSWORD);
      await shoot(encoder, page, "install", "choose-password");
      await page.click('button[type="submit"]');
      await page.waitForSelector("text=Overview");
      await page.waitForTimeout(800);
      await shoot(encoder, page, "install", "overview");
    } finally {
      s.stop();
    }
  },

  async "first-runbook"({ browser, encoder, port }) {
    const s = await startServer("guide-first-runbook", port);
    try {
      const ctx = await browser.newContext({ viewport: { width: 1280, height: 800 }, deviceScaleFactor: 2, colorScheme: "light" });
      await signIn(ctx, s.base, s.password);
      const page = await ctx.newPage();
      await page.goto(`${s.base}/#/runbooks`);
      await page.waitForSelector("text=New runbook");
      await shoot(encoder, page, "first-runbook", "runbooks-empty");
      const rb = await api(ctx, s.base, "POST", "/runbooks", {
        name: "Check disk space",
        description: "Shows free space and the biggest log folders, before a deploy or when an alert fires.",
        tags: ["maintenance"],
        steps: [
          { name: "Free space", run: "df -h /" },
          { name: "Biggest folders", run: "du -sh /usr/* 2>/dev/null | sort -h | tail -5" },
          { name: "Warn when the disk is over 80% full", run: "used=$(df / | awk 'NR==2 {print $5}' | tr -d %)\necho \"The disk is ${used}% full.\"\n[ \"$used\" -lt 80 ] || { echo 'Over 80% full: clean up before deploying.' >&2; exit 1; }" },
        ],
      });
      await page.goto(`${s.base}/#/runbooks/${rb.id}/edit`);
      await page.waitForSelector("text=Free space");
      await shoot(encoder, page, "first-runbook", "editor");
      await page.locator('textarea[aria-label="Step 2 command"]').scrollIntoViewIfNeeded();
      await page.evaluate(() => window.scrollBy(0, 160));
      await shoot(encoder, page, "first-runbook", "editor-steps");
      await page.goto(`${s.base}/#/runbooks/${rb.id}`);
      await page.waitForSelector("text=Run now");
      await shoot(encoder, page, "first-runbook", "runbook-page");
      await page.click('button:has-text("Run now")');
      await page.waitForURL(/#\/runs\//);
      await page.waitForSelector("text=Succeeded", { timeout: 20000 });
      await page.waitForTimeout(600);
      await shoot(encoder, page, "first-runbook", "run");
      await page.fill('input[aria-label="Find in output"]', "full");
      await page.keyboard.press("Enter");
      await shoot(encoder, page, "first-runbook", "find-in-output", page.locator("div.bg-term").first());
      for (let i = 0; i < 3; i++) {
        const r = await api(ctx, s.base, "POST", `/runbooks/${rb.id}/runs`, {});
        await waitRun(ctx, s.base, r.id);
      }
      await page.goto(`${s.base}/#/runs`);
      await page.waitForSelector("text=Runs per day");
      await page.waitForTimeout(600);
      await shoot(encoder, page, "first-runbook", "runs");
    } finally {
      s.stop();
    }
  },

  async "inputs-and-secrets"({ browser, encoder, port }) {
    const s = await startServer("guide-inputs", port);
    try {
      const ctx = await browser.newContext({ viewport: { width: 1280, height: 800 }, deviceScaleFactor: 2, colorScheme: "light" });
      await signIn(ctx, s.base, s.password);
      const page = await ctx.newPage();
      await page.goto(`${s.base}/#/vault`);
      await page.click('button:has-text("Add secret")');
      await page.waitForSelector('[role="dialog"]');
      const dialog = page.locator('[role="dialog"]');
      await dialog.locator("#secret-folder").fill("acme");
      await dialog.locator("#secret-name").fill("DEPLOY_TOKEN");
      await dialog.locator("#secret-value").fill("ak_live_7d3c2b1a0f9e8d7c6b5a");
      await dialog.locator("#secret-desc").fill("Token for the Acme deploy API");
      await shoot(encoder, page, "inputs-and-secrets", "vault-add", dialog);
      await dialog.locator('button[type="submit"]').click();
      await page.waitForSelector("text=acme/DEPLOY_TOKEN");
      await page.waitForTimeout(400);
      await shoot(encoder, page, "inputs-and-secrets", "vault");
      const rb = await api(ctx, s.base, "POST", "/runbooks", {
        name: "Deploy the web app",
        description: "Deploys a version of the web app to an environment.",
        tags: ["deploy"],
        secrets: ["acme/DEPLOY_TOKEN"],
        inputs: [
          { name: "environment", label: "Environment", type: "choice", choices: ["staging", "production"], default: "staging", description: "Where to deploy" },
          { name: "version", label: "Version", type: "text", required: true, description: "The release to deploy, like 2.4.0", pattern: "^[0-9]+\\.[0-9]+\\.[0-9]+$" },
          { name: "dry_run", label: "Dry run", type: "boolean", default: "false", description: "Only show what would change" },
        ],
        steps: [
          { name: "Deploy", run: "echo Deploying {{ inputs.version }} to {{ inputs.environment }}, dry run: {{ inputs.dry_run }}\necho \"Calling the deploy API with token $DEPLOY_TOKEN\"\necho Deployed." },
        ],
      });
      await page.goto(`${s.base}/#/runbooks/${rb.id}/edit`);
      await page.waitForSelector("text=Add input");
      await page.locator('h3:text("Inputs")').scrollIntoViewIfNeeded();
      await page.evaluate(() => window.scrollBy(0, -100));
      await shoot(encoder, page, "inputs-and-secrets", "editor-inputs");
      await page.locator('textarea[aria-label="Step 1 command"]').scrollIntoViewIfNeeded();
      await page.evaluate(() => window.scrollBy(0, -200));
      await shoot(encoder, page, "inputs-and-secrets", "editor-step");
      await page.goto(`${s.base}/#/runbooks/${rb.id}`);
      await page.click('button:has-text("Run now")');
      await page.waitForSelector('[role="dialog"]');
      const start = page.locator('[role="dialog"]');
      const version = start.locator("input[type=text], input:not([type])").first();
      await version.fill("2.4.0");
      await shoot(encoder, page, "inputs-and-secrets", "start", start);
      await start.locator('button:has-text("Start run")').click();
      await page.waitForURL(/#\/runs\//);
      await page.waitForSelector("text=Succeeded", { timeout: 20000 });
      await page.waitForTimeout(600);
      await shoot(encoder, page, "inputs-and-secrets", "masked-output", page.locator("div.bg-term").first());
    } finally {
      s.stop();
    }
  },
};

const wanted = process.argv.slice(2);
const names = wanted.length ? wanted : Object.keys(guides);
const browser = await chromium.launch({ executablePath: CHROME });
const encoder = await (await browser.newContext()).newPage();
let port = 18500;
try {
  for (const name of names) {
    if (!guides[name]) throw new Error(`no guide named ${name}; there are: ${Object.keys(guides).join(", ")}`);
    console.log(name);
    await guides[name]({ browser, encoder, port: port++ });
  }
} finally {
  await browser.close();
}
