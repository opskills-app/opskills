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

const NET = "opskills-guides";

/** A server on the guides' Docker network, reachable from agents as http://<name>:8080. */
async function startNetworkedServer(name, port, publicUrl) {
  try {
    docker("network", "create", NET);
  } catch {}
  return startServer(name, port, ["--network", NET, "-e", `OPSKILLS_SERVER__PUBLIC_URL=${publicUrl}`]);
}

/** A host in a container, running the agent enrolled with `token`. Returns a stop function. */
function startAgent(server, name, token, tags) {
  const container = `guide-host-${name}`;
  try {
    docker("rm", "-f", container);
  } catch {}
  const script = `ln -s /usr/bin/opskills /tmp/opskills-agent && /tmp/opskills-agent --config /tmp/agent.toml enroll --server http://${server}:8080 --token ${token} --name ${name} --tags ${tags} && exec /tmp/opskills-agent --config /tmp/agent.toml run`;
  // As root, like the agent on a real host (it keeps its work folder under /var/lib).
  docker("run", "-d", "--name", container, "--network", NET, "--hostname", name, "--user", "0", "--entrypoint", "sh", IMAGE, "-c", script);
  return () => docker("rm", "-f", container);
}

/** Enroll hosts as agents in containers; waits until all are online. */
async function fleet(ctx, s, server, hosts) {
  const stops = [];
  for (const [name, tags] of hosts) {
    const t = await api(ctx, s.base, "POST", "/hosts/enrollment-tokens", {});
    stops.push(startAgent(server, name, t.token, tags));
  }
  for (let i = 0; i < 80; i++) {
    const list = await api(ctx, s.base, "GET", "/hosts");
    if (hosts.every(([n]) => list.some((h) => h.name === n && h.online))) return () => stops.forEach((f) => f());
    await sleep(250);
  }
  throw new Error("hosts never came online");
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
  for (let i = 0; i < 360; i++) {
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

/** Screenshot the viewport, or an element with some room around it (its top `maxHeight` pixels, if given). */
async function shoot(encoder, page, guide, name, target, { maxHeight } = {}) {
  await page.mouse.move(0, 0); // no hover effects
  await page.waitForTimeout(350);
  let png;
  if (target) {
    const pad = 16;
    await target.scrollIntoViewIfNeeded();
    // Keep its top clear of the web app's sticky header.
    await target.evaluate((el) => {
      const top = el.getBoundingClientRect().top;
      if (getComputedStyle(el).position !== "fixed" && top < 140 && window.scrollY > 0) window.scrollBy(0, top - 140);
    });
    let box = await target.boundingBox();
    let vp = page.viewportSize();
    const original = vp;
    if (box.height + pad * 2 > vp.height) {
      // Too tall for the window: make the window taller for this one, with room for
      // the web app's sticky header above it.
      const header = 140;
      await page.setViewportSize({ width: vp.width, height: Math.ceil(box.height + pad * 2 + header + 40) });
      await target.evaluate((el, top) => {
        if (getComputedStyle(el).position !== "fixed") window.scrollBy(0, el.getBoundingClientRect().top - top);
      }, header);
      await page.waitForTimeout(300);
      box = await target.boundingBox();
      vp = page.viewportSize();
    }
    const x = Math.max(0, box.x - pad);
    const y = Math.max(0, box.y - pad);
    png = await page.screenshot({ clip: { x, y, width: Math.min(vp.width - x, box.width + pad * 2), height: Math.min(vp.height - y, box.height + pad * 2, maxHeight ?? Infinity) } });
    if (vp !== original) await page.setViewportSize(original);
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

guides["add-hosts"] = async ({ browser, encoder, port }) => {
  const s = await startNetworkedServer("guide-srv", port, "https://opskills.acme.example");
  let stopFleet = () => {};
  let stopFirst = () => {};
  try {
    const ctx = await browser.newContext({ viewport: { width: 1280, height: 800 }, deviceScaleFactor: 2, colorScheme: "light" });
    await signIn(ctx, s.base, s.password);
    const page = await ctx.newPage();
    await page.goto(`${s.base}/#/hosts`);
    await page.waitForSelector('button:has-text("Add host")');
    await shoot(encoder, page, "add-hosts", "hosts-empty");
    await page.click('button:has-text("Add host")');
    const dialog = page.locator('[role="dialog"]');
    await page.waitForTimeout(1200);
    await shoot(encoder, page, "add-hosts", "add-host", dialog);
    const token = (await dialog.innerText()).match(/--token (\S+)/)[1];
    stopFirst = startAgent("guide-srv", "web-1", token, "web,prod");
    await dialog.locator('button:has-text("Done")').waitFor({ timeout: 30000 });
    await page.waitForTimeout(500);
    await shoot(encoder, page, "add-hosts", "add-host-joined", dialog);
    await dialog.locator('button:has-text("Done")').click();
    stopFleet = await fleet(ctx, s, "guide-srv", [["web-2", "web,prod"], ["db-1", "db,prod"]]);
    await page.reload();
    await page.waitForSelector("text=db-1");
    await page.waitForTimeout(800);
    await shoot(encoder, page, "add-hosts", "hosts");
  } finally {
    stopFirst();
    stopFleet();
    s.stop();
  }
};

guides["many-hosts"] = async ({ browser, encoder, port }) => {
  const s = await startNetworkedServer("guide-srv", port, "https://opskills.acme.example");
  let stopFleet = () => {};
  try {
    const ctx = await browser.newContext({ viewport: { width: 1280, height: 800 }, deviceScaleFactor: 2, colorScheme: "light" });
    await signIn(ctx, s.base, s.password);
    stopFleet = await fleet(ctx, s, "guide-srv", [["web-1", "web,prod"], ["web-2", "web,prod"], ["web-3", "web,staging"], ["db-1", "db,prod"]]);
    const rb = await api(ctx, s.base, "POST", "/runbooks", {
      name: "Restart the web service",
      description: "Restarts the web service on the production web servers: one first, then the rest one at a time.",
      tags: ["web"],
      targets: { filter: "tags:web tags:prod" },
      rollout: { mode: "batches", batch_size: 1, canary: 1, pause_seconds: 8, on_host_failure: "stop" },
      steps: [
        { name: "Take it out of the load balancer", run: "echo \"Draining $(hostname)\"; sleep 1" },
        { name: "Restart", run: "echo \"Restarting the web service on $(hostname)\"; sleep 1; echo 'Restarted.'" },
        { name: "Check it answers", run: "echo \"$(hostname) answers on port 80\"" },
      ],
    });
    const page = await ctx.newPage();
    await page.goto(`${s.base}/#/runbooks/${rb.id}/edit`);
    await page.waitForSelector("text=Rollout");
    const runOn = page.locator('div.p-6:has([role="radiogroup"][aria-label="Run on"])');
    await runOn.scrollIntoViewIfNeeded();
    await page.evaluate(() => window.scrollBy(0, 60));
    await page.waitForSelector("text=Runs on 2 hosts now");
    await shoot(encoder, page, "many-hosts", "run-on", runOn);
    const rolloutCard = page.locator('div.p-6:has([role="radiogroup"][aria-label="Rollout"])');
    await rolloutCard.scrollIntoViewIfNeeded();
    await page.evaluate(() => window.scrollBy(0, 80));
    await shoot(encoder, page, "many-hosts", "rollout", rolloutCard);
    const run = await api(ctx, s.base, "POST", `/runbooks/${rb.id}/runs`, {});
    await page.goto(`${s.base}/#/runs/${run.id}`);
    await page.waitForSelector("text=Waiting 8 seconds before the next hosts.", { timeout: 30000 });
    await page.waitForTimeout(600);
    await shoot(encoder, page, "many-hosts", "rolling");
    await waitRun(ctx, s.base, run.id);
    await page.waitForTimeout(800);
    await shoot(encoder, page, "many-hosts", "rolled-out");
    const check = await api(ctx, s.base, "POST", "/runbooks", {
      name: "Check the release",
      description: "Checks every production host has the new release.",
      targets: { tags: ["prod"] },
      rollout: { mode: "parallel", on_host_failure: "continue" },
      steps: [{ name: "Release file", run: "if [ \"$(hostname)\" = db-1 ]; then echo 'No /srv/release/2.4.0 on this host' >&2; exit 1; fi; echo 'Release 2.4.0 is here.'" }],
    });
    const failed = await api(ctx, s.base, "POST", `/runbooks/${check.id}/runs`, {});
    await waitRun(ctx, s.base, failed.id);

    await page.goto(`${s.base}/#/runs/${failed.id}`);
    await page.waitForSelector("text=Retry 1 host");
    await page.waitForTimeout(600);
    await shoot(encoder, page, "many-hosts", "retry");
  } finally {
    stopFleet();
    s.stop();
  }
};

// Made-up Acme chat (HTTP on port 80) and mail (SMTP on port 25) services on the guides'
// network, so notifications have somewhere to go. Each request is printed to the log.
const ACME_SERVICES = `
import http.server, json, socketserver, threading
class Chat(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        body = self.rfile.read(int(self.headers.get("content-length") or 0)).decode(errors="replace")
        print("CHAT " + json.dumps({"path": self.path, "body": body}), flush=True)
        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.end_headers()
        self.wfile.write(b'{"ok": true}')
    def log_message(self, *args):
        pass
class Mail(socketserver.StreamRequestHandler):
    def handle(self):
        say = lambda text: self.wfile.write((text + "\\r\\n").encode())
        say("220 mail.acme.example ESMTP")
        reading, message = False, []
        for raw in self.rfile:
            line = raw.decode(errors="replace").rstrip("\\r\\n")
            if reading:
                if line == ".":
                    reading = False
                    print("MAIL " + json.dumps("\\n".join(message)), flush=True)
                    message = []
                    say("250 OK")
                else:
                    message.append(line)
                continue
            verb = line[:4].upper()
            if verb == "EHLO":
                say("250 mail.acme.example")
            elif verb == "DATA":
                reading = True
                say("354 Go ahead")
            elif verb == "QUIT":
                say("221 Bye")
                return
            else:
                say("250 OK")
socketserver.ThreadingTCPServer.allow_reuse_address = True
threading.Thread(target=socketserver.ThreadingTCPServer(("", 25), Mail).serve_forever, daemon=True).start()
http.server.ThreadingHTTPServer(("", 80), Chat).serve_forever()
`;

/** Start the Acme chat and mail services; returns what they received and a stop function. */
function startAcme() {
  const name = "guide-acme";
  try {
    docker("rm", "-f", name);
  } catch {}
  docker("run", "-d", "--name", name, "--network", NET, "--network-alias", "chat.acme.example", "--network-alias", "mail.acme.example", "python:3.13-alpine", "python3", "-u", "-c", ACME_SERVICES);
  const received = () =>
    logs(name)
      .split("\n")
      .filter((l) => l.startsWith("CHAT ") || l.startsWith("MAIL "))
      .map((l) => ({ kind: l.slice(0, 4), data: JSON.parse(l.slice(5)) }));
  return { received, stop: () => docker("rm", "-f", name) };
}

const desktop = (browser) => browser.newContext({ viewport: { width: 1280, height: 800 }, deviceScaleFactor: 2, colorScheme: "light", timezoneId: "Europe/Berlin" });

/**
 * Show the page as it looks when browsing at the public address: the web app puts its
 * own address into some commands, and the guide server runs on 127.0.0.1.
 */
async function asPublic(page, base, publicUrl) {
  await page.evaluate(
    ([from, to]) => {
      const walk = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
      for (let n = walk.nextNode(); n; n = walk.nextNode()) if (n.nodeValue.includes(from)) n.nodeValue = n.nodeValue.replaceAll(from, to);
    },
    [base, publicUrl],
  );
}

/** The card (a rounded white panel) whose heading is `title`. */
const cardWith = (page, title) => page.locator(`div[class*="rounded-[28px]"]:has(h3:text-is("${title}"))`).last();

guides.schedules = async ({ browser, encoder, port }) => {
  const s = await startServer("guide-schedules", port);
  try {
    const ctx = await desktop(browser);
    await signIn(ctx, s.base, s.password);
    const soon = Date.now() + 40_000;
    const rb = await api(ctx, s.base, "POST", "/runbooks", {
      name: "Back up the database",
      description: "Dumps the orders database and uploads it to the backup bucket.",
      tags: ["backup"],
      inputs: [{ name: "keep_days", label: "Days to keep", type: "number", default: "14" }],
      steps: [
        { name: "Dump the database", run: 'echo "Dumping orders to /var/backups/orders-$(date +%F).sql.gz"; sleep 1; echo "Dumped 1.2 GB."' },
        { name: "Upload it", run: 'echo "Uploading to s3://acme-backups/orders/"; sleep 1; echo "Uploaded."' },
        { name: "Remove old backups", run: "echo Removing backups older than {{ inputs.keep_days }} days" },
      ],
      schedules: [
        { name: "nightly", cron: "30 2 * * *", timezone: "Europe/Berlin", inputs: {} },
        { name: "before the migration", at: soon, timezone: "Europe/Berlin", inputs: { keep_days: "30" } },
      ],
    });
    const page = await ctx.newPage();
    await page.goto(`${s.base}/#/runbooks/${rb.id}/edit`);
    const editor = page.locator('div.space-y-4:has(> div > h3:text-is("Schedules"))');
    await page.locator('h3:text-is("Schedules")').scrollIntoViewIfNeeded();
    await page.waitForTimeout(1500);
    await shoot(encoder, page, "schedules", "repeat", editor.locator(":scope > div").nth(1));
    await shoot(encoder, page, "schedules", "once", editor.locator(":scope > div").nth(2));
    await page.goto(`${s.base}/#/runbooks/${rb.id}`);
    const card = cardWith(page, "Schedules");
    await card.scrollIntoViewIfNeeded();
    await page.waitForTimeout(1200);
    await shoot(encoder, page, "schedules", "runbook", card);
    let run;
    for (let i = 0; i < 120 && !run; i++) {
      const runs = await api(ctx, s.base, "GET", `/runs?runbook_id=${rb.id}`);
      run = (runs.runs ?? runs)[0];
      if (!run) await sleep(500);
    }
    if (!run) throw new Error("the one-time schedule didn't fire");
    await waitRun(ctx, s.base, run.id);
    await page.goto(`${s.base}/#/runs/${run.id}`);
    await page.waitForSelector("text=Succeeded");
    await page.waitForTimeout(800);
    await shoot(encoder, page, "schedules", "scheduled-run");
  } finally {
    s.stop();
  }
};

guides.webhooks = async ({ browser, encoder, port }) => {
  const s = await startServer("guide-webhooks", port, ["-e", "OPSKILLS_SERVER__PUBLIC_URL=https://opskills.acme.example"]);
  try {
    const ctx = await desktop(browser);
    await signIn(ctx, s.base, s.password);
    const rb = await api(ctx, s.base, "POST", "/runbooks", {
      name: "Deploy the web app",
      description: "Deploys a release of the web app. Started by CI when a release is published.",
      tags: ["deploy"],
      inputs: [
        { name: "version", label: "Version", type: "text", required: true, pattern: "^v[0-9]+\\.[0-9]+\\.[0-9]+$" },
        { name: "commit", label: "Commit", type: "text" },
      ],
      steps: [
        { name: "Fetch the release", run: "echo Fetching release {{ inputs.version }} '(commit {{ inputs.commit }})'; sleep 1" },
        { name: "Switch to it", run: "echo Switching /srv/web/current to {{ inputs.version }}; sleep 1; echo Done." },
      ],
    });
    const page = await ctx.newPage();
    await page.goto(`${s.base}/#/runbooks/${rb.id}`);
    const card = cardWith(page, "Webhooks");
    await card.scrollIntoViewIfNeeded();
    await card.locator('button:has-text("New")').click();
    const dialog = page.locator('[role="dialog"]');
    await dialog.locator("#wh-name").fill("CI releases");
    await dialog.locator("#wh-in-version").fill("release.tag_name");
    await dialog.locator("#wh-in-commit").fill("release.target_commitish");
    await dialog.locator('label:has-text("Require a signature") input').check();
    await page.waitForTimeout(400);
    await shoot(encoder, page, "webhooks", "new-webhook", dialog);
    await dialog.locator('button:has-text("Create webhook")').click();
    await dialog.locator("text=Try it").waitFor();
    const text = await dialog.innerText();
    const url = text.match(/\/api\/v1\/hooks\/(owh_\S+)/);
    const secret = text.match(/Signing secret\s+([0-9a-f]{64})/);
    await asPublic(page, s.base, "https://opskills.acme.example");
    await page.waitForTimeout(500);
    await shoot(encoder, page, "webhooks", "created", dialog);
    if (!url || !secret) throw new Error("the dialog shows no URL or secret:\n" + text);
    await dialog.locator('button:has-text("Done")').click();
    const body = JSON.stringify({ action: "published", release: { tag_name: "v2.4.0", target_commitish: "9f3c2e1", name: "Spring release" } });
    const { createHmac } = await import("node:crypto");
    const sig = "sha256=" + createHmac("sha256", secret[1]).update(body).digest("hex");
    const r = await fetch(`${s.base}/api/v1/hooks/${url[1]}`, { method: "POST", headers: { "content-type": "application/json", "x-hub-signature-256": sig }, body });
    const started = await r.json();
    console.log(`  delivery: ${r.status} ${JSON.stringify(started)}`);
    await waitRun(ctx, s.base, started.run_id ?? started.id);
    await page.reload();
    await card.scrollIntoViewIfNeeded();
    await page.waitForTimeout(1200);
    await shoot(encoder, page, "webhooks", "deliveries", card);
    await page.goto(`${s.base}/#/runs/${started.run_id ?? started.id}`);
    await page.waitForSelector("text=Succeeded");
    await page.waitForTimeout(800);
    await shoot(encoder, page, "webhooks", "webhook-run");
  } finally {
    s.stop();
  }
};

guides.notifications = async ({ browser, encoder, port }) => {
  const s = await startNetworkedServer("guide-notify", port, "https://opskills.acme.example");
  const acme = startAcme();
  try {
    const ctx = await desktop(browser);
    await signIn(ctx, s.base, s.password);
    await api(ctx, s.base, "POST", "/shared-secrets", { name: "smtp/SMTP_PASSWORD", value: "not-a-real-password", description: "Password of the opskills@acme.example mailbox" });
    const email = { smtp_host: "mail.acme.example", smtp_port: 587, security: "starttls", username: "opskills@acme.example", password_secret: "shared/smtp/SMTP_PASSWORD", from: "OpSkills <opskills@acme.example>" };
    await api(ctx, s.base, "PUT", "/settings/email", email);
    const page = await ctx.newPage();
    await page.goto(`${s.base}/#/settings`);
    const emailCard = cardWith(page, "Email");
    await emailCard.scrollIntoViewIfNeeded();
    await page.waitForTimeout(1000);
    await shoot(encoder, page, "notifications", "email-settings", emailCard);
    const rules = [
      { on: ["failed"], webhook: "https://chat.acme.example/hooks/ops-alerts" },
      { on: ["failed", "slow"], slow_after_seconds: 1800, email: ["oncall@acme.example"] },
    ];
    const def = {
      name: "Check the backups",
      description: "Checks that last night's backups are there and recent. Tells the on-call team when they aren't.",
      tags: ["backup"],
      steps: [
        { name: "List the backups", run: "echo 'orders-2026-11-28.sql.gz  1.2 GB  2 days ago'" },
        { name: "Check the newest", run: "echo 'The newest backup is 2 days old; it should be under 1 day.' >&2; exit 1" },
      ],
      notifications: rules,
    };
    const rb = await api(ctx, s.base, "POST", "/runbooks", def);
    await page.goto(`${s.base}/#/runbooks/${rb.id}/edit`);
    const heading = page.locator('h3:text-is("Notifications")');
    await heading.scrollIntoViewIfNeeded();
    const editor = page.locator('div.space-y-4:has(> div > h3:text-is("Notifications"))');
    await page.waitForTimeout(1000);
    await shoot(encoder, page, "notifications", "rule-chat", editor.locator(":scope > div").nth(1));
    await shoot(encoder, page, "notifications", "rule-email", editor.locator(":scope > div").nth(2));
    // Deliver for real to the Acme services on the guides' network (plain HTTP and SMTP;
    // the settings above are what a real setup looks like).
    await api(ctx, s.base, "PUT", "/settings/email", { ...email, smtp_port: 25, security: "none", username: null, password_secret: null });
    await api(ctx, s.base, "PUT", `/runbooks/${rb.id}`, { ...def, notifications: rules.map((n) => (n.webhook ? { ...n, webhook: "http://chat.acme.example/hooks/ops-alerts" } : n)) });
    const run = await api(ctx, s.base, "POST", `/runbooks/${rb.id}/runs`, {});
    await waitRun(ctx, s.base, run.id);
    for (let i = 0; i < 40 && acme.received().length < 2; i++) await sleep(250);
    await page.goto(`${s.base}/#/runs/${run.id}`);
    await page.waitForSelector("text=Failed");
    await page.waitForTimeout(1500);
    // A taller window, so the run and its notifications fit in one picture.
    await page.setViewportSize({ width: 1280, height: 960 });
    await page.evaluate(() => window.scrollTo(0, 0));
    await shoot(encoder, page, "notifications", "sent");
    for (const r of acme.received()) console.log(`  ${r.kind}: ${JSON.stringify(r.data).slice(0, 900)}`);
  } finally {
    acme.stop();
    s.stop();
  }
};

guides["api-tokens"] = async ({ browser, encoder, port }) => {
  const s = await startServer("guide-tokens", port, ["-e", "OPSKILLS_SERVER__PUBLIC_URL=https://opskills.acme.example"]);
  try {
    const ctx = await desktop(browser);
    await signIn(ctx, s.base, s.password);
    const rb = await api(ctx, s.base, "POST", "/runbooks", {
      name: "Deploy the web app",
      description: "Deploys a release of the web app.",
      tags: ["deploy"],
      inputs: [{ name: "version", label: "Version", type: "text", required: true }],
      steps: [{ name: "Deploy", run: "echo Deploying {{ inputs.version }}; sleep 1; echo Done." }],
    });
    const page = await ctx.newPage();
    await page.goto(`${s.base}/#/settings`);
    const card = cardWith(page, "API tokens");
    await card.scrollIntoViewIfNeeded();
    await card.locator('button:has-text("New token")').click();
    const dialog = page.locator('[role="dialog"]');
    await dialog.locator("input").first().fill("CI deploy");
    await page.waitForTimeout(400);
    await shoot(encoder, page, "api-tokens", "new-token", dialog);
    await dialog.locator('button:has-text("Create token")').click();
    await page.waitForTimeout(800);
    await shoot(encoder, page, "api-tokens", "created", dialog);
    const token = (await dialog.innerText()).match(/osk_\S+/)[0];
    const r = await fetch(`${s.base}/api/v1/runbooks/${rb.id}/runs`, { method: "POST", headers: { authorization: `Bearer ${token}`, "content-type": "application/json" }, body: JSON.stringify({ inputs: { version: "v2.4.0" } }) });
    const run = await r.json();
    console.log(`  start: ${r.status} ${JSON.stringify(run).slice(0, 300)}`);
    await waitRun(ctx, s.base, run.id);
    await page.goto(`${s.base}/#/runs/${run.id}`);
    await page.waitForSelector("text=Succeeded");
    await page.waitForTimeout(800);
    await shoot(encoder, page, "api-tokens", "token-run");
    await page.goto(`${s.base}/#/settings`);
    await cardWith(page, "API tokens").scrollIntoViewIfNeeded();
    await page.waitForTimeout(1000);
    await shoot(encoder, page, "api-tokens", "tokens", cardWith(page, "API tokens"));
  } finally {
    s.stop();
  }
};

/** A signed-in browser context for a user other than admin, who chooses a password first. */
async function signInAs(browser, base, name, generated, password = "guide-user-password-1") {
  const ctx = await desktop(browser);
  await ctx.request.post(`${base}/api/v1/auth/login`, { data: { username: name, password: generated }, headers: H });
  await ctx.request.post(`${base}/api/v1/auth/password`, { data: { current_password: generated, new_password: password }, headers: H });
  const r = await ctx.request.post(`${base}/api/v1/auth/login`, { data: { username: name, password }, headers: H });
  if (!r.ok()) throw new Error(`${name} can't sign in: ${r.status()}`);
  return ctx;
}

/** The runbook most team guides show. */
const RESTART = {
  name: "Restart the web service",
  description: "Restarts the web service and checks that it answers.",
  tags: ["web"],
  steps: [
    { name: "Restart", run: "echo Restarting the web service; sleep 1; echo Restarted." },
    { name: "Check it answers", run: "echo The web service answers on port 80" },
  ],
};

guides.users = async ({ browser, encoder, port }) => {
  const s = await startServer("guide-users", port);
  try {
    const ctx = await desktop(browser);
    await signIn(ctx, s.base, s.password);
    const rb = await api(ctx, s.base, "POST", "/runbooks", RESTART);
    const page = await ctx.newPage();
    await page.goto(`${s.base}/#/settings`);
    const users = cardWith(page, "Users");
    await users.locator('button:has-text("Add user")').click();
    const dialog = page.locator('[role="dialog"]');
    await dialog.locator("#user-name").fill("maria");
    await dialog.locator("#user-email").fill("maria@acme.example");
    await dialog.locator('label:has(input[name="role"]):has-text("Operator")').click();
    await page.waitForTimeout(400);
    await shoot(encoder, page, "users", "add-user", dialog);
    await dialog.locator('button[type="submit"]').click();
    await dialog.locator("text=Done").waitFor();
    await page.waitForTimeout(400);
    await shoot(encoder, page, "users", "user-added", dialog);
    await dialog.locator('button:has-text("Done")').click();
    await api(ctx, s.base, "POST", "/users", { name: "sam", email: "sam@acme.example", admin: false, workspaces: { default: "editor" } });
    await api(ctx, s.base, "POST", "/users", { name: "lee", email: "lee@acme.example", admin: false, workspaces: { default: "viewer" } });
    await page.reload();
    await shoot(encoder, page, "users", "users", cardWith(page, "Users"));
    await shoot(encoder, page, "users", "roles", cardWith(page, "Roles"));
    // Maria's first sign-in, as an Operator.
    const reset = await api(ctx, s.base, "POST", "/users/maria/reset-password", {});
    const mctx = await signInAs(browser, s.base, "maria", reset.password);
    const mpage = await mctx.newPage();
    await mpage.goto(`${s.base}/#/runbooks/${rb.id}`);
    await mpage.waitForSelector('button:has-text("Run")');
    await mpage.waitForTimeout(800);
    await shoot(encoder, mpage, "users", "operator-view");
  } finally {
    s.stop();
  }
};

guides.workspaces = async ({ browser, encoder, port }) => {
  const s = await startNetworkedServer("guide-ws", port, "https://opskills.acme.example");
  let stopFleet = () => {};
  try {
    const ctx = await desktop(browser);
    await signIn(ctx, s.base, s.password);
    stopFleet = await fleet(ctx, s, "guide-ws", [["web-1", "web"], ["db-1", "db"]]);
    await api(ctx, s.base, "POST", "/runbooks", RESTART);
    await api(ctx, s.base, "POST", "/users", { name: "maria", email: "maria@acme.example", admin: false, workspaces: {} });
    await api(ctx, s.base, "POST", "/users", { name: "sam", email: "sam@acme.example", admin: false, workspaces: {} });
    const page = await ctx.newPage();
    await page.goto(`${s.base}/#/settings`);
    const card = cardWith(page, "Workspaces");
    await card.locator("#ws-name").fill("Payments");
    await card.locator("#ws-slug").fill("payments");
    await page.waitForTimeout(300);
    await shoot(encoder, page, "workspaces", "new-workspace", card);
    await card.locator('button:has-text("Add workspace")').click();
    await page.waitForTimeout(1200);
    // Switch with the workspace list at the top of the sidebar.
    const switcher = page.locator('select[aria-label="Workspace"]:visible');
    await switcher.selectOption("payments");
    await page.goto(`${s.base}/#/`);
    await page.waitForTimeout(1200);
    await shoot(encoder, page, "workspaces", "payments");
    await page.goto(`${s.base}/#/settings`);
    const members = cardWith(page, "Members");
    await members.waitFor();
    for (const [who, role] of [["maria", "admin"], ["sam", "operator"]]) {
      await members.locator('select[aria-label="User to add"]').selectOption(who);
      await members.locator('select[aria-label="Role for the new member"]').selectOption(role);
      await members.locator('button:has-text("Add")').click();
      await page.waitForTimeout(800);
    }
    await shoot(encoder, page, "workspaces", "members", members);
    // Share db-1 from Default with Payments.
    await switcher.selectOption("default");
    await page.goto(`${s.base}/#/hosts`);
    await page.waitForSelector("text=db-1");
    await page.locator('button[aria-label="Share db-1"]').click();
    const dialog = page.locator('[role="dialog"]');
    await dialog.locator('select[aria-label="Workspace to share with"]').selectOption("payments");
    await page.waitForTimeout(500);
    await shoot(encoder, page, "workspaces", "share-host", dialog);
    await dialog.locator('button[type="submit"]').click();
    await page.waitForTimeout(1000);
    await switcher.selectOption("payments");
    await page.goto(`${s.base}/#/hosts`);
    await page.waitForSelector("text=db-1");
    await page.waitForTimeout(800);
    await shoot(encoder, page, "workspaces", "payments-hosts");
  } finally {
    stopFleet();
    s.stop();
  }
};

guides["audit-log"] = async ({ browser, encoder, port }) => {
  const s = await startServer("guide-audit", port);
  try {
    const ctx = await desktop(browser);
    await signIn(ctx, s.base, s.password);
    const created = await api(ctx, s.base, "POST", "/users", { name: "maria", email: "maria@acme.example", admin: false, workspaces: { default: "editor" } });
    await api(ctx, s.base, "POST", "/secrets", { name: "DEPLOY_TOKEN", value: "acme-deploy-token-123", description: "Token for the Acme deploy API" });
    const mctx = await signInAs(browser, s.base, "maria", created.password);
    const rb = await api(mctx, s.base, "POST", "/runbooks", RESTART);
    await api(mctx, s.base, "PUT", `/runbooks/${rb.id}`, { ...RESTART, description: "Restarts the web service and checks that it answers on port 80." });
    const run = await api(mctx, s.base, "POST", `/runbooks/${rb.id}/runs`, {});
    await waitRun(ctx, s.base, run.id);
    await api(ctx, s.base, "PUT", "/workspaces/default/members/maria", { role: "operator" });
    await ctx.request.post(`${s.base}/api/v1/auth/login`, { data: { username: "sam", password: "wrong-password-1234" }, headers: H });
    const page = await ctx.newPage();
    await page.goto(`${s.base}/#/audit`);
    await page.waitForSelector("text=maria");
    await page.waitForTimeout(1000);
    await shoot(encoder, page, "audit-log", "audit");
    await page.locator("input").first().fill("maria");
    await page.waitForTimeout(1200);
    await shoot(encoder, page, "audit-log", "search");
  } finally {
    s.stop();
  }
};

guides["sign-in"] = async ({ browser, encoder, port }) => {
  // Dex, a small OpenID Connect provider, runs inside the server's container, so both the
  // server and the browser reach it at http://127.0.0.1:5556 (the server allows an
  // http issuer only on its own loopback address).
  const name = "guide-sso";
  const s = await startServer(name, port, ["-p", "127.0.0.1:5556:5556", "-e", `OPSKILLS_SERVER__PUBLIC_URL=http://127.0.0.1:${port}`]);
  const dexConfig = `issuer: http://127.0.0.1:5556/dex
storage:
  type: memory
web:
  http: 0.0.0.0:5556
oauth2:
  skipApprovalScreen: true
enablePasswordDB: true
staticPasswords:
  - email: maria@acme.example
    hash: "$2a$10$2b2cU8CPhOTaGrs1HRQuAueS7JTT5ZHsHSzYiFPm1leZck7Mc8T4W"
    username: maria
    userID: 08a8684b-db88-4b73-90a9-3cd1661f5466
staticClients:
  - id: opskills
    name: OpSkills
    secret: acme-id-client-secret
    redirectURIs: ["http://127.0.0.1:${port}/api/v1/auth/oidc/callback"]
`;
  try {
    docker("rm", "-f", "guide-dex");
  } catch {}
  docker("run", "-d", "--name", "guide-dex", "--network", `container:${name}`, "-e", `DEX_CONFIG=${dexConfig}`, "--entrypoint", "sh", "ghcr.io/dexidp/dex:v2.41.1", "-c", `printf '%s' "$DEX_CONFIG" > /tmp/dex.yaml && exec dex serve /tmp/dex.yaml`);
  try {
    const ctx = await desktop(browser);
    await signIn(ctx, s.base, s.password);
    await api(ctx, s.base, "POST", "/shared-secrets", { name: "oidc/CLIENT_SECRET", value: "acme-id-client-secret", description: "Client secret of the OpSkills app in Acme ID" });
    await api(ctx, s.base, "POST", "/runbooks", RESTART);
    await api(ctx, s.base, "POST", "/users", { name: "maria", email: "maria@acme.example", admin: false, workspaces: { default: "operator" } });
    // What a real setup looks like, for the screenshot.
    const oidc = { enabled: true, label: "Acme ID", issuer: "https://id.acme.example", client_id: "0oa4acme7opskills", client_secret: "shared/oidc/CLIENT_SECRET", link_by_email: true, create_accounts: true, allowed_domains: ["acme.example"], trust_unverified_email: false };
    await api(ctx, s.base, "PUT", "/settings/sign-in", { oidc, passwords_for_server_admins_only: false });
    const page = await ctx.newPage();
    await page.goto(`${s.base}/#/settings`);
    const card = cardWith(page, "Sign-in");
    await card.waitFor();
    await page.waitForTimeout(800);
    await asPublic(page, s.base, "https://opskills.acme.example");
    await shoot(encoder, page, "sign-in", "settings", card);
    // Now the real provider.
    const dex = { ...oidc, issuer: "http://127.0.0.1:5556/dex", client_id: "opskills" };
    await api(ctx, s.base, "PUT", "/settings/sign-in", { oidc: dex, passwords_for_server_admins_only: false });
    for (let i = 0; i < 40; i++) {
      try {
        if ((await fetch("http://127.0.0.1:5556/dex/.well-known/openid-configuration")).ok) break;
      } catch {}
      await sleep(250);
    }
    console.log("  test:", JSON.stringify(await api(ctx, s.base, "POST", "/settings/sign-in/test", { issuer: dex.issuer })).slice(0, 200));
    const visitor = await desktop(browser);
    const v = await visitor.newPage();
    await v.goto(`${s.base}/`);
    await v.waitForSelector('text=Sign in with Acme ID');
    await v.waitForTimeout(600);
    await shoot(encoder, v, "sign-in", "sign-in-page");
    await v.click('text=Sign in with Acme ID');
    await v.waitForSelector('input[name="login"]', { timeout: 20000 });
    await v.fill('input[name="login"]', "maria@acme.example");
    await v.fill('input[name="password"]', "password");
    await v.click('button[type="submit"]');
    await v.waitForURL(`${s.base}/**`, { timeout: 20000 });
    await v.waitForSelector("text=maria");
    await v.waitForTimeout(1200);
    await shoot(encoder, v, "sign-in", "signed-in");
    await page.reload();
    await shoot(encoder, page, "sign-in", "linked", cardWith(page, "Users"));
  } finally {
    try {
      docker("rm", "-f", "guide-dex");
    } catch {}
    s.stop();
  }
};

guides.approvals = async ({ browser, encoder, port }) => {
  const s = await startNetworkedServer("guide-approvals", port, "https://opskills.acme.example");
  const acme = startAcme();
  try {
    const ctx = await desktop(browser);
    await signIn(ctx, s.base, s.password);
    const olgaUser = await api(ctx, s.base, "POST", "/users", { name: "olga", email: "olga@acme.example", admin: false, workspaces: { default: "operator" } });
    const rb = await api(ctx, s.base, "POST", "/runbooks", {
      name: "Deploy to production",
      description: "Deploys a release to production after someone on call approves it.",
      tags: ["deploy"],
      inputs: [{ name: "version", label: "Version", type: "text", required: true }],
      steps: [
        { name: "Check the release", run: "echo Release {{ inputs.version }} passed its checks in staging." },
        { name: "Approve the production deploy", approval: { message: "Deploy {{ inputs.version }} to production. Traffic is low until 18:00.", role: "operator", required: 1, timeout_seconds: 28800 } },
        { name: "Deploy", run: "echo Deploying {{ inputs.version }} to production; sleep 1; echo Done." },
      ],
      notifications: [{ on: ["waiting"], webhook: "http://chat.acme.example/hooks/approvals" }],
    });
    const page = await ctx.newPage();
    await page.goto(`${s.base}/#/runbooks/${rb.id}/edit`);
    await page.waitForSelector("text=Message for the approvers");
    await page.locator("text=Message for the approvers").evaluate((el) => el.scrollIntoView({ block: "center" }));
    // As someone would type it (the editor shows a saved wait in seconds).
    await page.locator('input[placeholder="24h"]').fill("8h");
    await page.waitForTimeout(600);
    await shoot(encoder, page, "approvals", "editor");
    const run = await api(ctx, s.base, "POST", `/runbooks/${rb.id}/runs`, { inputs: { version: "v2.4.0" } });
    await page.goto(`${s.base}/#/runs/${run.id}`);
    await page.waitForSelector("text=Waiting for approval");
    await page.waitForTimeout(1000);
    await shoot(encoder, page, "approvals", "waiting");
    const octx = await signInAs(browser, s.base, "olga", olgaUser.password);
    const op = await octx.newPage();
    await op.goto(`${s.base}/#/runs/${run.id}`);
    await op.waitForSelector('button:has-text("Approve")');
    await op.fill('textarea[aria-label="Comment"]', "Checked the release notes. Go ahead.");
    await op.waitForTimeout(400);
    await shoot(encoder, op, "approvals", "approve");
    await op.click('button:has-text("Approve")');
    await waitRun(ctx, s.base, run.id);
    await page.reload();
    await page.waitForSelector("text=Succeeded");
    await page.waitForTimeout(1000);
    await shoot(encoder, page, "approvals", "approved");
    for (const r of acme.received()) console.log(`  ${r.kind}: ${JSON.stringify(r.data).slice(0, 500)}`);
  } finally {
    acme.stop();
    s.stop();
  }
};

guides.history = async ({ browser, encoder, port }) => {
  const s = await startServer("guide-history", port);
  try {
    const ctx = await desktop(browser);
    await signIn(ctx, s.base, s.password);
    const ok = (name, run) => ({ name, tags: ["ops"], steps: [{ name: "Do it", run }] });
    const backup = await api(ctx, s.base, "POST", "/runbooks", ok("Back up the database", "echo Dumped orders; echo Uploaded."));
    const rotate = await api(ctx, s.base, "POST", "/runbooks", ok("Rotate the logs", "echo Rotated 14 log files."));
    const check = await api(ctx, s.base, "POST", "/runbooks", ok("Check the certificates", 'n=$(cat /tmp/guide-checks 2>/dev/null || echo 0); echo $((n + 1)) > /tmp/guide-checks; if [ $((n % 3)) = 1 ]; then echo "shop.acme.example expires in 6 days" >&2; exit 1; fi; echo All certificates are valid for 30 days or more.'));
    const deploy = await api(ctx, s.base, "POST", "/runbooks", ok("Deploy the web app", "sleep 2; echo Deployed."));
    const ids = [];
    for (let i = 0; i < 6; i++) for (const rb of [backup, rotate, check]) ids.push((await api(ctx, s.base, "POST", `/runbooks/${rb.id}/runs`, {})).id);
    for (const id of ids) await waitRun(ctx, s.base, id);
    const slow = await api(ctx, s.base, "POST", `/runbooks/${deploy.id}/runs`, {});
    await api(ctx, s.base, "POST", `/runs/${slow.id}/cancel`, {});
    for (let i = 0; i < 2; i++) await waitRun(ctx, s.base, (await api(ctx, s.base, "POST", `/runbooks/${deploy.id}/runs`, {})).id);
    const page = await ctx.newPage();
    await page.goto(`${s.base}/#/runs`);
    await page.waitForSelector("text=Runs per day");
    await page.waitForTimeout(1000);
    await shoot(encoder, page, "history", "runs");
    await page.selectOption('select[aria-label="Status"]', "failed");
    await page.waitForTimeout(1000);
    await shoot(encoder, page, "history", "failed");
    await page.selectOption('select[aria-label="Status"]', "");
    await page.fill('input[placeholder="Runbook, person, run, error"]', "rotate");
    await page.waitForTimeout(1000);
    const boxes = page.locator('input[aria-label^="Select run"]:not([disabled])');
    await boxes.nth(0).check();
    await boxes.nth(1).check();
    await page.waitForTimeout(400);
    await shoot(encoder, page, "history", "select");
    await page.goto(`${s.base}/#/settings`);
    const card = cardWith(page, "Run history");
    await card.waitFor();
    await card.locator('label:has-text("Remove old runs")').first().click();
    await card.locator('input[aria-label="Remove runs after, in days"]').fill("90");
    await card.locator('input[aria-label="Remove output after, in days"]').fill("30");
    await card.locator('input[aria-label="Always keep the newest runs of each runbook"]').fill("20");
    await page.waitForTimeout(400);
    await shoot(encoder, page, "history", "retention", card);
  } finally {
    s.stop();
  }
};

guides.metrics = async ({ browser, encoder, port }) => {
  const token = "acme-metrics-token-6c1f0b9e2d";
  const s = await startServer("guide-metrics", port, ["--network", NET, "-p", "127.0.0.1:19101:9101", "-e", "OPSKILLS_METRICS__ENABLED=true", "-e", `OPSKILLS_METRICS__TOKEN=${token}`, "-e", "OPSKILLS_METRICS__LISTEN=0.0.0.0:9101"]);
  const prom = "guide-prometheus";
  try {
    docker("rm", "-f", prom);
  } catch {}
  const config = `global:
  scrape_interval: 5s
scrape_configs:
  - job_name: opskills
    authorization:
      credentials_file: /tmp/opskills-token
    static_configs:
      - targets: ["guide-metrics:9101"]
`;
  docker("run", "-d", "--name", prom, "--network", NET, "-p", "127.0.0.1:19090:9090", "-e", `PROM_CONFIG=${config}`, "-e", `PROM_TOKEN=${token}`, "--entrypoint", "sh", "prom/prometheus:v3.5.0", "-c", 'printf "%s" "$PROM_CONFIG" > /tmp/prometheus.yml && printf "%s" "$PROM_TOKEN" > /tmp/opskills-token && exec /bin/prometheus --config.file=/tmp/prometheus.yml --storage.tsdb.path=/tmp/data');
  try {
    const ctx = await desktop(browser);
    await signIn(ctx, s.base, s.password);
    const good = await api(ctx, s.base, "POST", "/runbooks", { name: "Rotate the logs", steps: [{ name: "Rotate", run: "echo Rotated." }] });
    const bad = await api(ctx, s.base, "POST", "/runbooks", { name: "Check the certificates", steps: [{ name: "Check", run: "echo shop.acme.example expires in 6 days >&2; exit 1" }] });
    for (let i = 0; i < 9; i++) await waitRun(ctx, s.base, (await api(ctx, s.base, "POST", `/runbooks/${good.id}/runs`, {})).id);
    for (let i = 0; i < 2; i++) await waitRun(ctx, s.base, (await api(ctx, s.base, "POST", `/runbooks/${bad.id}/runs`, {})).id);
    const text = await (await fetch("http://127.0.0.1:19101/metrics", { headers: { authorization: `Bearer ${token}` } })).text();
    console.log(text.split("\n").filter((l) => /^opskills_(runs_total|runs_active|hosts|build_info)/.test(l)).join("\n"));
    const refused = await fetch("http://127.0.0.1:19101/metrics");
    console.log(`  without the token: ${refused.status}`);
    await sleep(15000);
    const page = await ctx.newPage();
    await page.setViewportSize({ width: 1280, height: 720 });
    const q = encodeURIComponent('sum by (status) (opskills_runs_total)');
    await page.goto(`http://127.0.0.1:19090/query?g0.expr=${q}&g0.tab=table`);
    await page.waitForTimeout(3000);
    await shoot(encoder, page, "metrics", "prometheus");
  } finally {
    try {
      docker("rm", "-f", prom);
    } catch {}
    s.stop();
  }
};

guides["output-storage"] = async ({ browser, encoder, port }) => {
  const s = await startNetworkedServer("guide-storage", port, "https://opskills.acme.example");
  const minio = "guide-minio";
  try {
    docker("rm", "-f", minio);
  } catch {}
  // Acme's MinIO, played by moto, a test server for the S3 API.
  // It would read "minio" from the host name as a bucket name, unless told not to.
  docker("run", "-d", "--name", minio, "--network", NET, "--network-alias", "minio.acme.example", "-p", "127.0.0.1:19000:9000", "-e", "S3_IGNORE_SUBDOMAIN_BUCKETNAME=true", "motoserver/moto:5.2.5", "-p", "9000");
  try {
    for (let i = 0; i < 40; i++) {
      try {
        if ((await fetch("http://127.0.0.1:19000/acme-opskills-output", { method: "PUT" })).ok) break;
      } catch {}
      await sleep(250);
    }
    const ctx = await desktop(browser);
    await signIn(ctx, s.base, s.password);
    await api(ctx, s.base, "POST", "/shared-secrets", { name: "s3/ACCESS_KEY_ID", value: "AKIAACMEOPSKILLS0001", description: "Access key of the opskills-output user" });
    await api(ctx, s.base, "POST", "/shared-secrets", { name: "s3/SECRET_ACCESS_KEY", value: "acme-minio-secret-key-not-real", description: "Secret key of the opskills-output user" });
    const rb = await api(ctx, s.base, "POST", "/runbooks", { name: "Deploy the web app", steps: [{ name: "Deploy", run: "for i in $(seq 1 40); do echo Deploying part $i of 40; done; echo Deployed." }] });
    const before = await api(ctx, s.base, "POST", `/runbooks/${rb.id}/runs`, {});
    await waitRun(ctx, s.base, before.id);
    const page = await ctx.newPage();
    await page.goto(`${s.base}/#/settings`);
    const card = cardWith(page, "Output storage");
    await card.waitFor();
    await card.locator('label:has-text("An S3-compatible bucket")').click();
    await card.locator('input[placeholder="https://s3.us-east-1.amazonaws.com"]').fill("http://minio.acme.example:9000");
    await card.locator('input[placeholder="acme-opskills-output"]').fill("acme-opskills-output");
    const selects = card.locator("select");
    await selects.nth(0).selectOption("shared/s3/ACCESS_KEY_ID");
    await selects.nth(1).selectOption("shared/s3/SECRET_ACCESS_KEY");
    await card.locator('label:has-text("Path-style addresses")').click();
    await card.locator('button:has-text("Test the bucket")').click();
    await page.waitForSelector("text=The bucket works", { timeout: 15000 }).catch(async (e) => {
      throw new Error("the bucket check failed:\n" + (await card.innerText()));
    });
    await page.waitForTimeout(400);
    await shoot(encoder, page, "output-storage", "bucket", card);
    await card.locator('button:has-text("Save")').click();
    await page.waitForSelector("text=Saved.");
    const after = await api(ctx, s.base, "POST", `/runbooks/${rb.id}/runs`, {});
    await waitRun(ctx, s.base, after.id);
    await sleep(9000);
    await page.reload();
    await cardWith(page, "Output storage").waitFor();
    await page.waitForTimeout(800);
    await shoot(encoder, page, "output-storage", "stored", cardWith(page, "Output storage").locator("h3").locator("xpath=.."));
    const list = await (await fetch("http://127.0.0.1:19000/acme-opskills-output?list-type=2")).text();
    console.log("  objects:", [...list.matchAll(/<Key>([^<]+)<\/Key>/g)].map((m) => m[1]).join(" "));
    await page.goto(`${s.base}/#/runs/${after.id}`);
    await page.waitForSelector("text=Deployed.");
    await page.waitForTimeout(800);
    await shoot(encoder, page, "output-storage", "run");
  } finally {
    try {
      docker("rm", "-f", minio);
    } catch {}
    s.stop();
  }
};

/** The Hosts page's "Add an inventory source" dialog, opened. */
async function openAddSource(page, base) {
  await page.goto(`${base}/#/hosts`);
  const card = cardWith(page, "Inventory sources");
  await card.waitFor();
  await card.locator('button:has-text("Add source")').click();
  const dialog = page.locator('[role="dialog"]');
  await dialog.waitFor();
  return dialog;
}

guides.inventory = async ({ browser, encoder, port }) => {
  const s = await startNetworkedServer("guide-inventory", port, "https://opskills.acme.example");
  let stopFleet = () => {};
  try {
    const ctx = await desktop(browser);
    await signIn(ctx, s.base, s.password);
    stopFleet = await fleet(ctx, s, "guide-inventory", [["web-1", "web"]]);
    const page = await ctx.newPage();
    const dialog = await openAddSource(page, s.base);
    await dialog.locator('[role="radio"]:has-text("List")').click();
    await dialog.locator("#src-name").fill("Acme machines");
    const hosts = {
      hosts: [
        { name: "web-1", attributes: { env: "prod", region: "eu-west-1", team: "shop" } },
        { name: "web-2", hostname: "web-2.acme.example", tags: ["web"], attributes: { env: "prod", region: "eu-west-1", team: "shop" } },
        { name: "db-1", hostname: "db-1.acme.example", tags: ["db"], attributes: { env: "prod", region: "eu-central-1", team: "data" } },
        { name: "build-1", hostname: "build-1.acme.example", attributes: { env: "ci", region: "eu-west-1", team: "platform" } },
      ],
    };
    const text = '{"hosts": [\n' + hosts.hosts.map((h) => "  " + JSON.stringify(h).replace(/":/g, '": ').replace(/,"/g, ', "')).join(",\n") + "\n]}";
    await dialog.locator("#src-hosts").fill(text);
    await page.waitForTimeout(400);
    await shoot(encoder, page, "inventory", "add-source", dialog);
    await dialog.locator('button[type="submit"]').click();
    await dialog.waitFor({ state: "hidden" });
    await api(ctx, s.base, "PUT", "/workspaces/default/tag-rules", {
      rules: [
        { filter: "env:prod region:eu-*", tags: ["prod-eu"] },
        { filter: "team:shop", tags: ["shop"] },
      ],
    });
    await page.reload();
    await page.waitForSelector("text=build-1");
    await page.waitForTimeout(800);
    await shoot(encoder, page, "inventory", "tag-rules", cardWith(page, "Tag rules"));
    await shoot(encoder, page, "inventory", "hosts", cardWith(page, "All hosts"));
    const rb = await api(ctx, s.base, "POST", "/runbooks", {
      name: "Show where each host runs",
      description: "Prints each production host's region and team, from its attributes.",
      targets: { filter: "env:prod" },
      rollout: { mode: "parallel" },
      steps: [{ name: "Where am I", run: "echo {{ host.name }} runs in {{ host.attr.region }} for team {{ host.attr.team }}" }],
    });
    const run = await api(ctx, s.base, "POST", `/runbooks/${rb.id}/runs`, {});
    await waitRun(ctx, s.base, run.id);
    await page.goto(`${s.base}/#/runs/${run.id}`);
    await page.waitForSelector("text=Succeeded");
    await page.waitForTimeout(800);
    await shoot(encoder, page, "inventory", "run");
  } finally {
    stopFleet();
    s.stop();
  }
};

/** A machine without the agent: an SSH server that takes `publicKey` for the user deploy, who may sudo. */
function startSshHost(name, publicKey) {
  const container = `guide-ssh-${name}`;
  try {
    docker("rm", "-f", container);
  } catch {}
  const script = [
    "apk add --no-cache openssh-server sudo >/dev/null 2>&1",
    "ssh-keygen -A >/dev/null",
    "adduser -D deploy",
    'echo "deploy:$(head -c 18 /dev/urandom | base64)" | chpasswd 2>/dev/null',
    "mkdir -p /home/deploy/.ssh",
    'printf "%s\\n" "$PUBLIC_KEY" > /home/deploy/.ssh/authorized_keys',
    "chown -R deploy:deploy /home/deploy/.ssh && chmod 700 /home/deploy/.ssh && chmod 600 /home/deploy/.ssh/authorized_keys",
    "echo 'deploy ALL=(ALL) NOPASSWD: ALL' > /etc/sudoers.d/deploy",
    "exec /usr/sbin/sshd -D -e",
  ].join(" && ");
  docker("run", "-d", "--name", container, "--network", NET, "--network-alias", `${name}.acme.example`, "--hostname", name, "-e", `PUBLIC_KEY=${publicKey}`, "alpine:3.20", "sh", "-c", script);
  return () => docker("rm", "-f", container);
}

guides["ssh-hosts"] = async ({ browser, encoder, port }) => {
  const { mkdtempSync, readFileSync, rmSync } = await import("node:fs");
  const { tmpdir } = await import("node:os");
  const dir = mkdtempSync(join(tmpdir(), "opskills-guide-"));
  execFileSync("ssh-keygen", ["-q", "-t", "ed25519", "-N", "", "-C", "opskills@acme.example", "-f", join(dir, "key")]);
  const privateKey = readFileSync(join(dir, "key"), "utf8");
  const publicKey = readFileSync(join(dir, "key.pub"), "utf8").trim();
  rmSync(dir, { recursive: true });
  const s = await startNetworkedServer("guide-ssh", port, "https://opskills.acme.example");
  const stops = [];
  try {
    for (const name of ["app-1", "app-2"]) stops.push(startSshHost(name, publicKey));
    const ctx = await desktop(browser);
    await signIn(ctx, s.base, s.password);
    await api(ctx, s.base, "POST", "/secrets", { name: "ssh/DEPLOY_KEY", value: privateKey, description: "Private key of the deploy user on the app servers" });
    const page = await ctx.newPage();
    const dialog = await openAddSource(page, s.base);
    await dialog.locator('[role="radio"]:has-text("List")').click();
    await dialog.locator("#src-name").fill("App servers");
    await dialog.locator("#src-hosts").fill(
      '{"hosts": [\n  {"name": "app-1", "hostname": "app-1.acme.example", "tags": ["app"]},\n  {"name": "app-2", "hostname": "app-2.acme.example", "tags": ["app"]}\n]}',
    );
    await dialog.locator('label:has-text("Reach its hosts over SSH") input').check();
    await dialog.locator("#ssh-user").fill("deploy");
    await dialog.locator("#ssh-secret").fill("ssh/DEPLOY_KEY");
    await page.waitForTimeout(400);
    await shoot(encoder, page, "ssh-hosts", "source", dialog);
    await dialog.locator('button[type="submit"]').click();
    await dialog.waitFor({ state: "hidden" });
    await page.waitForSelector("text=app-2");
    const list = await api(ctx, s.base, "GET", "/hosts");
    // Wait until the SSH servers answer, then pin their keys with a first connection.
    for (const h of list.filter((x) => x.name.startsWith("app-"))) {
      let ok = false;
      for (let i = 0; i < 60 && !ok; i++) {
        const r = await ctx.request.post(`${s.base}/api/v1/hosts/${h.id}/ssh/test`, { headers: H, data: {} });
        ok = r.ok() && (await r.json()).ok;
        if (!ok) await sleep(1000);
      }
      if (!ok) throw new Error(`${h.name} doesn't answer over SSH`);
    }
    await page.reload();
    await page.waitForSelector("text=app-2");
    await page.waitForTimeout(800);
    await shoot(encoder, page, "ssh-hosts", "hosts", cardWith(page, "All hosts"));
    await page.locator('button[aria-label="SSH for app-1"]').click();
    const sshDialog = page.locator('[role="dialog"]');
    await sshDialog.locator('button:has-text("Test connection")').click();
    await page.waitForTimeout(4000);
    await shoot(encoder, page, "ssh-hosts", "test", sshDialog);
    await sshDialog.locator('button:has-text("Check host keys")').click();
    await page.waitForTimeout(3000);
    await shoot(encoder, page, "ssh-hosts", "keys", sshDialog);
    const rb = await api(ctx, s.base, "POST", "/runbooks", {
      name: "Check the OS version",
      description: "Shows which OS release the app servers run.",
      targets: { tags: ["app"] },
      rollout: { mode: "parallel" },
      steps: [{ name: "OS release", run: '. /etc/os-release; echo "$(hostname) runs $PRETTY_NAME, as $(whoami)"' }],
    });
    const run = await api(ctx, s.base, "POST", `/runbooks/${rb.id}/runs`, {});
    await waitRun(ctx, s.base, run.id);
    await page.goto(`${s.base}/#/runs/${run.id}`);
    await page.waitForSelector("text=Succeeded");
    await page.waitForTimeout(800);
    await shoot(encoder, page, "ssh-hosts", "run");
  } finally {
    for (const stop of stops) stop();
    s.stop();
  }
};

guides.ec2 = async ({ browser, encoder, port }) => {
  const s = await startNetworkedServer("guide-ec2", port, "https://opskills.acme.example");
  const aws = "guide-aws";
  try {
    docker("rm", "-f", aws);
  } catch {}
  // Acme's AWS account, played by moto, a test server for the AWS APIs.
  docker("run", "-d", "--name", aws, "--network", NET, "-p", "127.0.0.1:19002:5000", "motoserver/moto:5.2.5");
  const ec2 = async (params) => {
    const r = await fetch("http://127.0.0.1:19002/", {
      method: "POST",
      headers: { "content-type": "application/x-www-form-urlencoded", authorization: "AWS4-HMAC-SHA256 Credential=AKIAACMEGUIDE00001/20261129/eu-west-1/ec2/aws4_request, SignedHeaders=host, Signature=0" },
      body: new URLSearchParams({ Version: "2016-11-15", ...params }),
    });
    if (!r.ok) throw new Error(`EC2 ${params.Action}: ${r.status} ${(await r.text()).slice(0, 300)}`);
    return r.text();
  };
  try {
    for (let i = 0; i < 40; i++) {
      try {
        await ec2({ Action: "DescribeRegions" });
        break;
      } catch {
        await sleep(250);
      }
    }
    for (const [name, role, env, type] of [["shop-web-1", "web", "prod", "t3.small"], ["shop-web-2", "web", "prod", "t3.small"], ["shop-db-1", "db", "prod", "m6i.large"], ["shop-ci-1", "ci", "dev", "t3.medium"]]) {
      await ec2({
        Action: "RunInstances", ImageId: "ami-0a1b2c3d4e5f67890", MinCount: "1", MaxCount: "1", InstanceType: type,
        "TagSpecification.1.ResourceType": "instance",
        "TagSpecification.1.Tag.1.Key": "Name", "TagSpecification.1.Tag.1.Value": name,
        "TagSpecification.1.Tag.2.Key": "Role", "TagSpecification.1.Tag.2.Value": role,
        "TagSpecification.1.Tag.3.Key": "Environment", "TagSpecification.1.Tag.3.Value": env,
      });
    }
    const ctx = await desktop(browser);
    await signIn(ctx, s.base, s.password);
    await api(ctx, s.base, "POST", "/secrets", { name: "aws/ACCESS_KEY_ID", value: "AKIAACMEGUIDE00001", description: "Read-only key for listing EC2 instances" });
    await api(ctx, s.base, "POST", "/secrets", { name: "aws/SECRET_ACCESS_KEY", value: "acme-guide-secret-key-not-real", description: "Its secret" });
    const page = await ctx.newPage();
    await page.goto(`${s.base}/#/settings`);
    const plugins = cardWith(page, "Plugins");
    await plugins.waitFor();
    await plugins.locator('button:has-text("Install")').first().waitFor({ timeout: 30000 });
    await page.waitForTimeout(500);
    await shoot(encoder, page, "ec2", "plugins", plugins);
    await plugins.locator('button:has-text("Install")').first().click();
    await plugins.locator("text=Official").first().waitFor({ timeout: 90000 });
    await page.waitForTimeout(800);
    await shoot(encoder, page, "ec2", "installed", plugins);
    const dialog = await openAddSource(page, s.base);
    await dialog.locator('[role="radio"]:has-text("Plugin")').click();
    await dialog.locator("#src-plugin").selectOption("ec2");
    await dialog.locator("#src-name").fill("AWS production");
    await dialog.locator("#plugin-REGIONS").fill("eu-west-1");
    await dialog.locator("#plugin-FILTERS").fill("tag:Environment=prod");
    await dialog.locator("#plugin-TAG_KEYS").fill("Role");
    for (const key of ["ACCESS_KEY_ID", "SECRET_ACCESS_KEY"]) {
      const field = dialog.locator(`#plugin-${key}`);
      if ((await field.evaluate((el) => el.tagName)) === "SELECT") await field.selectOption(`aws/${key}`);
      else await field.fill(`aws/${key}`);
    }
    await page.waitForTimeout(400);
    await shoot(encoder, page, "ec2", "source", dialog, { maxHeight: 1130 });
    // The guide's AWS is on the guides' network; a real setup leaves the endpoint empty.
    await dialog.locator("#plugin-ENDPOINT").fill(`http://${aws}:5000`);
    await dialog.locator('button[type="submit"]').click();
    await dialog.waitFor({ state: "hidden", timeout: 60000 });
    await page.waitForSelector("text=shop-web-1");
    await page.waitForTimeout(800);
    await shoot(encoder, page, "ec2", "hosts", cardWith(page, "All hosts"));
    const list = await api(ctx, s.base, "GET", "/hosts");
    console.log("  " + JSON.stringify(list.find((h) => h.name.includes("shop-web-1") || (h.attributes ?? {}).name === "shop-web-1") ?? list[1]).slice(0, 900));
  } finally {
    try {
      docker("rm", "-f", aws);
    } catch {}
    s.stop();
  }
};

guides["run-control"] = async ({ browser, encoder, port }) => {
  const s = await startServer("guide-run-control", port);
  try {
    const ctx = await desktop(browser);
    await signIn(ctx, s.base, s.password);
    // A sync that runs every minute and, this time, takes longer than that.
    const def = {
      name: "Sync the product catalog",
      description: "Copies the product catalog to the search index. Runs every minute; a big change can take longer.",
      tags: ["sync"],
      steps: [
        { name: "Export the catalog", run: "echo Exporting 48,210 products; sleep 75; echo Exported." },
        { name: "Load the search index", run: "echo Loading the index; sleep 1; echo Done." },
      ],
    };
    const rb = await api(ctx, s.base, "POST", "/runbooks", def);
    const page = await ctx.newPage();
    await page.goto(`${s.base}/#/runbooks/${rb.id}/edit`);
    const runs = page.locator('div.p-6:has(> p:text-is("Runs"))');
    await runs.waitFor();
    await runs.locator('label:has-text("One run at a time") input').check();
    await page.waitForTimeout(300);
    await shoot(encoder, page, "run-control", "one-at-a-time", runs);
    await api(ctx, s.base, "PUT", `/runbooks/${rb.id}`, { ...def, one_at_a_time: true, schedules: [{ name: "every minute", cron: "* * * * *", timezone: "Europe/Berlin" }] });
    // The schedule starts a run at the next minute; it is still going at the one after.
    let first;
    for (let i = 0; i < 150 && !first; i++) {
      const list = await api(ctx, s.base, "GET", `/runs?runbook_id=${rb.id}`);
      first = (list.runs ?? list)[0];
      if (!first) await sleep(500);
    }
    if (!first) throw new Error("the schedule didn't start a run");
    await page.goto(`${s.base}/#/runbooks/${rb.id}`);
    await page.waitForSelector('button:has-text("Run now")');
    await page.click('button:has-text("Run now")');
    await page.waitForSelector("text=still going");
    await page.waitForTimeout(500);
    await shoot(encoder, page, "run-control", "refused");
    await page.waitForSelector("text=Last time it couldn't start", { timeout: 90000 });
    await shoot(encoder, page, "run-control", "schedule-skipped", cardWith(page, "Schedules"));
    // Off.
    await api(ctx, s.base, "POST", `/runs/${first.id}/cancel`, {});
    await waitRun(ctx, s.base, first.id);
    await api(ctx, s.base, "PUT", `/runbooks/${rb.id}`, { ...def, one_at_a_time: true, enabled: false, schedules: [{ name: "every minute", cron: "* * * * *", timezone: "Europe/Berlin" }] });
    await page.reload();
    await page.waitForSelector("text=This runbook is off");
    await page.waitForTimeout(800);
    await shoot(encoder, page, "run-control", "off");
    // Duplicate.
    await page.click('button:has-text("Duplicate")');
    await page.waitForFunction(() => [...document.querySelectorAll("input")].some((i) => i.value.startsWith("Copy of")));
    await page.waitForTimeout(600);
    await shoot(encoder, page, "run-control", "duplicate");
  } finally {
    s.stop();
  }
};

// Single sign-on, per provider: the Sign-in settings as each provider needs them. The
// values follow each provider's issuer format; the Keycloak guide also signs in for real.
const SSO_SETTINGS = {
  okta: { label: "Okta", issuer: "https://example.okta.com", client_id: "0oa1b2c3d4EXAMPLE5d7", trust_unverified_email: false },
  entra: { label: "Microsoft", issuer: "https://login.microsoftonline.com/00000000-1111-2222-3333-444444444444/v2.0", client_id: "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee", trust_unverified_email: true },
  google: { label: "Google", issuer: "https://accounts.google.com", client_id: "123456789012-abc123def456ghi789.apps.googleusercontent.com", trust_unverified_email: false },
};

async function ssoSettingsShot({ browser, encoder, port }, provider) {
  const s = await startServer(`guide-sso-${provider}`, port, ["-e", "OPSKILLS_SERVER__PUBLIC_URL=https://opskills.acme.example"]);
  try {
    const ctx = await desktop(browser);
    await signIn(ctx, s.base, s.password);
    await api(ctx, s.base, "POST", "/shared-secrets", { name: "oidc/CLIENT_SECRET", value: "not-a-real-client-secret", description: "Client secret of the OpSkills app at the identity provider" });
    await api(ctx, s.base, "PUT", "/settings/sign-in", { oidc: { enabled: true, client_secret: "shared/oidc/CLIENT_SECRET", link_by_email: true, create_accounts: true, allowed_domains: ["acme.example"], ...SSO_SETTINGS[provider] }, passwords_for_server_admins_only: false });
    const page = await ctx.newPage();
    await page.goto(`${s.base}/#/settings`);
    const card = cardWith(page, "Sign-in");
    await card.waitFor();
    await page.waitForTimeout(800);
    await shoot(encoder, page, `sso-${provider}`, "settings", card);
    const visitor = await desktop(browser);
    const v = await visitor.newPage();
    await v.goto(`${s.base}/`);
    await v.waitForSelector(`text=Sign in with ${SSO_SETTINGS[provider].label}`);
    await v.waitForTimeout(500);
    await shoot(encoder, v, `sso-${provider}`, "sign-in-page", v.locator("form").locator("xpath=.."));
  } finally {
    s.stop();
  }
}
guides["sso-okta"] = (tools) => ssoSettingsShot(tools, "okta");
guides["sso-entra"] = (tools) => ssoSettingsShot(tools, "entra");
guides["sso-google"] = (tools) => ssoSettingsShot(tools, "google");

guides["sso-keycloak"] = async ({ browser, encoder, port }) => {
  // A real Keycloak, inside the server's container so both reach it on the loopback
  // address (the server takes an http issuer only there).
  const name = "guide-sso-keycloak";
  const kcPort = 8180;
  const kcBase = `http://127.0.0.1:${kcPort}`;
  const s = await startServer(name, port, ["-p", `127.0.0.1:${kcPort}:${kcPort}`, "-e", `OPSKILLS_SERVER__PUBLIC_URL=http://127.0.0.1:${port}`]);
  try {
    docker("rm", "-f", "guide-keycloak");
  } catch {}
  docker("run", "-d", "--name", "guide-keycloak", "--network", `container:${name}`, "-e", "KC_BOOTSTRAP_ADMIN_USERNAME=admin", "-e", "KC_BOOTSTRAP_ADMIN_PASSWORD=guide-keycloak-admin", "quay.io/keycloak/keycloak:26.4", "start-dev", `--http-port=${kcPort}`);
  try {
    for (let i = 0; i < 240; i++) {
      try {
        if ((await fetch(`${kcBase}/realms/master/.well-known/openid-configuration`)).ok) break;
      } catch {}
      await sleep(1000);
    }
    const token = (await (await fetch(`${kcBase}/realms/master/protocol/openid-connect/token`, { method: "POST", headers: { "content-type": "application/x-www-form-urlencoded" }, body: new URLSearchParams({ grant_type: "password", client_id: "admin-cli", username: "admin", password: "guide-keycloak-admin" }) })).json()).access_token;
    const kc = async (path, body) => {
      const r = await fetch(`${kcBase}/admin${path}`, { method: "POST", headers: { authorization: `Bearer ${token}`, "content-type": "application/json" }, body: JSON.stringify(body) });
      if (!r.ok) throw new Error(`Keycloak ${path}: ${r.status} ${await r.text()}`);
    };
    // What the guide does by hand in the admin console.
    await kc("/realms", { realm: "acme", enabled: true });
    await kc("/realms/acme/clients", { clientId: "opskills", name: "OpSkills", protocol: "openid-connect", publicClient: false, standardFlowEnabled: true, directAccessGrantsEnabled: false, redirectUris: [`${s.base}/api/v1/auth/oidc/callback`], secret: "guide-keycloak-client-secret" });
    await kc("/realms/acme/users", { username: "maria", email: "maria@acme.example", emailVerified: true, enabled: true, firstName: "Maria", lastName: "Acme", credentials: [{ type: "password", value: "maria-keycloak-pass-1", temporary: false }] });

    const ctx = await desktop(browser);
    await signIn(ctx, s.base, s.password);
    await api(ctx, s.base, "POST", "/shared-secrets", { name: "oidc/CLIENT_SECRET", value: "guide-keycloak-client-secret", description: "Client secret of the opskills client in Keycloak" });
    await api(ctx, s.base, "POST", "/runbooks", RESTART);
    await api(ctx, s.base, "POST", "/users", { name: "maria", email: "maria@acme.example", admin: false, workspaces: { default: "operator" } });
    const oidc = { enabled: true, label: "Keycloak", issuer: "https://keycloak.acme.example/realms/acme", client_id: "opskills", client_secret: "shared/oidc/CLIENT_SECRET", link_by_email: true, create_accounts: false, allowed_domains: [], trust_unverified_email: false };
    await api(ctx, s.base, "PUT", "/settings/sign-in", { oidc, passwords_for_server_admins_only: false });
    const page = await ctx.newPage();
    await page.goto(`${s.base}/#/settings`);
    const card = cardWith(page, "Sign-in");
    await card.waitFor();
    await page.waitForTimeout(800);
    await asPublic(page, s.base, "https://opskills.acme.example");
    await shoot(encoder, page, "sso-keycloak", "settings", card);
    // Now the real realm, and a sign-in through it.
    await api(ctx, s.base, "PUT", "/settings/sign-in", { oidc: { ...oidc, issuer: `${kcBase}/realms/acme` }, passwords_for_server_admins_only: false });
    const visitor = await desktop(browser);
    const v = await visitor.newPage();
    await v.goto(`${s.base}/`);
    await v.waitForSelector("text=Sign in with Keycloak");
    await v.waitForTimeout(500);
    await shoot(encoder, v, "sso-keycloak", "sign-in-page", v.locator("form").locator("xpath=.."));
    await v.click("text=Sign in with Keycloak");
    await v.waitForSelector("#username", { timeout: 30000 });
    await v.fill("#username", "maria");
    await v.fill("#password", "maria-keycloak-pass-1");
    await v.click("#kc-login");
    await v.waitForURL(`${s.base}/**`, { timeout: 30000 });
    await v.waitForSelector("text=Hello, maria");
    await page.reload();
    await shoot(encoder, page, "sso-keycloak", "linked", cardWith(page, "Users"));
  } finally {
    try {
      docker("rm", "-f", "guide-keycloak");
    } catch {}
    s.stop();
  }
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
