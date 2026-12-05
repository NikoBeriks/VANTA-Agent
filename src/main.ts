import { catalogConnectionName, geminiEndpoint, geminiMetadata, initProviderCatalog, savedProviders, type CatalogInput, type ConnectionChoice } from './provider-catalog';
import './style.css';
import './themes.css';
import './obsidian.css';
import { invoke, isTauri } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { byId, fillIcons, icon, make, readLocal, writeLocal } from './dom';
import { initTheme, setHeroVisible, themeAction } from './theme';
import { initCommandPalette } from './command-palette';
import { initObsidianMotion } from './obsidian-motion';
import { clearComputerTarget, computerTarget, initComputer, openComputer } from './computer';
import { initWindow } from './window';
import { maxImageAttachments, readVisionFile, type VisionInput } from './vision';
import { chosenStudioKey, clearStudioKeyForm, initStudioKeys, refreshStudioKeys, updateKeyPicker } from './studio-keys';
import { clearSelectedSkills, getExcludedSkills, getSelectedSkills, initExtensionsUi, refreshExtensionsSection, refreshMcpSection, scheduleSkillRoute, type McpLogEntry } from './extensions';
import { initOrchestratorUi, openOrchestrator } from './orchestrator';

type Source = 'studio' | 'developers' | 'custom' | 'mock';
type CustomCapabilities = { tools: boolean; vision: boolean };
type Mode = 'chat' | 'auto' | 'plan' | 'agent' | 'review' | 'computer' | 'team';
type GitView = 'status' | 'diff' | 'log';
type PermissionProfile = 'read_only' | 'workspace' | 'extended' | 'trusted';
type ConfirmDecision = 'allow_once' | 'allow_for_run' | { deny: string };
type ConfirmPayload = { id: string; request: { tool: string; summary: string; risk?: string | null } };
type Options = { temperature?: number; top_p?: number; max_tokens?: number; streaming: boolean; reasoning_effort?: string };
type Settings = {
  source: Source;
  model: string;
  workspace: string;
  theme: string;
  scope: string;
  options: Options;
  permission_profile?: PermissionProfile;
  extra_dirs?: string[];
  instructions?: string;
  project_memory_enabled?: boolean;
  free_first?: boolean;
  free_only?: boolean;
  custom_base_url?: string;
  custom_profile?: string;
  custom_capabilities?: CustomCapabilities;
  max_steps?: number;
  token_limit?: number;
  recent_workspaces?: string[];
};
type RunEvent = { kind: string; text: string };
type PlanStep = { title: string; status: string };
type Progress = { api_requests?: number; steps_used?: number; max_steps?: number; steps_remaining?: number; token_limit?: number; tokens?: number; estimated_tokens?: number; tokens_used?: number; tokens_remaining?: number };
type RunAccess = { allow_checks?: boolean; allow_commands?: boolean; allow_git_write?: boolean };
type Run = Progress & RunAccess & { id: string; task: string; mode: Mode; execution_mode?: Mode; status: string; answer: string; events: RunEvent[]; managed_workspace?: boolean; chat_parent?: string | null; changed_files?: string[]; artifacts?: string[]; stop_reason?: string; studio_key_id?: string | null; plan?: PlanStep[]; structured_plan?: boolean };
type HistoryEntry = Pick<Run, 'id' | 'task' | 'status'>;
type Boot = { settings: Settings; runs: Run[]; connected: boolean; models?: string[]; vision_models?: string[]; tool_models?: string[] };
type Attachment = { name: string; text: string } | { name: string; image: VisionInput };

const sources: Record<Source, string> = { studio: 'AI Studio', developers: 'Developers', custom: 'Совместимый API', mock: 'Тестовый провайдер' };
const modes: Record<Mode, string> = { chat: 'Чат', auto: 'Авто', plan: 'План', agent: 'Агент', review: 'Проверка', computer: 'Компьютер', team: 'Команда' };
const statusLabels: Record<string, string> = { running: 'Выполняется', completed: 'Завершено', done: 'Завершено', finished: 'Завершено', success: 'Завершено', error: 'Ошибка', failed: 'Ошибка', cancelled: 'Отменено', interrupted: 'Прервано', paused: 'Приостановлено', pending: 'Ожидание', cancelling: 'Остановка' };
const eventLabels: Record<string, string> = { started: 'Задача запущена', tool: 'Действие', output: 'Вывод', final: 'Ответ', error: 'Ошибка', cancelled: 'Остановка', paused: 'Пауза', warning: 'Предупреждение', result: 'Результат', tokens: 'Токены', plan: 'План' };
const planStatuses: Record<string, string> = { pending: 'Ожидает', in_progress: 'В работе', done: 'Готово', failed: 'Ошибка' };
const resumable = new Set(['error', 'failed', 'cancelled', 'interrupted', 'paused']);
const completed = new Set(['completed', 'done', 'finished', 'success']);
const format = new Intl.NumberFormat('ru-RU');
const fallback: Settings = { source: 'studio', model: '', workspace: '', theme: 'obsidian', scope: 'GIGACHAT_API_PERS', options: { streaming: true } };
const taskField = byId<HTMLTextAreaElement>('task');
const modeField = byId<HTMLSelectElement>('mode');
const modelField = byId<HTMLSelectElement>('model');
const allowChecks = byId<HTMLInputElement>('allow-checks');
const allowCommands = byId<HTMLInputElement>('allow-commands');
const allowGitWrite = byId<HTMLInputElement>('allow-git-write');
const allowBrowser = byId<HTMLInputElement>('allow-browser');
const browserOrigin = byId<HTMLInputElement>('browser-origin');
const allowMcp = byId<HTMLInputElement>('allow-mcp');
const allowComputer = byId<HTMLInputElement>('allow-computer');
const permissionProfileField = byId<HTMLSelectElement>('permission-profile');
const confirmDialog = byId<HTMLDialogElement>('confirm-dialog');
const keyField = byId<HTMLInputElement>('api-key');
const scopeField = byId<HTMLSelectElement>('scope');
const customBaseField = byId<HTMLInputElement>('custom-base-url');
const customModelField = byId<HTMLInputElement>('custom-model');
const customToolsField = byId<HTMLInputElement>('custom-tools');
const customVisionField = byId<HTMLInputElement>('custom-vision');
const settingsDialog = byId<HTMLDialogElement>('settings-dialog');
const onboarding = byId<HTMLDialogElement>('onboarding');
const feed = byId('feed');
const conversation = byId('conversation');
const shell = byId('app');
const attachmentsField = byId<HTMLInputElement>('attachments');
const providerForm = byId<HTMLFormElement>('provider-form');
const generationForm = byId<HTMLFormElement>('generation-form');
const limitsForm = byId<HTMLFormElement>('limits-form');
const instructionsForm = byId<HTMLFormElement>('instructions-form');
const instructionsField = byId<HTMLTextAreaElement>('agent-instructions');
const resumeForm = byId<HTMLFormElement>('resume-form');
const resumeDialog = byId<HTMLDialogElement>('resume-dialog');
const toolDialog = byId<HTMLDialogElement>('tool-dialog');
const projectsDialog = byId<HTMLDialogElement>('projects-dialog');
const maxStepsField = byId<HTMLInputElement>('limit-steps');
const tokenLimitField = byId<HTMLInputElement>('limit-tokens');
const resumeChecks = byId<HTMLInputElement>('resume-checks');
const resumeCommands = byId<HTMLInputElement>('resume-commands');
const resumeGit = byId<HTMLInputElement>('resume-git');
const resumeComputer = byId<HTMLInputElement>('resume-computer');
const resumeBrowser = byId<HTMLInputElement>('resume-browser');
const resumeOrigin = byId<HTMLInputElement>('resume-browser-origin');
const resumeMcp = byId<HTMLInputElement>('resume-mcp');
const pendingEvents = new Map<string, RunEvent[]>();

let settings = fallback;
let models: string[] = [];
let providerProfiles: ConnectionChoice[] = [];
let runs: Run[] = [];
let selectedId: string | undefined;
let activeId: string | undefined;
let starting = false;
let startingResumeId: string | undefined;
let cancelling = false;
let connected = false;
let connecting = false;
let historyLimit = 50;
let historyMatches: HistoryEntry[] = [];
let historyTimer = 0;
let historyRequest = 0;
let historySelection = 0;
let activeInspector = 'plan';
let activeLog = 'all';
let renderedInspector = '';
let choosingWorkspace = false;
let gitView: GitView = 'status';
let gitOutput = '';
let gitRequest = 0;
let detailsTimeout: number | undefined;
let answerFrame = 0;
let providerSource: Source = 'studio';
let pinned = new Set(readLocal<string[]>('pinned', []));
let attachments: Attachment[] = [];
let visionModels = new Set<string>();
let toolModels = new Set<string>();
const mobileNav = window.matchMedia('(max-width: 610px)');
let mobileNavOpen = false;
const layout = { nav: 260, inspector: 310, log: 224, navOpen: true, inspectorOpen: false, logOpen: false, ...readLocal('layout', {}) };
const openCommandPalette = initCommandPalette();
const modePicker = byId('mode-picker');
const inlineMode = byId<HTMLButtonElement>('inline-mode');
const systemLog: RunEvent[] = [];
let mcpLog: McpLogEntry[] = [];

function selected() {
  return runs.find((run) => run.id === selectedId);
}

function active() {
  return starting || Boolean(activeId);
}

function workspaceName() {
  return folderName(settings.workspace) || 'Рабочая папка';
}

function folderName(path: string) {
  return path.split(/[\\/]/).filter(Boolean).at(-1) ?? path;
}

function allowsAgentTools() {
  return settings.source !== 'custom' || toolModels.has(settings.model) || settings.custom_capabilities?.tools === true;
}

