import { chromium } from '@playwright/test';
import { execFile, spawn } from 'node:child_process';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import assert from 'node:assert/strict';
import { promisify } from 'node:util';

const exe = resolve(process.argv[2] ?? 'src-tauri/target/release/giga-harness.exe');
const screenshots = resolve(process.argv[3] ?? 'docs/screenshots');
const temporary = await mkdtemp(join(tmpdir(), 'giga-desktop-'));
const profile = join(temporary, 'profile');
const workspace = join(temporary, 'workspace');
await mkdir(screenshots, { recursive: true });
await mkdir(workspace);
await writeFile(join(workspace, 'answer.txt'), 'bad\n');
await writeFile(join(workspace, 'test_answer.py'), [
  'import unittest', 'from pathlib import Path',
  'class Answer(unittest.TestCase):',
  " def test_answer(self): self.assertEqual(Path('answer.txt').read_text().strip(), 'good')",
].join('\n'));
const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const active = [];
const errors = [];
const runFile = promisify(execFile);

async function unusedPort() {
  const listener = createServer();
  await new Promise((resolve, reject) => {
    listener.once('error', reject);
    listener.listen(0, '127.0.0.1', resolve);
  });
  const { port } = listener.address();
  await new Promise((resolve) => listener.close(resolve));
  return port;
}

async function start() {
  const port = await unusedPort();
  const url = 'http://127.0.0.1:' + port;
  const launchedAt = performance.now();
  const process = spawn(exe, ['--workspace=' + workspace], {
    env: { ...globalThis.process.env, GIGA_HARNESS_PROFILE: profile,
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: '--remote-debugging-port=' + port + ' --remote-debugging-address=127.0.0.1' },
    stdio: 'ignore',
  });
  active.push(process);
  let launchError;
  process.once('error', (error) => { launchError = error; });
  let ready = false;
  for (let attempt = 0; attempt < 120; attempt += 1) {
    if (launchError) throw launchError;
    if (process.exitCode !== null) throw Error('Настольное приложение завершилось: ' + process.exitCode);
    try {
      if ((await fetch(url + '/json/version')).ok) { ready = true; break; }
    } catch { }
    await pause(250);
  }
  assert(ready, 'WebView2 не открыл диагностику изолированного профиля');
  const browser = await chromium.connectOverCDP(url);
  const context = browser.contexts()[0];
  const page = context.pages()[0] ?? await context.waitForEvent('page', { timeout: 15_000 });
  await page.waitForLoadState('domcontentloaded');
  await page.locator('#app, .app-shell, main').first().waitFor({ state: 'visible', timeout: 15_000 });
  page.on('pageerror', (error) => errors.push(error.message));
  return { process, browser, page, startupMs: Math.round(performance.now() - launchedAt) };
}

async function close(instance) {
  const closed = new Promise((resolve) => instance.process.once('exit', resolve));
  await instance.browser.close().catch(() => undefined);
  instance.process.kill();
  await Promise.race([closed, pause(3_000)]);
  await pause(1000);
}
const button = (page, name) => page.getByRole('button', { name, exact: true });

async function nativeWindow() {
  const { hwnd, pid } = JSON.parse(await readFile(join(profile, 'desktop.owner.json'), 'utf8'));
  assert(Number.isSafeInteger(hwnd) && hwnd > 0, 'Ожидался HWND тестового окна');
  assert(active.some((instance) => instance.pid === pid), 'Владелец HWND должен быть тестовым процессом');
  const script = [
    'Add-Type -Name GigaAcceptance -Namespace Giga -MemberDefinition @\'',
    '[System.Runtime.InteropServices.DllImport("user32.dll")] public static extern bool IsIconic(System.IntPtr hwnd);',
    '[System.Runtime.InteropServices.DllImport("user32.dll")] public static extern bool IsZoomed(System.IntPtr hwnd);',
    '\'@',
    '$hwnd = [IntPtr]' + hwnd,
    '[PSCustomObject]@{ minimized = [Giga.GigaAcceptance]::IsIconic($hwnd); maximized = [Giga.GigaAcceptance]::IsZoomed($hwnd) } | ConvertTo-Json -Compress',
  ].join('\n');
  const { stdout } = await runFile('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', script], { windowsHide: true });
  return JSON.parse(stdout);
}

