import { once } from "node:events";
import { existsSync } from "node:fs";
import { mkdtemp, open, realpath, writeFile } from "node:fs/promises";
import { createServer, request } from "node:http";
import os from "node:os";
import path from "node:path";
import { chromium } from "playwright-core";
import { allowPublicTunnels, publicHostname, resolvePublicAddress } from "./browser-network.mjs";

const LIMITS = Object.freeze({ steps: 20, input: 64 * 1024, action: 4_000, request: 5_000, requests: 250 });
const LOOPBACK = "127.0.0.1";
const METHODS = new Set(["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"]);
const CONNECTION_HEADERS = [
  "connection", "keep-alive", "proxy-authenticate", "proxy-authorization", "proxy-connection",
  "te", "trailer", "transfer-encoding", "upgrade",
];
const ROLES = new Set([
  "article", "button", "checkbox", "combobox", "dialog", "form", "heading", "link", "list",
  "listitem", "main", "menu", "menuitem", "navigation", "option", "radio", "region",
  "searchbox", "status", "switch", "tab", "table", "textbox",
]);
const LOCATOR_FIELDS = ["selector", "role", "name"];
const STEP_FIELDS = new Map([
  ["navigate", ["path"]],
  ["snapshot", LOCATOR_FIELDS],
  ["dom", LOCATOR_FIELDS],
  ["click", LOCATOR_FIELDS],
  ["fill", [...LOCATOR_FIELDS, "value"]],
  ["expect_text", [...LOCATOR_FIELDS, "text"]],
  ["screenshot", []],
]);

class InvalidScenario extends Error {
  constructor(reason, index, type) {
    super(reason);
    this.details = { reason, index, type };
  }
}

function fields(value, keys) {
  return value !== null && typeof value === "object" && !Array.isArray(value) &&
    Object.keys(value).every((key) => keys.includes(key));
}

function bounded(value, max, empty = false) {
  return typeof value === "string" && value.length <= max && (empty || value.length > 0) && !value.includes("\0");
}

function sameOrigin(input, origin, base = origin) {
  try {
    const url = new URL(input, base);
    return url.origin === origin && /^https?:$/.test(url.protocol) && !url.username && !url.password ? url : null;
  } catch {
    return null;
  }
}

function validate(data) {
  if (!fields(data, ["origin", "steps"])) throw new InvalidScenario("unexpected_scenario_fields");
  if (!bounded(data.origin, 255)) throw new InvalidScenario("invalid_origin");
  const match = /^http:\/\/(127\.0\.0\.1|localhost):([1-9]\d{0,4})$/.exec(data.origin);
  const port = Number(match?.[2]);
  const hostname = publicHostname(data.origin);
  if (!hostname && (!match || port > 65_535)) throw new InvalidScenario("invalid_origin");
  if (!Array.isArray(data.steps) || !data.steps.length || data.steps.length > LIMITS.steps) {
    throw new InvalidScenario("steps_count");
  }
  const origin = new URL(data.origin).origin;
  if (data.steps[0]?.type !== "navigate") throw new InvalidScenario("navigate_first", 0);
  for (const [index, step] of data.steps.entries()) {
    const type = step?.type;
    const allowed = STEP_FIELDS.get(type);
    if (!allowed) throw new InvalidScenario("unknown_step_type", index);
    if (!fields(step, ["type", ...allowed])) throw new InvalidScenario("unexpected_step_fields", index, type);
    if (type === "navigate") {
      if (!bounded(step.path, 2_000) || !step.path.startsWith("/") || step.path.startsWith("//") ||
          /[\u0000-\u0020\\]/.test(step.path) || !sameOrigin(step.path, origin)) {
        throw new InvalidScenario("same_origin_path_required", index, type);
      }
      continue;
    }
    if (type === "screenshot") continue;
    const hasLocator = step.selector === undefined
      ? ROLES.has(step.role) && (step.name === undefined || bounded(step.name, 250))
      : bounded(step.selector, 250) && step.role === undefined && step.name === undefined;
    const optionalLocator = (type === "dom" || type === "snapshot") &&
      LOCATOR_FIELDS.every((field) => step[field] === undefined);
    if (!hasLocator && !optionalLocator) throw new InvalidScenario("locator_required", index, type);
    if (type === "fill" && !bounded(step.value, 2_000, true)) {
      throw new InvalidScenario("string_value_required", index, type);
    }
    if (type === "expect_text" && !bounded(step.text, 500)) {
      throw new InvalidScenario("nonempty_string_text_required", index, type);
    }
  }
  return { origin, port, hostname, steps: data.steps };
}

