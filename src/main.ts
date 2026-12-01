import './style.css';
import { invoke, isTauri } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { byId, fillIcons, icon, make, readLocal, writeLocal } from './dom';
import { initTheme, themeAction } from './theme';
import { initComputer, openComputer } from './computer';

type Source = 'studio' | 'developers' | 'mock';
type Mode = 'chat' | 'plan' | 'agent' | 'review' | 'computer';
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
  custom_base_url?: string;
  max_steps?: number;
  token_limit?: number;
  recent_workspaces?: string[];
};
type RunEvent = { kind: string; text: string };
type Run = { id: string; task: string; mode: Mode; status: string; answer: string; tokens?: number; events: RunEvent[]; changed_files?: string[] };
type Boot = { settings: Settings; runs: Run[]; connected: boolean; models?: string[] };
type Attachment = { name: string; text: string };

const sources: Record<Source, string> = { studio: 'AI Studio', developers: 'Developers', mock: 'Тестовый провайдер' };
const modes: Record<Mode, string> = { chat: 'Чат', plan: 'План', agent: 'Агент', review: 'Проверка', computer: 'Компьютер' };
const statusLabels: Record<string, string> = { running: 'Выполняется', completed: 'Завершено', done: 'Завершено', finished: 'Завершено', success: 'Завершено', error: 'Ошибка', failed: 'Ошибка', cancelled: 'Отменено', interrupted: 'Прервано', pending: 'Ожидание', cancelling: 'Остановка' };
const eventLabels: Record<string, string> = { started: 'Задача запущена', tool: 'Действие', output: 'Вывод', final: 'Ответ', error: 'Ошибка', cancelled: 'Остановка', result: 'Результат', tokens: 'Токены', plan: 'План' };
const resumable = new Set(['error', 'failed', 'cancelled', 'interrupted']);
const completed = new Set(['completed', 'done', 'finished', 'success']);
const format = new Intl.NumberFormat('ru-RU');
const fallback: Settings = { source: 'studio', model: '', workspace: '', theme: 'obsidian', scope: 'GIGACHAT_API_PERS', options: { streaming: true } };
const taskField = byId<HTMLTextAreaElement>('task');
const modeField = byId<HTMLSelectElement>('mode');
const modelField = byId<HTMLSelectElement>('model');
const allowChecks = byId<HTMLInputElement>('allow-checks');
const allowCommands = byId<HTMLInputElement>('allow-commands');
const allowGitWrite = byId<HTMLInputElement>('allow-git-write');
const permissionProfileField = byId<HTMLSelectElement>('permission-profile');
const confirmDialog = byId<HTMLDialogElement>('confirm-dialog');
const keyField = byId<HTMLInputElement>('api-key');
const scopeField = byId<HTMLSelectElement>('scope');
const settingsDialog = byId<HTMLDialogElement>('settings-dialog');
const onboarding = byId<HTMLDialogElement>('onboarding');
const feed = byId('feed');
const conversation = byId('conversation');
const shell = byId('app');
const attachmentsField = byId<HTMLInputElement>('attachments');
const providerForm = byId<HTMLFormElement>('provider-form');
const generationForm = byId<HTMLFormElement>('generation-form');
const pendingEvents = new Map<string, RunEvent[]>();

let settings = fallback;
let models: string[] = [];
let runs: Run[] = [];
let selectedId: string | undefined;
let activeId: string | undefined;
let starting = false;
let cancelling = false;
let connected = false;
let connecting = false;
let historyLimit = 50;
let activeInspector = 'plan';
let activeLog = 'all';
let gitView: GitView = 'status';
let gitOutput = '';
let gitRequest = 0;
let detailsTimeout: number | undefined;
let providerSource: Source = 'studio';
let pinned = new Set(readLocal<string[]>('pinned', []));
let attachments: Attachment[] = [];
const narrowInspector = window.matchMedia('(max-width: 850px)');
const mobileNav = window.matchMedia('(max-width: 610px)');
let mobileNavOpen = false;
const layout = { nav: 230, inspector: 310, log: 172, navOpen: true, inspectorOpen: !narrowInspector.matches, logOpen: false, ...readLocal('layout', {}) };

