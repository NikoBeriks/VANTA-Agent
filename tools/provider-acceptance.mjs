import assert from 'node:assert/strict';
import { execFile, spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createServer as createSocket } from 'node:net';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { setTimeout as pause } from 'node:timers/promises';
import { promisify } from 'node:util';
import { chromium } from '@playwright/test';

const desktop = resolve(process.argv[2] ?? 'src-tauri/target/debug/giga-harness.exe');
const worker = resolve(process.argv[3] ?? 'src-tauri/target/debug/giga-worker.exe');
const temporary = await mkdtemp(join(tmpdir(), 'vanta-providers-'));
const profile = join(temporary, 'profile');
const workspace = join(temporary, 'workspace');
const assignment = join(temporary, 'task.json');
await mkdir(workspace);
const task = 'Ответь на проверку подключения';
await writeFile(assignment, JSON.stringify({ task }));
const runFile = promisify(execFile);
const records = [];
const clients = [
  { path: '/studio/v1', key: 'fixture-vanta-studio', model: 'GigaChat-4-708B-A41B' },
  { path: '/developers/v1', key: 'fixture-vanta-dev', model: 'GigaChat-2-Max' },
  { path: '/compatible/a', key: 'fixture-vanta-custom-a', model: 'fixture-model-a' },
  { path: '/compatible/b', key: 'fixture-vanta-custom-b', model: 'fixture-model-b' },
];

function json(response, value, status = 200) {
  response.writeHead(status, { 'Content-Type': 'application/json' });
  response.end(JSON.stringify(value));
}

const server = createServer(async (request, response) => {
  const authorize = (expected) => request.headers.authorization === expected;
  if (request.url === '/developers/oauth') {
    const ok = authorize('Basic ' + clients[1].key);
    records.push({ path: request.url, ok });
    return ok ? json(response, { access_token: 'fixture-vanta-oauth', expires_at: Date.now() + 180_000 })
      : json(response, { error: 'invalid' }, 401);
  }
  const client = clients.find(({ path }) => request.url.startsWith(path + '/'));
  if (!client) return json(response, { error: 'unknown fixture path' }, 404);
  const ok = authorize('Bearer ' + (client === clients[1] ? 'fixture-vanta-oauth' : client.key));
  records.push({ path: request.url, ok });
  if (!ok) return json(response, { error: 'invalid' }, 401);
  if (request.url.endsWith('/models')) return json(response, { data: [{ id: client.model }] });
  if (!request.url.endsWith('/chat/completions')) return json(response, { error: 'unknown' }, 404);
  const chunks = [];
  for await (const chunk of request) chunks.push(chunk);
  const body = JSON.parse(Buffer.concat(chunks).toString('utf8'));
  if (body.model !== client.model) return json(response, { error: 'wrong model' }, 400);
  const content = 'fixture response ' + client.model;
  const final = body.tools?.some(({ function: spec }) => spec.name === 'giga_final');
  const message = final ? {
    tool_calls: [{ index: 0, id: 'fixture-call', type: 'function',
      function: { name: 'giga_final', arguments: JSON.stringify({ text: content }) } }],
  } : { content };
  const finishReason = final ? 'tool_calls' : 'stop';
  if (body.stream) {
    response.writeHead(200, { 'Content-Type': 'text/event-stream' });
    response.end([
      { choices: [{ delta: message, finish_reason: finishReason }] },
      { choices: [], usage: { total_tokens: 19 } },
    ].map((event) => 'data: ' + JSON.stringify(event) + '\n\n').join('') + 'data: [DONE]\n\n');
    return;
  }
  return json(response, { choices: [{ message, finish_reason: finishReason }], usage: { total_tokens: 19 } });
});

async function listen(listener) {
  listener.listen(0, '127.0.0.1');
  await once(listener, 'listening');
  return listener.address().port;
}

const apiPort = await listen(server);
const env = { ...process.env, GIGA_HARNESS_PROFILE: profile, GIGA_HARNESS_NO_DIALOG: '1', VANTA_LOCAL_API_PORT: String(apiPort) };
const endpoint = (client) => 'https://127.0.0.1:' + apiPort + client.path;
const processes = new Set();

async function until(get, ready, limit = 30_000) {
  const deadline = Date.now() + limit;
  do {
    const value = await get();
    if (ready(value)) return value;
    await pause(125);
  } while (Date.now() < deadline);
  throw new Error('Временный процесс не достиг ожидаемого состояния');
}

