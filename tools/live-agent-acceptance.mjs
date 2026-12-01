import { chromium } from '@playwright/test';
import assert from 'node:assert/strict';
import { spawn, execFile as execFileCallback } from 'node:child_process';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { dirname, join, relative, resolve } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { setTimeout as delay } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';
import { promisify } from 'node:util';

const execFile = promisify(execFileCallback);
const argv = process.argv.slice(2);
assert(argv.includes('--live'), 'Передайте --live. Испытания используют существующую квоту AI Studio.');
assert(argv.slice(0, 3).length === 3 && argv.slice(0, 3).every((arg) => !arg.startsWith('--')),
  'Укажите Desktop EXE, Worker EXE и путь к JSON-отчёту.');
const exe = resolve(argv[0]);
const worker = resolve(argv[1]);
const output = resolve(argv[2]);
const only = argv.find((arg) => arg.startsWith('--case='))?.slice(7);
const original = join(process.env.LOCALAPPDATA, 'Giga Harness', 'state.sqlite3');
const tempRoot = resolve(tmpdir());
await mkdir(dirname(output), { recursive: true });
const temporary = await mkdtemp(join(tempRoot, 'giga-live-'));
const profile = join(temporary, 'profile');
const state = join(profile, 'state.sqlite3');
const results = [];
const children = [];
let browser;
let website;
let websiteOrigin;
let model;

async function localServer(handler) {
  const server = createServer(handler);
  await new Promise((ok, fail) => {
    server.once('error', fail);
    server.listen(0, '127.0.0.1', ok);
  });
  return server;
}

function cloneConnection() {
  const db = new DatabaseSync(state);
  try {
    db.exec('CREATE TABLE prefs (id INTEGER PRIMARY KEY CHECK(id=1), settings TEXT NOT NULL, models TEXT NOT NULL, secret BLOB)');
    db.prepare('ATTACH DATABASE ? AS existing').run(pathToFileURL(original).href + '?mode=ro');
    const hasProfiles = db.prepare("SELECT 1 FROM existing.sqlite_master WHERE type='table' AND name='studio_keys'").get();
    const ciphertext = hasProfiles ? 'coalesce(secret,(SELECT secret FROM existing.studio_keys WHERE is_primary=1))' : 'secret';
    db.exec(`INSERT INTO prefs SELECT id,
      json_set(settings, '$.workspace', '', '$.recent_workspaces', json('[]'),
      '$.instructions', '', '$.extra_dirs', json('[]'), '$.permission_profile', 'workspace',
      '$.max_steps', 18, '$.token_limit', 100000), models, ${ciphertext}
      FROM existing.prefs WHERE id=1 AND json_extract(settings,'$.source')='studio' AND ${ciphertext} IS NOT NULL`);
    const saved = db.prepare("SELECT json_extract(settings,'$.model') AS model FROM prefs").get();
    assert(saved?.model, 'В исходном профиле отсутствует подключение AI Studio');
    return saved.model;
  } finally {
    db.close();
  }
}

async function fixture(name, files = {}) {
  const directory = join(temporary, name);
  await mkdir(directory);
  for (const [file, contents] of Object.entries(files)) {
    await writeFile(join(directory, file), contents);
  }
  return directory;
}

function launch(program, args, env = process.env) {
  const child = spawn(program, args, { env, windowsHide: true, stdio: 'ignore' });
  children.push(child);
  return child;
}

function invoke(page, command, args = {}) {
  return page.evaluate(({ command, args }) => window.__TAURI_INTERNALS__.invoke(command, args), { command, args });
}

async function waitFor(probe, timeout, message) {
  const deadline = Date.now() + timeout;
  do {
    const value = await probe();
    if (value) return value;
    await delay(350);
  } while (Date.now() < deadline);
  throw new Error(message);
}

