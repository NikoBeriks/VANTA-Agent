import { expect, test } from '@playwright/test';

test.beforeEach(async ({ page }) => {
  await page.addInitScript(() => {
    Object.defineProperty(globalThis, 'isTauri', { value: true });
    const seed = {
      settings: { source: 'mock', model: 'test-model', workspace: 'C:/Fixture', theme: 'obsidian', scope: 'GIGACHAT_API_PERS', options: { streaming: true } },
      connected: true,
      models: ['test-model'],
      runs: [],
    };
    let respond: ((e: unknown) => void) | undefined;
    let callbackId = 0;
    const callbacks = new Map<number, (e: unknown) => void>();
    Object.defineProperty(window, '__TAURI_INTERNALS__', { value: {
      transformCallback: (callback: (e: unknown) => void) => {
        callbacks.set(++callbackId, callback);
        return callbackId;
      },
      invoke: async (name: string, args: Record<string, unknown> = {}) => {
        switch (name) {
          case 'plugin:event|listen':
            respond = callbacks.get(Number(args.handler));
            return 1;
          case 'bootstrap': return seed;
          case 'save_settings': return;
          case 'git_view': return '## main';
          case 'computer_windows':
            return [{ handle: '9', pid: 7, title: 'Тестовое окно' }];
          case 'computer_select':
            if (args.handle !== '9' || args.pid !== 7) throw Error('Wrong fixture window');
            return;
          case 'computer_inspect':
            return { elements: [{ id: 'test-action', name: 'Тестовое действие', kind: 'Button', automation_id: 'button', depth: 1, enabled: true, can_invoke: true, can_set_value: false }], truncated: false };
          case 'computer_invoke':
            if (args.id !== 'test-action') throw Error('Wrong fixture element');
            return;
          case 'computer_clear': return;
          case 'start_task':
            window.setTimeout(() => {
              respond?.({ payload: { id: 'test-1', kind: 'tool', text: 'Чтение файла' } });
              respond?.({ payload: { id: 'test-1', kind: 'delta', text: 'Тестовый ' } });
              respond?.({ payload: { id: 'test-1', kind: 'final', text: 'Тестовый результат' } });
            }, 40);
            return 'test-1';
          default: throw Error('Unexpected test IPC: ' + name);
        }
      },
    } });
  });
});

test('task shows tool output and final streaming answer from IPC', async ({ page }) => {
  await page.goto('/');
  await expect(page.getByRole('combobox', { name: 'Модель' })).toBeEnabled();
  await page.getByRole('textbox', { name: 'Задание' }).fill('Проверь тестовый проект');
  await page.getByRole('button', { name: 'Запустить задачу' }).click();
  await expect(page.getByText('Тестовый результат')).toBeVisible();
  await expect(page.getByText('Чтение файла', { exact: true }).first()).toBeVisible();
  await page.screenshot({ path: test.info().outputPath('workspace-stream.png') });
});

test('theme preview survives reload', async ({ page }) => {
  await page.goto('/');
  await page.getByRole('button', { name: 'Настройки' }).click();
  await page.getByRole('button', { name: 'Оформление' }).click();
  await page.getByRole('button', { name: 'Violet' }).click();
  await page.screenshot({ path: test.info().outputPath('settings-violet.png') });
  await expect(page.locator('html')).toHaveCSS('--accent', '#c4a8f4');
  await page.reload();
  await expect(page.locator('html')).toHaveCSS('--accent', '#c4a8f4');
});


test('Windows inspector requests explicit selection before applying an action', async ({ page }) => {
  await page.goto('/');
  await page.getByRole('combobox', { name: 'Режим работы' }).selectOption('computer');
  await page.getByRole('button', { name: 'Получить список окон' }).click();
  await page.getByRole('button', { name: 'Тестовое окно' }).click();
  await page.getByRole('button', { name: 'Нажать', exact: true }).click();
  await expect(page.getByText('Нажатие передано в «Тестовое окно»')).toBeVisible();
  await page.getByRole('button', { name: 'Закрыть управление Windows' }).click();
  await expect(page.getByRole('dialog')).toHaveCount(0);
});

test('wallpaper is restored from local storage after reload', async ({ page }) => {
  await page.goto('/');
  await page.getByRole('button', { name: 'Настройки' }).click();
  await page.getByRole('button', { name: 'Оформление' }).click();
  const image = await page.evaluate(() => {
    const canvas = document.createElement('canvas');
    canvas.width = canvas.height = 8;
    const context = canvas.getContext('2d')!;
    context.fillStyle = '#0ef';
    context.fillRect(0, 0, canvas.width, canvas.height);
    return canvas.toDataURL('image/png').split(',')[1];
  });
  const png = Buffer.from(image, 'base64');
  await page.locator('#wallpaper-input').setInputFiles({ name: 'wallpaper.png', mimeType: 'image/png', buffer: png });
  await expect(page.getByText('Фон сохранён на устройстве')).toBeVisible();
  await expect(page.locator('#wallpaper')).toHaveCSS('background-image', /blob:/);
  await page.reload();
  await expect(page.locator('#wallpaper')).toHaveCSS('background-image', /blob:/);
});

test('desktop layout keeps primary controls visible when panels resize', async ({ page }) => {
  await page.setViewportSize({ width: 900, height: 665 });
  await page.goto('/');
  const divider = page.getByRole('separator', { name: 'Ширина навигации' });
  await divider.press('ArrowLeft');
  await expect(divider).toHaveAttribute('aria-valuenow', '218');
  await page.reload();
  await expect(divider).toHaveAttribute('aria-valuenow', '218');
  await page.getByRole('button', { name: 'Инспектор' }).click();
  await expect(page.getByRole('textbox', { name: 'Задание' })).toBeVisible();
});

test('clicking the composer preserves the inspector selection', async ({ page }) => {
  await page.goto('/');
  const plan = page.getByRole('button', { name: 'План', exact: true });
  await expect(plan).toHaveAttribute('aria-pressed', 'true');
  await page.screenshot({ path: test.info().outputPath('workspace-home.png'), animations: 'disabled' });
  await page.getByRole('textbox', { name: 'Задание' }).click();
  await expect(plan).toHaveAttribute('aria-pressed', 'true');
});