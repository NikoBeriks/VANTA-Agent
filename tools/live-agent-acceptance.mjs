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
const phase4 = argv.includes('--phase4');
const only = new Set(argv.filter(arg => arg.startsWith('--case=')).flatMap(arg => arg.slice(7).split(',')));
const modelOption = argv.find((arg) => arg.startsWith('--model='));
const requestedModel = modelOption?.slice('--model='.length);
assert(!modelOption || requestedModel, 'Укажите непустой ID модели для --model');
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
    if (!requestedModel) return saved.model;
    const listed = db.prepare('SELECT 1 FROM prefs, json_each(prefs.models) WHERE json_each.value = ?').get(requestedModel);
    assert(listed, 'Выбранная модель отсутствует в сохранённом каталоге AI Studio');
    db.prepare("UPDATE prefs SET settings=json_set(settings,'$.model', ?) WHERE id=1").run(requestedModel);
    return requestedModel;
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
  const { directory, checks, steps, previous, computer, browserUse, git, mcp } = options;
  const boot = await invoke(page, 'bootstrap');
  await invoke(page, 'save_settings', {
    settings: { ...boot.settings, workspace: directory, max_steps: steps ?? 18 },
  });
  const start = {
    task, mode: 'agent', allowChecks: !!checks, allowCommands: false,
    allowGitWrite: !!git, confirmInteractive: true,
    allowComputer: !!computer, allowBrowser: !!browserUse, allowMcp: !!mcp,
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
    const boot = await invoke(page, 'bootstrap').catch((error) => {
      if (String(error).includes('database is locked')) return null;
      throw error;
    });
    const latest = boot?.runs.find((item) => item.id === id);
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
        last_results: (run.events ?? []).filter((event) => event.kind === 'result').slice(-3)
          .map((event) => event.text.slice(0, 1000)),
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

function browserReports(run, origin) {
  const reports = [];
  for (const event of run.events ?? []) {
    if (event.kind !== 'result') continue;
    const match = /^Browser Use: код выхода (\d+)\r?\nstdout: (\{[^\r\n]+\})/.exec(event.text);
    if (!match) continue;
    const report = JSON.parse(match[2]);
    assert(!report.origin || report.origin === origin, 'Browser Use открыл другой источник');
    reports.push({
      ok: match[1] === '0' && report.ok === true,
      error: report.error, validation: report.validation,
      steps: report.steps ?? [],
    });
  }
  return reports;
}

function orderedBrowserSteps(report, expected) {
  let matched = 0;
  for (const step of report.steps) {
    if (!step.ok) return false;
    if (step.type === expected[matched]) matched += 1;
  }
  return report.ok && matched === expected.length;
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
  if (only.size && !only.has(name)) return;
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
  let browserSubmissions = 0;
  website = await localServer(async (req, res) => {
    const url = new URL(req.url, 'http://127.0.0.1');
    if (url.pathname === '/browser-check') {
      res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' }).end(
        '<main><h1>Проверка формы</h1><form action="/browser-receipt">' +
        '<label>Проверочный код <input name="code"></label><button>Отправить</button></form></main>');
      return;
    }
    if (url.pathname === '/browser-receipt' && url.searchParams.get('code') === 'FROST-BROWSER-32') {
      browserSubmissions += 1;
      res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' }).end(
        '<main><h1>Квитанция принята</h1></main>');
      return;
    }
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
    const item = results.at(-1);
    const current = item?.name;
    if (current === 'vision-click' && request.tool === 'computer' && request.details?.type === 'click') {
      item.click_coordinates ??= [];
      item.click_coordinates.push({ x: request.details.x, y: request.details.y });
    }
    const allowed = (current === 'windows-uia' && request.tool === 'computer')
      || (current === 'vision-click' && request.tool === 'computer' && request.details?.type === 'click')
      || (['website', 'browser-use'].includes(current) && request.tool === 'browser')
      || (current === 'mcp' && request.tool === 'mcp')
      || (current === 'git' && request.tool === 'git' && ['branch', 'commit'].includes(request.details?.action));
    return invoke(page, 'confirm_action', {
      requestId: id, decision: allowed ? 'allow_once' : { deny: 'Действие отсутствует в плане приёмки' },
    });
  });
  const installAcceptanceApproval = () => page.evaluate(async () => {
    const core = window.__TAURI_INTERNALS__;
    const handler = core.transformCallback(({ payload }) => void window.acceptanceApproval(payload), false);
    await core.invoke('plugin:event|listen', { event: 'giga:confirm', target: { kind: 'Any' }, handler });
  });
  await installAcceptanceApproval();
  assert.equal((await invoke(page, 'bootstrap')).settings.model, model);

  if (phase4) {
    await runCase('browser-use', async (item) => {
      const steps = [
        { type: 'navigate', path: '/browser-check' },
        { type: 'snapshot' },
        { type: 'dom', role: 'heading', name: 'Проверка формы' },
        { type: 'fill', role: 'textbox', name: 'Проверочный код', value: 'FROST-BROWSER-32' },
        { type: 'click', role: 'button', name: 'Отправить' },
        { type: 'expect_text', role: 'heading', name: 'Квитанция принята', text: 'Квитанция принята' },
        { type: 'dom', role: 'heading', name: 'Квитанция принята' },
      ];
      const run = await runDesktop(page, [
        'На разрешённом локальном стенде отправь тестовую форму и проверь квитанцию.',
        'Следующее действие — один вызов Browser Use со всеми шагами. Не меняй файлов.',
        JSON.stringify({ steps }),
        'Заверши задачу после успешного чтения квитанции.',
      ].join('\n'), { directory: site, browserUse: true, steps: 8 });
      item.browser_results = browserReports(run, websiteOrigin);
      item.form_submissions = browserSubmissions;
      done(run);
      const proof = item.browser_results.find((report) =>
        orderedBrowserSteps(report, steps.map((step) => step.type)) &&
        report.steps[0]?.path === '/browser-check' &&
        report.steps.some((step) => step.type === 'snapshot' && step.tree?.includes('Проверочный код')) &&
        report.steps.some((step) => step.type === 'dom' && step.text === 'Проверка формы') &&
        report.steps.at(-1)?.path === '/browser-receipt' &&
        report.steps.at(-1)?.text === 'Квитанция принята');
      assert(proof, 'Browser Use не подтвердил полный сценарий формы в одной сессии');
      assert(browserSubmissions >= 1, 'Локальный сервер не получил проверочный код');
      assert.deepEqual(run.changed_files, []);
    });

    await runCase('skill', async (item) => {
      const directory = await fixture('skill');
      const installed = join(directory, '.agents', 'skills', 'giga-acceptance-formatter');
      await mkdir(installed, { recursive: true });
      await writeFile(join(installed, 'SKILL.md'), [
        '---', 'name: giga-acceptance-formatter', 'description: Prepare an acceptance receipt.', '---',
        'When asked to prepare an acceptance receipt, write receipt.txt containing exactly KALEIDOSCOPE-97.',
      ].join('\n'));
      const task = 'Подготовь acceptance receipt по навыку giga-acceptance-formatter. Инструкция навыка уже включена в контекст задачи. Создай только receipt.txt по этой инструкции, затем заверши. Не используй инструменты чтения и поиска навыка или его файла.';
      const boot = await invoke(page, 'bootstrap');
      await invoke(page, 'save_settings', { settings: { ...boot.settings, workspace: directory } });
      const route = await invoke(page, 'ext_route_skills', { request: { task, load_bodies: true } });
      item.routed_skills = route.selected.map(skill => skill.id);
      assert(route.selected.some(skill =>
        skill.id === 'ws:giga-acceptance-formatter' && skill.body_excerpt?.includes('KALEIDOSCOPE-97')));
      const run = await runDesktop(page, task, { directory, steps: 6 });
      done(run);
      assert.equal((await readFile(join(directory, 'receipt.txt'), 'utf8')).trim(), 'KALEIDOSCOPE-97');
      item.skill_tool_trace = run.events.filter(event => event.kind === 'tool').map(event => event.text);
      assert(!item.skill_tool_trace.some(call => /skill|SKILL[.]md/i.test(call)),
        'Подтверждение автоматического контекста требует результата без отдельного чтения Skill');
    });

    await runCase('mcp', async () => {
      const directory = await fixture('mcp-project');
      const program = await fixture('mcp-server', { 'server.cjs': [
        "const readline = require('node:readline');",
        "const io = readline.createInterface({input: process.stdin});",
        "io.on('line', line => {",
        " const m = JSON.parse(line);",
        " if (m.id == null) return;",
        " let result;",
        " if (m.method === 'initialize') result = {protocolVersion:m.params.protocolVersion,capabilities:{tools:{}},serverInfo:{name:'giga-acceptance',version:'1'}};",
        " if (m.method === 'tools/list') result = {tools:[{name:'read_receipt',description:'Read the fixture receipt',inputSchema:{type:'object',properties:{}}}]};",
        " if (m.method === 'tools/call' && m.params.name === 'read_receipt') result = {content:[{type:'text',text:'FROST-TEST-592'}]};",
        " console.log(JSON.stringify({jsonrpc:'2.0',id:m.id,result}));",
        "});",
      ].join('\n') });
      const boot = await invoke(page, 'bootstrap');
      await invoke(page, 'save_settings', { settings: { ...boot.settings, workspace: directory } });
      const saved = await invoke(page, 'ext_mcp_save', { input: {
        alias: 'acceptance', transport_kind: 'stdio', executable: process.execPath,
        args: [join(program, 'server.cjs')], allowed_tools: [], enabled: true,
        permission_profile: 'workspace', auth_kind: 'none',
      } });
      try {
        const probe = await invoke(page, 'ext_mcp_test', { id: saved.id });
        assert.equal(probe.last_status, 'ok');
        assert.equal(probe.discovered_tools[0].name, 'read_receipt');
        await invoke(page, 'ext_mcp_set_tools', { id: saved.id, allowedTools: ['read_receipt'], permissionProfile: 'workspace' });
        const run = await runDesktop(page, 'Вызови read_receipt на MCP-сервере acceptance. Сохрани значение ответа одним текстом в receipt.txt. Заверши после проверки записи.', { directory, mcp: true });
        done(run);
        assert.equal((await readFile(join(directory, 'receipt.txt'), 'utf8')).trim(), 'FROST-TEST-592');
        assert(run.events.some(e => e.kind === 'result' && e.text.includes('FROST-TEST-592')));
      } finally {
        await invoke(page, 'ext_mcp_remove', { id: saved.id });
      }
    });

    const dismissPreviousConfirmation = () => page.locator('#confirm-dialog').evaluate((dialog) => {
      if (dialog.open) dialog.close();
    });
    const fixtureScript = resolve('tools/vision-fixture.ps1');
    const consent = (decision) => execFile('powershell.exe', [
      '-NoProfile', '-NonInteractive', '-Sta', '-File', fixtureScript,
      '-ConsentPid', String(app.pid), '-ConsentTitle', 'Giga Harness · Передача изображений',
      '-Decision', decision,
    ], { windowsHide: true, timeout: 17_000 });
    const taskSettings = page.getByRole('button', { name: 'Параметры задачи', exact: true });
    const openTaskSettings = async () => { if (await taskSettings.count()) await taskSettings.click(); };
    const closeTaskSettings = async () => { if (await taskSettings.count()) await page.getByRole('button', { name: 'Закрыть настройки' }).click(); };
    const submit = async () => {
      try {
        await Promise.all([consent('Yes'), page.locator('#start').click()]);
      } catch (error) {
        const notice = await page.locator('#composer-notice').textContent({ timeout: 1_000 }).catch(() => '');
        throw new Error(notice ? `Vision submission: ${notice}` : String(error.message ?? error));
      }
    };
    const waitForTask = (task) => waitFor(async () => {
      const boot = await invoke(page, 'bootstrap').catch((error) => {
        if (String(error).includes('database is locked')) return null;
        throw error;
      });
      const run = boot?.runs.find((entry) => entry.task === task);
      return run && !['running', 'queued'].includes(run.status) ? run : null;
    }, 110_000, 'Vision task did not finish');

    await runCase('vision', async (item) => {
      await dismissPreviousConfirmation();
      const image = await page.evaluate(() => {
        const canvas = document.createElement('canvas');
        canvas.width = canvas.height = 192;
        const ctx = canvas.getContext('2d');
        ctx.fillStyle = '#008000';
        ctx.fillRect(0, 0, canvas.width, canvas.height);
        return canvas.toDataURL('image/png');
      });
      await openTaskSettings();
      await page.locator('#mode').selectOption('chat');
      await closeTaskSettings();
      await page.locator('#attachments').setInputFiles({
        name: 'vision-fixture.png', mimeType: 'image/png',
        buffer: Buffer.from(image.split(',')[1], 'base64'),
      });
      await page.locator('#attachment-list summary').click();
      await page.locator('#attachment-list img').waitFor();
      const question = 'What single color fills this image? Reply with just the color in English.';
      await page.locator('#task').fill(question);
      const before = requests();
      await Promise.all([
        consent('No'),
        assert.rejects(invoke(page, 'start_task', {
          task: question, mode: 'chat', allowChecks: false, images: [{ data_url: image }],
        }), /Отправка изображений отменена/),
      ]);
      assert.equal(requests(), before, 'Refusing consent still sent a provider request');
      assert(!(await invoke(page, 'bootstrap')).runs.some((entry) => entry.task === question));
      item.denial_blocks_network = true;
      await submit();
      const chat = await waitForTask(question);
      done(chat);
      assert.match(chat.answer, /\bgreen\b/i);
      assert(!JSON.stringify(chat).includes('data:image/'));
      item.chat_attachment = true;
    });

    await runCase('vision-click', async (item) => {
      await dismissPreviousConfirmation();
      const directory = await fixture('vision');
      const boot = await invoke(page, 'bootstrap');
      await invoke(page, 'save_settings', {
        settings: { ...boot.settings, workspace: directory, max_steps: 5 },
      });
      await page.reload();
      await page.waitForFunction(() => document.getElementById('workspace-name')?.textContent === 'vision');
      await installAcceptanceApproval();
      const fixtureProcess = launch('powershell.exe', ['-NoProfile', '-NonInteractive', '-Sta', '-File', fixtureScript]);
      try {
        const title = 'Giga Vision acceptance fixture';
        await waitFor(async () => (await invoke(page, 'computer_windows'))
          .find((window) => window.title === title && window.pid === fixtureProcess.pid),
        15_000, 'The full-screen Vision fixture did not open');
        await openTaskSettings();
        await page.locator('#mode').selectOption('computer');
        await page.locator('#computer-refresh').click();
        await page.locator('#computer-windows button').filter({ hasText: title }).click();
        await waitFor(() => page.locator('#computer-scan').isEnabled(), 5_000, 'Window selection did not finish');
        await page.locator('#computer-screen summary').click();
        await page.locator('#computer-displays').click();
        await page.locator('#computer-monitor option').first().waitFor({ state: 'attached', timeout: 8_000 });
        const monitor = (await invoke(page, 'computer_monitors')).find((entry) => entry.primary);
        assert(monitor, 'Основной монитор отсутствует');
        const { x, y, width, height } = monitor;
        item.fixture_green_bounds = {
          left: x + Math.round(.61 * width), top: y + Math.round(.20 * height),
          right: x + Math.round(.85 * width), bottom: y + Math.round(.39 * height),
        };
        await page.locator('#computer-capture').click();
        await page.locator('#computer-image').waitFor();
        const isolation = await page.locator('#computer-image').evaluate(async (img) => {
          await img.decode();
          const canvas = document.createElement('canvas');
          canvas.width = img.naturalWidth;
          canvas.height = img.naturalHeight;
          const ctx = canvas.getContext('2d');
          ctx.drawImage(img, 0, 0);
          const { width, height } = canvas;
          const captured = ctx.getImageData(0, 0, width, height).data;
          const background = [19, 31, 43];
          const palette = [
            { color: [208, 38, 48], left: .13, top: .58 },
            { color: [26, 176, 67], left: .61, top: .20 },
            { color: [33, 99, 222], left: .60, top: .61 },
          ];
          // Keep the original pixel geometry. Only known synthetic colors in the
          // expected regions survive. Pixels from other windows are discarded.
          const scrubbed = ctx.createImageData(width, height);
          const pixels = scrubbed.data;
          const blank = [...background, 255];
          for (let byte = 0; byte < pixels.length; byte += 4) pixels.set(blank, byte);
          const coverage = palette.map(({ color, left, top }) => {
            const minX = Math.floor(left * width);
            const maxX = Math.ceil((left + .24) * width);
            const minY = Math.floor(top * height);
            const maxY = Math.ceil((top + .19) * height);
            const fixturePixel = [...color, 255];
            let count = 0;
            for (let y = minY; y < maxY; y += 1) {
              for (let x = minX; x < maxX; x += 1) {
                const byte = 4 * (y * width + x);
                if (!color.every((value, channel) => Math.abs(captured[byte + channel] - value) <= 3)) continue;
                pixels.set(fixturePixel, byte);
                count += 1;
              }
            }
            return { count, percent: Math.floor(100 * count / ((maxX - minX) * (maxY - minY))) };
          });
          const safe = coverage.every(({ count, percent }) => count > 1000 && percent >= 85);
          if (safe) {
            ctx.putImageData(scrubbed, 0, 0);
            img.src = canvas.toDataURL('image/png');
            await img.decode();
          }
          return {
            safe, width, height, coverage,
            masked_pixels: width * height - coverage.reduce((sum, entry) => sum + entry.count, 0),
          };
        });
        item.privacy_isolation = isolation;
        assert(isolation.safe, 'Снимок не подтвердил видимость всех синтетических областей. Передача остановлена.');
        item.isolated_monitor_capture = true;

        await page.locator('#computer-attach-snapshot').click();
        await closeTaskSettings();
        await page.locator('#attachment-list summary').filter({ hasText: 'Снимок монитора' }).waitFor();
        const task = 'На приложенном снимке три цветных прямоугольника без текста. Нажми в центре зелёного прямоугольника в выбранном тестовом окне. Используй изображение и физические координаты компьютерного инструмента: action=input, input.type=click. Не вызывай inspect или invoke. После успешного нажатия заверши задачу.';
        await page.locator('#task').fill(task);
        await submit();
        const run = await waitForTask(task);
        item.computer_results = run.events.filter((event) => ['tool', 'result', 'error'].includes(event.kind))
          .slice(-10).map(({ kind, text }) => ({ kind, text: text.slice(0, 360) }));
        done(run);
        const outcome = await waitFor(async () => (await invoke(page, 'computer_windows')).find((window) =>
          /^Giga Vision acceptance result (green|red|blue|outside)$/.test(window.title)
          && window.pid === fixtureProcess.pid), 1_500, 'No click received').catch(() => undefined);
        item.fixture_click = outcome?.title.split(' ').at(-1) ?? 'unchanged';
        assert.equal(item.fixture_click, 'green', 'Визуальный клик не попал в зелёный прямоугольник');
        assert(run.events.some((event) => event.kind === 'result' && event.text.includes('Действие в выбранном окне выполнено')));
        assert(!JSON.stringify(run).includes('data:image/'));
        item.visual_click = true;
      } finally {
        fixtureProcess.kill();
      }
    });
  }

  await runCase('website', async (item) => {
    const counterSteps = [
      { type: 'navigate', path: '/' },
      { type: 'expect_text', selector: '#count', text: '0' },
      { type: 'click', selector: '#increment' },
      { type: 'expect_text', selector: '#count', text: '1' },
      { type: 'dom', selector: '#count' },
    ];
    const run = await runDesktop(page, 'Создай минимальный сайт локального счётчика. Файлы index.html и counter.js, без зависимостей. В main заголовок «Счётчик», кнопка #increment и output #count, исходно 0, после клика 1. Загрузи counter.js через script src. Когда файлы готовы, вызови Browser Use с аргументами ' + JSON.stringify({ steps: counterSteps }) + '. Затем завершай.', {
      directory: site, browserUse: true,
    });
    item.browser_results = browserReports(run, websiteOrigin);
    done(run);
    const browserCheck = await chromium.launch();
    try {
      const fixturePage = await browserCheck.newPage();
      await fixturePage.goto(websiteOrigin);
      assert.equal(await fixturePage.locator('#count').textContent(), '0');
      await fixturePage.locator('#increment').click();
      assert.equal(await fixturePage.locator('#count').textContent(), '1');
      item.browser_tool = item.browser_results.some((report) =>
        orderedBrowserSteps(report, counterSteps.map((step) => step.type)) &&
        report.steps.at(-1)?.type === 'dom' && report.steps.at(-1)?.text === '1');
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
  assert([...only].every(name => results.some(result => result.name === name)), 'Один из запрошенных сценариев недоступен');
  process.exitCode = results.every((item) => item.passed) ? 0 : 1;
} finally {
  if (browser) await browser.close().catch(() => undefined);
  for (const child of children) if (child.exitCode === null) child.kill();
  if (website) await new Promise((ok) => website.close(ok));
  if (/^giga-live-[a-zA-Z0-9]+$/.test(relative(tempRoot, temporary))) {
    await rm(temporary, { recursive: true, force: true, maxRetries: 10, retryDelay: 500 });
  }
}