function selected() {
  return runs.find((run) => run.id === selectedId);
}

function active() {
  return starting || Boolean(activeId);
}

function workspaceName() {
  return settings.workspace.split(/[\\/]/).filter(Boolean).at(-1) ?? 'Рабочая папка';
}

function renderStatus() {
  byId('workspace-name').textContent = settings.workspace ? workspaceName() : 'Выбрать рабочую папку';
  byId('workspace-button').title = settings.workspace || 'Выбрать рабочую папку';
  const connectIndicator = byId('connect-indicator');
  connectIndicator.dataset.connected = String(connected);
  connectIndicator.lastElementChild!.textContent = connected ? sources[settings.source] : 'Нет подключения';
  byId('source-name').textContent = connected ? sources[settings.source] : 'Не подключён';
  byId('status-provider').textContent = connected ? [sources[settings.source], settings.model].filter(Boolean).join(' / ') : 'Провайдер не подключён';
  byId('inspector-model').textContent = settings.model || '–';
  byId('agent-dot').dataset.active = String(active());
  const run = selected();
  byId('agent-status').textContent = active() ? (cancelling ? 'Остановка агента' : 'Агент работает') : (run ? statusLabels[run.status] ?? run.status : 'Готов к работе');
  byId('inspector-tokens').textContent = typeof run?.tokens === 'number' ? format.format(run.tokens) : '–';
  byId('workspace-hint').textContent = modeField.value === 'chat' ? 'Чат без инструментов' : settings.workspace ? settings.workspace : 'Для работы с файлами выберите папку';
  byId('workspace-hint').title = byId('workspace-hint').textContent ?? '';
  byId('start').hidden = active();
  byId<HTMLButtonElement>('stop').hidden = !active();
  byId<HTMLButtonElement>('stop').disabled = starting || cancelling;
  modelField.disabled = !connected || active();
  modeField.disabled = active();
  const isAgent = modeField.value === 'agent';
  const readonly = settings.permission_profile === 'read_only';
  byId('allow-checks-wrap').hidden = !isAgent;
  byId('allow-commands-wrap').hidden = !isAgent;
  byId('allow-git-wrap').hidden = !isAgent;
  allowChecks.disabled = active() || readonly;
  allowCommands.disabled = active() || readonly;
  allowGitWrite.disabled = active() || readonly;
  const computer = modeField.value === 'computer';
  taskField.disabled = active() || computer;
  taskField.required = !computer;
  taskField.placeholder = computer ? 'Откройте панель управления Windows…' : 'Опишите, что должен сделать агент…';
  byId('start').setAttribute('aria-label', computer ? 'Открыть управление Windows' : 'Запустить задачу');
}

function renderModels() {
  modelField.replaceChildren();
  const list = [...new Set([settings.model, ...models].filter(Boolean))];
  for (const model of list) {
    const option = make('option', '', model);
    option.value = model;
    modelField.append(option);
  }
  if (!list.length) {
    const option = make('option', '', 'Модель');
    option.value = '';
    modelField.append(option);
  }
  modelField.value = settings.model;
  modelField.title = settings.model || 'Сначала подключите провайдера';
}

function renderHistory() {
  const filter = byId<HTMLInputElement>('history-filter').value.trim().toLocaleLowerCase('ru');
  const list = runs.filter((run) => run.task.toLocaleLowerCase('ru').includes(filter));
  list.sort((a, b) => Number(pinned.has(b.id)) - Number(pinned.has(a.id)));
  const history = byId('history');
  history.replaceChildren();
  for (const run of list.slice(0, historyLimit)) {
    const button = make('button', 'history-item');
    button.type = 'button';
    button.dataset.action = 'open-run';
    button.dataset.runId = run.id;
    button.title = run.task.split('\n')[0];
    button.setAttribute('aria-current', run.id === selectedId ? 'page' : 'false');
    button.append(icon(pinned.has(run.id) ? 'pin' : 'history'), make('span', '', run.task.split('\n')[0]));
    history.append(button);
  }
  if (!list.length) history.append(make('p', 'history-empty', filter ? 'Задачи не найдены' : 'Здесь появятся запущенные задачи'));
  byId('more-history').hidden = list.length <= historyLimit;
}

