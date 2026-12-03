import { expect, test } from '@playwright/test';

test.describe('Giga Extensions, MCP Manager & Frost Edition', () => {
  test('renders Extensions, MCP Manager, Skill Router, and Frost Edition controls', async ({ page }) => {
    await page.goto('/');

    await page.getByRole('button', { name: 'Параметры задачи' }).click();
    // Skill Router in task settings
    const routerBtn = page.locator('#skill-router-btn');
    await expect(routerBtn).toBeVisible();
    await expect(routerBtn).toContainText('Навыки: авто');

    // Open Settings -> Extensions
    await expect(page.locator('#settings-dialog')).toBeVisible();

    await page.locator('button[data-settings="extensions"]').click();
    await expect(page.locator('#extensions-settings')).toBeVisible();
    await expect(page.locator('[data-ext-tab="catalog"]')).toBeVisible();
    await expect(page.locator('[data-ext-tab="contracts"]')).toBeVisible();

    await page.locator('[data-ext-tab="catalog"]').click();
    await expect(page.locator('#ext-tab-catalog')).toBeVisible();

    // Switch to MCP Manager
    await page.locator('button[data-settings="mcp"]').click();
    await expect(page.locator('#mcp-settings')).toBeVisible();
    await expect(page.locator('#mcp-alias')).toBeVisible();
    await expect(page.locator('#mcp-auth')).toBeVisible();

    // Switch to Theme -> Frost Edition
    await page.locator('button[data-settings="theme"]').click();
    await expect(page.locator('#theme-settings')).toBeVisible();

    const frostBtn = page.locator('button[data-preset="frost"]');
    await expect(frostBtn).toBeVisible();
    await frostBtn.click();

    await expect(page.locator('html')).toHaveAttribute('data-theme', 'frost');
    await expect(page.locator('html')).toHaveAttribute('data-festive', 'true');
    await expect(page.locator('#contrast-warning')).toBeHidden();
    await expect(page.locator('#frost-snow')).toBeVisible();
    await expect(page.locator('.topbar .frost-hat')).toBeVisible();

    // Disable festive effects
    await page.locator('#festive-effects').uncheck();
    await expect(page.locator('html')).toHaveAttribute('data-festive', 'false');
    await expect(page.locator('#frost-snow')).toBeHidden();
    await expect(page.locator('.topbar .frost-hat')).toBeHidden();
  });

  test('UI-THEME-LOGO updates top-left logo accent dynamically without restart across themes and custom colors', async ({ page }) => {
    await page.goto('/');
    const glyphColor = () => page.locator('.topbar .brand-logo-glyph').first().evaluate((el) => getComputedStyle(el).fill);

    // Default Obsidian accent (#a4ebc9 -> rgb(164, 235, 201))
    await expect.poll(glyphColor).toBe('rgb(164, 235, 201)');

    // Switch to Frost Edition (#8cd3ff -> rgb(140, 211, 255)) with no restart
    await page.locator('[data-action="settings"]').click();
    await page.locator('button[data-settings="theme"]').click();
    await page.locator('button[data-preset="frost"]').click();
    await expect.poll(glyphColor).toBe('rgb(140, 211, 255)');

    // Switch away to Crimson (#f4a8ae -> rgb(244, 168, 174))
    await page.locator('button[data-preset="crimson"]').click();
    await expect.poll(glyphColor).toBe('rgb(244, 168, 174)');

    // Light background + custom accent preserves readable contrast
    await page.locator('input[type="text"][data-color="bg"]').fill('#f4f6f8');
    await page.locator('input[type="text"][data-color="bg"]').dispatchEvent('change');
    await page.locator('input[type="text"][data-color="panel"]').fill('#ffffff');
    await page.locator('input[type="text"][data-color="panel"]').dispatchEvent('change');
    await page.locator('input[type="text"][data-color="accent"]').fill('#1254d8');
    await page.locator('input[type="text"][data-color="accent"]').dispatchEvent('change');
    await expect.poll(glyphColor).toBe('rgb(18, 84, 216)');
  });

  test('disables snowfall when prefers-reduced-motion is reduce', async ({ page }) => {
    await page.emulateMedia({ reducedMotion: 'reduce' });
    await page.goto('/');
    await page.locator('[data-action="settings"]').click();
    await page.locator('button[data-settings="theme"]').click();
    await page.locator('button[data-preset="frost"]').click();

    await expect(page.locator('html')).toHaveAttribute('data-theme', 'frost');
    await expect(page.locator('html')).toHaveAttribute('data-festive', 'false');
    await expect(page.locator('#frost-snow')).toHaveCount(0);
    await page.emulateMedia({ reducedMotion: 'no-preference' });
    await expect(page.locator('html')).toHaveAttribute('data-festive', 'true');
    await expect(page.locator('#frost-snow')).toBeVisible();
    await page.emulateMedia({ reducedMotion: 'reduce' });
    await expect(page.locator('#frost-snow')).toHaveCount(0);
  });

  test('allocates snow only for enabled effects and restores intensity after reload', async ({ page }) => {
    await page.goto('/');
    await expect(page.locator('#frost-snow')).toHaveCount(0);
    await page.locator('[data-action="settings"]').click();
    await page.locator('button[data-settings="theme"]').click();
    await page.locator('button[data-preset="frost"]').click();
    await expect(page.locator('#frost-snow')).toBeVisible();
    await page.locator('[data-theme-value="snowIntensity"]').fill('32');
    await page.reload();
    await expect(page.locator('html')).toHaveAttribute('data-theme', 'frost');
    await expect(page.locator('#frost-snow')).toBeVisible();
    await page.locator('[data-action="settings"]').click();
    await page.locator('button[data-settings="theme"]').click();
    await expect(page.locator('[data-theme-value="snowIntensity"]')).toHaveValue('32');
    await page.locator('#festive-effects').uncheck();
    await expect(page.locator('#frost-snow')).toHaveCount(0);
  });

  test('shows the latest Skill Router preview and respects an explicit exclusion', async ({ page }) => {
    await page.goto('/');
    await page.evaluate(() => {
      const skill = { id: 'review', name: 'Code Review', version: '1', description: 'Проверка кода', source_kind: 'workspace', status: 'ready' };
      Object.assign(window, {
        isTauri: true,
        __TAURI_INTERNALS__: {
          async invoke(command: string, args: { request: { task: string; excluded_skills: string[] } }) {
            if (command === 'ext_skills_list') return [skill];
            if (command === 'ext_catalog_list') return [];
            if (command === 'ext_contracts_list') return { plugins: [], hooks: [], workflows: [], subagents: [] };
            const { task, excluded_skills } = args.request;
            document.body.dataset.excludedSkills = excluded_skills.join(',');
            if (task === 'old preview') {
              document.body.dataset.oldPreviewPending = 'true';
              await new Promise((resolve) => window.addEventListener('release-preview', resolve, { once: true }));
              return { selected: [{ name: 'Old preview' }] };
            }
            return { selected: excluded_skills.includes(skill.id) ? [] : [skill] };
          },
        },
      });
    });
    const task = page.getByRole('textbox', { name: 'Задание' });
    await task.fill('old preview');
    await expect(page.locator('body')).toHaveAttribute('data-old-preview-pending', 'true');
    await task.fill('new preview');
    await page.getByRole('button', { name: 'Параметры задачи' }).click();
    const router = page.locator('#skill-router-btn');
    await expect(router).toContainText('Code Review');
    await page.evaluate(() => window.dispatchEvent(new Event('release-preview')));
    await expect(router).toContainText('Code Review');
    await router.click();
    await page.getByRole('button', { name: 'Исключить из задачи' }).click();
    await expect(router).toContainText('исключено 1');
    await expect(page.locator('body')).toHaveAttribute('data-excluded-skills', 'review');
    await page.getByRole('button', { name: 'Вернуть в подбор' }).click();
    await expect(router).toContainText('Code Review');
  });

  test('clears MCP secrets when switching to a catalog server and preserves stdio argument boundaries', async ({ page }) => {
    await page.goto('/');
    await page.evaluate(() => {
      Object.assign(window, {
        isTauri: true,
        __TAURI_INTERNALS__: {
          async invoke(command: string, args: { input: { args: string[]; auth_kind: string; secret: unknown } }) {
            if (command === 'ext_contracts_list') return { plugins: [], hooks: [], workflows: [], subagents: [] };
            if (command === 'ext_catalog_list') return [{
              id: 'fixture', name: 'Fixture', kind: 'mcp', status: 'unverified', mcp_endpoint: 'https://mcp.example.test/',
            }];
            if (command === 'ext_mcp_save') document.body.dataset.mcpSaved = JSON.stringify(args.input);
            return [];
          },
        },
      });
    });
    await page.locator('[data-action="settings"]').click();
    await page.locator('button[data-settings="mcp"]').click();
    await page.locator('#mcp-url').fill('https://previous.example.test/');
    await page.locator('#mcp-auth').selectOption('bearer');
    await page.locator('#mcp-bearer').fill('fixture-only');
    await page.locator('button[data-settings="extensions"]').click();
    await page.locator('[data-ext-tab="catalog"]').click();
    await page.getByRole('button', { name: 'Добавить в MCP' }).click();
    await expect(page.locator('#mcp-url')).toHaveValue('https://mcp.example.test/');
    await expect(page.locator('#mcp-auth')).toHaveValue('none');
    await expect(page.locator('#mcp-bearer')).toHaveValue('');
    await page.locator('#mcp-transport').selectOption('stdio');
    await expect(page.locator('#mcp-auth')).toBeDisabled();
    const script = 'C:\\Test workspace\\fixture.py';
    await page.locator('#mcp-executable').fill('C:\\Tools\\python.exe');
    await page.locator('#mcp-args').fill(script + '\n--stdio');
    await page.getByRole('button', { name: 'Сохранить MCP-сервер' }).click();
    const payload = await page.locator('body').getAttribute('data-mcp-saved');
    expect(JSON.parse(payload ?? 'null')).toMatchObject({ args: [script, '--stdio'], auth_kind: 'none', secret: null });
  });
});
