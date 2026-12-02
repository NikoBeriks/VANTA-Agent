import { invoke, isTauri } from '@tauri-apps/api/core';
import { byId, make } from './dom';

export interface SkillRecord {
  id: string;
  name: string;
  description: string;
  version: string;
  source_kind: 'global_local' | 'global_git' | 'workspace';
  source_ref: string;
  enabled: boolean;
  status: 'ready' | 'disabled' | 'incompatible' | 'error';
  status_message?: string | null;
  permissions: {
    profile: 'read_only' | 'workspace' | 'extended' | 'trusted';
    allow_network: boolean;
    allow_mcp: boolean;
    allowed_tools: string[];
  };
  tags: string[];
  conflicts_with: string[];
  compatibility?: string | null;
  body_bytes: number;
}

export interface SkillDetail {
  record: SkillRecord;
  body: string;
  extra_files: string[];
}

export interface RoutedSkill {
  id: string;
  name: string;
  description: string;
  score: number;
  manual: boolean;
  reason: string;
  bytes_used: number;
}

export interface SkillRouteResult {
  selected: RoutedSkill[];
  skipped: { id: string; name: string; reason: string }[];
  total_bytes: number;
  budget_bytes: number;
}

export interface CatalogEntry {
  id: string;
  name: string;
  kind: 'skill' | 'mcp' | 'plugin' | 'hybrid';
  description: string;
  source_url: string;
  install_hint: string;
  prerequisites: string[];
  permissions_required: string[];
  mcp_endpoint?: string | null;
  mcp_command?: string | null;
  mcp_args: string[];
  status: 'unverified' | 'compatible' | 'requires_setup' | 'incompatible';
  check_note: string;
}

export interface McpServerView {
  id: string;
  alias: string;
  transport_kind: 'stdio' | 'http';
  url?: string | null;
  executable?: string | null;
  args: string[];
  allowed_tools: string[];
  discovered_tools: { name: string; description?: string | null }[];
  enabled: boolean;
  permission_profile: 'read_only' | 'workspace' | 'extended' | 'trusted';
  auth_kind: 'none' | 'bearer' | 'header' | 'oauth2';
  has_secret: boolean;
  oauth_connected: boolean;
  oauth_redirect_uri?: string | null;
  last_status: string;
  last_error?: string | null;
  last_checked_at?: number | null;
  last_latency_ms?: number | null;
}

export interface McpLogEntry {
  id: number;
  server_id: string;
  alias: string;
  level: string;
  message: string;
  created_at: number;
}

export interface ContractsBundle {
  plugins: { id: string; name: string; version: string; description: string; enabled: boolean; sandbox_enforced: boolean }[];
  hooks: { id: string; name: string; event: string; action: string; requires_approval: boolean; enabled: boolean }[];
  workflows: { id: string; name: string; description: string; mode: string; steps: { title: string }[]; enabled: boolean }[];
  subagents: { id: string; name: string; role: string; mode: string; sandbox_isolated: boolean; enabled: boolean }[];
}

const manualSkills = new Set<string>();
const excludedSkills = new Set<string>();
let cachedSkills: SkillRecord[] = [];
let cachedRoute: SkillRouteResult | null = null;
let routeTimer: number | undefined;
let routeRevision = 0;
let routeTask = '';
let routeWorkspace: string | undefined;
let activeExtTab: 'skills' | 'catalog' | 'contracts' = 'skills';