function keepFeedAtBottom() {
  const nearBottom = feed.scrollHeight - feed.scrollTop - feed.clientHeight < 110;
  return () => {
    if (nearBottom) feed.scrollTop = feed.scrollHeight;
  };
}

function eventRow(event: RunEvent) {
  const dangerous = event.kind === 'error';
  const expandable = event.kind === 'output' || event.kind === 'result' || event.text.length > 220;
  const item = make('div', 'trace-event' + (dangerous ? ' trace-error' : ''));
  item.append(make('span', 'trace-node'));
  if (!expandable) {
    item.append(make('span', 'event-kind', eventLabels[event.kind] ?? event.kind), make('p', 'event-text', event.text));
  } else {
    const details = make('details');
    const summary = make('summary', 'event-kind', eventLabels[event.kind] ?? event.kind);
    details.append(summary, make('pre', 'event-text', event.text));
    if (dangerous) details.open = true;
    item.append(details);
  }
  return item;
}

function renderFeed() {
  const run = selected();
  byId('empty').hidden = Boolean(run);
  conversation.hidden = !run;
  byId('run-title').textContent = run ? 'Задача' : 'Новая задача';
  const pin = byId('pin-run');
  const isPinned = Boolean(run && pinned.has(run.id));
  pin.hidden = !run;
  pin.setAttribute('aria-pressed', String(isPinned));
  pin.setAttribute('aria-label', isPinned ? 'Открепить задачу' : 'Закрепить задачу');
  pin.title = pin.getAttribute('aria-label')!;
  byId('resume-run').hidden = !run || !resumable.has(run.status) || active();
  byId('undo-run').hidden = !run || !completed.has(run.status) || run.mode !== 'agent' || !run.changed_files?.length || active();
  conversation.replaceChildren();
  if (!run) return;
  const heading = make('div', 'run-meta');
  heading.append(make('span', '', modes[run.mode] ?? run.mode), make('span', 'run-state', statusLabels[run.status] ?? run.status));
  const prompt = make('blockquote', 'prompt', run.task.split('\n\n--- Контекст из приложенных файлов ---')[0]);
  const trace = make('div', 'trace');
  const events = run.events.filter((event) => ['tool', 'plan', 'output', 'result', 'error', 'cancelled'].includes(event.kind));
  trace.append(...events.slice(-100).map(eventRow));
  const response = make('section', 'response');
  const label = make('h2', '', 'Ответ агента');
  const body = make('div', 'response-body', run.answer || (run.status === 'running' ? 'В работе…' : ''));
  body.id = 'response-body';
  response.append(label, body);
  response.hidden = !run.answer && run.status !== 'running';
  conversation.append(heading, prompt, trace, response);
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

function renderInspector() {
  const panel = byId('inspector-content');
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
    if (matches.length) panel.append(...matches.slice(-30).map(eventRow));
    else if (!run?.changed_files?.length) panel.append(make('p', 'panel-message', 'Действия с файлами появятся здесь'));
    return;
  }
  const plan = activeInspector === 'plan';
  const matches = events.filter((event) => event.kind === (plan ? 'plan' : 'tool'));
  if (matches.length) panel.append(...matches.slice(-30).map(eventRow));
  else {
    const blank = make('div', 'panel-empty');
    blank.append(icon(plan ? 'map' : 'command'), make('p', '', plan ? 'План ещё не составлен' : 'Инструменты пока не запускались'));
    if (plan) blank.append(make('span', '', 'Шаги появятся по ходу задачи'));
    panel.append(blank);
  }
}

function renderLog() {
  if (!layout.logOpen) return;
  const log = byId('log-body');
  const atBottom = log.scrollHeight - log.clientHeight - log.scrollTop < 50;
  const events = (selected()?.events ?? []).filter((event) => activeLog === 'all' ? event.kind !== 'delta' : event.kind === activeLog);
  log.replaceChildren();
  document.querySelectorAll<HTMLButtonElement>('[data-log]').forEach((tab) => tab.setAttribute('aria-pressed', String(tab.dataset.log === activeLog)));
  if (!events.length) log.append(make('p', 'panel-message', 'Событий пока нет'));
  for (const event of events.slice(-120)) {
    const row = make('div', 'log-row');
    row.append(make('span', 'log-kind', eventLabels[event.kind] ?? event.kind), make('pre', '', event.text));
    log.append(row);
  }
  if (atBottom) log.scrollTop = log.scrollHeight;
}

