import assert from 'node:assert/strict';
import { execFile, spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createServer as createSocket } from 'node:net';
import { createInterface } from 'node:readline';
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
const writeTask = 'FIXTURE_WRITE: запиши result.txt со строкой vanta';
const output = join(workspace, 'result.txt');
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
  if (request.url.endsWith('/models')) {
    if (client.path.startsWith('/compatible/')) return json(response, { error: 'catalog unavailable' }, 404);
    return json(response, { data: [{ id: client.model }] });
  }
  if (!request.url.endsWith('/chat/completions')) return json(response, { error: 'unknown' }, 404);
  const chunks = [];
  for await (const chunk of request) chunks.push(chunk);
  const body = JSON.parse(Buffer.concat(chunks).toString('utf8'));
  if (body.model !== client.model) return json(response, { error: 'wrong model' }, 400);
  const firstUser = body.messages.find(({ role }) => role === 'user')?.content;
  const streaming = body.stream;
  Object.assign(records.at(-1), {
    task: firstUser, stream: streaming, usage: body.stream_options?.include_usage,
    tools: body.tools?.map(({ function: spec }) => spec.name) ?? [],
  });
  if (firstUser === 'FIXTURE_401') return json(response, { error: 'fixture-reflected-secret ' + client.key }, 401);
  if (firstUser === 'FIXTURE_429') {
    response.setHeader('Retry-After', '0');
    return json(response, { error: 'rate limited' }, 429);
  }
  if (firstUser === 'FIXTURE_CANCEL') {
    response.writeHead(200, { 'Content-Type': 'text/event-stream' });
    response.flushHeaders();
    return;
  }
  const wantsWrite = firstUser === writeTask || firstUser === 'FIXTURE_DENIED' || firstUser === 'FIXTURE_BUDGET';
  const firstTurn = body.messages.length === 2;
  const final = body.tools?.some(({ function: spec }) => spec.name === 'giga_final');
  const nativeCall = (name, args) => ({ tool_calls: [{
    index: 0, id: 'fixture-call', type: 'function',
    function: { name, arguments: JSON.stringify(args) },
  }] });
  const content = 'fixture response ' + client.model;
  const message = wantsWrite && firstTurn
    ? nativeCall('giga_write', { path: 'result.txt', text: 'vanta\n' })
    : final ? nativeCall('giga_final', { text: content }) : { content };
  const finishReason = message.tool_calls ? 'tool_calls' : 'stop';
  const totalTokens = firstUser === 'FIXTURE_BUDGET' ? 200_000 : 19;
  if (streaming) {
    response.writeHead(200, { 'Content-Type': 'text/event-stream' });
    response.write('data: ' + JSON.stringify({ choices: [{ delta: message, finish_reason: finishReason }] }) + '\n\n');
    response.end('data: ' + JSON.stringify({ choices: [], usage: { total_tokens: totalTokens } }) + '\n\ndata: [DONE]\n\n');
    return;
  }
  return json(response, { choices: [{ message, finish_reason: finishReason }], usage: { total_tokens: totalTokens } });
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

async function runWorker(input = task) {
  await writeFile(assignment, JSON.stringify({ task: input }));
  const outcome = await runFile(worker, ['run', assignment, '--workspace', workspace],
    { env, windowsHide: true, timeout: 30_000 }).catch((failure) => {
    if (failure.code === 1 && failure.stdout) return failure;
    throw failure;
  });
  return JSON.parse(outcome.stdout);
}

async function startDesktopTask(app, input, mode) {
  return app.invoke('start_task', { task: input, mode, allowChecks: false });
}

async function finishedDesktop(app, id) {
  return until(async () => (await app.invoke('bootstrap')).runs.find((item) => item.id === id),
    (item) => item && !['running', 'queued'].includes(item.status));
}

async function runDesktop(app, input, mode = 'agent') {
  return finishedDesktop(app, await startDesktopTask(app, input, mode));
}

async function desktopChat(app, expected) {
  const report = await runDesktop(app, task, 'chat');
  assert.equal(report.status, 'done', JSON.stringify(report.events));
  assert.match(report.answer, new RegExp(expected.model));
  assert.equal(report.tokens, 19);
  assert.equal(report.api_requests, expected === clients[1] ? 2 : 1);
}

async function workerChat(expected) {
  const report = await runWorker();
  assert.equal(report.status, 'done', JSON.stringify(report.events));
  assert.match(report.report, new RegExp(expected.model));
  assert.equal(report.tokens, 19);
  assert.equal(report.api_requests, expected === clients[1] ? 2 : 1);
}

async function cancelWorker() {
  const child = spawn(worker, ['serve', '--workspace', workspace], { env, windowsHide: true, stdio: ['pipe', 'pipe', 'inherit'] });
  const exited = once(child, 'exit');
  processes.add(child);
  const responses = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
  let nextId = 0;
  async function send(method, params) {
    const id = ++nextId;
    child.stdin.write(JSON.stringify({ id, method, params }) + '\n');
    const { value } = await responses.next();
    const response = JSON.parse(value);
    assert.equal(response.id, id);
    assert(!response.error, response.error);
    return response.result;
  }
  try {
    const before = records.length;
    const { id } = await send('submit', { task: 'FIXTURE_CANCEL' });
    await until(() => records.length > before, Boolean);
    await send('cancel', { id });
    return await until(() => send('status', { id }), (run) => run.status === 'cancelled');
  } finally {
    child.stdin.end();
    await exited;
    processes.delete(child);
  }
}

