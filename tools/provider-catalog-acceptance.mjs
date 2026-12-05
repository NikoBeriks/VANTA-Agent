import assert from 'node:assert/strict';
import { createServer as createHttpServer } from 'node:http';
import { join } from 'node:path';
import { expect } from '@playwright/test';

const button = (page, name) => page.getByRole('button', { name, exact: true });

export async function verifyProviderCatalog(page, screenshots) {
  async function localCatalog(model, secret) {
    const calls = [];
    let status = 200;
    const server = createHttpServer((request, response) => {
      calls.push({ method:request.method, url:request.url, authorization:request.headers.authorization });
      const allowed = request.headers.authorization === (secret ? 'Bearer ' + secret : undefined);
      if (!allowed) {
        response.writeHead(401);
        response.end();
      } else if (request.method === 'GET' && request.url === '/v1/models') {
        response.writeHead(status, {'Content-Type':'application/json'});
        response.end(JSON.stringify({data:[{id:model}]}));
      } else if (request.method === 'POST' && request.url === '/v1/chat/completions') {
        request.resume();
        request.once('end', () => {
          response.writeHead(200, {'Content-Type':'application/json'});
          response.end(JSON.stringify({choices:[{message:{content:'Ответ локального стенда ' + model},finish_reason:'stop'}],usage:{total_tokens:7}}));
        });
      } else {
        response.writeHead(404);
        response.end();
      }
    });
    await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
    return {
      calls, setStatus:(value) => { status = value; }, stop:() => server.close(),
      endpoint:'http://127.0.0.1:' + server.address().port + '/v1',
    };
  }
  const first = await localCatalog('fixture-alpha', 'fixture-secret-alpha');
  const second = await localCatalog('fixture-beta');
  try {
    await button(page, 'Настройки').click();
    const service = page.locator('#catalog-service');
    await service.waitFor();
    assert.equal(await service.locator('option:not([value=""])').count(), 44);
    await service.selectOption('gemini');
    await expect(page.locator('#catalog-guide')).toContainText('На бесплатном тарифе Google');
    await page.screenshot({path:join(screenshots, 'windows-google-ai-studio.png')});
    await service.selectOption('bedrock');
    assert(await page.locator('#catalog-setup').isHidden());
    await expect(page.locator('#catalog-guide')).toContainText('регион AWS');
    await service.selectOption('ollama');
    await expect(page.locator('#provider-form')).toBeHidden();
    await expect(page.locator('#catalog-endpoint')).toHaveValue('http://127.0.0.1:11434/v1');
    const address = page.locator('#catalog-endpoint');
    await address.fill(first.endpoint);
    await page.locator('#catalog-auth').check();
    await page.locator('#catalog-key').fill('fixture-secret-alpha');
    await button(page, 'Подключить сервис').click();
    await expect(page.locator('#catalog-message')).toContainText('Подключение сохранено');
    assert.deepEqual(first.calls, [{ method:'GET', url:'/v1/models', authorization:'Bearer fixture-secret-alpha' }]);
    await address.fill(second.endpoint);
    await page.locator('#catalog-auth').uncheck();
    await button(page, 'Подключить сервис').click();
    await expect(page.locator('#model')).toHaveValue('fixture-beta');
    assert.deepEqual(second.calls, [{ method:'GET', url:'/v1/models', authorization:undefined }]);
    await address.fill(first.endpoint);
    first.setStatus(401);
    await button(page, 'Обновить модели').click();
    await expect(page.locator('#catalog-message')).toContainText('401');
    await expect(page.locator('#model')).toHaveValue('fixture-beta');
    assert.equal(first.calls.length, 2);
    assert.equal(second.calls.length, 1);
    first.setStatus(404);
    await page.getByText('Модель и возможности', {exact:true}).click();
    await page.locator('#catalog-manual-model').fill('fixture-manual');
    await button(page, 'Обновить модели').click();
    await expect(page.locator('#model')).toHaveValue('fixture-manual');
    first.setStatus(200);
    await page.locator('#catalog-manual-model').fill('');
    await button(page, 'Обновить модели').click();
    await expect(page.locator('#model')).toHaveValue('fixture-alpha');
    await page.locator('#catalog-model-search').fill('fixture-beta');
    await expect(page.locator('#catalog-model-results option[value="fixture-beta"]')).toHaveCount(1);
    await expect(page.locator('#catalog-model-results option[value="fixture-alpha"]')).toHaveCount(0);
    await button(page, 'Закрыть настройки').click();
    await page.locator('#model').selectOption('fixture-beta');
    await expect(page.locator('#connect-indicator')).toContainText(second.endpoint.replace('http://', ''));
    await button(page, 'Параметры задачи').click();
    await page.locator('#mode').selectOption('chat');
    await button(page, 'Закрыть настройки').click();
    await page.locator('#task').fill('Проверь сохранённое локальное подключение');
    await button(page, 'Запустить задачу').click();
    await page.getByText('Ответ локального стенда fixture-beta', {exact:true}).waitFor();
    assert(second.calls.some(({method,url,authorization}) => method === 'POST' && url === '/v1/chat/completions' && !authorization));
    assert(first.calls.every(({method,authorization}) => method === 'GET' && authorization === 'Bearer fixture-secret-alpha'));
    await page.reload();
    await expect(page.locator('#model')).toHaveValue('fixture-beta');
    await expect(page.locator('#model option[value="fixture-alpha"]')).toHaveCount(1);
    await expect(button(page, 'Развернуть').or(button(page, 'Восстановить размер'))).toBeVisible();
    if (await button(page, 'Развернуть').isVisible()) await button(page, 'Развернуть').click();
    await button(page, 'Восстановить размер').waitFor();
    await button(page, 'Настройки').click();
    await page.locator('#catalog-service').selectOption('ollama');
    await page.screenshot({path:join(screenshots,'provider-catalog.png'), animations:'disabled'});
    await button(page, 'Закрыть настройки').click();
    return { status:'passed', presets:44, local_profiles:2, request_paths:'GET /v1/models, POST /v1/chat/completions', isolated_keys:true };
  } finally {
    first.stop();
    second.stop();
  }
}