async function verifyWindowControls(page) {
  await button(page, 'Развернуть').click();
  await button(page, 'Восстановить размер').waitFor();
  assert.equal((await nativeWindow()).maximized, true, 'Развёртывание должно изменить HWND');
  await button(page, 'Восстановить размер').click();
  await button(page, 'Развернуть').waitFor();
  assert.equal((await nativeWindow()).maximized, false, 'Восстановление должно изменить HWND');
  await button(page, 'Свернуть').click();
  assert.equal((await nativeWindow()).minimized, true, 'Сворачивание должно изменить HWND');
  const duplicate = spawn(exe, [], {
    env: { ...process.env, GIGA_HARNESS_PROFILE: profile, GIGA_HARNESS_NO_DIALOG: '1' },
    stdio: 'ignore',
  });
  active.push(duplicate);
  const exit = new Promise((resolve, reject) => {
    duplicate.once('exit', resolve);
    duplicate.once('error', reject);
  });
  assert.equal(await Promise.race([exit, pause(10_000)]), 0, 'Повторный запуск должен восстановить свёрнутое окно');
  assert.equal((await nativeWindow()).minimized, false);
}

async function closeByWindowButton(instance) {
  const exit = new Promise((resolve) => instance.process.once('exit', resolve));
  await instance.page.locator('#window-close').evaluate((control) => control.click()).catch(() => undefined);
  assert.equal(await Promise.race([exit, pause(10_000)]), 0, 'Кнопка закрытия должна завершить процесс');
  await instance.browser.close().catch(() => undefined);
}

try {
  const first = await start();
  const { page } = first;
  await page.getByRole('dialog', { name: 'Настройка Giga Harness' }).waitFor();
  await page.screenshot({path:join(screenshots, 'windows-onboarding.png')});
  await button(page, 'Перейти в приложение').click();
  await verifyWindowControls(page);
  await button(page, 'Настройки').click();
  await page.locator('[data-action="demo"]').click();
  await page.locator('#provider-message').getByText('Подключено.', {exact:false}).waitFor();
  if (await page.locator('#settings-dialog').isVisible()) await page.keyboard.press('Escape');
  await page.waitForFunction(() => document.querySelector('#model').value === 'giga-harness-mock');

  const task = page.getByRole('textbox', { name: 'Задание' });
  await task.fill('GIGA_FIXTURE_TEST исправь тест в выбранной папке');
  await page.locator('#allow-checks').check();
  await button(page, 'Запустить задачу').click();
  await page.getByText('Тестовый сценарий обработан.', { exact: false }).first().waitFor({ timeout: 30_000 });
  assert.equal(await readFile(join(workspace, 'answer.txt'), 'utf8'), 'good\n');
  await page.screenshot({path:join(screenshots, 'windows-agent.png')});

  await button(page, 'Настройки').click();
  await button(page, 'Оформление').click();
  await button(page, 'Violet').click();
  await page.screenshot({path:join(screenshots, 'windows-theme.png')});
  const accent = await page.locator('html').evaluate((node) => getComputedStyle(node).getPropertyValue('--accent').trim());
  assert.equal(accent, '#c4a8f4');
  await close(first);

  const second = await start();
  await second.page.waitForFunction(() => document.querySelector('#model').value === 'giga-harness-mock');
  assert.equal(await second.page.locator('html').evaluate((node) => getComputedStyle(node).getPropertyValue('--accent').trim()), '#c4a8f4');
  await second.page.getByText('GIGA_FIXTURE_TEST исправь тест', {exact:false}).first().waitFor();
  await closeByWindowButton(second);
  assert.deepEqual(errors, []);
  console.log(JSON.stringify({ status:'passed', startup_ms:first.startupMs, restart_ms:second.startupMs, window_controls:'passed', screenshots }));
} finally {
  for (const process of active) if (process.exitCode === null) process.kill();
  await rm(temporary, { recursive:true, force:true, maxRetries:8, retryDelay:400 });
}
