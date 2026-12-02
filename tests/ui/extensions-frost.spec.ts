import { expect, test } from '@playwright/test';

test.describe('Giga Extensions, MCP Manager & Frost Edition', () => {
  test('renders Extensions, MCP Manager, Skill Router, and Frost Edition controls', async ({ page }) => {
    await page.goto('/');

    // Skill Router pill in composer
    const routerBtn = page.locator('#skill-router-btn');
    await expect(routerBtn).toBeVisible();
    await expect(routerBtn).toContainText('Навыки: авто');

    // Open Settings -> Extensions
    await page.locator('[data-action="settings"]').click();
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

  test('disables snowfall when prefers-reduced-motion is reduce', async ({ page }) => {
    await page.emulateMedia({ reducedMotion: 'reduce' });
    await page.goto('/');
    await page.locator('[data-action="settings"]').click();
    await page.locator('button[data-settings="theme"]').click();
    await page.locator('button[data-preset="frost"]').click();

    await expect(page.locator('html')).toHaveAttribute('data-theme', 'frost');
    await expect(page.locator('html')).toHaveAttribute('data-festive', 'false');
    await expect(page.locator('#frost-snow')).toBeHidden();
  });
});
