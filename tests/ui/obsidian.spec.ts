import { expect, test } from '@playwright/test';

test('Obsidian starts in Ultra and Static freezes the eclipse while Off hides it', async ({ page }) => {
  await page.goto('/');
  const root = page.locator('html');
  const eclipse = page.locator('#eclipse');
  await expect(root).toHaveAttribute('data-theme', 'obsidian');
  await expect(eclipse).toHaveAttribute('data-render', 'running');
  await expect(page.locator('.wordmark-gradient')).toHaveCSS('animation-name', 'platinumSweep');
  await page.getByRole('button', { name: 'Настройки', exact: true }).click();
  await page.getByRole('button', { name: 'Оформление', exact: true }).click();
  await expect(eclipse).toHaveAttribute('data-render', 'paused');
  await page.getByLabel('Качество эффектов').selectOption('static');
  await page.getByRole('button', { name: 'Закрыть настройки' }).click();
  await expect(eclipse).toHaveAttribute('data-render', 'static');
  const sample = () => eclipse.locator('canvas').last().evaluate((canvas: HTMLCanvasElement) => canvas.toDataURL());
  const frame = await sample();
  await page.waitForTimeout(140);
  expect(await sample()).toBe(frame);
  await page.getByRole('button', { name: 'Настройки', exact: true }).click();
  await page.getByRole('button', { name: 'Оформление', exact: true }).click();
  await page.getByLabel('Качество эффектов').selectOption('off');
  await page.reload();
  await expect(eclipse).toBeHidden();
});

test('the palette searches real commands and supports keyboard navigation', async ({ page }) => {
  await page.goto('/');
  await page.keyboard.press('Control+k');
  const palette = page.getByRole('dialog', { name: 'Командная палитра' });
  await expect(palette).toBeVisible();
  await palette.getByRole('searchbox').fill('оформление');
  await page.keyboard.press('ArrowDown');
  await page.keyboard.press('Enter');
  await expect(palette).toBeHidden();
  await expect(page.locator('#theme-settings')).toBeVisible();
});

test('Obsidian respects reduced motion and saves effect overrides independently', async ({ page }) => {
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await page.goto('/');
  await expect(page.locator('#eclipse')).toHaveAttribute('data-render', 'static');
  await expect(page.locator('.wordmark-gradient')).toHaveCSS('animation-name', 'none');
  await page.getByRole('button', { name: 'Настройки', exact: true }).click();
  await page.getByRole('button', { name: 'Оформление', exact: true }).click();
  await page.getByText('Управление отдельными эффектами', { exact: true }).click();
  await page.getByLabel('Платиновый перелив').uncheck();
  await page.getByRole('button', { name: 'Закрыть настройки' }).click();
  await page.emulateMedia({ reducedMotion: 'no-preference' });
  await page.reload();
  await expect(page.locator('#eclipse')).toHaveAttribute('data-render', 'running');
  await expect(page.locator('.wordmark-gradient')).toHaveCSS('animation-name', 'none');
});

test('starting in Off delays particle renderer creation until effects are enabled', async ({ page }) => {
  await page.goto('/');
  const appearance = async () => {
    await page.getByRole('button', { name: 'Настройки', exact: true }).click();
    await page.getByRole('button', { name: 'Оформление', exact: true }).click();
    return page.getByLabel('Качество эффектов');
  };
  await (await appearance()).selectOption('off');
  await page.reload();
  const dust = page.locator('#eclipse-dust');
  await expect(page.locator('#eclipse')).toBeHidden();
  await expect(dust).not.toHaveAttribute('data-backend', /.+/);
  await (await appearance()).selectOption('ultra');
  await page.getByRole('button', { name: 'Закрыть настройки' }).click();
  await expect(dust).toHaveAttribute('data-backend', /^(webgl2|canvas2d)$/);
});