function renderStatus() {
  const capabilities = byId('provider-capabilities');
  const currentModel = settings.model;
  capabilities.hidden = !connected || !currentModel;
  capabilities.textContent = [
    'Чат',
    toolModels.has(currentModel) ? 'Инструменты доступны' : 'Функции API недоступны',
    visionModels.has(currentModel) ? 'Изображения доступны' : 'Изображения недоступны',
  ].join(' · ');

  byId('workspace-name').textContent = settings.workspace ? workspaceName() : 'Без проекта';
  byId('side-project-name').textContent = settings.workspace ? workspaceName() : 'Без проекта';
  byId('workspace-button').title = settings.workspace || 'Выбрать рабочую папку';
  const connectIndicator = byId('connect-indicator');
  connectIndicator.dataset.connected = String(connected);
  const connectionName = connected ? currentConnectionName() : 'Нет подключения';
  connectIndicator.lastElementChild!.textContent = connectionName;
  connectIndicator.setAttribute('aria-label', connectionName);
  connectIndicator.title = connectionName;
  byId('source-name').textContent = connected ? currentConnectionName() : 'Не подключён';
  byId('agent-dot').dataset.active = String(active());
  const run = selected();
  renderProgress(run);
  const agentStatus = byId('agent-status');
  const status = active() ? (cancelling ? 'Остановка агента' : 'Агент работает') : (run ? statusLabels[run.status] ?? run.status : 'Готов к работе');
  if (agentStatus.textContent !== status) agentStatus.textContent = status;
  byId('inspector-requests').textContent = typeof run?.api_requests === 'number' ? format.format(run.api_requests) : '–';
  byId('inspector-tokens').textContent = typeof run?.tokens === 'number' ? format.format(run.tokens) : '–';
  byId('workspace-hint').textContent = modeField.value === 'chat' ? '' : settings.workspace || 'Изолированная папка VANTA';
  byId('workspace-hint').title = byId('workspace-hint').textContent ?? '';
  byId('start').hidden = active();
  byId<HTMLButtonElement>('stop').hidden = !active();
  byId<HTMLButtonElement>('stop').disabled = starting || cancelling;
  modelField.disabled = (!connected && !providerProfiles.length) || connecting || active();
  byId<HTMLSelectElement>('catalog-model-results').disabled = modelField.disabled;
  updateKeyPicker(connected && settings.source === 'studio' && modeField.value !== 'computer', active());
  modeField.disabled = active();
  inlineMode.disabled = modeField.disabled;
  byId('inline-mode-name').textContent = modes[modeField.value as Mode];
  for (const option of modePicker.querySelectorAll<HTMLButtonElement>('button')) {
    option.setAttribute('aria-pressed', String(option.dataset.mode === modeField.value));
  }
  if (inlineMode.disabled && !modePicker.hidden) setModePicker(false);
  const isAgent = (modeField.value === 'agent' || modeField.value === 'auto') && allowsAgentTools();
  const readonly = settings.permission_profile === 'read_only';
  byId('composer-permissions').hidden = !isAgent;
  const target = computerTarget();
  byId('allow-computer-wrap').hidden = !isAgent || !target;
  byId('allow-computer-label').textContent = target || 'Выбранное окно';
  byId('allow-computer-wrap').title = target ? 'Доступ к окну «' + target + '» для одного запуска' : '';
  allowChecks.disabled = active() || readonly || !settings.workspace;
  allowCommands.disabled = active() || readonly || !settings.workspace;
  allowGitWrite.disabled = active() || readonly || !settings.workspace;
  allowBrowser.disabled = active() || readonly;
  browserOrigin.hidden = !isAgent || !allowBrowser.checked;
  browserOrigin.disabled = allowBrowser.disabled;
  allowMcp.disabled = active() || readonly;
  allowComputer.disabled = active() || readonly || !target;
  const computer = modeField.value === 'computer';
  taskField.disabled = active() || computer;
  taskField.required = !computer;
  taskField.placeholder = computer ? 'Откройте панель управления Windows…' : modeField.value === 'chat' ? 'Напишите сообщение…' : 'Опишите, что должен сделать агент…';
  byId('start').setAttribute('aria-label', computer ? 'Открыть управление Windows' : 'Запустить задачу');
}

function renderProgress(run?: Run) {
  const panel = byId('run-progress');
  panel.hidden = !run || (run.execution_mode ?? run.mode) === 'chat' || (!run.max_steps && !run.token_limit);
  if (!run || panel.hidden) return;
  const update = (kind: 'steps' | 'tokens', count: number | undefined, limit: number | undefined) => {
    const meter = byId<HTMLProgressElement>(kind + '-meter');
    meter.closest('label')!.hidden = !limit;
    if (!limit) return;
    const used = count ?? 0;
    meter.max = limit;
    meter.value = Math.min(used, limit);
    meter.dataset.nearLimit = String(used >= limit * .85);
    byId(kind + '-count').textContent = format.format(used) + ' / ' + format.format(limit);
  };
  update('steps', run.steps_used, run.max_steps);
  update('tokens', run.tokens_used ?? run.tokens, run.token_limit);
  const approximate = (run.estimated_tokens ?? 0) > 0;
  byId('tokens-label').firstChild!.textContent = approximate ? 'Токены (с оценкой) ' : 'Токены ';
  const current = [...run.events].reverse().find((event) => ['started', 'warning', 'paused'].includes(event.kind));
  const warning = (run.status === 'paused' && current?.kind === 'paused') || (run.status === 'running' && current?.kind === 'warning') ? current.text : '';
  showNotice('run-warning', warning);
}

function currentConnectionName() {
  if (settings.source !== 'custom') return sources[settings.source];
  const service = catalogConnectionName(settings.custom_base_url);
  return settings.custom_profile ? service + ' · ' + settings.custom_profile : service;
}

function sameConnection(profile: ConnectionChoice) {
  return profile.source === settings.source &&
    (profile.source === 'custom' ? profile.endpoint === settings.custom_base_url && profile.scope === (settings.custom_profile ?? '') :
      profile.source === 'developers' ? profile.scope === settings.scope : true);
}

function profileName(profile: ConnectionChoice) {
  if (profile.source === 'custom') return catalogConnectionName(profile.endpoint) + ' · ' + (profile.scope || profile.endpoint);
  if (profile.source === 'developers') return 'GigaChat Developers · ' + profile.scope;
  return 'GigaChat AI Studio';
}

function renderModels() {
  modelField.replaceChildren();
  const list = [...new Set([settings.model, ...models].filter(Boolean))];
  if (connected && list.length) {
    const group = make('optgroup');
    group.label = currentConnectionName();
    group.dataset.endpoint = settings.source === 'custom' ? settings.custom_base_url : '';
    for (const model of list) {
      const label = (group.dataset.endpoint === geminiEndpoint ? geminiMetadata(model)?.name : undefined) ?? model;
      const option = make('option', '', visionModels.has(model) ? label + ' · изображения' : label);
      option.value = model;
      option.selected = model === settings.model;
      group.append(option);
    }
    modelField.append(group);
  } else {
    const option = make('option', '', 'Выберите подключение');
    option.value = '';
    option.selected = true;
    option.disabled = true;
    modelField.append(option);
  }
  for (const [index, profile] of providerProfiles.entries()) {
    if (connected && sameConnection(profile)) continue;
    const group = make('optgroup');
    group.label = profileName(profile);
    group.dataset.endpoint = profile.endpoint;
    for (const model of profile.models) {
      const option = make('option', '', (profile.endpoint === geminiEndpoint ? geminiMetadata(model)?.name : undefined) ?? model);
      option.value = model;
      option.dataset.profileIndex = String(index);
      group.append(option);
    }
    modelField.append(group);
  }
  if (connected) modelField.value = settings.model;
  modelField.title = connected ? currentConnectionName() + ' / ' + settings.model : 'Сначала подключите провайдера';
  renderModelSearch();
}

function renderModelSearch() {
  const filter = byId<HTMLInputElement>('catalog-model-search').value.trim().toLocaleLowerCase();
  const geminiFilter = byId<HTMLSelectElement>('gemini-filter');
  const showGemini = Boolean(modelField.querySelector(`optgroup[data-endpoint="${geminiEndpoint}"]`));
  byId('gemini-filter-wrap').hidden = !showGemini;
  if (!showGemini) geminiFilter.value = 'all';
  const result = byId<HTMLSelectElement>('catalog-model-results');
  byId('catalog-models').hidden = !connected && !providerProfiles.length;
  result.replaceChildren();
  const blank = make('option', '', 'Выберите модель');
  blank.value = '';
  blank.disabled = true;
  blank.selected = true;
  result.append(blank);
  for (const group of modelField.querySelectorAll('optgroup')) {
    const matches = [...group.querySelectorAll('option')].filter((option) => {
      if (!(group.label + ' ' + option.value + ' ' + option.textContent).toLocaleLowerCase().includes(filter)) return false;
      if (geminiFilter.value === 'all') return true;
      const metadata = group.dataset.endpoint === geminiEndpoint ? geminiMetadata(option.value) : undefined;
      if (!metadata) return false;
      switch (geminiFilter.value) {
        case 'free': return metadata.free_tier;
        case 'paid': return !metadata.free_tier;
        case 'tools': return metadata.tools;
        case 'vision': return metadata.vision;
        case 'reasoning': return metadata.reasoning;
        default: return false;
      }
    });
    if (!matches.length) continue;
    const clone = group.cloneNode(false) as HTMLOptGroupElement;
    for (const option of matches) {
      const copy = option.cloneNode(true) as HTMLOptionElement;
      copy.selected = false;
      clone.append(copy);
    }
    result.append(clone);
  }
}

async function refreshProviderProfiles() {
  providerProfiles = await savedProviders();
  renderModels();
  renderStatus();
}

type Connected = Pick<Boot, 'settings' | 'vision_models' | 'tool_models'> & { models: string[] };
function acceptConnection(reply: Connected) {
  models = reply.models;
  visionModels = new Set(reply.vision_models);
  toolModels = new Set(reply.tool_models);
  settings = reply.settings;
  connected = true;
  recordSystemEvent('connection', 'Подключение установлено · ' + (sources[settings.source] ?? 'API'));
  renderModels();
  renderStatus();
}