async function startDesktop() {
  const socket = createSocket();
  const port = await listen(socket);
  await new Promise((done) => socket.close(done));
  const child = spawn(desktop, ['--workspace=' + workspace], {
    env: { ...env, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS:
      '--remote-debugging-port=' + port + ' --remote-debugging-address=127.0.0.1' },
    stdio: 'ignore',
  });
  const exited = once(child, 'exit');
  processes.add(child);
  const url = 'http://127.0.0.1:' + port;
  await until(async () => {
    assert.equal(child.exitCode, null, 'Desktop завершился до открытия WebView2');
    return fetch(url + '/json/version').then((r) => r.ok, () => false);
  }, Boolean);
  const browser = await chromium.connectOverCDP(url);
  const context = browser.contexts()[0];
  const page = context.pages()[0] ?? await context.waitForEvent('page', { timeout: 15_000 });
  await page.waitForFunction(() => window.__TAURI_INTERNALS__?.invoke && document.querySelector('#model'));
  return {
    invoke(command, args = {}) {
      return page.evaluate(({ command, args }) => window.__TAURI_INTERNALS__.invoke(command, args), { command, args })
        .catch((error) => { throw new Error(String(error)); });
    },
    async stop() {
      await browser.close();
      child.kill();
      await exited;
      processes.delete(child);
    },
  };
}

async function runWorker() {
  return JSON.parse((await runFile(worker, ['run', assignment, '--workspace', workspace],
    { env, windowsHide: true, timeout: 30_000 })).stdout);
}

async function desktopChat(app, expected) {
  const id = await app.invoke('start_task', { task, mode: 'chat', allowChecks: false });
  const report = await until(async () => (await app.invoke('bootstrap')).runs.find((item) => item.id === id),
    (item) => item && !['running', 'queued'].includes(item.status));
  assert.equal(report.status, 'done', JSON.stringify(report.events));
  assert.match(report.answer, new RegExp(expected.model));
  assert.equal(report.tokens, 19);
}

async function workerChat(expected) {
  const report = await runWorker();
  assert.equal(report.status, 'done');
  assert.match(report.report, new RegExp(expected.model));
  assert.equal(report.tokens, 19);
}

try {
  let app = await startDesktop();
  const connect = (source, key, customBaseUrl) => app.invoke('connect', { source, key, customBaseUrl });
  await connect('developers', clients[1].key);
  await connect('studio', clients[0].key);
  await connect('custom', clients[2].key, endpoint(clients[2]));
  const { settings } = await app.invoke('bootstrap');
  const before = records.length;
  await app.invoke('save_settings', {
    settings: { ...settings, custom_base_url: endpoint(clients[3]), theme: 'Violet' },
  });
  await assert.rejects(connect('custom', '', endpoint(clients[3])));
  await assert.rejects(connect('custom', clients[2].key, endpoint(clients[3])));
  assert.equal(records.length, before, 'Новый адрес не должен получить запрос со старым ключом');
  await app.stop();

  app = await startDesktop();
  const reopened = await app.invoke('bootstrap');
  assert.equal(reopened.settings.custom_base_url, endpoint(clients[2]));
  assert.equal(reopened.settings.theme, 'Violet');
  assert.equal(reopened.connected, true);
  await workerChat(clients[2]);
  await desktopChat(app, clients[2]);

  await connect('custom', clients[3].key, endpoint(clients[3]));
  await desktopChat(app, clients[3]);
  await workerChat(clients[3]);
  await connect('developers', '');
  await desktopChat(app, clients[1]);
  await workerChat(clients[1]);
  await connect('studio', '');
  await desktopChat(app, clients[0]);
  await workerChat(clients[0]);
  await connect('custom', '', endpoint(clients[2]));
  await desktopChat(app, clients[2]);
  await workerChat(clients[2]);
  assert(records.every((record) => record.ok), JSON.stringify(records));
  await app.stop();
  const database = await readFile(join(profile, 'state.sqlite3'));
  for (const { key } of clients) assert(!database.includes(Buffer.from(key)));
  console.log('Desktop / Worker: настройка, перезапуск, повторный выбор профилей, привязка ключей; запросов к стенду: ' + records.length);
} finally {
  for (const child of processes) {
    child.kill();
  }
  server.closeAllConnections();
  await new Promise((done) => server.close(done));
  await rm(temporary, { recursive: true, force: true, maxRetries: 8, retryDelay: 200 });
}
