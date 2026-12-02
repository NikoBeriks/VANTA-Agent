import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { once } from "node:events";
import { mkdtemp, readFile, realpath, rm, writeFile } from "node:fs/promises";
import { createServer } from "node:http";
import os from "node:os";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { publicHostname, resolvePublicAddress } from "./browser-network.mjs";

const execute = promisify(execFile);
const tool = fileURLToPath(new URL("./browser-test.mjs", import.meta.url));

async function listen(t, handle) {
  const server = createServer(handle);
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  t.after(() => {
    server.closeAllConnections();
    return new Promise((done) => server.close(done));
  });
  return { server, origin: "http://127.0.0.1:" + server.address().port };
}

async function scenario(t, payload) {
  const folder = await mkdtemp(path.join(os.tmpdir(), "giga-browser-fixture-"));
  t.after(() => rm(folder, { recursive: true, force: true }));
  const file = path.join(folder, "case.json");
  await writeFile(file, JSON.stringify(payload));
  try {
    const { stdout } = await execute(process.execPath, [tool, file, "--output", folder], { timeout: 45_000 });
    return { exit: 0, report: JSON.parse(stdout), folder };
  } catch (error) {
    return { exit: error.code, report: JSON.parse(error.stdout), folder };
  }
}

function html(res, content) {
  res.writeHead(200, { "content-type": "text/html; charset=utf-8" });
  res.end(content);
}

test("browser visits a same-origin redirect, submits a form and writes a real PNG", async (t) => {
  const { origin } = await listen(t, (req, res) => {
    const url = new URL(req.url, "http://unused.invalid");
    if (url.pathname === "/start") {
      res.writeHead(302, { location: "/form" }).end();
    } else if (url.pathname === "/form") {
      html(res, '<form action="/done"><label>Имя <input name="name"></label><button>Готово</button></form>');
    } else if (url.pathname === "/done" && url.searchParams.get("name") === "Тест") {
      html(res, "<h1>Форма получена</h1>");
    } else {
      res.writeHead(404).end();
    }
  });
  const result = await scenario(t, { origin, steps: [
    { type: "navigate", path: "/start" },
    { type: "fill", selector: "input", value: "Тест" },
    { type: "click", selector: "button" },
    { type: "expect_text", selector: "h1", text: "Форма получена" },
    { type: "dom", selector: "h1" },
    { type: "screenshot" },
  ] });
  assert.equal(result.exit, 0, JSON.stringify(result.report));
  assert.equal(result.report.steps[0].path, "/form");
  assert.equal(result.report.steps[4].text, "Форма получена");
  assert.equal(result.report.steps[4].path, "/done");
  const artifact = result.report.steps[5].file;
  const relative = path.relative(await realpath(result.folder), await realpath(artifact));
  assert.equal(path.basename(relative), "step-6.png");
  assert.match(path.dirname(relative), /^Giga-Browser-[a-zA-Z0-9]+$/);
  const png = await readFile(artifact);
  assert.deepEqual([...png.subarray(0, 8)], [137, 80, 78, 71, 13, 10, 26, 10]);
});

test("browser rejects an off-origin redirect, subresource request and same-origin WebSocket", async (t) => {
  let offOriginRequests = 0;
  let upgrades = 0;
  const trap = await listen(t, (_req, res) => {
    offOriginRequests += 1;
    res.writeHead(200, { "access-control-allow-origin": "*" }).end("unexpected");
  });
  const fixture = await listen(t, (req, res) => {
    if (req.url === "/cross") {
      res.writeHead(302, { location: trap.origin + "/redirected" }).end();
      return;
    }
    html(res, "<p id=\"status\">running</p><script>" +
      "const external = fetch(" + JSON.stringify(trap.origin + "/resource") + ").then(() => 'external open', () => 'external blocked');" +
      "const ws = new WebSocket(location.origin.replace('http:', 'ws:') + '/socket');" +
      "const socket = new Promise(resolve => { ws.onopen = () => resolve('socket open'); ws.onclose = () => resolve('socket blocked'); });" +
      "Promise.all([external, socket]).then(result => document.querySelector('#status').textContent = result.join(', '));" +
      "</script>");
  });
  fixture.server.on("upgrade", (_req, socket) => { upgrades += 1; socket.destroy(); });
  const result = await scenario(t, { origin: fixture.origin, steps: [
    { type: "navigate", path: "/" },
    { type: "expect_text", selector: "#status", text: "external blocked, socket blocked" },
    { type: "navigate", path: "/cross" },
  ] });
  assert.equal(result.exit, 1, JSON.stringify(result.report));
  assert.equal(result.report.steps.length, 3, JSON.stringify(result.report));
  assert.equal(result.report.steps[1].ok, true, JSON.stringify(result.report));
  assert.equal(result.report.steps[2].ok, false, JSON.stringify(result.report));
  assert.equal(result.report.blocked.redirects, 1);
  assert.equal(result.report.blocked.websockets, 1);
  assert.ok(result.report.blocked.http >= 1);
  assert.equal(offOriginRequests, 0);
  assert.equal(upgrades, 0);
});