async function connectFromCatalog(input: CatalogInput) {
  if (connecting || active()) {
    showNotice('catalog-message', 'Дождитесь завершения текущей операции', true);
    return;
  }
  connecting = true;
  renderStatus();
  showNotice('catalog-message', 'Запрашиваю каталог моделей…');
  try {
    acceptConnection(await invoke<Connected>('connect_catalog', { input }));
    await refreshProviderProfiles();
    showNotice('catalog-message', 'Подключение сохранено. Моделей: ' + format.format(models.length));
  } catch (error) {
    showNotice('catalog-message', describe(error).split(input.key || '\u0000').join('••••'), true);
    recordSystemEvent('connection_error', 'Проверка подключения завершилась ошибкой');
  } finally {
    connecting = false;
    renderStatus();
  }
}

async function selectModel(option: HTMLOptionElement | undefined) {
  if (!option?.value || active() || connecting) return;
  const profile = providerProfiles[Number(option.dataset.profileIndex)] ??
    (settings.source === 'custom' ? providerProfiles.find(sameConnection) : undefined);
  connecting = true;
  renderStatus();
  try {
    if (profile) {
      const { source, endpoint, scope } = profile;
      acceptConnection(await invoke<Connected>('select_provider_profile', {
        selection: { source, endpoint, scope, model: option.value },
      }));
    } else await saveSettings({ model: option.value });
  } catch (error) {
    toast(describe(error), true);
  } finally {
    connecting = false;
    renderModels();
    renderStatus();
  }
}

function updateHistorySearch() {
  const request = ++historyRequest;
  clearTimeout(historyTimer);
  const query = byId<HTMLInputElement>('history-filter').value.trim();
  historyLimit = 50;
  historyMatches = [];
  renderHistory();
  if (!query || !isTauri()) return;
  historyTimer = window.setTimeout(async () => {
    try {
      const results = await invoke<HistoryEntry[]>('search_history', { query });
      if (request !== historyRequest) return;
      historyMatches = results;
      renderHistory();
    } catch (error) {
      if (request === historyRequest) toast(describe(error), true);
    }
  }, 200);
}

async function openHistoryRun(id: string | undefined) {
  const request = ++historySelection;
  if (!id || runs.some((run) => run.id === id)) {
    setSelected(id);
    return;
  }
  try {
    const run = await invoke<Run>('open_history_run', { id });
    if (historySelection !== request) return;
    if (!runs.some((known) => known.id === run.id)) runs.push(run);
    setSelected(id);
  } catch (error) {
    if (historySelection === request) toast(describe(error), true);
  }
}

function renderHistory() {
  const filter = byId<HTMLInputElement>('history-filter').value.trim().toLocaleLowerCase('ru');
  const includes = (text: string) => text.toLocaleLowerCase('ru').includes(filter);
  const list: HistoryEntry[] = runs.filter((run) => !filter || includes(run.task) || includes(run.answer) ||
    run.events.some((event) => includes(event.text)));
  if (filter && historyMatches.length) {
    const known = new Set(list.map((run) => run.id));
    list.push(...historyMatches.filter((run) => !known.has(run.id)));
  }
  list.sort((a, b) => Number(pinned.has(b.id)) - Number(pinned.has(a.id)));
  const history = byId('history');
  history.replaceChildren();
  for (const run of list.slice(0, historyLimit)) {
    const button = make('button', 'history-item');
    button.type = 'button';
    button.dataset.action = 'open-run';
    button.dataset.runId = run.id;
    button.dataset.status = run.status;
    button.title = run.task.split('\n')[0];
    button.setAttribute('aria-current', run.id === selectedId ? 'page' : 'false');
    button.append(icon(pinned.has(run.id) ? 'pin' : 'history'), make('span', '', run.task.split('\n')[0]));
    history.append(button);
  }
  if (!list.length) {
    const empty = make('p', filter ? 'history-empty' : 'history-empty is-empty', filter ? 'Задачи не найдены' : 'Здесь появятся запущенные задачи');
    if (!filter) empty.prepend(icon('history'));
    history.append(empty);
  }
  byId('more-history').hidden = list.length <= historyLimit;
}

function keepFeedAtBottom() {
  const nearBottom = feed.scrollHeight - feed.scrollTop - feed.clientHeight < 110;
  return () => {
    if (nearBottom) feed.scrollTop = feed.scrollHeight;
  };
}

function eventRow(event: RunEvent, tool?: string) {
  const dangerous = event.kind === 'error';
  const expandable = ['output', 'result'].includes(event.kind) || event.text.length > 220;
  const item = make('div', 'trace-event' + (dangerous ? ' trace-error' : '') + (event.kind === 'tool' ? ' trace-tool' : ''));
  const glyph = { tool: 'command', plan: 'map', output: 'terminal', result: 'check', error: 'close', cancelled: 'stop', paused: 'history' };
  const badge = make('span', 'trace-node');
  badge.append(icon(glyph[event.kind as keyof typeof glyph] ?? 'file'));
  item.append(badge);
  const label = eventLabels[event.kind] ?? event.kind;
  if (!expandable) {
    item.append(make('span', 'event-kind', label), make('p', 'event-text', event.text));
  } else {
    const preview = make('div', 'tool-preview');
    const peek = make('button', 'tool-view', label);
    peek.type = 'button';
    peek.setAttribute('aria-label', 'Открыть полностью · ' + (tool ?? label));
    peek.append(icon('corner'));
    peek.addEventListener('click', () => {
      byId('tool-heading').textContent = label;
      byId('tool-summary').textContent = tool ?? '';
      byId('tool-summary').hidden = !tool;
      byId('tool-output').textContent = event.text;
      toolDialog.showModal();
    });
    preview.append(peek, make('pre', 'event-text', event.text.split('\n').slice(0, 3).join('\n').slice(0, 320)));
    item.append(preview);
  }
  return item;
}

function findTool(events: RunEvent[], index: number) {
  for (let cursor = index - 1; cursor >= 0; cursor--) {
    if (events[cursor].kind === 'tool') return events[cursor].text;
    if (['final', 'paused', 'started', 'cancelled'].includes(events[cursor].kind)) return undefined;
  }
}

function renderEvents(events: RunEvent[], kinds: string[], limit: number) {
  const matches = events.flatMap((event, index) => kinds.includes(event.kind) ? [index] : []);
  return matches.slice(-limit).map((index) => eventRow(events[index], findTool(events, index)));
}

const traceKinds = ['tool', 'plan', 'output', 'result', 'error', 'cancelled', 'paused', 'warning'];

function renderFeed() {
  const run = selected();
  const hero = byId('empty');
  hero.hidden = Boolean(run);
  hero.inert = Boolean(run);
  setHeroVisible(!run);
  conversation.hidden = !run;
  byId('run-header').hidden = !run;
  if (!run) byId<HTMLDetailsElement>('run-progress-details').open = false;
  const pin = byId('pin-run');
  const isPinned = Boolean(run && pinned.has(run.id));
  pin.hidden = !run;
  pin.setAttribute('aria-pressed', String(isPinned));
  pin.setAttribute('aria-label', isPinned ? 'Открепить задачу' : 'Закрепить задачу');
  pin.title = pin.getAttribute('aria-label')!;
  byId('resume-run').hidden = !run || !resumable.has(run.status) || active();
  byId('undo-run').hidden = !run || !completed.has(run.status) || (run.execution_mode ?? run.mode) !== 'agent' || !run.changed_files?.length || active();
  const previousTrace = conversation.querySelector<HTMLDetailsElement>('.run-details');
  const traceWasOpen = previousTrace?.open && previousTrace.dataset.runId === run?.id;
  conversation.replaceChildren();
  if (!run) return;
  const mode = run.execution_mode ?? run.mode;
  const plainChat = mode === 'chat' || mode === 'auto' && !run.execution_mode;
  conversation.dataset.runMode = plainChat ? 'chat' : 'agent';
  const priorTurns: Run[] = [];
  for (let parent = run.chat_parent; parent && priorTurns.length < 50;) {
    const turn = runs.find((entry) => entry.id === parent && (entry.execution_mode ?? entry.mode) === 'chat');
    if (!turn || turn.id === run.id || priorTurns.includes(turn)) break;
    priorTurns.unshift(turn);
    parent = turn.chat_parent;
  }
  for (const turn of priorTurns) {
    const prompt = turn.task.split('\n\n--- Контекст из приложенных файлов ---')[0];
    conversation.append(make('blockquote', 'prompt', prompt), make('div', 'response-body', turn.answer));
  }
  const heading = make('div', 'run-meta');
  const modeName = run.mode === 'auto' && run.execution_mode ? `${modes.auto} · ${modes[run.execution_mode]}` : modes[run.mode];
  heading.append(make('span', '', modeName ?? run.mode), make('span', 'run-state', statusLabels[run.status] ?? run.status));
  const prompt = make('blockquote', 'prompt', run.task.split('\n\n--- Контекст из приложенных файлов ---')[0]);
  const details = make('details', 'run-details');
  details.dataset.runId = run.id;
  details.open = Boolean(traceWasOpen);
  const trace = make('div', 'trace');
  trace.append(...renderEvents(run.events, traceKinds, 100));
  const timeline = make('div', 'run-plan');
  timeline.replaceChildren(...renderPlan(run));
  details.append(make('summary', '', 'Действия и проверки'), timeline, trace);
  const response = make('section', plainChat ? 'response' : 'response agent-response');
  const label = make('h2', '', plainChat ? 'Ответ' : 'Ответ агента');
  const body = make('div', 'response-body', run.answer || (run.status === 'running' ? 'В работе…' : ''));
  body.id = 'response-body';
  response.append(label, body);
  if (!plainChat && run.status === 'running') {
    const progress = make('div', 'liquid-track');
    progress.setAttribute('aria-hidden', 'true');
    progress.append(make('div', 'liquid-progress'));
    response.append(progress);
  }
  response.hidden = !run.answer && run.status !== 'running';
  conversation.append(heading, prompt, response);
  if (run.artifacts?.length && run.status !== 'running') {
    const list = make('ul', 'artifact-list');
    for (const path of run.artifacts) {
      const row = make('li', 'artifact-row');
      const actions = make('span', 'artifact-actions');
      for (const [action, glyph, label] of [['open', 'file', 'Открыть'], ['save', 'download', 'Сохранить копию'], ['reveal', 'folder', 'Расположение']]) {
        const control = button('', 'artifact', glyph);
        control.dataset.artifactAction = action;
        control.dataset.artifactPath = path;
        control.setAttribute('aria-label', label + ' ' + path);
        control.title = label;
        actions.append(control);
      }
      row.append(make('span', '', path), actions);
      list.append(row);
    }
    const section = make('section', 'run-artifacts');
    section.append(make('h2', '', 'Файлы задачи'), list);
    conversation.append(section);
  }
  if (!plainChat) conversation.append(details);
}