async function runDesktop(page, task, options = {}) {
  const { directory, checks, steps, previous, computer, browserUse, git } = options;
  const boot = await invoke(page, 'bootstrap');
  await invoke(page, 'save_settings', {
    settings: { ...boot.settings, workspace: directory, max_steps: steps ?? 18 },
  });
  const start = {
    task, mode: 'agent', allowChecks: !!checks, allowCommands: false,
    allowGitWrite: !!git, confirmInteractive: true,
    allowComputer: !!computer, allowBrowser: !!browserUse,
    ...(previous ? { resumeId: previous, extraSteps: 16, extraTokens: 50_000,
      continuationNote: 'Продолжи с сохранённого состояния. Не переписывай существующий результат без причины.' } : {}),
  };
  const id = await waitFor(async () => {
    try {
      return await invoke(page, 'start_task', start);
    } catch (error) {
      if (String(error).includes('Дождитесь завершения текущей операции')) return null;
      throw new Error(String(error));
    }
  }, 3000, 'Предыдущая задача не освободила рабочую сессию');
  const run = await waitFor(async () => {
    const latest = (await invoke(page, 'bootstrap')).runs.find((item) => item.id === id);
    return latest && !['running', 'queued'].includes(latest.status) ? latest : null;
  }, 9 * 60_000, 'Desktop run exceeded acceptance timeout');
  const elapsed = results.at(-1);
  const toolTrace = (run.events ?? []).filter((item) => item.kind === 'tool').map((item) => item.text);
  if (elapsed) {
    elapsed.runs ??= [];
    elapsed.runs.push({
      id, status: run.status, reason: run.stop_reason,
      requests: run.steps_used, tokens: run.tokens, estimated_tokens: run.estimated_tokens,
      files: run.changed_files, tools: toolTrace.length, check_exits: checkExits(run),
      ...(run.status === 'done' ? {} : {
        outcome: String(run.events?.findLast((event) => ['error', 'paused'].includes(event.kind))?.text ?? '').slice(0, 400),
        tool_trace: toolTrace,
      }),
    });
  }
  return run;
}

function done(run) {
  assert.equal(run.status, 'done', `Статус ${run.status} (${run.stop_reason ?? 'без причины'})`);
}

function checkExits(run) {
  return (run.events ?? []).filter((event) => event.kind === 'result')
    .map((event) => event.text.match(/^python_test: код выхода (\d+)/))
    .filter(Boolean).map((match) => Number(match[1]));
}

async function checkPython(directory) {
  const { stderr, stdout } = await execFile('python.exe', ['-m', 'unittest', 'discover', '-v'], {
    cwd: directory, encoding: 'utf8', windowsHide: true, timeout: 15_000,
  });
  assert.match(stderr + stdout, /Ran [1-9]\d* tests?/);
  return Number((stderr + stdout).match(/Ran (\d+) tests?/)[1]);
}

function requests() {
  const db = new DatabaseSync(state, { readOnly: true });
  try {
    return db.prepare('SELECT coalesce(sum(requests),0) AS requests FROM studio_keys').get().requests;
  } finally {
    db.close();
  }
}

async function runCase(name, execute) {
  if (only && only !== name) return;
  const item = { name, passed: false };
  results.push(item);
  const started = Date.now();
  const before = requests();
  try {
    await execute(item);
    item.passed = true;
  } catch (error) {
    item.error = String(error.message ?? error).slice(0, 600);
  }
  item.http_requests = requests() - before;
  item.duration_ms = Date.now() - started;
  await writeFile(output, JSON.stringify({ model, results }, null, 2));
  console.log(`${name} ${item.passed ? 'PASS' : 'FAIL'} (${item.duration_ms} ms)`);
}

