import { expect, test } from '@playwright/test';

test.beforeEach(async ({ page }) => {
  await page.addInitScript(() => {
    Object.defineProperty(globalThis, 'isTauri', { value: true });
    const scenario = new URLSearchParams(location.search).get('scenario');
    const seed = {
      settings: {
        source: 'mock', model: 'test-model', workspace: ['projectless', 'auto'].includes(scenario ?? '') ? '' : 'C:/Fixture', theme: 'obsidian', scope: 'GIGACHAT_API_PERS',
        options: { streaming: true }, recent_workspaces: scenario === 'projects' ? ['C:/Fixture', 'C:/Other'] : [],
      },
      connected: true,
      models: ['test-model'],
      vision_models: scenario === 'vision' ? ['test-model'] : [],
      runs: scenario === 'artifacts' ? [{ id: 'output-run', task: 'Создать отчёт', mode: 'agent', status: 'done', answer: 'Готово', events: [], artifacts: ['report.md'] }] : [],
    };
    let respond: ((e: unknown) => void) | undefined;
    let chatTurn = 0;
    let callbackId = 0;
    let maximized = false;
    let minimized = false;
    let studioKeys = scenario === 'keys' ? [{
      id: 'existing', name: 'Основной профиль', is_primary: true, checked_at: 1700000000,
      requests: 17, failed_requests: 1, tokens: 2000, usage_reports: 16, cooldown_until: null,
    }] : [];
    if (scenario === 'keys') seed.settings.source = 'studio';
    if (scenario === 'vision') {
      seed.settings.source = 'studio';
      seed.models.push('text-model');
    }
    const callbacks = new Map<number, (e: unknown) => void>();
    Object.defineProperty(window, '__TAURI_INTERNALS__', { value: {
      metadata: { currentWindow: { label: 'main' } },
      transformCallback: (callback: (e: unknown) => void) => {
        callbacks.set(++callbackId, callback);
        return callbackId;
      },
      invoke: async (name: string, args: Record<string, unknown> = {}) => {
        switch (name) {
          case 'plugin:event|listen':
            if (args.event === 'giga:event') respond = callbacks.get(Number(args.handler));
            return 1;
          case 'bootstrap': return seed;
          case 'search_history':
            return args.query === 'архивная деталь' ? [{ id: 'old-run', task: 'Старый диалог', status: 'done' }] : [];
          case 'open_history_run':
            if (args.id !== 'old-run') throw Error('Wrong history entry');
            return { id: 'old-run', task: 'Старый диалог', status: 'done', mode: 'chat', answer: 'Архивная деталь', events: [] };
          case 'save_settings':
            if (scenario === 'limits') {
              const settings = args.settings as { max_steps: number; token_limit: number };
              if (settings.max_steps !== 12 || settings.token_limit !== 3000) throw Error('Wrong limits');
            }
            if (scenario === 'projects') {
              const settings = args.settings as typeof seed.settings & { instructions?: string };
              if (settings.workspace !== 'C:/Other' || settings.recent_workspaces[0] !== 'C:/Other') throw Error('Wrong recent project');
              if (settings.instructions && settings.instructions !== 'Пиши итог по-русски') throw Error('Wrong agent instructions');
            }
            return;
          case 'studio_keys': return studioKeys;
          case 'studio_key_add':
            if (args.name !== 'Резервный профиль' || args.key !== 'fixture-key') throw Error('Wrong new profile');
            studioKeys = [...studioKeys, { id: 'new-key', name: String(args.name), is_primary: false, checked_at: 1700000000, requests: 1, failed_requests: 0, tokens: 0, usage_reports: 0, cooldown_until: null }];
            return studioKeys;
          case 'plugin:window|is_maximized': return maximized;
          case 'plugin:window|is_minimized': return minimized;
          case 'plugin:window|minimize': minimized = true; return;
          case 'plugin:window|toggle_maximize': maximized = !maximized; return;
          case 'git_view': return '## main';
          case 'artifact_action':
            if (scenario !== 'artifacts' || args.id !== 'output-run' || args.path !== 'report.md' || args.action !== 'reveal') throw Error('Wrong artifact action');
            return 'Расположение файла открыто';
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
            if (scenario === 'auto' && (args.mode !== 'auto' || args.allowChecks || args.allowCommands || args.allowGitWrite)) throw Error('Wrong automatic task policy');
            if (scenario === 'projectless' && args.mode !== (args.task === 'Create an artifact' ? 'agent' : 'chat')) throw Error('Wrong projectless mode');
            if (scenario === 'projectless' && args.mode === 'chat') {
              const prior = chatTurn ? 'chat-' + chatTurn : undefined;
              if (args.chatParent !== prior) throw Error('Wrong conversation history');
              const id = 'chat-' + ++chatTurn;
              window.setTimeout(() => respond?.({ payload: { id, kind: 'final', text: 'Тестовый результат' } }), 40);
              return id;
            }
            if (scenario === 'vision') {
              const images = args.images as { data_url: string }[];
              if (args.task !== 'Describe the color' || images?.length !== 1 || !images[0].data_url.startsWith('data:image/png;base64,')) {
                throw Error('Wrong multipart submission');
              }
            }
            if (scenario === 'keys' && args.studioKeyId !== 'new-key') throw Error('Wrong selected key ID');
            if (scenario === 'handoff' && (!args.allowComputer || !args.allowBrowser || !args.allowMcp)) throw Error('Missing explicit tool permissions');
            const emit = (kind: string, text: string) => respond?.({ payload: { id: 'test-1', kind, text } });
            if (scenario === 'limits' && !args.resumeId) {
              window.setTimeout(() => {
                emit('started', 'Новая задача');
                emit('progress', '{"steps_used":2,"max_steps":2,"tokens_used":2000,"token_limit":3000,"estimated_tokens":800}');
                emit('warning', 'Остался один шаг');
                emit('plan_snapshot', '[{"title":"Проверить сборку","status":"done"}]');
                emit('tool', 'Проверка результата');
                emit('result', 'Вывод в начале\n\n' + 'a'.repeat(350) + '\nКод завершения 0');
                emit('paused', 'Достигнут лимит шагов');
              }, 45);
              return 'test-1';
            }
            if (scenario === 'limits' && args.resumeId) {
              if (args.resumeId !== 'test-1' || args.extraSteps !== 5 || args.extraTokens !== 5000 || args.continuationNote !== 'Продолжай проверку' || args.allowComputer) throw Error('Wrong continuation');
              // An event with the existing task ID can arrive before IPC resolves.
              emit('started', 'Контекст восстановлен');
              emit('progress', '{"steps_used":3,"max_steps":7,"tokens_used":2100,"token_limit":8000}');
            }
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

test('a projectless session starts a conversation directly from the composer', async ({ page }) => {
  await page.goto('/?scenario=projectless');
  await page.locator('#task').fill('Say hello');
  await page.locator('#start').click();
  await expect(page.locator('#response-body')).toHaveText('Тестовый результат');
});

test('agent mode can start without choosing a project', async ({ page }) => {
  await page.goto('/?scenario=projectless');
  await page.getByRole('button', { name: 'Параметры задачи' }).click();
  await page.locator('#mode').selectOption('agent');
  await page.getByRole('button', { name: 'Закрыть настройки' }).click();
  await page.locator('#task').fill('Create an artifact');
  await page.locator('#start').click();
  await expect(page.locator('#response-body')).toHaveText('Тестовый результат');
});

test('a follow-up keeps previous turns visible in the conversation', async ({ page }) => {
  await page.goto('/?scenario=projectless');
  const task = page.locator('#task');
  await task.fill('First turn');
  await page.locator('#start').click();
  await expect(page.locator('#response-body')).toHaveText('Тестовый результат');
  await task.fill('Follow-up question');
  await page.locator('#start').click();
  await expect(page.locator('#feed blockquote')).toHaveText(['First turn', 'Follow-up question']);
});

test('Auto submits to the desktop policy without requesting process permissions', async ({ page }) => {
  await page.goto('/?scenario=auto');
  await page.getByRole('button', { name: 'Параметры задачи' }).click();
  await page.locator('#mode').selectOption('auto', { timeout: 5000 });
  await page.getByRole('button', { name: 'Закрыть настройки' }).click();
  await page.locator('#task').fill('Скажи привет');
  await page.locator('#start').click();
  await expect(page.locator('#response-body')).toHaveText('Тестовый результат');
});

test('Team sends the exact draft to the real orchestrator controls', async ({ page }) => {
  await page.goto('/');
  await page.getByRole('button', { name: 'Параметры задачи' }).click();
  await page.locator('#mode').selectOption('team', { timeout: 5000 });
  await page.getByRole('button', { name: 'Закрыть настройки' }).click();
  await page.locator('#task').fill('Разделите проверку сборки и файлов');
  await page.locator('#start').click();
  await expect(page.getByRole('dialog', { name: 'Giga Orchestrator' })).toBeVisible();
  await expect(page.locator('#orch-task')).toHaveValue('Разделите проверку сборки и файлов');
});

test('a saved artifact is directly accessible from the task result', async ({ page }) => {
  await page.goto('/?scenario=artifacts');
  await page.getByRole('button', { name: 'Создать отчёт' }).click();
  await expect(page.getByText('report.md', { exact: true })).toBeVisible();
  await page.getByRole('button', { name: 'Расположение report.md' }).click();
  await expect(page.getByText('Расположение файла открыто')).toBeVisible();
});

test('vision composer previews images and requires an image-capable model', async ({ page }) => {
  await page.goto('/?scenario=vision');
  const image = await page.evaluate(() => {
    const canvas = document.createElement('canvas');
    canvas.width = canvas.height = 32;
    const pixels = canvas.getContext('2d')!;
    pixels.fillStyle = '#008000';
    pixels.fillRect(0, 0, canvas.width, canvas.height);
    return canvas.toDataURL('image/png').split(',')[1];
  });
  await page.locator('#attachments').setInputFiles({
    name: 'fixture.png', mimeType: 'image/png', buffer: Buffer.from(image, 'base64'),
  });
  await page.locator('#attachment-list summary').click();
  await expect(page.getByRole('img', { name: 'fixture.png' })).toBeVisible();
  await page.getByRole('button', { name: 'Параметры задачи' }).click();
  await page.locator('#mode').selectOption('chat');
  await page.getByRole('button', { name: 'Закрыть настройки' }).click();
  await page.locator('#model').selectOption('text-model');
  await page.locator('#task').fill('Describe the color');
  await page.locator('#start').click();
  await expect(page.locator('#composer-notice')).toContainText('модель с пометкой');
  await page.locator('#model').selectOption({ label: 'test-model · изображения' });
  await page.locator('#start').click();
  await expect(page.locator('#feed')).toContainText('Тестовый результат');
  await expect(page.locator('#attachment-list')).toBeHidden();
});

test('budget pause exposes progress, tool output and resumes the same run', async ({ page }) => {
  await page.goto('/?scenario=limits');
  await page.getByRole('button', { name: 'Настройки', exact: true }).click();
  await page.getByRole('button', { name: 'Лимиты задач' }).click();
  await page.getByRole('spinbutton', { name: 'Максимум шагов' }).fill('12');
  await page.getByRole('spinbutton', { name: 'Бюджет токенов' }).fill('3000');
  await page.getByRole('button', { name: 'Сохранить лимиты' }).click();
  await expect(page.getByText('Лимиты сохранены')).toBeVisible();
  await page.keyboard.press('Escape');

  await page.getByRole('textbox', { name: 'Задание' }).fill('Выполни первый этап');
  await page.getByRole('button', { name: 'Запустить задачу' }).click();
  await expect(page.locator('#steps-count')).toHaveText('2 / 2');
  await expect(page.locator('#tokens-label')).toContainText('Токены (с оценкой)');
  await expect(page.locator('#run-warning')).toHaveText('Достигнут лимит шагов');
  await page.getByRole('button', { name: 'Инспектор' }).click();
  await expect(page.locator('#inspector-content .plan-step')).toHaveText('Проверить сборкуГотово');
  await page.getByText('Действия и проверки', { exact: true }).click();
  await page.getByRole('button', { name: 'Открыть полностью · Проверка результата' }).first().click();
  await expect(page.getByRole('dialog', { name: 'Результат' })).toContainText('Код завершения 0');
  await page.keyboard.press('Escape');

  await page.getByRole('button', { name: 'Продолжить', exact: true }).click();
  await page.getByRole('spinbutton', { name: 'Добавить шаги' }).fill('5');
  await page.getByRole('spinbutton', { name: 'Добавить токены' }).fill('5000');
  await page.getByRole('textbox', { name: 'Уточнение агенту' }).fill('Продолжай проверку');
  await page.getByRole('button', { name: 'Продолжить выполнение' }).click();
  await expect(page.getByText('Тестовый результат')).toBeVisible();
  await expect(page.locator('#steps-count')).toHaveText('3 / 7');
  await expect(page.locator('#run-warning')).toBeHidden();
  await expect(page.getByRole('button', { name: 'Выполни первый этап', exact: true })).toHaveCount(1);
});

test('AI Studio profiles are usable for a task without exposing the secret', async ({ page }) => {
  await page.goto('/?scenario=keys');
  await page.getByRole('button', { name: 'Настройки', exact: true }).click();
  await page.getByRole('button', { name: 'Ключи AI Studio' }).click();
  await expect(page.getByRole('heading', { name: 'Основной профиль', exact: true })).toBeVisible();
  await page.getByLabel('Название профиля').fill('Резервный профиль');
  await page.getByLabel('Ключ AI Studio', { exact: true }).fill('fixture-key');
  await page.getByRole('button', { name: 'Проверить и добавить' }).click();
  await expect(page.getByText('Профиль добавлен')).toBeVisible();
  await expect(page.getByLabel('Ключ AI Studio', { exact: true })).toHaveValue('');
  await page.keyboard.press('Escape');
  await page.getByRole('button', { name: 'Параметры задачи' }).click();
  await page.getByRole('combobox', { name: 'Профиль ключа AI Studio' }).selectOption('new-key');
  await page.getByRole('button', { name: 'Закрыть настройки' }).click();
  await page.getByRole('textbox', { name: 'Задание' }).fill('Проверь новый профиль');
  await page.getByRole('button', { name: 'Запустить задачу' }).click();
  await expect(page.getByText('Тестовый результат')).toBeVisible();
});

test('window controls and themed picker retain keyboard interaction', async ({ page }) => {
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await page.goto('/');
  await page.getByRole('button', { name: 'Развернуть', exact: true }).click();
  await page.getByRole('button', { name: 'Восстановить размер' }).click();
  await expect(page.getByRole('button', { name: 'Развернуть', exact: true })).toBeVisible();
  await page.getByRole('button', { name: 'Параметры задачи' }).click();
  const picker = page.getByRole('combobox', { name: 'Режим работы' });
  await expect(picker).toHaveCSS('appearance', 'base-select');
  await picker.focus();
  await page.keyboard.press('Space');
  await expect(picker).toHaveJSProperty('value', 'agent');
  await page.keyboard.press('ArrowDown');
  await page.keyboard.press('Enter');
  await expect(picker).toHaveValue('chat');
});

test('native window minimization stops Frost rendering while the page is visible', async ({ page }) => {
  await page.goto('/');
  await page.getByRole('button', { name: 'Настройки', exact: true }).click();
  await page.getByRole('button', { name: 'Оформление', exact: true }).click();
  await page.getByRole('button', { name: 'Frost' }).click();
  await page.keyboard.press('Escape');
  await expect(page.locator('#frost-snow')).toBeVisible();
  await page.getByRole('button', { name: 'Свернуть', exact: true }).click();
  await expect(page.locator('html')).toHaveAttribute('data-window-hidden', 'true');
  await expect(page.locator('#frost-snow')).toHaveCount(0);
  expect(await page.evaluate(() => document.hidden)).toBe(false);
});

test('selected test window is handed to one agent run explicitly', async ({ page }) => {
  await page.goto('/?scenario=handoff');
  await page.getByRole('button', { name: 'Параметры задачи' }).click();
  const picker = page.getByRole('combobox', { name: 'Режим работы' });
  await picker.selectOption('computer');
  await page.getByRole('button', { name: 'Получить список окон' }).click();
  await page.getByRole('button', { name: 'Тестовое окно' }).click();
  await page.getByRole('button', { name: 'Передать выбранное окно агенту' }).click();
  await expect(picker).toHaveValue('agent');
  await expect(page.getByRole('checkbox', { name: 'Тестовое окно' })).toBeChecked();
  await page.getByRole('checkbox', { name: 'Браузер' }).check();
  await page.getByRole('textbox', { name: 'Источник для Browser Use', exact: true })
    .fill('https://example.com');
  await page.getByRole('checkbox', { name: 'MCP' }).check();
  await page.getByRole('button', { name: 'Закрыть настройки' }).click();
  await page.getByRole('textbox', { name: 'Задание' }).fill('Прочитай тестовое окно');
  await page.getByRole('button', { name: 'Запустить задачу' }).click();
  await expect(page.getByText('Тестовый результат')).toBeVisible();
  await page.getByRole('button', { name: 'Параметры задачи' }).click();
  await expect(page.getByRole('checkbox', { name: 'Тестовое окно' })).toBeHidden();
  await expect(page.getByRole('checkbox', { name: 'Браузер' })).not.toBeChecked();
  await expect(page.getByRole('checkbox', { name: 'MCP' })).not.toBeChecked();
});

test('recent folder selection and agent instructions use persisted settings', async ({ page }) => {
  await page.goto('/?scenario=projects');
  await page.locator('#workspace-button').click();
  const projects = page.getByRole('dialog', { name: 'Рабочие папки' });
  await projects.getByRole('button', { name: /Other/ }).click();
  await expect(page.locator('#workspace-name')).toHaveText('Other');
  await page.getByRole('button', { name: 'Настройки', exact: true }).click();
  await page.getByRole('button', { name: 'Лимиты задач' }).click();
  const instructions = page.getByRole('textbox', { name: 'Инструкции агента' });
  await instructions.fill('Пиши итог по-русски');
  await page.getByRole('button', { name: 'Сохранить инструкции' }).click();
  await expect(page.getByText('Инструкции сохранены')).toBeVisible();
  await page.keyboard.press('Escape');
  await page.getByRole('button', { name: 'Настройки', exact: true }).click();
  await page.getByRole('button', { name: 'Лимиты задач' }).click();
  await expect(instructions).toHaveValue('Пиши итог по-русски');
});

test('task shows tool output and final streaming answer from IPC', async ({ page }) => {
  await page.goto('/');
  await page.getByRole('button', { name: 'Параметры задачи' }).click();
  await expect(page.getByRole('combobox', { name: 'Модель' })).toBeEnabled();
  await page.getByRole('button', { name: 'Закрыть настройки' }).click();
  await page.getByRole('textbox', { name: 'Задание' }).fill('Проверь тестовый проект');
  await page.getByRole('button', { name: 'Запустить задачу' }).click();
  await expect(page.getByText('Тестовый результат')).toBeVisible();
  await page.getByText('Действия и проверки', { exact: true }).click();
  await expect(page.getByText('Чтение файла', { exact: true }).first()).toBeVisible();
  await page.screenshot({ path: test.info().outputPath('workspace-stream.png') });
});

test('theme preview survives reload', async ({ page }) => {
  await page.goto('/');
  await page.getByRole('button', { name: 'Настройки' }).click();
  await page.getByRole('button', { name: 'Оформление' }).click();
  await page.getByRole('button', { name: 'Amber' }).click();
  await page.screenshot({ path: test.info().outputPath('settings-amber.png') });
  await expect(page.locator('html')).toHaveCSS('--accent', '#ffba6b');
  await page.reload();
  await expect(page.locator('html')).toHaveCSS('--accent', '#ffba6b');
});


test('Windows inspector requests explicit selection before applying an action', async ({ page }) => {
  await page.goto('/');
  await page.getByRole('button', { name: 'Параметры задачи' }).click();
  await page.getByRole('combobox', { name: 'Режим работы' }).selectOption('computer');
  await page.getByRole('button', { name: 'Получить список окон' }).click();
  await page.getByRole('button', { name: 'Тестовое окно' }).click();
  await page.getByRole('button', { name: 'Нажать', exact: true }).click();
  await expect(page.getByText('Нажатие передано в «Тестовое окно»')).toBeVisible();
  await page.getByRole('button', { name: 'Закрыть управление Windows' }).click();
  await expect(page.locator('#settings-dialog')).toBeVisible();
});

test('wallpaper, panel transparency, blur and text color persist after reload', async ({ page }) => {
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
  await page.getByRole('slider', { name: 'Размытие', exact: true }).fill('12');
  await page.getByRole('slider', { name: 'Прозрачность панелей' }).fill('76');
  const textColor = page.getByRole('textbox', { name: 'Текст, HEX или RGB', exact: true });
  await textColor.fill('#eeeeee');
  await textColor.press('Tab');
  await expect(page.locator('#wallpaper')).toHaveCSS('background-image', /blob:/);
  await page.reload();
  await expect(page.locator('#wallpaper')).toHaveCSS('background-image', /blob:/);
  await expect(page.locator('#wallpaper')).toHaveCSS('filter', /blur\(12px\)/);
  await expect(page.locator('html')).toHaveCSS('--surface-opacity', '76%');
  await expect(page.locator('html')).toHaveCSS('--text', '#eeeeee');
});

test('desktop layout keeps primary controls visible when panels resize', async ({ page }) => {
  await page.setViewportSize({ width: 900, height: 665 });
  await page.goto('/');
  const divider = page.getByRole('separator', { name: 'Ширина навигации' });
  const width = Number(await divider.getAttribute('aria-valuenow'));
  await divider.press('ArrowLeft');
  await expect(divider).toHaveAttribute('aria-valuenow', String(width - 12));
  await page.reload();
  await expect(divider).toHaveAttribute('aria-valuenow', String(width - 12));
  await page.getByRole('button', { name: 'Инспектор' }).click();
  await expect(page.getByRole('textbox', { name: 'Задание' })).toBeVisible();
});

test('clicking the composer preserves the inspector selection', async ({ page }) => {
  await page.goto('/');
  await page.getByRole('button', { name: 'Инспектор' }).click();
  const plan = page.getByRole('button', { name: 'План', exact: true });
  await expect(plan).toHaveAttribute('aria-pressed', 'true');
  await page.screenshot({ path: test.info().outputPath('workspace-home.png'), animations: 'disabled' });
  await page.getByRole('textbox', { name: 'Задание' }).click();
  await expect(plan).toHaveAttribute('aria-pressed', 'true');
});

test('advanced task controls and activity open on demand', async ({ page }) => {
  await page.goto('/?scenario=limits');
  await expect(page.locator('#mode')).toBeHidden();
  await expect(page.locator('.inspector')).toBeHidden();
  await page.getByRole('button', { name: 'Параметры задачи' }).click();
  await expect(page.getByRole('combobox', { name: 'Режим работы' })).toBeVisible();
  await page.getByRole('button', { name: 'Закрыть настройки' }).click();
  await page.locator('#task').fill('Проверь сборку');
  await page.locator('#start').click();
  await expect(page.locator('#run-warning')).toContainText('Достигнут лимит');
  await expect(page.getByRole('button', { name: 'Открыть полностью · Проверка результата' })).toBeHidden();
  await page.getByText('Действия и проверки', { exact: true }).click();
  await expect(page.getByRole('button', { name: 'Открыть полностью · Проверка результата' })).toBeVisible();
});

test('theme import rejects unknown content and reset restores VANTA Obsidian', async ({ page }) => {
  await page.goto('/');
  await page.getByRole('button', { name: 'Настройки', exact: true }).click();
  await page.getByRole('button', { name: 'Оформление' }).click();
  const root = page.locator('html');
  const input = page.locator('#theme-import');
  await page.getByRole('button', { name: 'Amber', exact: true }).click();
  await expect(root).toHaveAttribute('data-theme', 'amber');
  const file = (theme: object) => ({ name: 'theme.json', mimeType: 'application/json', buffer: Buffer.from(JSON.stringify({version: 1, theme})) });
  await input.setInputFiles(file({ preset: 'ceramic', accent: '#aa4411', script: 'return 1' }));
  await expect(page.locator('#theme-message')).toContainText('поле');
  await expect(root).toHaveAttribute('data-theme', 'amber');
  await input.setInputFiles(file({ preset: 'ceramic', accent: '#aa4411', font: 'serif' }));
  await expect(root).toHaveAttribute('data-theme', 'ceramic');
  await expect(root).toHaveCSS('--accent', '#aa4411');
  await page.getByRole('button', { name: 'Применить тему' }).click();
  await page.reload();
  await expect(root).toHaveCSS('--accent', '#aa4411');
  await page.getByRole('button', { name: 'Настройки', exact: true }).click();
  await page.getByRole('button', { name: 'Оформление' }).click();
  await page.getByRole('button', { name: 'Сбросить', exact: true }).click();
  await expect(root).toHaveAttribute('data-theme', 'obsidian');
  await page.reload();
  await expect(root).toHaveAttribute('data-theme', 'obsidian');
});

test('local video wallpaper stays silent and stops for minimization or reduced motion', async ({ page }) => {
  await page.goto('/');
  const bytes = await page.evaluate(async () => {
    const canvas = document.createElement('canvas');
    canvas.width = canvas.height = 32;
    const context = canvas.getContext('2d')!;
    const stream = canvas.captureStream(12);
    const recorder = new MediaRecorder(stream, { mimeType: 'video/webm' });
    const chunks: Blob[] = [];
    recorder.ondataavailable = ({ data }) => chunks.push(data);
    const stopped = new Promise<void>((resolve) => { recorder.onstop = () => resolve(); });
    recorder.start();
    let frame = 0;
    const timer = window.setInterval(() => {
      context.fillStyle = frame++ % 2 ? '#0da' : '#057';
      context.fillRect(0, 0, canvas.width, canvas.height);
    }, 75);
    await new Promise((resolve) => window.setTimeout(resolve, 750));
    recorder.stop();
    await stopped;
    window.clearInterval(timer);
    stream.getTracks().forEach((track) => track.stop());
    return Array.from(new Uint8Array(await new Blob(chunks).arrayBuffer()));
  });
  const video = page.locator('#wallpaper-video');
  await page.getByRole('button', { name: 'Настройки', exact: true }).click();
  await page.getByRole('button', { name: 'Оформление' }).click();
  await page.locator('#wallpaper-input').setInputFiles({ name: 'wallpaper.webm', mimeType: 'video/webm', buffer: Buffer.from(bytes) });
  await expect(page.locator('#theme-message')).toHaveText('Фон сохранён на устройстве');
  await page.getByRole('button', { name: 'Закрыть настройки' }).click();
  await expect(video).toHaveJSProperty('muted', true);
  await expect(video).toHaveJSProperty('paused', false);
  await page.getByRole('button', { name: 'Свернуть', exact: true }).click();
  await expect(video).toHaveJSProperty('paused', true);
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await page.reload();
  await expect(video).toHaveAttribute('src', /^blob:/);
  await expect(video).toHaveJSProperty('paused', true);
  await page.emulateMedia({ reducedMotion: 'no-preference' });
  await expect(video).toHaveJSProperty('paused', false);
});

test('all six themes preserve primary control positions and their actions', async ({ page }) => {
  await page.goto('/');
  const controls = ['#toggle-nav', '#workspace-button', '#toggle-inspector', '#model', '#task', '#start'];
  let original: ({ x: number; y: number } | null)[] | undefined;
  for (const [label, preset] of [['VANTA Black', 'black'], ['Core', 'core'], ['Frost', 'frost'], ['Amber', 'amber'], ['Ceramic', 'ceramic'], ['Новогодняя', 'festive']]) {
    await page.getByRole('button', { name: 'Настройки', exact: true }).click();
    await page.getByRole('button', { name: 'Оформление' }).click();
    await page.getByRole('button', { name: label, exact: true }).click();
    await page.getByRole('button', { name: 'Закрыть настройки' }).click();
    await expect(page.locator('html')).toHaveAttribute('data-theme', preset);
    const positions = await Promise.all(controls.map(async (selector) => {
      const bounds = await page.locator(selector).boundingBox();
      return bounds && { x: bounds.x, y: bounds.y };
    }));
    if (!original) original = positions;
    for (const [index, position] of positions.entries()) {
      expect(position).not.toBeNull();
      // Allow rounding within a control slot when Chromium switches font metrics.
      expect(Math.abs(position!.x - original[index]!.x), controls[index] + ' x').toBeLessThanOrEqual(2);
      expect(Math.abs(position!.y - original[index]!.y), controls[index] + ' y').toBeLessThanOrEqual(2);
    }
    await page.locator('#workspace-button').click();
    await expect(page.getByRole('dialog', { name: 'Рабочие папки' })).toBeVisible();
    await page.keyboard.press('Escape');
    await page.locator('#toggle-inspector').click();
    await expect(page.getByRole('button', { name: 'План', exact: true })).toBeVisible();
    await page.locator('#toggle-inspector').click();
  }
});

test('history finds a saved turn by text in its answer regardless of case', async ({ page }) => {
  await page.goto('/?scenario=artifacts');
  const entry = page.getByRole('button', { name: 'Создать отчёт' });
  await expect(entry).toBeVisible();
  await page.locator('#history-filter').fill('ГОТОВО');
  await expect(entry).toBeVisible();
  await entry.click();
  await expect(page.locator('#response-body')).toHaveText('Готово');
});

test('history opens a search result outside the initial list', async ({ page }) => {
  await page.goto('/?scenario=artifacts');
  const entry = page.getByRole('button', { name: 'Старый диалог' });
  await expect(entry).toHaveCount(0);
  await page.locator('#history-filter').fill('архивная деталь');
  await entry.click();
  await expect(page.locator('#response-body')).toHaveText('Архивная деталь');
});