function button(label: string, action: string, iconName?: string) {
  const element = make('button', 'button', label);
  element.type = 'button';
  element.dataset.action = action;
  if (iconName) element.prepend(icon(iconName));
  return element;
}

function scheduleDetails() {
  if (detailsTimeout !== undefined) return;
  detailsTimeout = window.setTimeout(() => {
    detailsTimeout = undefined;
    renderInspector();
    renderLog();
  }, 100);
}

function renderPlan(run: Run) {
  if (!run.plan?.length) return [];
  const steps = make('ol', 'plan-steps');
  for (const step of run.plan) {
    const item = make('li', 'plan-step');
    item.dataset.status = step.status;
    const badge = make('span', 'plan-icon');
    badge.append(icon(step.status === 'done' ? 'check' : step.status === 'failed' ? 'close' : 'map'));
    item.append(badge, make('strong', '', step.title), make('span', 'plan-status', planStatuses[step.status] ?? step.status));
    steps.append(item);
  }
  return [steps];
}

function renderInspector() {
  const panel = byId('inspector-content');
  const key = (selectedId ?? '') + ':' + activeInspector;
  if (panel.contains(document.activeElement) && activeInspector === 'tools' && renderedInspector === key) return;
  renderedInspector = key;
  panel.replaceChildren();
  const run = selected();
  const events = run?.events ?? [];
  document.querySelectorAll<HTMLButtonElement>('[data-inspector]').forEach((tab) => tab.setAttribute('aria-pressed', String(tab.dataset.inspector === activeInspector)));
  if (activeInspector === 'git') {
    const group = make('div', 'git-actions');
    for (const [view, title] of [['status', 'Статус'], ['diff', 'Diff'], ['log', 'История']]) {
      const item = button(title, 'git-' + view);
      item.setAttribute('aria-pressed', String(gitView === view));
      group.append(item);
    }
    const refresh = button('', 'git-refresh', 'refresh');
    refresh.setAttribute('aria-label', 'Обновить Git');
    refresh.title = 'Обновить Git';
    group.append(refresh);
    panel.append(group, make('pre', 'git-output', gitOutput || 'Откройте рабочую папку Git'));
    return;
  }
  if (activeInspector === 'files') {
    panel.append(make('p', 'panel-message', settings.workspace || 'Рабочая папка не выбрана'));
    const matches = events.filter((event) => event.kind === 'tool').filter((event) => /read|write|file|list|patch|search|файл|папк/i.test(event.text));
    if (run?.changed_files?.length) {
      const files = make('ul', 'changed-files');
      for (const path of run.changed_files) files.append(make('li', '', path));
      panel.append(make('h3', 'panel-message', 'Изменённые файлы'), files);
    }
    if (matches.length) panel.append(...matches.slice(-30).map((event) => eventRow(event)));
    else if (!run?.changed_files?.length) panel.append(make('p', 'panel-message', 'Действия с файлами появятся здесь'));
    return;
  }
  const plan = activeInspector === 'plan';
  if (plan && run?.plan?.length) {
    panel.append(...renderPlan(run));
    return;
  }
  const showTextPlan = !run?.structured_plan && !events.some((event) => event.kind === 'plan_snapshot');
  const matches = renderEvents(events, plan ? (showTextPlan ? ['plan'] : []) : ['tool', 'output', 'result'], 30);
  if (matches.length) panel.append(...matches);
  else {
    const blank = make('div', 'panel-empty');
    blank.append(icon(plan ? 'map' : 'command'), make('p', '', plan ? 'План ещё не составлен' : 'Инструменты пока не запускались'));
    if (plan) blank.append(make('span', '', 'Шаги появятся по ходу задачи'));
    panel.append(blank);
  }
}

function recordSystemEvent(kind: string, text: string) {
  systemLog.push({ kind, text });
  if (systemLog.length > 80) systemLog.shift();
  renderLog();
}

async function loadJournalMcp() {
  if (!isTauri()) return;
  try {
    mcpLog = await invoke<McpLogEntry[]>('ext_mcp_logs', { limit: 30 });
    renderLog();
  } catch { /* Task and connection events remain available without MCP history. */ }
}

function renderLog() {
  if (!layout.logOpen) return;
  const log = byId('log-body');
  const atBottom = log.scrollHeight - log.clientHeight - log.scrollTop < 50;
  const taskEvents = (selected()?.events ?? []).filter((event) => !['delta', 'progress', 'plan_snapshot'].includes(event.kind));
  const systemEvents = [...systemLog, ...mcpLog.map((event) => ({ kind: 'mcp', text: `[${event.alias}] ${event.message}` }))];
  const events = activeLog === 'system' ? systemEvents : activeLog === 'all' ? [...systemEvents, ...taskEvents]
    : [...systemEvents, ...taskEvents].filter((event) => event.kind === activeLog || (activeLog === 'error' && event.kind === 'connection_error'));
  log.replaceChildren();
  document.querySelectorAll<HTMLButtonElement>('[data-log]').forEach((tab) => tab.setAttribute('aria-pressed', String(tab.dataset.log === activeLog)));
  if (!events.length) log.append(make('p', 'panel-message', 'Событий пока нет'));
  for (const event of events.slice(-120)) {
    const row = make('div', 'log-row');
    const systemLabel = { connection: 'Подключение', connection_error: 'Ошибка подключения', workspace: 'Проект', mcp: 'MCP' };
    row.append(make('span', 'log-kind', eventLabels[event.kind] ?? systemLabel[event.kind as keyof typeof systemLabel] ?? event.kind), make('pre', '', event.text));
    log.append(row);
  }
  if (atBottom) log.scrollTop = log.scrollHeight;
}

function showNotice(id: string, message: string, error = false) {
  const notice = byId(id);
  if (notice.textContent !== message) notice.textContent = message;
  notice.hidden = !message;
  notice.classList.toggle('error', error);
}

function toast(message: string, error = false) {
  const container = byId('toasts');
  const toast = make('p', 'toast' + (error ? ' error' : ''), message);
  container.replaceChildren(toast);
  window.setTimeout(() => toast.remove(), 5100);
}

function describe(error: unknown) {
  return error instanceof Error ? error.message : String(error);
}

async function saveSettings(change: Partial<Settings>) {
  const next = { ...settings, ...change };
  await invoke('save_settings', { settings: next });
  settings = next;
  renderModels();
  renderStatus();
}

function syncProvider(source: Source) {
  providerSource = source;
  for (const radio of providerForm.querySelectorAll<HTMLInputElement>('[name=source]')) radio.checked = radio.value === source;
  byId('scope-wrap').hidden = source !== 'developers';
  byId('custom-base-wrap').hidden = source !== 'custom';
  customBaseField.disabled = source !== 'custom';
  customBaseField.required = source === 'custom';
  customBaseField.value = settings.custom_base_url || '';
  byId('custom-model-wrap').hidden = source !== 'custom';
  const existing = settings.source === 'custom';
  customModelField.value = existing ? settings.model : '';
  customToolsField.checked = existing && Boolean(settings.custom_capabilities?.tools);
  customVisionField.checked = existing && Boolean(settings.custom_capabilities?.vision);
  keyField.value = '';
  scopeField.value = settings.scope || fallback.scope;
  byId('reasoning-wrap').hidden = !canSetReasoning();
}

function canSetReasoning() {
  return settings.source === 'studio' || (settings.source === 'custom' && settings.custom_base_url === geminiEndpoint && Boolean(geminiMetadata(settings.model)?.reasoning));
}

type SettingsSection = 'task' | 'provider' | 'theme' | 'limits' | 'keys' | 'extensions' | 'mcp';

function showSettings(section: SettingsSection) {
  document.querySelectorAll<HTMLButtonElement>('[data-settings]').forEach((control) => control.setAttribute('aria-pressed', String(control.dataset.settings === section)));
  for (const name of ['task', 'provider', 'theme', 'limits', 'keys', 'extensions', 'mcp']) byId(name + '-settings').hidden = section !== name;
  if (section === 'keys') void refreshStudioKeys(true);
  if (section === 'extensions') void refreshExtensionsSection();
  if (section === 'mcp') void refreshMcpSection();
  if (!settingsDialog.open) {
    syncProvider(settings.source === 'mock' || settings.source === 'custom' ? 'studio' : settings.source);
    syncGeneration();
    permissionProfileField.value = settings.permission_profile ?? 'workspace';
    permissionProfileField.disabled = active();
    maxStepsField.value = String(settings.max_steps ?? 40);
    tokenLimitField.value = String(settings.token_limit ?? 200_000);
    byId<HTMLSelectElement>('cost-policy').value = settings.free_only ? 'free-only' : settings.free_first ? 'free-first' : 'standard';
    instructionsField.value = settings.instructions ?? '';
    byId<HTMLInputElement>('project-memory-enabled').checked = settings.project_memory_enabled ?? true;
    byId<HTMLButtonElement>('delete-project-memory').disabled = !settings.workspace || active();
    showNotice('limits-message', '');
    showNotice('instructions-message', '');
    showNotice('provider-message', connected ? 'Подключён ' + sources[settings.source] : '');
    if (onboarding.open) onboarding.close();
    settingsDialog.showModal();
  }
}

function syncGeneration() {
  for (const input of generationForm.querySelectorAll<HTMLInputElement | HTMLSelectElement>('input, select')) {
    if (input instanceof HTMLInputElement && input.name === 'streaming') input.checked = settings.options.streaming;
    else input.value = String(settings.options[input.name as keyof Options] ?? '');
  }
}

