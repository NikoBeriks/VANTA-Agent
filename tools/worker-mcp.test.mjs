import { spawn } from 'node:child_process';
import assert from 'node:assert/strict';
import { once } from 'node:events';
import { mkdir, mkdtemp, readFile, realpath, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { basename, dirname, join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as sleep } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import { PassThrough } from 'node:stream';
import { test } from 'node:test';
import { serve, WorkerLink } from './worker-mcp.mjs';

const KNOWN = 'b7d9de87-d163-4f82-b34f-cca113ba2247';
const FOREIGN = '296cecb1-8c37-46a2-b8b5-4856075dc8c2';
const call = (id, name, args) => request(id, 'tools/call', { name, arguments: args });
const request = (id, method, params) => ({ jsonrpc: '2.0', id, method, params });
const start = request(1, 'initialize', {
  protocolVersion: '2025-11-25', capabilities: {}, clientInfo: { name: 'fixture', version: 'test' },
});
const initialized = { jsonrpc: '2.0', method: 'notifications/initialized' };

async function exchange(link, requests) {
  const input = new PassThrough();
  const output = new PassThrough();
  let wire = '';
  output.setEncoding('utf8');
  output.on('data', chunk => { wire += chunk; });
  const serving = serve(input, output, link);
  input.end(requests.map(item => typeof item === 'string' ? item : JSON.stringify(item)).join('\n') + '\n');
  await serving;
  return wire.trimEnd().split('\n').map(line => JSON.parse(line));
}

test('negotiates MCP and correlates all Worker actions over a real child-process pipe', async () => {
  const fixture = [
    "import { createInterface } from 'node:readline';",
    "const commands = createInterface({input: process.stdin});",
    "for await (const line of commands) {",
    "const request = JSON.parse(line);",
    "const {id, method, params} = request;",
    "if (method === 'submit' && params.task !== 'Проверка UTF-8') process.exit(19);",
    "if (method === 'submit' && params.allow_checks !== true) process.exit(20);",
    "const run = '" + KNOWN + "';",
    "if (method !== 'submit' && params.id !== run) process.exit(21);",
    "const result = method === 'cancel' ? {cancellation_requested:true} :",
    " {id:run,status:method === 'submit' ? 'queued':'done',...(method==='result'?{report:'готово'}:{})};",
    "console.log(JSON.stringify({id,result}));",
    "}",
  ].join('\n');
  const child = spawn(process.execPath, ['--input-type=module', '--eval', fixture], {
    stdio: ['pipe', 'pipe', 'ignore'], windowsHide: true,
  });
  const replies = await exchange(new WorkerLink(() => child), [
    request(0, 'tools/list'), start, initialized, request(2, 'tools/list'),
    call(3, 'worker_submit', { task: 'Проверка UTF-8', allow_checks: true }),
    call(4, 'worker_status', { id: KNOWN }), call(5, 'worker_result', { id: KNOWN }),
    call(6, 'worker_cancel', { id: KNOWN }),
  ]);

  assert.deepEqual(replies.map(reply => reply.id), [0, 1, 2, 3, 4, 5, 6]);
  assert.equal(replies[0].error.code, -32002);
  assert.equal(replies[1].result.protocolVersion, '2025-11-25');
  assert.deepEqual(replies[2].result.tools.map(tool => tool.name), [
    'worker_submit', 'worker_status', 'worker_result', 'worker_cancel',
  ]);
  assert.equal(replies[3].result.structuredContent.status, 'queued');
  assert.equal(replies[4].result.structuredContent.status, 'done');
  assert.equal(replies[5].result.structuredContent.report, 'готово');
  assert.deepEqual(replies[6].result.structuredContent, { cancellation_requested: true });
});

test('rejects unknown task IDs and fields without reaching the Worker transport', async () => {
  let forwarded = 0;
  const link = { async request() { forwarded += 1; }, async close() {} };
  const replies = await exchange(link, [
    start, initialized, 'broken',
    call(2, 'worker_submit', { task: 'Read project', workspace: 'C:/somewhere' }),
    call(3, 'worker_submit', { task: 'Run project', command: 'cargo test' }),
    call(4, 'worker_result', { id: FOREIGN }),
    call(5, 'unknown', {}),
  ]);
  assert.equal(forwarded, 0);
  assert.equal(replies[1].error.code, -32700);
  assert.equal(replies[2].result.isError, true);
  assert.equal(replies[3].result.isError, true);
  assert.equal(replies[4].result.isError, true);
  assert.equal(replies[5].error.code, -32602);
});


const workerExe = process.env.GIGA_WORKER_EXE;

test('Windows release Worker edits, reports checks and cancels through the actual MCP executable route', {
  skip: !workerExe || process.platform !== 'win32',
  timeout: 25_000,
}, async () => {
  const tempRoot = await realpath(tmpdir());
  const temporary = await mkdtemp(join(tempRoot, 'giga-mcp-'));
  const workspace = join(temporary, 'workspace');
  let child;
  let closed;
  try {
    await mkdir(workspace);
    await writeFile(join(workspace, 'answer.txt'), 'bad\n');
    await writeFile(join(workspace, 'test_answer.py'), [
      'import unittest', 'from pathlib import Path', 'class Fixture(unittest.TestCase):',
      " def test_answer(self): self.assertEqual(Path('answer.txt').read_text().strip(), 'good')",
      '',
    ].join('\n'));

    const adapter = fileURLToPath(new URL('./worker-mcp.mjs', import.meta.url));
    child = spawn(process.execPath, [
      adapter, '--worker', resolve(workerExe), '--workspace', workspace, '--mock', '--allow-checks',
    ], {
      env: { ...process.env, GIGA_HARNESS_PROFILE: join(temporary, 'profile') },
      stdio: ['pipe', 'pipe', 'inherit'], windowsHide: true,
    });
    closed = once(child, 'close');
    const replies = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
    async function send(message) {
      child.stdin.write(JSON.stringify(message) + '\n');
      if (!Object.hasOwn(message, 'id')) return;
      const line = await replies.next();
      assert.equal(line.done, false);
      const response = JSON.parse(line.value);
      assert.equal(response.id, message.id);
      assert.equal(response.error, undefined);
      assert.notEqual(response.result.isError, true, response.result.content?.[0]?.text);
      return response.result;
    }

    assert.equal((await send(start)).protocolVersion, '2025-11-25');
    await send(initialized);
    assert.equal((await send(request(2, 'tools/list'))).tools.length, 4);
    let nextMessage = 2;
    async function invoke(name, args) {
      return (await send(call(++nextMessage, name, args))).structuredContent;
    }
    async function wait(id, goal) {
      for (let attempt = 0; attempt < 100; attempt += 1) {
        const { status } = await invoke('worker_status', { id });
        if (status === goal) return;
        assert(!['done', 'error', 'cancelled'].includes(status), JSON.stringify(await invoke('worker_result', { id })));
        await sleep(100);
      }
      assert.fail('Worker did not reach ' + goal);
    }

    const job = await invoke('worker_submit', { task: 'GIGA_RETRY_FIXTURE', allow_checks: true });
    assert.equal(job.status, 'queued');
    await wait(job.id, 'done');
    const result = await invoke('worker_result', { id: job.id });
    assert.equal(result.status, 'done');
    assert.deepEqual(result.changed_files, ['answer.txt']);
    assert(result.check_output.some(line => /FAILED/.test(line)));
    assert(result.check_output.some(line => /\bOK\b/.test(line)));
    assert.equal(await readFile(join(workspace, 'answer.txt'), 'utf8'), 'good\n');

    const pending = await invoke('worker_submit', { task: 'GIGA_CANCEL_TEST' });
    await wait(pending.id, 'running');
    assert.equal((await invoke('worker_cancel', { id: pending.id })).cancellation_requested, true);
    await wait(pending.id, 'cancelled');
    child.stdin.end();
    assert.equal((await closed)[0], 0);
  } finally {
    if (child && child.exitCode === null) {
      child.stdin.end();
      const exited = await Promise.race([closed.then(() => true), sleep(8000, false, { ref: false })]);
      if (!exited) {
        child.kill();
        await closed;
      }
    }
    const resolved = await realpath(temporary);
    assert.equal(dirname(resolved), tempRoot);
    assert(basename(resolved).startsWith('giga-mcp-'));
    await rm(resolved, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
  }
});