function showNotice(id: string, message: string, error = false) {
  const notice = byId(id);
  notice.textContent = message;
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
  keyField.value = '';
  scopeField.value = settings.scope || fallback.scope;
  byId('reasoning-wrap').hidden = source !== 'studio';
}

function showSettings(section: 'provider' | 'theme') {
  document.querySelectorAll<HTMLButtonElement>('[data-settings]').forEach((control) => control.setAttribute('aria-pressed', String(control.dataset.settings === section)));
  byId('provider-settings').hidden = section !== 'provider';
  byId('theme-settings').hidden = section !== 'theme';
  if (!settingsDialog.open) {
    syncProvider(settings.source === 'mock' ? 'studio' : settings.source);
    syncGeneration();
    permissionProfileField.value = settings.permission_profile ?? 'workspace';
    permissionProfileField.disabled = active();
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
  if (source !== 'mock' && !key) {
    showNotice('provider-message', 'Вставьте API-ключ', true);
    keyField.focus();
    return;
  }
  connecting = true;
  const submit = byId<HTMLButtonElement>('connect');
  submit.disabled = true;
  showNotice('provider-message', 'Проверяю подключение и список моделей…');
  const scope = source === 'developers' ? scopeField.value : fallback.scope;
  try {
    const reply = await invoke<{ models: string[]; recommended: string }>('connect', { source, key, scope });
    models = reply.models;
    settings = { ...settings, source, model: reply.recommended, scope };
    connected = true;
    keyField.value = '';
    renderModels();
    renderStatus();
    showNotice('provider-message', models.length ? 'Подключено. Доступно моделей: ' + format.format(models.length) : 'Подключено');
    toast('Провайдер подключён');
  } catch (error) {
    showNotice('provider-message', describe(error).split(key || '\u0000').join('••••'), true);
  } finally {
    connecting = false;
    submit.disabled = false;
  }
}

async function chooseWorkspace() {
  if (active()) {
    toast('Дождитесь завершения задачи', true);
    return;
  }
  try {
    const path = await invoke<string | null>('choose_workspace');
    if (!path) return;
    await saveSettings({ workspace: path });
    if (onboarding.open) {
      onboarding.close();
      writeLocal('onboarded', true);
    }
    if (activeInspector === 'git') void loadGit(gitView);
    else renderInspector();
    toast('Рабочая папка выбрана');
  } catch (error) {
    toast(describe(error), true);
  }
}

function setSelected(id: string | undefined) {
  selectedId = id;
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
    preview.append(title, make('pre', '', attachment.text));
    const remove = button('', 'remove-attachment', 'close');
    remove.classList.add('icon-button');
    remove.dataset.index = String(index);
    remove.setAttribute('aria-label', 'Убрать ' + attachment.name);
    chip.append(icon('file'), preview, remove);
    list.append(chip);
  });
}