async function readScenario(file) {
  const handle = await open(file, "r");
  try {
    const metadata = await handle.stat();
    if (!metadata.isFile() || metadata.size === 0 || metadata.size > LIMITS.input) throw new Error();
    const bytes = Buffer.alloc(metadata.size + 1);
    const { bytesRead } = await handle.read(bytes, 0, bytes.length, 0);
    if (bytesRead !== metadata.size) throw new Error();
    return validate(JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(bytes.subarray(0, bytesRead))));
  } finally {
    await handle.close();
  }
}

function forwardedHeaders(headers) {
  const denied = new Set(CONNECTION_HEADERS);
  String(headers.connection ?? "").toLowerCase().split(",").forEach((name) => denied.add(name.trim()));
  return Object.fromEntries(Object.entries(headers).filter(([name]) => !denied.has(name)));
}

function readableTree(nodes) {
  const lines = [];
  let length = 0;
  const valueRoles = new Set(["textbox", "searchbox", "combobox", "slider", "spinbutton"]);
  function walk(items, depth) {
    for (const node of items) {
      const name = node.name ? " " + JSON.stringify(node.name.slice(0, 250)) : "";
      const value = valueRoles.has(node.role);
      const text = !value && node.text ? ": " + JSON.stringify(node.text.slice(0, 250)) : "";
      const line = "  ".repeat(depth) + node.role + name + text;
      length += line.length + 1;
      if (length > 6_000) return;
      lines.push(line);
      if (!value && Array.isArray(node.children)) walk(node.children, depth + 1);
      if (length > 6_000) return;
    }
  }
  walk(nodes, 0);
  return { tree: lines.join("\n"), truncated: length > 6_000 };
}

async function proxyFor({ origin, port, hostname }, blocked) {
  const address = hostname ? await resolvePublicAddress(hostname) : null;
  let total = 0;
  const server = createServer({ headersTimeout: LIMITS.request, requestTimeout: LIMITS.request }, (incoming, outgoing) => {
    const target = !hostname && /^http:\/\//.test(incoming.url ?? "") ? sameOrigin(incoming.url, origin) : null;
    if (!target || ++total > LIMITS.requests || !METHODS.has(incoming.method)) {
      blocked.http += 1;
      incoming.resume();
      outgoing.writeHead(451).end();
      return;
    }
    const headers = { ...forwardedHeaders(incoming.headers), host: target.host };
    const upstream = request({
      hostname: LOOPBACK, port, path: target.pathname + target.search,
      method: incoming.method, headers, agent: false, timeout: LIMITS.request,
    }, (response) => {
      const redirects = response.statusCode >= 300 && response.statusCode < 400 && response.statusCode !== 304;
      if (redirects && (!response.headers.location || !sameOrigin(response.headers.location, origin, target))) {
        blocked.redirects += 1;
        response.destroy();
        outgoing.writeHead(451).end();
        return;
      }
      response.once("error", () => outgoing.destroy());
      outgoing.writeHead(response.statusCode, forwardedHeaders(response.headers));
      response.pipe(outgoing);
    });
    upstream.once("timeout", () => upstream.destroy(new Error("upstream timeout")));
    upstream.once("error", () => {
      if (outgoing.headersSent) outgoing.destroy();
      else outgoing.writeHead(502).end();
    });
    outgoing.once("close", () => upstream.destroy());
    incoming.once("error", () => upstream.destroy());
    incoming.pipe(upstream);
  });
  const closeSocket = (_request, socket) => socket.destroy();
  let closeTunnels;
  if (hostname) {
    closeTunnels = allowPublicTunnels(server, { hostname, address, blocked, limit: LIMITS.requests, timeout: LIMITS.request });
  } else {
    server.on("connect", closeSocket);
  }
  server.on("upgrade", closeSocket);
  server.on("clientError", (_error, socket) => socket.destroy());
  server.listen(0, LOOPBACK);
  await once(server, "listening");
  return {
    url: "http://" + LOOPBACK + ":" + server.address().port,
    async close() {
      closeTunnels?.();
      server.closeAllConnections();
      await new Promise((resolve) => server.close(resolve));
    },
  };
}