function describeErr(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

export function getSelectedSkills(): string[] {
  return Array.from(manualSkills);
}

export function getExcludedSkills(): string[] {
  return Array.from(excludedSkills);
}

export function clearSelectedSkills() {
  manualSkills.clear();
  excludedSkills.clear();
  routeTask = '';
  cachedRoute = null;
  routeRevision += 1;
  window.clearTimeout(routeTimer);
  renderSkillRouterBar();
}

export function scheduleSkillRoute(task: string, workspace?: string) {
  routeTask = task;
  routeWorkspace = workspace;
  const revision = ++routeRevision;
  window.clearTimeout(routeTimer);
  cachedRoute = null;
  renderSkillRouterBar();
  if (!isTauri() || (!task.trim() && !manualSkills.size)) return;
  routeTimer = window.setTimeout(() => {
    void refreshSkillRoute(task, workspace, revision);
  }, 220);
}

async function refreshSkillRoute(task: string, workspace: string | undefined, revision: number) {
  try {
    const result = await invoke<SkillRouteResult>('ext_route_skills', {
      request: {
        task,
        workspace: workspace || null,
        manual_skills: getSelectedSkills(),
        excluded_skills: getExcludedSkills(),
        load_bodies: false,
      },
    });
    if (revision !== routeRevision) return;
    cachedRoute = result;
  } catch {
    if (revision !== routeRevision) return;
  }
  renderSkillRouterBar();
}

function renderSkillRouterBar() {
  const summary = byId('skill-router-summary');
  const selected = cachedRoute?.selected ?? [];
  if (selected.length) {
    const names = selected.map((s) => s.name);
    const extra = names.length > 3 ? ` +${names.length - 3}` : '';
    summary.textContent = `Навыки (${names.length}): ${names.slice(0, 3).join(', ')}${extra}`;
    return;
  }
  if (manualSkills.size) summary.textContent = `Навыки: выбрано ${manualSkills.size}`;
  else if (excludedSkills.size) summary.textContent = `Навыки: авто, исключено ${excludedSkills.size}`;
  else summary.textContent = 'Навыки: авто';
}

export async function refreshExtensionsSection() {
  if (!isTauri()) {
    renderSkillsList([]);
    renderCatalogList([]);
    renderContractsList({ plugins: [], hooks: [], workflows: [], subagents: [] });
    return;
  }
  try {
    const [skills, catalog, contracts] = await Promise.all([
      invoke<SkillRecord[]>('ext_skills_list'),
      invoke<CatalogEntry[]>('ext_catalog_list'),
      invoke<ContractsBundle>('ext_contracts_list'),
    ]);
    cachedSkills = skills;
    renderSkillsList(skills);
    renderCatalogList(catalog);
    renderContractsList(contracts);
  } catch (err) {
    const msg = document.getElementById('ext-message');
    if (msg) {
      msg.textContent = describeErr(err);
      msg.hidden = false;
    }
  }
}

function renderSkillsList(skills: SkillRecord[]) {
  const host = document.getElementById('ext-skills-list');
  if (!host) return;
  host.replaceChildren();
  if (skills.length === 0) {
    host.append(make('p', 'secondary', 'Навыки SKILL.md не найдены. Импортируйте локальную папку или проверенный Git-репозиторий.'));
    return;
  }
  for (const s of skills) {
    const card = make('div', 'ext-card');
    const head = make('div', 'ext-card-head');
    const title = make('strong', '', `${s.name} `);
    title.append(make('small', 'secondary', `v${s.version} · ${s.source_kind}`));
    const badge = make('span', `ext-badge status-${s.status}`, s.status === 'ready' ? 'Готов' : s.status === 'disabled' ? 'Отключён' : s.status === 'incompatible' ? 'Несовместим' : 'Ошибка');
    head.append(title, badge);
    card.append(head);
    card.append(make('p', 'secondary', s.description));
    if (s.status_message) {
      card.append(make('p', 'notice error', s.status_message));
    }

    const actions = make('div', 'ext-card-actions');
    const pinBtn = make('button', 'button subtle', manualSkills.has(s.id) ? 'Открепить' : 'Выбрать для задачи');
    pinBtn.type = 'button';
    pinBtn.disabled = s.status !== 'ready';
    pinBtn.addEventListener('click', () => {
      if (manualSkills.has(s.id)) manualSkills.delete(s.id);
      else {
        excludedSkills.delete(s.id);
        manualSkills.add(s.id);
      }
      renderSkillsList(cachedSkills);
      scheduleSkillRoute(routeTask, routeWorkspace);
    });
    const excludeBtn = make('button', 'button subtle', excludedSkills.has(s.id) ? 'Вернуть в подбор' : 'Исключить из задачи');
    excludeBtn.type = 'button';
    excludeBtn.disabled = s.status !== 'ready';
    excludeBtn.addEventListener('click', () => {
      if (excludedSkills.has(s.id)) excludedSkills.delete(s.id);
      else {
        manualSkills.delete(s.id);
        excludedSkills.add(s.id);
      }
      renderSkillsList(cachedSkills);
      scheduleSkillRoute(routeTask, routeWorkspace);
    });

    const viewBtn = make('button', 'button subtle', 'Открыть SKILL.md');
    viewBtn.type = 'button';
    viewBtn.addEventListener('click', async () => {
      try {
        const detail = await invoke<SkillDetail>('ext_skill_detail', { id: s.id });
        byId('tool-heading').textContent = `SKILL.md · ${detail.record.name}`;
        byId('tool-summary').textContent = `${detail.record.source_ref} (${detail.record.body_bytes} байт)`;
        byId('tool-output').textContent = detail.body;
        byId<HTMLDialogElement>('tool-dialog').showModal();
      } catch (err) {
        const msg = byId('ext-message');
        msg.textContent = describeErr(err);
        msg.hidden = false;
      }
    });
    actions.append(pinBtn, excludeBtn, viewBtn);

    if (s.source_kind !== 'workspace') {
      const toggleBtn = make('button', 'button subtle', s.enabled ? 'Отключить' : 'Включить');
      toggleBtn.type = 'button';
      toggleBtn.addEventListener('click', async () => {
        await updateSkillList(async () => {
          await invoke('ext_skill_set_enabled', { id: s.id, enabled: !s.enabled });
          if (s.enabled) manualSkills.delete(s.id);
        });
      });

      const permSelect = make('select', 'ext-perm-select');
      permSelect.setAttribute('aria-label', `Права для ${s.name}`);
      for (const [val, label] of [
        ['read_only', 'Только чтение'],
        ['workspace', 'Рабочая папка'],
        ['extended', 'Расширенный'],
      ]) {
        const opt = make('option', '', label);
        opt.value = val;
        opt.selected = s.permissions.profile === val;
        permSelect.append(opt);
      }
      permSelect.addEventListener('change', async () => {
        await updateSkillList(async () => {
          await invoke('ext_skill_set_permissions', {
            id: s.id,
            permissions: { ...s.permissions, profile: permSelect.value },
          });
        });
        await refreshExtensionsSection();
      });

      const removeBtn = make('button', 'button subtle', 'Удалить');
      removeBtn.type = 'button';
      removeBtn.addEventListener('click', async () => {
        await updateSkillList(async () => {
          await invoke('ext_skill_remove', { id: s.id });
          manualSkills.delete(s.id);
          excludedSkills.delete(s.id);
        });
      });
      actions.append(toggleBtn, permSelect, removeBtn);
    }

    card.append(actions);
    host.append(card);
  }
}

async function updateSkillList(change: () => Promise<void>) {
  const msg = byId('ext-message');
  msg.hidden = true;
  try {
    await change();
    await refreshExtensionsSection();
    scheduleSkillRoute(routeTask, routeWorkspace);
  } catch (err) {
    msg.textContent = describeErr(err);
    msg.hidden = false;
  }
}

function renderCatalogList(entries: CatalogEntry[]) {
  const host = document.getElementById('ext-catalog-list');
  if (!host) return;
  host.replaceChildren();
  if (entries.length === 0) {
    host.append(make('p', 'secondary', 'Каталог расширений доступен при запуске настольного приложения Giga Harness.'));
    return;
  }
  for (const item of entries) {
    const card = make('div', 'ext-card');
    const head = make('div', 'ext-card-head');
    const title = make('strong', '', `${item.name} `);
    title.append(make('small', 'secondary', item.kind.toUpperCase()));
    const statusText =
      item.status === 'compatible' ? 'Совместимо' :
      item.status === 'requires_setup' ? 'Требует настройки' :
      item.status === 'incompatible' ? 'Несовместимо' : 'Не проверено';
    const badge = make('span', `ext-badge status-${item.status}`, statusText);
    head.append(title, badge);
    card.append(head);
    card.append(make('p', 'secondary', item.description));
    card.append(make('p', 'secondary', item.check_note));

    const actions = make('div', 'ext-card-actions');
    const verifyBtn = make('button', 'button subtle', 'Проверить');
    verifyBtn.type = 'button';
    verifyBtn.addEventListener('click', async () => {
      verifyBtn.disabled = true;
      try {
        const updated = await invoke<CatalogEntry>('ext_catalog_verify', { id: item.id });
        const next = entries.map((e) => (e.id === updated.id ? updated : e));
        renderCatalogList(next);
      } catch (err) {
        const msg = byId('ext-message');
        msg.textContent = describeErr(err);
        msg.hidden = false;
      } finally {
        verifyBtn.disabled = false;
      }
    });
    actions.append(verifyBtn);

    if (item.mcp_endpoint) {
      const addMcpBtn = make('button', 'button subtle', 'Добавить в MCP');
      addMcpBtn.type = 'button';
      addMcpBtn.addEventListener('click', () => {
        byId<HTMLFormElement>('mcp-form').reset();
        byId<HTMLInputElement>('mcp-alias').value = item.id;
        byId<HTMLSelectElement>('mcp-transport').value = 'http';
        byId<HTMLInputElement>('mcp-url').value = item.mcp_endpoint ?? '';
        toggleMcpTransportFields();
        const mcpTab = document.querySelector<HTMLButtonElement>('button[data-settings="mcp"]');
        mcpTab?.click();
      });
      actions.append(addMcpBtn);
    }

    card.append(actions);
    host.append(card);
  }
}

function renderContractsList(bundle: ContractsBundle) {
  const host = document.getElementById('ext-contracts-list');
  if (!host) return;
  host.replaceChildren();
  const rows: { kind: string; id: string; title: string; meta: string }[] = [
    ...bundle.plugins.map((p) => ({ kind: 'plugin', id: p.id, title: `Плагин: ${p.name} v${p.version}`, meta: p.description })),
    ...bundle.hooks.map((h) => ({ kind: 'hook', id: h.id, title: `Hook: ${h.name} (${h.event})`, meta: `${h.action} · ${h.requires_approval ? 'с подтверждением' : 'без подтверждения'}` })),
    ...bundle.workflows.map((w) => ({ kind: 'workflow', id: w.id, title: `Workflow: ${w.name}`, meta: `${w.mode} · шагов: ${w.steps.length}` })),
    ...bundle.subagents.map((s) => ({ kind: 'subagent', id: s.id, title: `Субагент: ${s.name}`, meta: `${s.role} · ${s.sandbox_isolated ? 'изолирован' : 'без изоляции'}` })),
  ];
  if (rows.length === 0) {
    host.append(make('p', 'secondary', 'Контракты плагинов, hooks, workflows и субагентов пока не добавлены.'));
    return;
  }
  for (const r of rows) {
    const card = make('div', 'ext-card');
    const head = make('div', 'ext-card-head');
    head.append(make('strong', '', r.title));
    const del = make('button', 'button subtle', 'Удалить');
    del.type = 'button';
    del.addEventListener('click', async () => {
      await invoke('ext_contract_remove', { kind: r.kind, id: r.id });
      await refreshExtensionsSection();
    });
    head.append(del);
    card.append(head, make('p', 'secondary', r.meta));
    host.append(card);
  }
}

export async function refreshMcpSection() {
  if (!isTauri()) {
    renderMcpList([]);
    renderMcpLogs([]);
    return;
  }
  try {
    const [servers, logs] = await Promise.all([
      invoke<McpServerView[]>('ext_mcp_list'),
      invoke<McpLogEntry[]>('ext_mcp_logs', { limit: 30 }),
    ]);
    renderMcpList(servers);
    renderMcpLogs(logs);
  } catch (err) {
    const msg = document.getElementById('mcp-message');
    if (msg) {
      msg.textContent = describeErr(err);
      msg.hidden = false;
    }
  }
}

function renderMcpList(servers: McpServerView[]) {
  const host = document.getElementById('mcp-server-list');
  if (!host) return;
  host.replaceChildren();
  if (servers.length === 0) {
    host.append(make('p', 'secondary', 'Нет настроенных MCP-серверов. Добавьте локальный stdio или удалённый HTTPS-сервер ниже.'));
    return;
  }
  for (const s of servers) {
    const card = make('div', 'ext-card');
    const head = make('div', 'ext-card-head');
    const title = make('strong', '', `${s.alias} `);
    title.append(make('small', 'secondary', `${s.transport_kind.toUpperCase()} · ${s.auth_kind}`));
    const statusLabel = s.last_status === 'ok' ? `OK (${s.last_latency_ms ?? 0} мс)` : s.last_status === 'error' ? 'Ошибка' : 'Не проверен';
    head.append(title, make('span', `ext-badge status-${s.last_status}`, statusLabel));
    card.append(head);
    card.append(make('p', 'secondary', s.transport_kind === 'http' ? (s.url ?? '') : (s.executable ?? '')));
    if (s.last_error) card.append(make('p', 'notice error', s.last_error));

    if (s.discovered_tools.length > 0) {
      const toolsWrap = make('fieldset', 'mcp-tools-grid');
      toolsWrap.setAttribute('aria-label', 'Разрешённые инструменты');
      for (const tool of s.discovered_tools) {
        const lbl = make('label', 'checks-toggle');
        const cb = make('input');
        cb.type = 'checkbox';
        cb.checked = s.allowed_tools.includes(tool.name);
        cb.addEventListener('change', async () => {
          const next = cb.checked
            ? Array.from(new Set([...s.allowed_tools, tool.name]))
            : s.allowed_tools.filter((t) => t !== tool.name);
          toolsWrap.disabled = true;
          try {
            await invoke('ext_mcp_set_tools', {
              id: s.id,
              allowedTools: next,
              permissionProfile: s.permission_profile,
            });
            await refreshMcpSection();
          } catch (err) {
            cb.checked = !cb.checked;
            showMcpError(err);
          } finally {
            toolsWrap.disabled = false;
          }
        });
        lbl.append(cb, tool.name);
        lbl.title = tool.description ?? tool.name;
        toolsWrap.append(lbl);
      }
      card.append(toolsWrap);
    }

    const actions = make('div', 'ext-card-actions');
    const testBtn = make('button', 'button subtle', 'Проверить');
    testBtn.type = 'button';
    testBtn.addEventListener('click', async () => {
      testBtn.disabled = true;
      try {
        await invoke('ext_mcp_test', { id: s.id });
        await refreshMcpSection();
      } catch (err) {
        showMcpError(err);
      } finally {
        testBtn.disabled = false;
      }
    });

    const toggleBtn = make('button', 'button subtle', s.enabled ? 'Отключить' : 'Включить');
    toggleBtn.type = 'button';
    toggleBtn.addEventListener('click', () => updateMcpList('ext_mcp_set_enabled', { id: s.id, enabled: !s.enabled }));

    actions.append(testBtn, toggleBtn);

    if (s.auth_kind === 'oauth2') {
      testBtn.disabled = !s.oauth_connected;
      const connect = make('button', 'button subtle', s.oauth_connected ? 'Повторить вход OAuth' : 'Войти через OAuth');
      connect.type = 'button';
      connect.disabled = !s.enabled || !s.has_secret;
      connect.addEventListener('click', async () => {
        connect.disabled = true;
        const label = connect.textContent;
        connect.textContent = 'Ожидание входа в браузере…';
        try {
          await updateMcpList('ext_mcp_oauth_connect', { id: s.id });
        } finally {
          connect.textContent = label;
          connect.disabled = false;
        }
      });
      card.append(make('p', 'secondary', s.oauth_connected ? 'OAuth подключён' : 'Требуется вход OAuth'));
      if (s.oauth_redirect_uri) {
        card.append(make('p', 'secondary', `Адрес возврата с динамическим портом · ${s.oauth_redirect_uri}`));
      }
      actions.append(connect);
    }

    const delBtn = make('button', 'button subtle', 'Удалить');
    delBtn.type = 'button';
    delBtn.addEventListener('click', () => updateMcpList('ext_mcp_remove', { id: s.id }));
    actions.append(delBtn);

    card.append(actions);
    host.append(card);
  }
}

function showMcpError(err: unknown) {
  const msg = byId('mcp-message');
  msg.textContent = describeErr(err);
  msg.hidden = false;
}

async function updateMcpList(command: string, args: Record<string, unknown>) {
  byId('mcp-message').hidden = true;
  try {
    await invoke(command, args);
    await refreshMcpSection();
  } catch (err) {
    showMcpError(err);
  }
}

function renderMcpLogs(logs: McpLogEntry[]) {
  const host = document.getElementById('mcp-log-list');
  if (!host) return;
  host.replaceChildren();
  if (logs.length === 0) {
    host.append(make('p', 'secondary', 'Журнал MCP пуст.'));
    return;
  }
  for (const entry of logs) {
    const row = make('div', `mcp-log-row level-${entry.level}`);
    row.textContent = `[${entry.alias}] ${entry.message}`;
    host.append(row);
  }
}

function toggleMcpTransportFields() {
  const kind = byId<HTMLSelectElement>('mcp-transport').value;
  byId('mcp-http-wrap').hidden = kind !== 'http';
  byId('mcp-stdio-wrap').hidden = kind !== 'stdio';
  const auth = byId<HTMLSelectElement>('mcp-auth');
  auth.disabled = kind !== 'http';
  if (auth.disabled) auth.value = 'none';
  toggleMcpAuthFields();
}

function toggleMcpAuthFields() {
  const auth = byId<HTMLSelectElement>('mcp-auth').value;
  byId('mcp-bearer-wrap').hidden = auth !== 'bearer';
  byId('mcp-header-wrap').hidden = auth !== 'header';
  byId('mcp-oauth-wrap').hidden = auth !== 'oauth2';
  if (auth !== 'oauth2') byId<HTMLInputElement>('mcp-oauth-secret').value = '';
  if (auth !== 'bearer') byId<HTMLInputElement>('mcp-bearer').value = '';
  if (auth !== 'header') {
    byId<HTMLInputElement>('mcp-header-name').value = '';
    byId<HTMLInputElement>('mcp-header-value').value = '';
  }
}

export function initExtensionsUi() {
  document.querySelectorAll<HTMLButtonElement>('[data-ext-tab]').forEach((btn) => {
    btn.addEventListener('click', () => {
      activeExtTab = btn.dataset.extTab as typeof activeExtTab;
      document.querySelectorAll<HTMLButtonElement>('[data-ext-tab]').forEach((b) => {
        b.setAttribute('aria-pressed', String(b.dataset.extTab === activeExtTab));
      });
      for (const tab of ['skills', 'catalog', 'contracts']) {
        byId(`ext-tab-${tab}`).hidden = tab !== activeExtTab;
      }
    });
  });

  byId('ext-import-folder-btn').addEventListener('click', async () => {
    const msg = byId('ext-message');
    msg.hidden = true;
    try {
      await invoke('ext_skill_import_folder');
      await refreshExtensionsSection();
    } catch (err) {
      msg.textContent = describeErr(err);
      msg.hidden = false;
    }
  });

  byId<HTMLFormElement>('ext-git-form').addEventListener('submit', async (e) => {
    e.preventDefault();
    const msg = byId('ext-message');
    msg.hidden = true;
    try {
      const repoUrl = byId<HTMLInputElement>('ext-git-url').value.trim();
      const subpath = byId<HTMLInputElement>('ext-git-subpath').value.trim();
      const confirmed = byId<HTMLInputElement>('ext-git-confirm').checked;
      await invoke('ext_skill_import_git', {
        repoUrl,
        subpath: subpath || null,
        confirmed,
      });
      byId<HTMLInputElement>('ext-git-url').value = '';
      byId<HTMLInputElement>('ext-git-subpath').value = '';
      byId<HTMLInputElement>('ext-git-confirm').checked = false;
      await refreshExtensionsSection();
    } catch (err) {
      msg.textContent = describeErr(err);
      msg.hidden = false;
    }
  });

  byId<HTMLSelectElement>('mcp-transport').addEventListener('change', toggleMcpTransportFields);
  byId<HTMLSelectElement>('mcp-auth').addEventListener('change', toggleMcpAuthFields);
  toggleMcpTransportFields();

  byId<HTMLFormElement>('mcp-form').addEventListener('submit', async (e) => {
    e.preventDefault();
    const msg = byId('mcp-message');
    msg.hidden = true;
    try {
      const transport_kind = byId<HTMLSelectElement>('mcp-transport').value as 'http' | 'stdio';
      const auth_kind = byId<HTMLSelectElement>('mcp-auth').value;
      const args = byId<HTMLTextAreaElement>('mcp-args').value.split(/\r?\n/).filter((arg) => arg.trim());
      const secret = auth_kind === 'bearer' ? {
        bearer_token: byId<HTMLInputElement>('mcp-bearer').value.trim() || null,
      } : auth_kind === 'header' ? {
        header_name: byId<HTMLInputElement>('mcp-header-name').value.trim() || null,
        header_value: byId<HTMLInputElement>('mcp-header-value').value.trim() || null,
      } : auth_kind === 'oauth2' ? {
        oauth_client_id: byId<HTMLInputElement>('mcp-oauth-id').value.trim(),
        oauth_client_secret: byId<HTMLInputElement>('mcp-oauth-secret').value || null,
        oauth_auth_url: byId<HTMLInputElement>('mcp-oauth-authorize').value.trim(),
        oauth_token_url: byId<HTMLInputElement>('mcp-oauth-token').value.trim(),
        oauth_scopes: byId<HTMLInputElement>('mcp-oauth-scopes').value.trim() || null,
      } : null;
      await invoke('ext_mcp_save', {
        input: {
          alias: byId<HTMLInputElement>('mcp-alias').value.trim(),
          transport_kind,
          url: transport_kind === 'http' ? byId<HTMLInputElement>('mcp-url').value.trim() : null,
          executable: transport_kind === 'stdio' ? byId<HTMLInputElement>('mcp-executable').value.trim() : null,
          args: transport_kind === 'stdio' ? args : [],
          allowed_tools: [],
          enabled: true,
          permission_profile: byId<HTMLSelectElement>('mcp-permission').value,
          auth_kind,
          secret,
        },
      });
      byId<HTMLFormElement>('mcp-form').reset();
      toggleMcpTransportFields();
      await refreshMcpSection();
    } catch (err) {
      msg.textContent = describeErr(err);
      msg.hidden = false;
    }
  });

  byId('skill-router-btn').addEventListener('click', () => {
    const extNav = document.querySelector<HTMLButtonElement>('button[data-settings="extensions"]');
    extNav?.click();
    document.querySelector<HTMLButtonElement>('[data-ext-tab="skills"]')?.click();
    const dialog = byId<HTMLDialogElement>('settings-dialog');
    if (!dialog.open) dialog.showModal();
  });
}