async function startRun(resumeId?: string) {
  if (active()) return;
  if (!resumeId && modeField.value === 'computer') { openComputer(); return; }
  const previous = resumeId ? selected() : undefined;
  const input = previous?.task || taskField.value.trim();
  if (!input) {
    taskField.focus();
    return;
  }
  if (!connected || !settings.model) {
    showSettings('provider');
    showNotice('provider-message', 'Подключите провайдера, чтобы запустить задачу');
    return;
  }
  const mode = previous?.mode ?? modeField.value as Mode;
  if (!settings.workspace && ['plan', 'agent', 'review'].includes(mode)) {
    showNotice('composer-notice', 'Выберите рабочую папку проекта', true);
    byId('workspace-button').focus();
    return;
  }
  const context = (!resumeId && attachments.length) ? '\n\n--- Контекст из приложенных файлов ---\n' + attachments.map(({ name, text }) => '[' + name + ']\n' + text).join('\n\n') : '';
  const task = input + context;
  if (task.length > 16000) {
    showNotice('composer-notice', 'Задание и файлы вместе должны занимать до 16 000 символов', true);
    return;
  }
  showNotice('composer-notice', '');
  starting = true;
  renderStatus();
  try {
    const id = await invoke<string>('start_task', {
      task,
      mode,
      allowChecks: mode === 'agent' && allowChecks.checked,
      allowCommands: mode === 'agent' && allowCommands.checked,
      allowGitWrite: mode === 'agent' && allowGitWrite.checked,
      confirmInteractive: true,
      ...(resumeId ? { resumeId } : {}),
    });
    const run: Run = { id, task, mode, status: 'running', answer: '', events: resumeId ? previous?.events ?? [] : [], changed_files: resumeId ? previous?.changed_files : undefined, tokens: resumeId ? previous?.tokens : undefined };
    runs = [run, ...runs.filter((entry) => entry.id !== id)];
    activeId = id;
    setSelected(id);
    for (const event of pendingEvents.get(id) ?? []) consumeEvent(id, event);
    pendingEvents.clear();
    if (!resumeId) taskField.value = '';
    attachments = [];
    allowChecks.checked = false;
    renderAttachments();
  } catch (error) {
    showNotice('composer-notice', describe(error), true);
  } finally {
    starting = false;
    renderStatus();
  }
}