async function connect(source: Source) {
  if (connecting) return;
  if (active()) {
    showNotice('provider-message', 'Дождитесь завершения задачи', true);
    return;
  }
  const key = source === 'mock' ? '' : keyField.value.trim();
  connecting = true;
  const submit = byId<HTMLButtonElement>('connect');
  submit.disabled = true;
  showNotice('provider-message', 'Проверяю подключение…');
  const scope = source === 'developers' ? scopeField.value : fallback.scope;
  const customBaseUrl = source === 'custom' ? customBaseField.value.trim() : undefined;
  const customModel = source === 'custom' ? customModelField.value.trim() : undefined;
  const customCapabilities = source === 'custom' ? { tools: customToolsField.checked, vision: customVisionField.checked } : undefined;
  try {
    const reply = await invoke<Pick<Boot, 'settings' | 'vision_models' | 'tool_models'> & { models: string[] }>('connect', { source, key, scope, customBaseUrl, customModel, customCapabilities });
    acceptConnection(reply);
    syncProvider(source === 'mock' || source === 'custom' ? 'studio' : source);
    await refreshProviderProfiles();
    if (source === 'studio') void refreshStudioKeys();
    showNotice('provider-message', models.length ? 'Подключено. Доступно моделей: ' + format.format(models.length) : 'Подключено');
    toast('Провайдер подключён');
  } catch (error) {
    showNotice('provider-message', describe(error).split(key || '\u0000').join('••••'), true);
    recordSystemEvent('connection_error', 'Проверка подключения завершилась ошибкой');
  } finally {
    connecting = false;
    submit.disabled = false;
  }
}

function showProjects() {
  byId('detach-project').hidden = !settings.workspace;
  const list = byId('recent-projects');
  const folders = [...new Set([settings.workspace, ...(settings.recent_workspaces ?? [])].filter(Boolean))].slice(0, 10);
  list.replaceChildren();
  for (const path of folders) {
    const option = button('', 'switch-project', 'folder');
    option.classList.add('project-option');
    option.dataset.path = path;
    option.disabled = path === settings.workspace;
    const description = make('span', 'project-description');
    description.append(make('strong', '', folderName(path)), make('small', '', path));
    option.append(description);
    if (path === settings.workspace) option.append(make('span', 'key-primary', 'Текущая'));
    list.append(option);
  }
  if (!folders.length) list.append(make('p', 'secondary', 'Недавних рабочих папок пока нет'));
  showNotice('projects-message', '');
  if (!projectsDialog.open) projectsDialog.showModal();
}

async function chooseWorkspace(recentPath?: string) {
  if (choosingWorkspace) return;
  if (active()) {
    if (projectsDialog.open) showNotice('projects-message', 'Дождитесь завершения задачи', true);
    else toast('Дождитесь завершения задачи', true);
    return;
  }
  choosingWorkspace = true;
  try {
    const path = recentPath ?? await invoke<string | null>('choose_workspace');
    if (path === null) return;
    if (path) {
      const recent = (settings.recent_workspaces ?? []).filter((entry) => entry !== path);
      await saveSettings({ workspace: path, recent_workspaces: [path, ...recent].slice(0, 10) });
    } else {
      await saveSettings({ workspace: '' });
      modeField.value = 'chat';
      renderStatus();
    }
    scheduleSkillRoute(taskField.value, settings.workspace);
    if (projectsDialog.open) projectsDialog.close();
    if (onboarding.open) {
      onboarding.close();
      writeLocal('onboarded', true);
    }
    if (activeInspector === 'git') void loadGit(gitView);
    else renderInspector();
    toast(path ? 'Рабочая папка выбрана' : 'Рабочая папка отключена');
    recordSystemEvent('workspace', path ? 'Выбран проект · ' + folderName(path) : 'Проект отключён');
  } catch (error) {
    if (projectsDialog.open) showNotice('projects-message', describe(error), true);
    else toast(describe(error), true);
  } finally {
    choosingWorkspace = false;
  }
}

function setSelected(id: string | undefined) {
  historySelection++;
  selectedId = id;
  const run = selected();
  if (run && (run.execution_mode ?? run.mode) === 'chat') modeField.value = run.mode;
  renderHistory();
  renderFeed();
  renderStatus();
  renderInspector();
  renderLog();
  feed.scrollTop = 0;
}

function renderAttachments() {
  const list = byId('attachment-list');
  list.hidden = !attachments.length;
  list.replaceChildren();
  attachments.forEach((attachment, index) => {
    const chip = make('div', 'attachment');
    const preview = make('details', 'attachment-preview');
    const title = make('summary', '', attachment.name);
    title.title = 'Предпросмотр содержимого';
    if ('image' in attachment) {
      const image = make('img', 'attachment-image');
      image.alt = attachment.name;
      image.src = attachment.image.data_url;
      preview.append(title, image);
    } else {
      preview.append(title, make('pre', '', attachment.text));
    }
    const remove = button('', 'remove-attachment', 'close');
    remove.classList.add('icon-button');
    remove.dataset.index = String(index);
    remove.setAttribute('aria-label', 'Убрать ' + attachment.name);
    chip.append(icon('file'), preview, remove);
    list.append(chip);
  });
}

function addAttachments(next: Attachment[]) {
  const all = [...attachments, ...next];
  if (all.length > 4 || all.filter((file) => 'image' in file).length > maxImageAttachments) {
    throw new Error('Доступно до четырёх вложений, из них до двух изображений');
  }
  attachments = all;
  renderAttachments();
}

type Continuation = { extraSteps?: number; extraTokens?: number; continuationNote?: string };

function showResume() {
  const run = selected();
  if (!run || active()) return;
  resumeForm.reset();
  const permitted = (run.execution_mode ?? run.mode) === 'agent' && settings.permission_profile !== 'read_only';
  byId('resume-permissions').hidden = !permitted;
  resumeChecks.checked = permitted && Boolean(run.allow_checks);
  resumeCommands.checked = permitted && Boolean(run.allow_commands);
  resumeGit.checked = permitted && Boolean(run.allow_git_write);
  const target = computerTarget();
  byId('resume-computer-wrap').hidden = !permitted || !target;
  byId('resume-computer-label').textContent = target;
  resumeOrigin.hidden = true;
  showNotice('resume-message', '');
  resumeDialog.showModal();
}

async function startRun(resumeId?: string, continuation: Continuation = {}) {
  if (active()) return;
  if (!resumeId && modeField.value === 'computer') { openComputer(); return; }
  const previous = resumeId ? selected() : undefined;
  const input = previous?.task || taskField.value.trim();
  if (!input) {
    taskField.focus();
    return;
  }
  if (!connected || !settings.model) {
    if (resumeDialog.open) resumeDialog.close();
    showSettings('provider');
    showNotice('provider-message', 'Подключите провайдера, чтобы запустить задачу');
    return;
  }
  const mode = previous?.mode ?? modeField.value as Mode;
  const selectedChat = selected();
  const files = resumeId ? [] : attachments;
  const images = files.flatMap((file) => 'image' in file ? [file.image] : []);
  if (images.length && !visionModels.has(settings.model)) {
    showNotice('composer-notice', 'Выберите модель с пометкой «изображения»', true);
    modelField.focus();
    return;
  }
  const attachedText = files.flatMap((file) => 'text' in file ? ['[' + file.name + ']\n' + file.text] : []);
  const context = attachedText.length ? '\n\n--- Контекст из приложенных файлов ---\n' + attachedText.join('\n\n') : '';
  const task = input + context;
  if (!resumeId && task.length > 16000) {
    showNotice('composer-notice', 'Задание и файлы вместе должны занимать до 16 000 символов', true);
    return;
  }
  if (mode === 'team') {
    if (images.length) {
      showNotice('composer-notice', 'Передача изображений команде пока недоступна', true);
      return;
    }
    openOrchestrator(task);
    return;
  }
  showNotice('composer-notice', '');
  showNotice('resume-message', '');
  const submitResume = resumeForm.querySelector<HTMLButtonElement>('[type=submit]')!;
  const studioKeyId = !resumeId ? chosenStudioKey() : undefined;
  const externalTools = (mode === 'agent' || mode === 'auto') && allowsAgentTools() && settings.permission_profile !== 'read_only';
  const useComputer = externalTools && Boolean(computerTarget()) && (resumeId ? resumeComputer.checked : allowComputer.checked);
  const useBrowser = externalTools && (resumeId ? resumeBrowser.checked : allowBrowser.checked);
  const useMcp = externalTools && (resumeId ? resumeMcp.checked : allowMcp.checked);
  const executionMode = previous?.execution_mode ?? (mode === 'auto' ? undefined : mode);
  const chatParent = !resumeId && (mode === 'chat' || mode === 'auto') && selectedChat && (selectedChat.execution_mode ?? selectedChat.mode) === 'chat' && completed.has(selectedChat.status) ? selectedChat.id : undefined;
  const managedWorkspace = previous?.managed_workspace ?? (executionMode !== 'chat' && !settings.workspace);
  const selectedOrigin = (resumeId ? resumeOrigin : browserOrigin).value.trim();
  const access = {
    allowChecks: externalTools && !managedWorkspace && (resumeId ? resumeChecks.checked : allowChecks.checked),
    allowCommands: externalTools && !managedWorkspace && (resumeId ? resumeCommands.checked : allowCommands.checked),
    allowGitWrite: externalTools && !managedWorkspace && (resumeId ? resumeGit.checked : allowGitWrite.checked),
  };
  if (resumeId) submitResume.disabled = true;
  starting = true;
  startingResumeId = resumeId;
  renderStatus();
  try {
    const id = await invoke<string>('start_task', {
      task: input,
      ...(attachedText.length ? { attachmentContext: attachedText.join('\n\n') } : {}),
      mode,
      ...access,
      allowComputer: useComputer,
      allowBrowser: useBrowser,
      ...(useBrowser && selectedOrigin ? { browserOrigin: selectedOrigin } : {}),
      allowMcp: useMcp,
      confirmInteractive: true,
      selectedSkills: resumeId ? undefined : getSelectedSkills(),
      excludedSkills: resumeId ? undefined : getExcludedSkills(),
      ...(images.length ? { images } : {}),
      ...(chatParent ? { chatParent } : {}),
      ...(resumeId ? { resumeId, ...continuation } : { studioKeyId }),
    });
    if (resumeId && resumeDialog.open) resumeDialog.close();
    const run: Run = {
      ...previous, id, task, mode, status: 'running', answer: '', events: [...previous?.events ?? []],
      execution_mode: executionMode,
      managed_workspace: managedWorkspace,
      chat_parent: previous?.chat_parent ?? (mode === 'chat' ? chatParent : undefined),
      studio_key_id: previous?.studio_key_id ?? studioKeyId,
      allow_checks: access.allowChecks, allow_commands: access.allowCommands, allow_git_write: access.allowGitWrite,
    };
    runs = [run, ...runs.filter((entry) => entry.id !== id)];
    activeId = id;
    setSelected(id);
    startingResumeId = undefined;
    for (const event of pendingEvents.get(id) ?? []) consumeEvent(id, event);
    if (!resumeId) {
      taskField.value = '';
      clearSelectedSkills();
    }
    if ((!resumeId || useComputer) && computerTarget()) void clearComputerTarget();
    attachments = [];
    allowChecks.checked = false;
    allowCommands.checked = false;
    allowGitWrite.checked = false;
    allowBrowser.checked = false;
    browserOrigin.value = '';
    allowMcp.checked = false;
    allowComputer.checked = false;
    renderAttachments();
  } catch (error) {
    showNotice(resumeDialog.open ? 'resume-message' : 'composer-notice', describe(error), true);
  } finally {
    starting = false;
    startingResumeId = undefined;
    pendingEvents.clear();
    submitResume.disabled = false;
    renderStatus();
    if (!active() && selectedId && resumable.has(selected()?.status ?? '')) byId('resume-run').hidden = false;
  }
}