async function verifyAgent(run, client, app) {
  const before = records.length;
  try {
    const written = await run(writeTask);
    assert.equal(written.status, 'done', JSON.stringify(written.events));
    assert.deepEqual(written.changed_files, ['result.txt']);
    assert.equal(await readFile(output, 'utf8'), 'vanta\n');
    assert.equal(written.api_requests, 2);
    assert.equal(written.tokens, 38);
    const calls = records.slice(before);
    assert.equal(calls.length, 2);
    assert(calls.every(({ path, stream, tools }) => path === client.path + '/chat/completions'
      && stream && tools.includes('giga_write')));
    if (client === clients[0] || client.path.startsWith('/compatible/')) assert(calls.every(({ usage }) => usage));
  } finally {
    await rm(output, { force: true });
  }

  for (const [input, count] of [['FIXTURE_401', 1], ['FIXTURE_429', 3]]) {
    const initial = records.length;
    const failed = await run(input);
    assert.equal(failed.status, 'error');
    assert.match(JSON.stringify(failed.events), new RegExp(input.slice(-3)));
    assert(!JSON.stringify(failed).includes(client.key));
    assert.equal(failed.api_requests, count);
    assert.equal(records.length - initial, count);
    assert(records.slice(initial).every(({ path }) => path === client.path + '/chat/completions'),
      'Provider failure must not switch connections');
    assert(failed.estimated_tokens > 0);
  }
  const initial = records.length;
  const budget = await run('FIXTURE_BUDGET');
  assert.equal(budget.status, 'paused', JSON.stringify(budget.events));
  assert.equal(budget.stop_reason, 'token_limit');
  assert.equal(budget.api_requests, 1);
  assert.equal(records.length - initial, 1);
  await assert.rejects(readFile(output), { code: 'ENOENT' });

  const { settings } = await app.invoke('bootstrap');
  await app.invoke('save_settings', { settings: { ...settings, permission_profile: 'read_only' } });
  try {
    const start = records.length;
    const denied = await run('FIXTURE_DENIED');
    assert.deepEqual(denied.changed_files, []);
    assert(records.slice(start).every(({ tools }) => !tools.includes('giga_write')));
    await assert.rejects(readFile(output), { code: 'ENOENT' });
  } finally {
    await app.invoke('save_settings', { settings });
  }
}
try {
  let app = await startDesktop();
  const connect = (source, key, customBaseUrl) => {
    const target = clients.find((client) => endpoint(client) === customBaseUrl);
    const customModel = target?.model;
    const customCapabilities = target ? { tools: target === clients[2], vision: false } : undefined;
    return app.invoke('connect', { source, key, customBaseUrl, customModel, customCapabilities });
  };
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
  const chatOnly = await app.invoke('bootstrap');
  assert.deepEqual(chatOnly.tool_models, []);
  assert.deepEqual(chatOnly.vision_models, []);
  await assert.rejects(app.invoke('start_task', { task: writeTask, mode: 'agent', allowChecks: true }));
  const noTools = await runWorker(writeTask);
  assert.equal(noTools.status, 'error');
  assert.deepEqual(noTools.changed_files, []);
  await assert.rejects(readFile(output), { code: 'ENOENT' });
  await connect('developers', '');
  await desktopChat(app, clients[1]);
  await workerChat(clients[1]);
  await connect('studio', '');
  await desktopChat(app, clients[0]);
  await workerChat(clients[0]);
  await connect('custom', '', endpoint(clients[2]));
  await desktopChat(app, clients[2]);
  await workerChat(clients[2]);

  await verifyAgent((input) => runDesktop(app, input), clients[2], app);
  await verifyAgent(runWorker, clients[2], app);
  const beforeCancel = records.length;
  const cancelledId = await startDesktopTask(app, 'FIXTURE_CANCEL', 'agent');
  await until(() => records.length > beforeCancel, Boolean);
  await app.invoke('cancel_task', { id: cancelledId });
  const cancelled = await finishedDesktop(app, cancelledId);
  assert.equal(cancelled.status, 'cancelled');
  assert.equal(cancelled.api_requests, 1);
  assert.equal((await cancelWorker()).api_requests, 1);

  await connect('studio', '');
  const beforeStudioDesktop = records.length;
  const studioDesktop = await runDesktop(app, writeTask);
  assert.equal(studioDesktop.status, 'done', JSON.stringify(studioDesktop.events));
  assert.equal(studioDesktop.api_requests, 2);
  assert.equal(studioDesktop.tokens, 38);
  assert.equal(await readFile(output, 'utf8'), 'vanta\n');
  await rm(output);
  const studioWorker = await runWorker(writeTask);
  assert.equal(studioWorker.status, 'done', JSON.stringify(studioWorker.events));
  assert.equal(studioWorker.api_requests, 2);
  assert.equal(studioWorker.tokens, 38);
  assert.equal(await readFile(output, 'utf8'), 'vanta\n');
  await rm(output);
  assert(records.slice(beforeStudioDesktop).every(({ path, stream }) => path === '/studio/v1/chat/completions' && stream));

  assert(records.every((record) => record.ok), JSON.stringify(records));
  await app.stop();
  const database = await readFile(join(profile, 'state.sqlite3'));
  for (const { key } of clients) assert(!database.includes(Buffer.from(key)));
  console.log('Desktop / Worker: профили, оба провайдера, запись, бюджет, 401/429, разрешения, отмена; запросов к стенду: ' + records.length);
} finally {
  for (const child of processes) {
    child.kill();
  }
  server.closeAllConnections();
  await new Promise((done) => server.close(done));
  await rm(temporary, { recursive: true, force: true, maxRetries: 8, retryDelay: 200 });
}
