import { invoke, isTauri } from '@tauri-apps/api/core';
import { byId, make } from './dom';

type Route =
  | { kind: 'compatible' | 'local' | 'native'; base: string }
  | { kind: 'custom' | 'giga_chat' }
  | { kind: 'unavailable'; requirements: string };

type Preset = { id: string; name: string; group: string; route: Route };
export type ConnectionChoice = { source: 'studio' | 'developers' | 'custom'; endpoint: string; scope: string; models: string[] };
type GeminiMetadata = { id: string; name: string; tools: boolean; vision: boolean; reasoning: boolean; free_tier: boolean };
let geminiModels = new Map<string, GeminiMetadata>();
export const geminiEndpoint = 'https://generativelanguage.googleapis.com/v1beta/openai';
export const geminiMetadata = (model: string) => geminiModels.get(model);
export type CatalogInput = {
  preset: string;
  endpoint?: string;
  key: string;
  profile?: string;
  model?: string;
  capabilities: { tools: boolean; vision: boolean };
  refresh: boolean;
};

let presets: Preset[] = [];
const select = byId<HTMLSelectElement>('catalog-service');
const endpoint = byId<HTMLInputElement>('catalog-endpoint');
const key = byId<HTMLInputElement>('catalog-key');
const profile = byId<HTMLInputElement>('catalog-profile');
const auth = byId<HTMLInputElement>('catalog-auth');
const connect = byId<HTMLButtonElement>('catalog-connect');
const refresh = byId<HTMLButtonElement>('catalog-refresh');
const guide = byId('catalog-guide');
let busy = false;

export function catalogConnectionName(address: string | undefined) {
  return presets.find((preset) => 'base' in preset.route && preset.route.base === address)?.name ??
    (address ? address.replace(/^https?:\/\//, '') : 'Совместимый API');
}

export async function savedProviders() {
  if (!isTauri()) return [];
  return (await invoke<ConnectionChoice[]>('provider_profiles').catch(() => [])) ?? [];
}

function selected() {
  return presets.find((preset) => preset.id === select.value);
}

function showRoute() {
  const route = selected()?.route;
  const usable = route?.kind === 'compatible' || route?.kind === 'native' || route?.kind === 'local' || route?.kind === 'custom';
  const addressVisible = route?.kind === 'local' || route?.kind === 'custom';
  byId('catalog-setup').hidden = !usable;
  byId('provider-form').hidden = Boolean(route && route.kind !== 'giga_chat');
  byId('catalog-endpoint-wrap').hidden = !addressVisible;
  endpoint.disabled = !addressVisible;
  endpoint.required = addressVisible;
  byId('catalog-auth-wrap').hidden = route?.kind !== 'local';
  byId('catalog-key-wrap').hidden = route?.kind === 'local' && !auth.checked;
  key.disabled = byId('catalog-key-wrap').hidden;
  guide.textContent = route?.kind === 'unavailable' ? route.requirements :
    route?.kind === 'giga_chat' ? 'Выберите AI Studio или Developers ниже.' :
      select.value === 'gemini' ? 'На бесплатном тарифе Google может использовать запросы и ответы для улучшения продуктов. Доступ и квота зависят от проекта Google.' :
      route?.kind === 'compatible' || route?.kind === 'native' ? route.base :
        usable ? 'Укажите ID вручную, если сервер не предоставляет каталог.' : '';
  connect.disabled = !usable || busy;
  refresh.disabled = !usable || busy;
}

export async function initProviderCatalog(
  onConnect: (input: CatalogInput) => Promise<void>,
  onReady: () => void,
) {
  if (!isTauri()) return;
  const [available, metadata] = await Promise.all([
    invoke<Preset[]>('provider_presets').catch(() => []),
    invoke<GeminiMetadata[]>('gemini_model_metadata').catch(() => []),
  ]);
  presets = available ?? [];
  geminiModels = new Map((metadata ?? []).map((model) => [model.id, model]));
  if (!presets?.length) return;
  for (const group of [...new Set(presets.map((preset) => preset.group))]) {
    const list = make('optgroup');
    list.label = group;
    for (const preset of presets.filter((preset) => preset.group === group)) {
      const option = make('option', '', preset.name + (preset.route.kind === 'unavailable' ? ' · пока недоступно' : ''));
      option.value = preset.id;
      list.append(option);
    }
    select.append(list);
  }
  byId('provider-catalog').hidden = false;
  byId('legacy-custom-choice').hidden = true;
  onReady();
  showRoute();
  select.addEventListener('change', () => {
    const route = selected()?.route;
    endpoint.value = route && 'base' in route ? route.base : '';
    key.value = '';
    profile.value = '';
    auth.checked = false;
    byId<HTMLInputElement>('catalog-manual-model').value = '';
    byId<HTMLInputElement>('catalog-tools').checked = false;
    byId<HTMLInputElement>('catalog-vision').checked = false;
    showRoute();
  });
  auth.addEventListener('change', () => {
    if (!auth.checked) key.value = '';
    showRoute();
  });
  refresh.addEventListener('click', () => {
    if (endpoint.disabled || endpoint.reportValidity()) void submit(true);
  });
  byId('catalog-form').addEventListener('submit', (event) => {
    event.preventDefault();
    void submit(false);
  });

  async function submit(refreshing: boolean) {
    if (busy) return;
    busy = true;
    select.disabled = true;
    showRoute();
    const input: CatalogInput = {
      preset: select.value,
      endpoint: endpoint.disabled ? undefined : endpoint.value.trim(),
      key: refreshing || key.disabled ? '' : key.value.trim(),
      profile: profile.value.trim() || undefined,
      model: byId<HTMLInputElement>('catalog-manual-model').value.trim() || undefined,
      capabilities: {
        tools: byId<HTMLInputElement>('catalog-tools').checked,
        vision: byId<HTMLInputElement>('catalog-vision').checked,
      },
      refresh: refreshing,
    };
    try {
      await onConnect(input);
    } finally {
      busy = false;
      select.disabled = false;
      key.value = '';
      showRoute();
    }
  }
}