function consumeEvent(id: string, event: RunEvent) {
  const run = runs.find((entry) => entry.id === id);
  if (!run || id === startingResumeId) {
    if (starting && pendingEvents.size < 10) {
      const pending = pendingEvents.get(id) ?? [];
      if (pending.length < 500) pending.push(event);
      pendingEvents.set(id, pending);
    }
    return;
  }
  if (event.kind === 'task_policy' && run.mode === 'auto') {
    try {
      const policy = JSON.parse(event.text) as Pick<Run, 'execution_mode' | 'managed_workspace' | 'chat_parent'>;
      if (policy.execution_mode === 'agent' || policy.execution_mode === 'chat') {
        run.execution_mode = policy.execution_mode;
        run.managed_workspace = policy.managed_workspace;
        run.chat_parent = policy.chat_parent;
        if (id === selectedId) renderFeed();
      }
    } catch { /* The persisted result supplies the policy if an event is missing. */ }
    return;
  }
  if (event.kind === 'progress') {
    try {
      const progress = JSON.parse(event.text) as Progress;
      for (const key of ['steps_used', 'max_steps', 'steps_remaining', 'token_limit', 'tokens', 'estimated_tokens', 'tokens_used', 'tokens_remaining'] as const) {
        const value = progress[key];
        if (typeof value === 'number' && Number.isFinite(value) && value >= 0) run[key] = value;
      }
      if (id === selectedId) renderProgress(run);
    } catch { /* Older providers and unrelated event senders may omit progress metadata. */ }
    return;
  }
  if (event.kind === 'plan_snapshot') {
    try {
      const items = JSON.parse(event.text) as PlanStep[];
      if (Array.isArray(items)) {
        run.structured_plan = true;
        run.plan = items.filter((step) => typeof step?.title === 'string' && typeof step?.status === 'string');
      }
      if (id === selectedId) {
        conversation.querySelector('.run-plan')?.replaceChildren(...renderPlan(run));
        scheduleDetails();
      }
    } catch { /* Older sessions retain textual plan events. */ }
    return;
  }
  if (event.kind === 'delta') {
    run.answer += event.text;
    if (id === selectedId && !answerFrame) {
      answerFrame = window.requestAnimationFrame(() => {
        answerFrame = 0;
        const body = document.getElementById('response-body');
        if (!body || id !== selectedId) return;
        const maintainScroll = keepFeedAtBottom();
        body.textContent = run.answer;
        maintainScroll();
      });
    }
    return;
  }
  const maintainScroll = id === selectedId ? keepFeedAtBottom() : undefined;
  run.events.push(event);
  if (run.events.length > 600) run.events.shift();
  switch (event.kind) {
    case 'final':
      run.answer = event.text || run.answer;
      run.status = 'completed';
      break;
    case 'error':
      run.status = 'error';
      break;
    case 'cancelled':
      run.status = 'cancelled';
      break;
    case 'paused':
      run.status = 'paused';
      break;
    case 'tokens': {
      const usage = Number(event.text);
      if (Number.isFinite(usage)) run.tokens = usage;
      break;
    }
  }
  if (activeId === id && (completed.has(run.status) || resumable.has(run.status))) {
    activeId = undefined;
    cancelling = false;
    if (settings.source === 'studio') void refreshStudioKeys();
    void refreshStoredRun(run);
  }
  if (['final', 'error', 'cancelled', 'paused'].includes(event.kind)) renderHistory();
  if (id === selectedId) {
    if (['final', 'error', 'cancelled', 'paused'].includes(event.kind)) renderFeed();
    else if (traceKinds.includes(event.kind)) {
      const trace = conversation.querySelector('.trace');
      if (trace) {
        trace.append(eventRow(event, findTool(run.events, run.events.length - 1)));
        if (trace.childElementCount > 100) trace.firstElementChild?.remove();
      }
    }
    scheduleDetails();
  }
  renderStatus();
  maintainScroll?.();
}

async function refreshStoredRun(run: Run) {
  try {
    const boot = await invoke<Boot>('bootstrap');
    const persisted = boot.runs.find((entry) => entry.id === run.id);
    if (!persisted || !runs.includes(run) || startingResumeId === run.id) return;
    if (persisted.status !== run.status && !(completed.has(persisted.status) && completed.has(run.status))) return;
    run.changed_files = persisted.changed_files;
    run.studio_key_id = persisted.studio_key_id;
    run.execution_mode = persisted.execution_mode ?? run.execution_mode;
    run.managed_workspace = persisted.managed_workspace;
    run.chat_parent = persisted.chat_parent;
    run.artifacts = persisted.artifacts;
    if (selectedId !== run.id) return;
    if (run.artifacts?.length || run.mode === 'auto') renderFeed();
    byId('undo-run').hidden = !run.changed_files?.length || (run.execution_mode ?? run.mode) !== 'agent' || !completed.has(run.status) || active();
    scheduleDetails();
  } catch { /* The returned terminal event still reflects the run's completion. */ }
}

async function cancelRun() {
  if (!activeId || cancelling) return;
  cancelling = true;
  renderStatus();
  try {
    await invoke('cancel_task', { id: activeId });
  } catch (error) {
    cancelling = false;
    renderStatus();
    toast(describe(error), true);
  }
}

async function loadGit(view: GitView) {
  const request = ++gitRequest;
  gitView = view;
  gitOutput = settings.workspace ? 'Загрузка…' : 'Выберите рабочую папку';
  renderInspector();
  if (!settings.workspace) return;
  try {
    const value = await invoke<string>('git_view', { action: view });
    if (request === gitRequest) gitOutput = value || 'Изменений нет';
  } catch (error) {
    if (request === gitRequest) gitOutput = describe(error);
  }
  if (request === gitRequest && activeInspector === 'git') renderInspector();
}

function applyLayout() {
  shell.style.setProperty('--nav-width', layout.nav + 'px');
  shell.style.setProperty('--inspect-width', layout.inspector + 'px');
  shell.style.setProperty('--log-height', layout.log + 'px');
  const navOpen = mobileNav.matches ? mobileNavOpen : layout.navOpen;
  shell.dataset.nav = navOpen ? 'open' : 'closed';
  shell.querySelector<HTMLElement>('.sidebar')!.inert = !navOpen;
  byId('toggle-nav').setAttribute('aria-expanded', String(navOpen));
  shell.dataset.inspector = layout.inspectorOpen ? 'open' : 'closed';
  shell.dataset.log = layout.logOpen ? 'open' : 'closed';
  byId('journal-frame').inert = !layout.logOpen;
  for (const separator of document.querySelectorAll<HTMLElement>('[data-resize]')) {
    const key = separator.dataset.resize as 'nav' | 'inspector' | 'log';
    separator.setAttribute('aria-valuenow', String(layout[key]));
    separator.classList.toggle('resizer-hidden', (key === 'nav' && !navOpen) || (key === 'inspector' && !layout.inspectorOpen) || (key === 'log' && !layout.logOpen));
  }
  byId('toggle-inspector').setAttribute('aria-expanded', String(layout.inspectorOpen));
  byId('toggle-log').setAttribute('aria-expanded', String(layout.logOpen));
  byId('top-journal').setAttribute('aria-expanded', String(layout.logOpen));
}

function setModePicker(open: boolean) {
  modePicker.hidden = !open;
  inlineMode.setAttribute('aria-expanded', String(open));
  if (open) (modePicker.querySelector<HTMLButtonElement>('[aria-pressed="true"]') ?? modePicker.querySelector('button'))?.focus();
}

function changeMode(value: string) {
  if (modeField.disabled) return;
  modeField.value = value;
  modeField.dispatchEvent(new Event('change'));
}