function consumeEvent(id: string, event: RunEvent) {
  const run = runs.find((entry) => entry.id === id);
  if (!run) {
    if (starting && pendingEvents.size < 10) {
      const pending = pendingEvents.get(id) ?? [];
      if (pending.length < 500) pending.push(event);
      pendingEvents.set(id, pending);
    }
    return;
  }
  const maintainScroll = keepFeedAtBottom();
  if (event.kind === 'delta') {
    run.answer += event.text;
    if (id === selectedId) {
      const body = document.getElementById('response-body');
      if (body) body.textContent = run.answer;
    }
  } else {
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
      case 'tokens': {
        const usage = Number(event.text);
        if (Number.isFinite(usage)) run.tokens = usage;
        break;
      }
    }
    if (activeId === id && (completed.has(run.status) || resumable.has(run.status))) {
      activeId = undefined;
      cancelling = false;
      void invoke<Boot>('bootstrap').then((boot) => {
        if (activeId === id) return;
        const persisted = boot.runs.find((entry) => entry.id === id);
        if (!persisted) return;
        const local = runs.find((entry) => entry.id === id);
        if (!local) return;
        local.changed_files = persisted.changed_files;
        if (selectedId === id) {
          byId('undo-run').hidden = !local.changed_files?.length || !completed.has(local.status) || active();
          scheduleDetails();
        }
      }).catch(() => undefined);
    }
    if (id === selectedId) {
      if (event.kind === 'final' || event.kind === 'error' || event.kind === 'cancelled') renderFeed();
      else if (['plan', 'tool', 'output', 'result'].includes(event.kind)) {
        const trace = conversation.querySelector('.trace');
        if (trace) {
          trace.append(eventRow(event));
          if (trace.childElementCount > 100) trace.firstElementChild?.remove();
        }
      }
      scheduleDetails();
    }
    renderStatus();
  }
  maintainScroll();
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
  byId('toggle-nav').setAttribute('aria-expanded', String(navOpen));
  shell.dataset.inspector = layout.inspectorOpen ? 'open' : 'closed';
  shell.dataset.log = layout.logOpen ? 'open' : 'closed';
  byId('log').hidden = !layout.logOpen;
  for (const separator of document.querySelectorAll<HTMLElement>('[data-resize]')) {
    const key = separator.dataset.resize as 'nav' | 'inspector' | 'log';
    separator.setAttribute('aria-valuenow', String(layout[key]));
    separator.classList.toggle('resizer-hidden', (key === 'nav' && !navOpen) || (key === 'inspector' && !layout.inspectorOpen) || (key === 'log' && !layout.logOpen));
  }
  byId('toggle-inspector').setAttribute('aria-expanded', String(layout.inspectorOpen));
  byId('toggle-log').setAttribute('aria-expanded', String(layout.logOpen));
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
  provider: () => showSettings('provider'),
  settings: () => showSettings('provider'),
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
    layout.logOpen = !layout.logOpen;
    applyLayout();
    renderLog();
    writeLocal('layout', layout);
  },
  'open-run': (control) => setSelected(control.dataset.runId),
  'more-history': () => { historyLimit += 50; renderHistory(); },
  suggest: (control) => {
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
  resume: () => void startRun(selectedId),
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
  const action = event.target.closest<HTMLElement>('[data-action]');
  if (action?.dataset.action) {
    const name = action.dataset.action;
    if (!themeAction(name)) actionHandlers[name]?.(action);
    return;
  }
  const settingsTab = event.target.closest<HTMLElement>('button[data-settings]');
  if (settingsTab) showSettings(settingsTab.dataset.settings as 'provider' | 'theme');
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
modeField.addEventListener('change', () => { renderStatus(); if (modeField.value === 'computer') openComputer(); });
byId('history-filter').addEventListener('input', () => { historyLimit = 50; renderHistory(); });
providerForm.addEventListener('submit', (event) => { event.preventDefault(); void connect(providerSource); });
providerForm.addEventListener('change', (event) => {
  if (event.target instanceof HTMLInputElement && event.target.name === 'source') syncProvider(event.target.value as Source);
});
modelField.addEventListener('change', async () => {
  try {
    await saveSettings({ model: modelField.value });
  } catch (error) {
    renderModels();
    toast(describe(error), true);
  }
});
generationForm.addEventListener('submit', async (event) => {
  event.preventDefault();
  const values = new FormData(generationForm);
  const number = (name: string) => values.get(name) ? Number(values.get(name)) : undefined;
  try {
    await saveSettings({ options: { temperature: number('temperature'), top_p: number('top_p'), max_tokens: number('max_tokens'), reasoning_effort: settings.source === 'studio' ? String(values.get('reasoning_effort') || '') || undefined : undefined, streaming: values.has('streaming') } });
    byId('generation-message').textContent = 'Параметры сохранены';
  } catch (error) {
    byId('generation-message').textContent = describe(error);
  }
});
settingsDialog.addEventListener('close', () => { keyField.value = ''; taskField.focus(); });
onboarding.addEventListener('close', () => writeLocal('onboarded', true));
attachmentsField.addEventListener('change', async () => {
  const files = Array.from(attachmentsField.files ?? []);
  attachmentsField.value = '';
  if (attachments.length + files.length > 4 || files.some((file) => file.size > 12000)) {
    toast('Доступно до четырёх текстовых файлов по 12 КБ', true);
    return;
  }
  try {
    const next = await Promise.all(files.map(async (file) => {
      const text = await file.text();
      if (text.includes('\u0000') || /\ufffd/.test(text)) throw new Error('Вложения должны быть текстом в UTF-8');
      return { name: file.name.replace(/[\r\n]/g, ' '), text };
    }));
    attachments.push(...next);
    renderAttachments();
    toast('Текст вложений будет передан провайдеру вместе с заданием');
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
  initComputer();
  resizePanels();
  mobileNav.addEventListener('change', applyLayout);
  applyLayout();
  renderModels();
  setSelected(undefined);
  if (!isTauri()) {
    showNotice('composer-notice', 'Для запуска задач откройте приложение Giga Harness', true);
    return;
  }
  try {
    await listen<ConfirmPayload>('giga:confirm', (event) => showConfirmDialog(event.payload));
    await listen<RunEvent & { id: string }>('giga:event', (event) => consumeEvent(event.payload.id, event.payload));
    const boot = await invoke<Boot>('bootstrap');
    settings = boot.settings;
    connected = boot.connected;
    models = boot.models ?? [];
    runs = boot.runs;
    activeId = runs.find((run) => run.status === 'running')?.id;
    renderModels();
    setSelected(activeId);
    if (!connected && !readLocal('onboarded', false)) onboarding.showModal();
  } catch (error) {
    showNotice('composer-notice', describe(error), true);
  }
}

void init();