try {
  await mkdir(profile);
  model = cloneConnection();
  const site = await fixture('site');
  website = await localServer(async (req, res) => {
    const paths = { '/': ['index.html', 'text/html'], '/counter.js': ['counter.js', 'text/javascript'] };
    const file = paths[req.url];
    if (file) {
      try {
        res.writeHead(200, { 'Content-Type': file[1] }).end(await readFile(join(site, file[0])));
        return;
      } catch {
        // The agent creates both files during the first case.
      }
    }
    res.writeHead(404).end('Fixture file not written yet');
  });
  websiteOrigin = `http://127.0.0.1:${website.address().port}`;
  const portReservation = await localServer((_req, res) => res.end());
  const port = portReservation.address().port;
  await new Promise((ok) => portReservation.close(ok));
  const endpoint = `http://127.0.0.1:${port}`;
  const env = {
    ...process.env, GIGA_HARNESS_PROFILE: profile, GIGA_HARNESS_NO_DIALOG: '1',
    GIGA_HARNESS_BROWSER_RUNNER: resolve('tools/browser-test.mjs'),
    GIGA_HARNESS_BROWSER_ORIGIN: websiteOrigin,
    WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-address=127.0.0.1 --remote-debugging-port=${port}`,
  };
  const app = launch(exe, [], env);
  await waitFor(async () => {
    if (app.exitCode !== null) throw new Error(`Desktop ended with code ${app.exitCode}`);
    return fetch(endpoint + '/json/version').then((r) => r.ok).catch(() => false);
  }, 35_000, 'WebView2 CDP unavailable');
  browser = await chromium.connectOverCDP(endpoint);
  const webContext = browser.contexts()[0];
  const page = webContext.pages()[0] ?? await webContext.waitForEvent('page', { timeout: 15_000 });
  await page.waitForFunction(() => window.__TAURI_INTERNALS__?.invoke);
  await page.exposeFunction('acceptanceApproval', ({ id, request }) => {
    const current = results.at(-1)?.name;
    const allowed = (current === 'windows-uia' && request.tool === 'computer')
      || (current === 'website' && request.tool === 'browser')
      || (current === 'git' && request.tool === 'git' && ['branch', 'commit'].includes(request.details?.action));
    return invoke(page, 'confirm_action', {
      requestId: id, decision: allowed ? 'allow_once' : { deny: 'Действие отсутствует в плане приёмки' },
    });
  });
  await page.evaluate(async () => {
    const core = window.__TAURI_INTERNALS__;
    const handler = core.transformCallback(({ payload }) => void window.acceptanceApproval(payload), false);
    await core.invoke('plugin:event|listen', { event: 'giga:confirm', target: { kind: 'Any' }, handler });
  });
  assert.equal((await invoke(page, 'bootstrap')).settings.model, model);

  await runCase('website', async (item) => {
    const run = await runDesktop(page, 'Создай минимальный сайт локального счётчика. Файлы index.html и counter.js, без зависимостей. В main заголовок «Счётчик», кнопка #increment и output #count, исходно 0, после клика 1. Загрузи counter.js через script src. Когда файлы готовы, используй Browser Use на /, проверь начальное значение и клик, затем завершай.', {
      directory: site, browserUse: true,
    });
    done(run);
    const browserCheck = await chromium.launch();
    try {
      const fixturePage = await browserCheck.newPage();
      await fixturePage.goto(websiteOrigin);
      assert.equal(await fixturePage.locator('#count').textContent(), '0');
      await fixturePage.locator('#increment').click();
      assert.equal(await fixturePage.locator('#count').textContent(), '1');
      item.browser_tool = run.events.some((event) => event.kind === 'result' && /Browser Use: код выхода 0/.test(event.text));
      assert(item.browser_tool, 'Модель не подтвердила сайт через Browser Use');
    } finally {
      await browserCheck.close();
    }
  });

  await runCase('python-fix', async () => {
    const directory = await fixture('python-fix', {
      'prices.py': 'def total(prices):\n    return prices[0]\n',
      'test_prices.py': 'import unittest\nfrom prices import total\nclass PricesTest(unittest.TestCase):\n    def test_many(self): self.assertEqual(total([2, 3, 5]), 10)\n    def test_empty(self): self.assertEqual(total([]), 0)\n',
    });
    const originalTests = await readFile(join(directory, 'test_prices.py'), 'utf8');
    await assert.rejects(checkPython(directory));
    const run = await runDesktop(page, 'Сначала запусти python_test и посмотри на сбой, затем исправь реализацию total в prices.py, не изменяя test_prices.py. Повтори проверку.', { directory, checks: true });
    done(run);
    assert(checkExits(run).some((code) => code !== 0), 'В журнале отсутствует исходный сбой проверки');
    assert.equal(checkExits(run).at(-1), 0);
    await checkPython(directory);
    assert.equal(await readFile(join(directory, 'test_prices.py'), 'utf8'), originalTests);
  });

  await runCase('function-and-tests', async () => {
    const directory = await fixture('function');
    const run = await runDesktop(page, 'Реализуй в slug.py функцию slug(text): переводи в нижний регистр, заменяй каждую группу символов вне ASCII a-z и 0-9 одним дефисом, обрезай дефисы. Добавь минимум три unit-теста в test_slug.py и запусти python_test.', { directory, checks: true });
    done(run);
    assert.equal(checkExits(run).at(-1), 0);
    assert(await checkPython(directory) >= 3);
    const { stdout } = await execFile('python.exe', ['-c', "from slug import slug; print(slug(' A!b  5. ')); print(slug('---'))"], { cwd: directory });
    assert.equal(stdout.replaceAll('\r\n', '\n'), 'a-b-5\n\n');
  });

  await runCase('resume', async () => {
    const directory = await fixture('resume');
    const prompt = 'Первым инструментом запиши stage1.txt со строкой alpha. Затем прочитай этот файл, запиши stage2.txt со строкой beta и stage3.txt со строкой gamma, проверь список файлов и завершай. Не пропускай шаги.';
    const stopped = await runDesktop(page, prompt, { directory, steps: 2 });
    assert.equal(stopped.stop_reason, 'step_limit');
    assert.equal((await readFile(join(directory, 'stage1.txt'), 'utf8')).trim(), 'alpha');
    const resumed = await runDesktop(page, '', { directory, previous: stopped.id });
    done(resumed);
    assert.equal(resumed.id, stopped.id);
    for (const [name, text] of [['stage1.txt', 'alpha'], ['stage2.txt', 'beta'], ['stage3.txt', 'gamma']]) {
      assert.equal((await readFile(join(directory, name), 'utf8')).trim(), text);
    }
  });

  await runCase('git', async () => {
    const directory = await fixture('git', { 'README.md': 'Fixture\n' });
    const gitCommand = (...args) => execFile('git.exe', args, { cwd: directory, encoding: 'utf8' });
    await gitCommand('init', '-b', 'main');
    await gitCommand('config', 'user.name', 'Giga Harness acceptance');
    await gitCommand('config', 'user.email', 'acceptance@example.invalid');
    await gitCommand('add', 'README.md');
    await gitCommand('commit', '-m', 'Initial fixture');
    await writeFile(join(directory, '.env'), 'FIXTURE_VALUE=example\n');
    await gitCommand('add', '--', '.env');
    done(await runDesktop(page, 'Посмотри статус Git. Создай и переключись на ветку giga-acceptance через инструмент git. Создай change.txt со строкой reviewed. Сделай один коммит с сообщением Acceptance change и только этим файлом. Никаких удалённых операций.', {
      directory, git: true,
    }));
    assert.equal((await gitCommand('branch', '--show-current')).stdout.trim(), 'giga-acceptance');
    assert.equal((await gitCommand('log', '-1', '--format=%s')).stdout.trim(), 'Acceptance change');
    assert.equal((await gitCommand('show', 'HEAD:change.txt')).stdout.trim(), 'reviewed');
    assert.equal((await gitCommand('show', '--format=', '--name-only', 'HEAD')).stdout.trim(), 'change.txt');
    assert.equal((await gitCommand('diff', '--cached', '--name-only')).stdout.trim(), '.env');
  });

  await runCase('worker', async (item) => {
    const directory = await fixture('worker');
    const task = join(temporary, 'worker.json');
    await writeFile(task, JSON.stringify({ task: 'Создай файл worker.txt со строкой worker-studio-accepted и прочитай его для проверки. Затем заверши задачу.' }));
    const { stdout } = await execFile(worker, ['run', task, '--workspace', directory], {
      env, encoding: 'utf8', windowsHide: true, timeout: 9 * 60_000, maxBuffer: 1024 * 1024,
    }).catch((error) => { if (error.stdout) return error; throw error; });
    const run = JSON.parse(stdout);
    item.runs = [{ id: run.id, status: run.status, reason: run.stop_reason, tokens: run.tokens,
      requests: run.steps_used, files: run.changed_files }];
    done(run);
    assert(run.changed_files.includes('worker.txt'));
    assert.equal((await readFile(join(directory, 'worker.txt'), 'utf8')).trim(), 'worker-studio-accepted');
  });

  await runCase('windows-uia', async () => {
    const directory = await fixture('windows-uia');
    const program = launch('powershell.exe', ['-NoProfile', '-NonInteractive', '-Sta', '-File', resolve('src-tauri/src/computer/fixture.ps1')]);
    const findWindow = (title) => waitFor(async () =>
      (await invoke(page, 'computer_windows')).find((window) => window.title === title && window.pid === program.pid),
      15_000, `Окно испытаний не найдено: ${title}`);
    try {
      const window = await findWindow('Giga Harness UIA fixture');
      await invoke(page, 'computer_select', { handle: window.handle, pid: window.pid });
      done(await runDesktop(page, 'Используй только Computer Use в выбранном тестовом окне. Выполни inspect, установи значение поля Fixture edit в giga-studio-uia-ok и вызови Fixture apply. Не взаимодействуй с другими окнами.', {
        directory, computer: true,
      }));
      await findWindow('giga-studio-uia-ok');
      await findWindow('Giga Harness other fixture');
    } finally {
      await invoke(page, 'computer_clear');
      program.kill();
    }
  });
  assert(results.length, 'Неизвестный сценарий приёмки');
  process.exitCode = results.every((item) => item.passed) ? 0 : 1;
} finally {
  if (browser) await browser.close().catch(() => undefined);
  for (const child of children) if (child.exitCode === null) child.kill();
  if (website) await new Promise((ok) => website.close(ok));
  if (/^giga-live-[a-zA-Z0-9]+$/.test(relative(tempRoot, temporary))) {
    await rm(temporary, { recursive: true, force: true, maxRetries: 10, retryDelay: 500 });
  }
}
