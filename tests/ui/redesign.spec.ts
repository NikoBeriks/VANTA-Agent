import { expect, test } from '@playwright/test';

test('new profiles use VANTA Black and keep the composer within a compact window', async ({ page }) => {
  await page.setViewportSize({ width: 820, height: 600 });
  await page.goto('/');
  await expect(page.locator('html')).toHaveAttribute('data-theme', 'black');
  await expect(page.locator('.horizon')).toBeVisible();
  await expect(page.locator('.topbar #model')).toHaveCount(1);
  await expect(page.locator('#start')).toBeInViewport();
  await page.locator('#toggle-nav').click();
  await expect(page.locator('#start')).toBeInViewport();
});

test('theme import can be previewed, discarded, or saved without changing the existing profile on failure', async ({ page }) => {
  await page.addInitScript(() => {
    if (!localStorage.getItem('giga.theme')) localStorage.setItem('giga.theme', JSON.stringify({ preset: 'frost', festiveEffects: false }));
  });
  await page.goto('/');
  const root = page.locator('html');
  await expect(root).toHaveAttribute('data-theme', 'frost');
  await page.locator('[data-action="settings"]').click();
  await page.locator('[data-settings="theme"]').click();
  const file = (theme: object) => ({ name: 'theme.json', mimeType: 'application/json', buffer: Buffer.from(JSON.stringify({version: 1, theme})) });
  const input = page.locator('#theme-import');
  await input.setInputFiles(file({ preset: 'black', logo: 'https://example.test/x' }));
  await expect(page.locator('#theme-message')).toContainText('logo');
  await expect(root).toHaveAttribute('data-theme', 'frost');
  const valid = file({ preset: 'festive', logo: '#d8cdac', horizon: 30 });
  await input.setInputFiles(valid);
  await expect(root).toHaveAttribute('data-theme', 'festive');
  await page.getByRole('button', { name: 'Отменить предпросмотр' }).click();
  await expect(root).toHaveAttribute('data-theme', 'frost');
  await input.setInputFiles(valid);
  await page.getByRole('button', { name: 'Применить тему' }).click();
  await page.reload();
  await expect(root).toHaveAttribute('data-theme', 'festive');
  await expect(root).toHaveCSS('--logo-glyph', '#d8cdac');
});