function showPalette() {
  openCommandPalette([
    { label: 'Новый чат', glyph: 'plus', run: newTask },
    { label: 'Поиск диалогов в истории', glyph: 'search', run: () => actionHandlers['history-search'](inlineMode) },
    { label: 'Выбрать модель', glyph: 'bolt', run: () => {
      if (modelField.disabled) showSettings('provider');
      else openCommandPalette(Array.from(modelField.options).filter((option) => option.value).map((option) => ({
        label: option.label, glyph: 'bolt', run: () => void selectModel(option),
      })));
    } },
    { label: 'Подключения', glyph: 'link', run: () => showSettings('provider') },
    { label: 'Переключить режим работы', glyph: 'bolt', run: () => {
      if (!inlineMode.disabled) setModePicker(true);
    } },
    { label: 'Управление проектами', glyph: 'folder', run: showProjects },
    { label: 'Инструменты задачи', glyph: 'command', run: () => showSettings('task') },
    { label: 'Навыки · Skills', glyph: 'map', run: () => {
      showSettings('extensions');
      document.querySelector<HTMLButtonElement>('[data-ext-tab="skills"]')?.click();
    } },
    { label: 'Серверы MCP', glyph: 'terminal', run: () => showSettings('mcp') },
    { label: 'Настройки', glyph: 'settings', run: () => showSettings('provider') },
    { label: 'Оформление и персонализация', glyph: 'palette', run: () => showSettings('theme') },
    { label: 'Системный журнал', glyph: 'terminal', run: () => { if (!layout.logOpen) actionHandlers['toggle-log'](inlineMode); } },
    { label: 'Артефакты текущей задачи', glyph: 'file', run: () => {
      const artifacts = conversation.querySelector<HTMLElement>('.run-artifacts');
      if (artifacts) {
        artifacts.scrollIntoView({ block: 'center' });
        artifacts.querySelector('button')?.focus({ preventScroll: true });
      } else toast('У текущей задачи нет файлов результата');
    } },
  ]);
}

function resizePanels() {
  for (const divider of document.querySelectorAll<HTMLElement>('[data-resize]')) {
    const key = divider.dataset.resize as 'nav' | 'inspector' | 'log';
    const min = Number(divider.getAttribute('aria-valuemin'));
    const max = Number(divider.getAttribute('aria-valuemax'));
    const set = (size: number) => {
      layout[key] = Math.max(min, Math.min(max, size));
      applyLayout();
    };
    divider.addEventListener('keydown', (event) => {
      const increase = key === 'nav' ? 'ArrowRight' : key === 'log' ? 'ArrowUp' : 'ArrowLeft';
      const decrease = key === 'nav' ? 'ArrowLeft' : key === 'log' ? 'ArrowDown' : 'ArrowRight';
      if (event.key !== increase && event.key !== decrease) return;
      event.preventDefault();
      set(layout[key] + (event.key === increase ? 12 : -12));
      writeLocal('layout', layout);
    });
    divider.addEventListener('pointerdown', (event) => {
      const start = key === 'log' ? event.clientY : event.clientX;
      const previous = layout[key];
      divider.setPointerCapture(event.pointerId);
      const move = (pointer: PointerEvent) => {
        const position = key === 'log' ? pointer.clientY : pointer.clientX;
        set(previous + (position - start) * (key === 'nav' ? 1 : -1));
      };
      const end = () => {
        divider.removeEventListener('pointermove', move);
        writeLocal('layout', layout);
      };
      divider.addEventListener('pointermove', move);
      divider.addEventListener('lostpointercapture', end, { once: true });
    });
  }
}

function newTask() {
  if (active()) {
    toast('Остановите текущую задачу или дождитесь её завершения', true);
    return;
  }
  taskField.value = '';
  attachments = [];
  renderAttachments();
  setSelected(undefined);
  showNotice('composer-notice', '');
  taskField.focus();
}

async function undoSelected() {
  const run = selected();
  if (!run) return;
  if (!window.confirm('Восстановить файлы до этой задачи? Изменённые после неё файлы должны проверяться ядром.')) return;
  try {
    toast(await invoke<string>('undo_task', { id: run.id }));
    run.changed_files = [];
    run.artifacts = [];
    renderFeed();
    if (activeInspector === 'files') renderInspector();
    if (activeInspector === 'git') void loadGit(gitView);
  } catch (error) {
    toast(describe(error), true);
  }
}

const actionHandlers: Record<string, (control: HTMLElement) => void> = {
  new: newTask,
  workspace: () => void chooseWorkspace(),
  projects: showProjects,
  'close-projects': () => projectsDialog.close(),
  'switch-project': (control) => { if (control.dataset.path) void chooseWorkspace(control.dataset.path); },
  'detach-project': () => void chooseWorkspace(''),
  artifact: (control) => {
    const run = selected();
    if (!run || !control.dataset.artifactPath) return;
    void invoke<string>('artifact_action', { id: run.id, path: control.dataset.artifactPath, action: control.dataset.artifactAction })
      .then((message) => { if (message) toast(message); })
      .catch((error) => toast(describe(error), true));
  },
  'delete-project-memory': () => {
    if (!settings.workspace || active() || !window.confirm(`Удалить сохранённые заметки проекта «${workspaceName()}»?`)) return;
    void invoke('delete_project_memory').then(() => showNotice('instructions-message', 'Память проекта удалена'))
      .catch((error) => showNotice('instructions-message', describe(error), true));
  },
  provider: () => showSettings('provider'),
  settings: () => showSettings('provider'),
  'task-settings': () => showSettings('task'),
  'close-settings': () => settingsDialog.close(),
  demo: () => void connect('mock'),
  git: () => {
    layout.inspectorOpen = true;
    applyLayout();
    writeLocal('layout', layout);
    activeInspector = 'git';
    void loadGit('status');
  },
  'git-status': () => void loadGit('status'),
  'git-log': () => void loadGit('log'),
  'git-diff': () => void loadGit('diff'),
  'git-refresh': () => void loadGit(gitView),
  'toggle-nav': () => {
    if (mobileNav.matches) mobileNavOpen = !mobileNavOpen;
    else {
      layout.navOpen = !layout.navOpen;
      writeLocal('layout', layout);
    }
    applyLayout();
  },
  'toggle-inspector': () => {
    layout.inspectorOpen = !layout.inspectorOpen;
    applyLayout();
    writeLocal('layout', layout);
  },
  'toggle-log': () => {
    if (layout.logOpen && byId('journal-frame').contains(document.activeElement)) byId('top-journal').focus();
    layout.logOpen = !layout.logOpen;
    applyLayout();
    renderLog();
    if (layout.logOpen) void loadJournalMcp();
    writeLocal('layout', layout);
  },
  'copy-log': () => {
    const lines = [...byId('log-body').querySelectorAll('.log-row')].map((row) =>
      [...row.children].map((cell) => cell.textContent).join(' · '));
    if (lines.length) void navigator.clipboard.writeText(lines.join('\n'))
      .then(() => toast('Журнал скопирован')).catch((error) => toast(describe(error), true));
  },
  palette: showPalette,
  'inline-mode': () => setModePicker(modePicker.hidden),
  'choose-mode': (control) => {
    setModePicker(false);
    inlineMode.focus();
    if (control.dataset.mode) changeMode(control.dataset.mode);
  },
  'open-mcp': () => showSettings('mcp'),
  'open-run': (control) => void openHistoryRun(control.dataset.runId),
  'more-history': () => { historyLimit += 50; renderHistory(); },
  'history-search': () => {
    if (shell.dataset.nav === 'closed') actionHandlers['toggle-nav'](byId('toggle-nav'));
    byId('history-filter').focus();
  },
  suggest: (control) => {
    settingsDialog.close();
    taskField.value = control.dataset.prompt ?? '';
    modeField.value = control.dataset.mode ?? 'plan';
    renderStatus();
    taskField.focus();
  },
  pin: () => {
    if (!selectedId) return;
    if (pinned.has(selectedId)) pinned.delete(selectedId);
    else pinned.add(selectedId);
    writeLocal('pinned', [...pinned]);
    renderHistory();
    renderFeed();
  },
  resume: showResume,
  'close-resume': () => resumeDialog.close(),
  'close-tool': () => toolDialog.close(),
  'copy-tool': () => void copyToolOutput(),
  undo: () => void undoSelected(),
  stop: () => void cancelRun(),
  attach: () => attachmentsField.click(),
  'remove-attachment': (control) => { attachments.splice(Number(control.dataset.index), 1); renderAttachments(); },
  'onboard-provider': () => showSettings('provider'),
  'onboard-theme': () => showSettings('theme'),
  'onboard-workspace': () => void chooseWorkspace(),
  'onboard-skip': () => onboarding.close(),
};

document.addEventListener('click', (event) => {
  if (!(event.target instanceof Element)) return;
  if (!modePicker.hidden && !event.target.closest('.mode-group')) setModePicker(false);
  const action = event.target.closest<HTMLElement>('[data-action]');
  if (action?.dataset.action) {
    const name = action.dataset.action;
    if (!themeAction(name)) actionHandlers[name]?.(action);
    return;
  }
  const settingsTab = event.target.closest<HTMLElement>('button[data-settings]');
  if (settingsTab) showSettings(settingsTab.dataset.settings as SettingsSection);
  const inspectorTab = event.target.closest<HTMLElement>('button[data-inspector]');
  if (inspectorTab) {
    activeInspector = inspectorTab.dataset.inspector ?? 'plan';
    if (activeInspector === 'git') void loadGit(gitView);
    else renderInspector();
  }
  const logTab = event.target.closest<HTMLElement>('button[data-log]');
  if (logTab) {
    activeLog = logTab.dataset.log ?? 'all';
    renderLog();
  }
});

document.addEventListener('keydown', (event) => {
  if (document.querySelector('dialog[open]')) return;
  if (event.key === 'Escape' && !modePicker.hidden) {
    setModePicker(false);
    inlineMode.focus();
  }
  if (event.ctrlKey && event.key.toLowerCase() === 'k') {
    event.preventDefault();
    showPalette();
  }
  if (event.ctrlKey && event.key.toLowerCase() === 'n') {
    event.preventDefault();
    newTask();
  }
  if (event.ctrlKey && event.key === 'Enter' && document.activeElement === taskField) {
    event.preventDefault();
    void startRun();
  }
});

