import { expect, test } from '@playwright/test';

test('opens Giga Orchestrator dialog and switches tabs', async ({ page }) => {
  await page.goto('/');
  await page.getByRole('button', { name: 'Параметры задачи' }).click();
  const btn = page.locator('#orchestrator-btn');
  await expect(btn).toBeVisible();
  await btn.click();

  const dialog = page.locator('#orchestrator-dialog');
  await expect(dialog).toBeVisible();
  await expect(page.locator('#orchestrator-title')).toHaveText('Giga Orchestrator');
  await expect(page.locator('#orch-mode')).toBeVisible();

  await page.locator('[data-orch-tab="graph"]').click();
  await expect(page.locator('[data-orch-tab="graph"]')).toHaveAttribute('aria-pressed', 'true');

  await page.locator('#orch-close').click();
  await expect(dialog).toBeHidden();
});