test("browser rejects unapproved origins and absolute navigation before launch", async (t) => {
  const remote = await scenario(t, { origin: "https://example.invalid:8000", steps: [{ type: "navigate", path: "/" }] });
  assert.equal(remote.exit, 1);
  assert.equal(remote.report.error, "invalid_spec");
  const absolute = await scenario(t, { origin: "http://localhost:9000", steps: [{ type: "navigate", path: "//example.invalid/" }] });
  assert.equal(absolute.exit, 1);
  assert.equal(absolute.report.error, "invalid_spec");
});

test("browser identifies the invalid step and explains the locator contract without echoing values", async (t) => {
  const { origin } = await listen(t, (_req, res) => html(res, "<button>Кнопка</button>"));
  const result = await scenario(t, { origin, steps: [
    { type: "navigate", path: "/" },
    { type: "click", role: "button", selector: "#private-marker" },
  ] });
  assert.equal(result.exit, 1);
  assert.equal(result.report.error, "invalid_spec");
  assert.deepEqual(result.report.validation, { index: 1, type: "click", reason: "locator_required" });
  assert.doesNotMatch(JSON.stringify(result.report), /private-marker/);
});

test("browser discovers accessible controls and interacts without CSS selectors", async (t) => {
  const { origin } = await listen(t, (req, res) => {
    const url = new URL(req.url, "http://unused.invalid");
    if (url.pathname === "/done" && url.searchParams.get("name") === "Тест") {
      html(res, "<h1>Форма получена</h1>");
    } else {
      html(res, '<form action="/done"><label>Имя <input name="name"></label>' +
        '<label>Секрет <input type="password" value="xyz"></label><button>Готово</button></form>');
    }
  });
  const result = await scenario(t, { origin, steps: [
    { type: "navigate", path: "/" },
    { type: "snapshot" },
    { type: "fill", role: "textbox", name: "Имя", value: "Тест" },
    { type: "click", role: "button", name: "Готово" },
    { type: "expect_text", role: "heading", name: "Форма получена", text: "Форма получена" },
  ] });
  assert.equal(result.exit, 0, JSON.stringify(result.report));
  assert.match(result.report.steps[1].tree, /textbox "Имя"/);
  assert.match(result.report.steps[1].tree, /button "Готово"/);
  assert.doesNotMatch(result.report.steps[1].tree, /xyz/);
  assert.equal(result.report.steps[4].path, "/done");
});

test("browser rejects filling credential and file controls, including via CSS", async (t) => {
  const { origin } = await listen(t, (_req, res) => {
    html(res, '<input type="password" name="password"><input type="file" name="file">');
  });
  for (const selector of ['input[name=password]', 'input[name=file]']) {
    const result = await scenario(t, { origin, steps: [
      { type: "navigate", path: "/" },
      { type: "fill", selector, value: "demo" },
    ] });
    assert.equal(result.report.error, "step_failed", JSON.stringify(result.report));
  }
});

test("public browser requires an ordinary hostname and rejects any private DNS answer", async () => {
  for (const origin of ["https://127.1", "https://[::1]", "https://example.local",
    "https://user@openai.com", "https://openai.com:443", "https://openai.com/"]) {
    assert.equal(publicHostname(origin), null, origin);
  }
  assert.equal(publicHostname("https://example.com"), "example.com");
  for (const address of ["127.0.0.1", "100.100.100.200", "169.254.169.254", "192.168.1.1", "240.0.0.1"]) {
    await assert.rejects(resolvePublicAddress("example.com", async () => ["93.184.216.34", address]));
  }
  assert.equal(await resolvePublicAddress("example.com", async () => ["93.184.216.34"]), "93.184.216.34");
});

test("browser sessions retain state in one scenario and start the next without it", async (t) => {
  const { origin } = await listen(t, (req, res) => {
    if (req.url === "/set") res.setHeader("Set-Cookie", "giga_session=1; Path=/; HttpOnly");
    const state = req.headers.cookie === "giga_session=1" ? "session present" : "clean session";
    html(res, "<h1>" + state + "</h1>");
  });
  const first = await scenario(t, { origin, steps: [
    { type: "navigate", path: "/set" },
    { type: "navigate", path: "/" },
    { type: "expect_text", role: "heading", text: "session present" },
  ] });
  assert.equal(first.exit, 0, JSON.stringify(first.report));
  const second = await scenario(t, { origin, steps: [
    { type: "navigate", path: "/" },
    { type: "expect_text", role: "heading", text: "clean session" },
  ] });
  assert.equal(second.exit, 0, JSON.stringify(second.report));
});

test("browser opens a real public HTTPS origin with a fresh Chromium session",
  { skip: process.env.GIGA_BROWSER_LIVE !== "1" }, async (t) => {
    const result = await scenario(t, { origin: "https://example.com", steps: [
      { type: "navigate", path: "/" },
      { type: "snapshot" },
      { type: "expect_text", role: "link", name: "Learn more", text: "Learn more" },
    ] });
    assert.equal(result.exit, 0, JSON.stringify(result.report));
    assert.match(result.report.steps[1].tree, /link "Learn more"/);
  });