async function runStep(page, origin, step, index, report, output) {
  const allowedPage = () => {
    const url = sameOrigin(page.url(), origin);
    if (!url) throw new Error();
    return url.pathname;
  };
  if (step.type === "navigate") {
    const response = await page.goto(new URL(step.path, origin).href, { waitUntil: "domcontentloaded" });
    if (!response || response.status() >= 400) throw new Error();
    return { path: allowedPage(), status: response.status() };
  }
  allowedPage();
  const locator = step.role
    ? page.getByRole(step.role, { name: step.name, exact: true })
    : page.locator("css=" + (step.selector ?? "body"));
  switch (step.type) {
    case "dom": {
      const text = (await locator.innerText()).trim();
      return { path: allowedPage(), text: text.slice(0, 1_600), truncated: text.length > 1_600 };
    }
    case "snapshot": {
      const nodes = await locator.ariaSnapshotJSON({ depth: 10 });
      return { path: allowedPage(), ...readableTree(nodes) };
    }
    case "click":
    case "fill": {
      const element = await locator.elementHandle();
      try {
        const restricted = await element.evaluate((node) =>
          node.matches('input[type="password"], input[type="file"], [autocomplete="one-time-code"]'));
        if (restricted) throw new Error();
        if (step.type === "click") await element.click();
        else await element.fill(step.value);
      } finally {
        await element.dispose();
      }
      break;
    }
    case "expect_text":
      await locator.filter({ hasText: step.text }).waitFor({ state: "visible" });
      break;
    case "screenshot": {
      const bytes = await page.screenshot({ animations: "disabled", type: "png" });
      const currentPath = allowedPage();
      report.artifactDir ??= await mkdtemp(path.join(output, "Giga-Browser-"));
      const file = path.join(report.artifactDir, "step-" + (index + 1) + ".png");
      await writeFile(file, bytes, { flag: "wx" });
      return { path: currentPath, file };
    }
  }
  return { path: allowedPage() };
}

async function main(args) {
  const steps = [];
  if (args.length !== 1 && (args.length !== 3 || args[1] !== "--output")) {
    return { ok: false, error: "usage", steps };
  }
  let scenario;
  let output;
  try {
    scenario = await readScenario(args[0]);
    output = await realpath(args[2] ?? os.tmpdir());
  } catch (error) {
    return {
      ok: false,
      error: "invalid_spec",
      steps,
      validation: error instanceof InvalidScenario ? error.details : { reason: "unreadable_scenario" },
    };
  }
  const blocked = { http: 0, redirects: 0, websockets: 0 };
  const report = { ok: false, origin: scenario.origin, steps, blocked };
  let localProxy;
  let browser;
  try {
    localProxy = await proxyFor(scenario, blocked);
    browser = await chromium.launch({
      headless: true,
      chromiumSandbox: true,
      ...(process.platform === "win32" && !existsSync(chromium.executablePath()) ? { channel: "msedge" } : {}),
      timeout: 12_000,
      proxy: { server: localProxy.url, bypass: "<-loopback>" },
      args: [
        "--disable-quic",
        "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
        "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE localhost, EXCLUDE 127.0.0.1",
      ],
    });
    const context = await browser.newContext({
      acceptDownloads: false, serviceWorkers: "block", viewport: { width: 1280, height: 800 },
      permissions: [],
    });
    context.setDefaultTimeout(LIMITS.action);
    context.setDefaultNavigationTimeout(LIMITS.action);
    await context.route("**/*", (route) => {
      if (sameOrigin(route.request().url(), scenario.origin)) return route.continue();
      blocked.http += 1;
      return route.abort("blockedbyclient");
    });
    await context.routeWebSocket("**/*", (socket) => {
      blocked.websockets += 1;
      return socket.close({ code: 1008, reason: "Blocked by scope" });
    });
    const page = await context.newPage();
    context.on("page", (extra) => { void extra.close().catch(() => {}); });
    page.on("dialog", (dialog) => { void dialog.dismiss().catch(() => {}); });
    page.on("download", (download) => { void download.cancel().catch(() => {}); });
    for (const [index, step] of scenario.steps.entries()) {
      try {
        const observation = await runStep(page, scenario.origin, step, index, report, output);
        steps.push({ index, type: step.type, ok: true, ...observation });
      } catch {
        steps.push({ index, type: step.type, ok: false });
        report.error = "step_failed";
        return report;
      }
    }
    report.ok = true;
    return report;
  } catch {
    report.error = "browser_failed";
    return report;
  } finally {
    await browser?.close().catch(() => {});
    await localProxy?.close();
  }
}

const result = await main(process.argv.slice(2));
console.log(JSON.stringify(result));
if (!result.ok) process.exitCode = 1;