byId('composer').addEventListener('submit', (event) => { event.preventDefault(); void startRun(); });
resumeForm.addEventListener('submit', (event) => {
  event.preventDefault();
  if (!selectedId) return;
  const continuationNote = byId<HTMLTextAreaElement>('resume-note').value.trim();
  if (new TextEncoder().encode(continuationNote).length > 4000) {
    showNotice('resume-message', 'Уточнение должно занимать до 4 000 байт', true);
    return;
  }
  void startRun(selectedId, {
    extraSteps: byId<HTMLInputElement>('resume-steps').valueAsNumber || undefined,
    extraTokens: byId<HTMLInputElement>('resume-tokens').valueAsNumber || undefined,
    continuationNote: continuationNote || undefined,
  });
});
limitsForm.addEventListener('submit', async (event) => {
  event.preventDefault();
  const submit = limitsForm.querySelector<HTMLButtonElement>('[type=submit]')!;
  submit.disabled = true;
  try {
    await saveSettings({
      max_steps: maxStepsField.valueAsNumber,
      token_limit: tokenLimitField.valueAsNumber,
      free_first: byId<HTMLSelectElement>('cost-policy').value === 'free-first',
      free_only: byId<HTMLSelectElement>('cost-policy').value === 'free-only',
    });
    showNotice('limits-message', 'Лимиты сохранены');
  } catch (error) {
    showNotice('limits-message', describe(error), true);
  } finally {
    submit.disabled = false;
  }
});
instructionsForm.addEventListener('submit', async (event) => {
  event.preventDefault();
  const instructions = instructionsField.value.trim();
  if (new TextEncoder().encode(instructions).length > 4000) {
    showNotice('instructions-message', 'Инструкции должны занимать до 4 000 байт', true);
    return;
  }
  const submit = instructionsForm.querySelector<HTMLButtonElement>('[type=submit]')!;
  submit.disabled = true;
  try {
    await saveSettings({ instructions, project_memory_enabled: byId<HTMLInputElement>('project-memory-enabled').checked });
    showNotice('instructions-message', 'Инструкции сохранены');
  } catch (error) {
    showNotice('instructions-message', describe(error), true);
  } finally {
    submit.disabled = false;
  }
});
modeField.addEventListener('change', () => { renderStatus(); if (modeField.value === 'computer') openComputer(); });
allowBrowser.addEventListener('change', renderStatus);
resumeBrowser.addEventListener('change', () => { resumeOrigin.hidden = !resumeBrowser.checked; });
byId('history-filter').addEventListener('input', updateHistorySearch);
byId('inspector-content').addEventListener('focusout', () => {
  if (!toolDialog.open && activeInspector === 'tools') scheduleDetails();
});
providerForm.addEventListener('submit', (event) => { event.preventDefault(); void connect(providerSource); });
providerForm.addEventListener('change', (event) => {
  if (event.target instanceof HTMLInputElement && event.target.name === 'source') syncProvider(event.target.value as Source);
});
modelField.addEventListener('change', () => void selectModel(modelField.selectedOptions[0]));
byId('catalog-model-search').addEventListener('input', renderModelSearch);
byId('gemini-filter').addEventListener('change', renderModelSearch);
const modelSearch = byId<HTMLSelectElement>('catalog-model-results');
modelSearch.addEventListener('change', () => void selectModel(modelSearch.selectedOptions[0]));
generationForm.addEventListener('submit', async (event) => {
  event.preventDefault();
  const values = new FormData(generationForm);
  const number = (name: string) => values.get(name) ? Number(values.get(name)) : undefined;
  try {
    await saveSettings({ options: { temperature: number('temperature'), top_p: number('top_p'), max_tokens: number('max_tokens'), reasoning_effort: canSetReasoning() ? String(values.get('reasoning_effort') || '') || undefined : undefined, streaming: values.has('streaming') } });
    byId('generation-message').textContent = 'Параметры сохранены';
  } catch (error) {
    byId('generation-message').textContent = describe(error);
  }
});
settingsDialog.addEventListener('close', () => { keyField.value = ''; clearStudioKeyForm(); taskField.focus(); });
onboarding.addEventListener('close', () => writeLocal('onboarded', true));
attachmentsField.addEventListener('change', async () => {
  const files = Array.from(attachmentsField.files ?? []);
  attachmentsField.value = '';
  if (attachments.length + files.length > 4) {
    toast('Доступно до четырёх вложений', true);
    return;
  }
  try {
    const next = await Promise.all(files.map(async (file): Promise<Attachment> => {
      const name = file.name.replace(/[\r\n]/g, ' ');
      if (['image/png', 'image/jpeg'].includes(file.type) || /\.(?:png|jpe?g)$/i.test(name)) {
        return { name, image: await readVisionFile(file) };
      }
      if (file.size > 12000) throw new Error('Текстовый файл должен занимать до 12 КБ');
      const text = await file.text();
      if (text.includes('\u0000') || /\ufffd/.test(text)) throw new Error('Вложения должны быть текстом в UTF-8');
      return { name, text };
    }));
    addAttachments(next);
  } catch (error) {
    toast(describe(error), true);
  }
});

let pendingConfirmId: string | undefined;

async function respondConfirm(decision: ConfirmDecision) {
  const id = pendingConfirmId;
  pendingConfirmId = undefined;
  if (confirmDialog.open) confirmDialog.close();
  if (!id) return;
  try {
    await invoke('confirm_action', { requestId: id, decision });
  } catch (error) {
    toast(describe(error), true);
  }
}

function showConfirmDialog(payload: ConfirmPayload) {
  pendingConfirmId = payload.id;
  byId('confirm-tool').textContent = 'Инструмент: ' + payload.request.tool;
  const risk = byId('confirm-risk');
  risk.textContent = payload.request.risk ?? '';
  risk.hidden = !payload.request.risk;
  byId('confirm-summary').textContent = payload.request.summary;
  byId('confirm-run').hidden = ['browser', 'computer', 'mcp'].includes(payload.request.tool);
  if (!confirmDialog.open) confirmDialog.showModal();
}

byId('confirm-once').addEventListener('click', () => void respondConfirm('allow_once'));
byId('confirm-run').addEventListener('click', () => void respondConfirm('allow_for_run'));
byId('confirm-deny').addEventListener('click', () => void respondConfirm({ deny: 'Отклонено пользователем' }));
byId('confirm-close').addEventListener('click', () => void respondConfirm({ deny: 'Отклонено пользователем' }));
confirmDialog.addEventListener('cancel', (event) => {
  event.preventDefault();
  void respondConfirm({ deny: 'Отклонено пользователем' });
});
permissionProfileField.addEventListener('change', async () => {
  try {
    await saveSettings({ permission_profile: permissionProfileField.value as PermissionProfile });
    showNotice('provider-message', 'Профиль прав сохранён');
  } catch (error) {
    showNotice('provider-message', describe(error), true);
  }
});

async function init() {
  fillIcons();
  initTheme();
  initObsidianMotion();
  for (const option of modeField.options) {
    const control = button(option.label, 'choose-mode');
    control.dataset.mode = option.value;
    modePicker.append(control);
  }
  void initProviderCatalog(connectFromCatalog, () => { renderModels(); renderStatus(); });
  initExtensionsUi();
  initOrchestratorUi();
  taskField.addEventListener('input', () => scheduleSkillRoute(taskField.value, settings.workspace));
  initComputer((title, image) => {
    if (image) addAttachments([{ name: 'Снимок монитора', image }]);
    if (title) modeField.value = 'agent';
    else if (image && modeField.value === 'computer') modeField.value = 'chat';
    allowComputer.checked = Boolean(title);
    renderStatus();
    if (title || image) taskField.focus();
  }, () => visionModels.has(settings.model));
  initStudioKeys(async () => {
    const boot = await invoke<Boot>('bootstrap');
    settings = boot.settings;
    connected = boot.connected;
    if (connected) recordSystemEvent('connection', 'Восстановлено сохранённое подключение · ' + sources[settings.source]);
    models = boot.models ?? [];
    visionModels = new Set(boot.vision_models);
    toolModels = new Set(boot.tool_models);
    renderModels();
    renderStatus();
  });
  resizePanels();
  mobileNav.addEventListener('change', applyLayout);
  applyLayout();
  renderModels();
  setSelected(undefined);
  if (!isTauri()) {
    showNotice('composer-notice', 'Для запуска задач откройте приложение VANTA AGENT', true);
    return;
  }
  try {
    await listen<ConfirmPayload>('giga:confirm', (event) => showConfirmDialog(event.payload));
    await listen<RunEvent & { id: string }>('giga:event', (event) => consumeEvent(event.payload.id, event.payload));
    const boot = await invoke<Boot>('bootstrap');
    settings = boot.settings;
    connected = boot.connected;
    models = boot.models ?? [];
    visionModels = new Set(boot.vision_models);
    toolModels = new Set(boot.tool_models);
    runs = boot.runs;
    if (!settings.workspace) modeField.value = 'chat';
    activeId = runs.find((run) => run.status === 'running')?.id;
    renderModels();
    setSelected(activeId ?? runs.find((run) => ['paused', 'interrupted'].includes(run.status))?.id);
    void refreshProviderProfiles();
    if (layout.logOpen) void loadJournalMcp();
    if (settings.source === 'studio') void refreshStudioKeys();
    if (!connected && !readLocal('onboarded', false)) onboarding.showModal();
  } catch (error) {
    showNotice('composer-notice', describe(error), true);
  }
  try { initWindow((error) => toast(describe(error), true)); } catch (error) { console.warn('Оконные действия недоступны', error); }
}

async function copyToolOutput() {
  const output = byId('tool-output');
  const copy = toolDialog.querySelector<HTMLButtonElement>('[data-action="copy-tool"]')!;
  try {
    await navigator.clipboard.writeText(output.textContent ?? '');
    copy.textContent = 'Скопировано';
  } catch {
    const selection = window.getSelection();
    const range = document.createRange();
    range.selectNodeContents(output);
    selection?.removeAllRanges();
    selection?.addRange(range);
    copy.textContent = 'Текст выделен · Ctrl+C';
  }
  window.setTimeout(() => copy.replaceChildren(icon('copy'), 'Копировать вывод'), 1600);
}

void init();
