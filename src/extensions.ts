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
let activeExtTab: 'skills' | 'catalog' | 'contracts' = 'skills';
let pendingOAuth: { serverId: string; verifier: string } | null = null;

function describeErr(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

export function getSelectedSkills(): string[] {
  return Array.from(manualSkills);
}

export function clearSelectedSkills() {
  manualSkills.clear();
  excludedSkills.clear();
  renderSkillRouterBar();
}

export function scheduleSkillRoute(task: string, workspace?: string) {
  window.clearTimeout(routeTimer);
  routeTimer = window.setTimeout(() => {
    void refreshSkillRoute(task, workspace);
  }, 220);
}

export async function refreshSkillRoute(task: string, workspace?: string) {
  if (!isTauri()) {
    cachedRoute = null;
    renderSkillRouterBar();
    return;
  }
  try {
    cachedRoute = await invoke<SkillRouteResult>('ext_route_skills', {
      request: {
        task,
        workspace: workspace || null,
        manual_skills: Array.from(manualSkills),
        excluded_skills: Array.from(excludedSkills),
        load_bodies: false,
      },
    });
  } catch {
    cachedRoute = null;
  }
  renderSkillRouterBar();
}

export function renderSkillRouterBar() {
  const bar = document.getElementById('skill-router-bar');
  const summary = document.getElementById('skill-router-summary');
  if (!bar || !summary) return;
  const selected = cachedRoute?.selected ?? [];
  const manualCount = manualSkills.size;
  if (selected.length === 0 && manualCount === 0) {
    summary.textContent = 'Навыки: авто';
  } else {
    const names = selected.map((s) => s.name).slice(0, 3).join(', ');
    const extra = selected.length > 3 ? ` +${selected.length - 3}` : '';
    summary.textContent = `Навыки (${selected.length}): ${names}${extra}`;
  }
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
      invoke<SkillRecord[]>('ext_skills_list', { workspace: null }),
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
    pinBtn.addEventListener('click', () => {
      if (manualSkills.has(s.id)) manualSkills.delete(s.id);
      else {
        excludedSkills.delete(s.id);
        manualSkills.add(s.id);
      }
      renderSkillsList(cachedSkills);
      renderSkillRouterBar();
    });

    const viewBtn = make('button', 'button subtle', 'Открыть SKILL.md');
    viewBtn.type = 'button';
    viewBtn.addEventListener('click', async () => {
      try {
        const detail = await invoke<SkillDetail>('ext_skill_detail', { id: s.id, workspace: null });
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
    actions.append(pinBtn, viewBtn);

    if (s.source_kind !== 'workspace') {
      const toggleBtn = make('button', 'button subtle', s.enabled ? 'Отключить' : 'Включить');
      toggleBtn.type = 'button';
      toggleBtn.addEventListener('click', async () => {
        await invoke('ext_skill_set_enabled', { id: s.id, enabled: !s.enabled });
        await refreshExtensionsSection();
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
        await invoke('ext_skill_set_permissions', {
          id: s.id,
          permissions: { ...s.permissions, profile: permSelect.value },
        });
        await refreshExtensionsSection();
      });

      const removeBtn = make('button', 'button subtle', 'Удалить');
      removeBtn.type = 'button';
      removeBtn.addEventListener('click', async () => {
        await invoke('ext_skill_remove', { id: s.id });
        manualSkills.delete(s.id);
        await refreshExtensionsSection();
      });
      actions.append(toggleBtn, permSelect, removeBtn);
    }

    card.append(actions);
    host.append(card);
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
    card.append(make('p', 'secondary', s.transport_kind === 'http' ? (s.url ?? '') : `${s.executable ?? ''} ${s.args.join(' ')}`));
    if (s.last_error) card.append(make('p', 'notice error', s.last_error));

    if (s.discovered_tools.length > 0) {
      const toolsWrap = make('div', 'mcp-tools-grid');
      for (const tool of s.discovered_tools) {
        const lbl = make('label', 'checks-toggle');
        const cb = make('input');
        cb.type = 'checkbox';
        cb.checked = s.allowed_tools.includes(tool.name);
        cb.addEventListener('change', async () => {
          const next = cb.checked
            ? Array.from(new Set([...s.allowed_tools, tool.name]))
            : s.allowed_tools.filter((t) => t !== tool.name);
          await invoke('ext_mcp_set_tools', {
            id: s.id,
            allowedTools: next,
            permissionProfile: s.permission_profile,
          });
          await refreshMcpSection();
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
        const msg = byId('mcp-message');
        msg.textContent = describeErr(err);
        msg.hidden = false;
      } finally {
        testBtn.disabled = false;
      }
    });

    const toggleBtn = make('button', 'button subtle', s.enabled ? 'Отключить' : 'Включить');
    toggleBtn.type = 'button';
    toggleBtn.addEventListener('click', async () => {
      await invoke('ext_mcp_set_enabled', { id: s.id, enabled: !s.enabled });
      await refreshMcpSection();
    });

    actions.append(testBtn, toggleBtn);

    if (s.auth_kind === 'oauth2') {
      const oauthBtn = make('button', 'button subtle', s.oauth_connected ? 'Обновить OAuth' : 'Войти OAuth');
      oauthBtn.type = 'button';
      oauthBtn.addEventListener('click', async () => {
        try {
          const start = await invoke<{ authorize_url: string; code_verifier: string }>('ext_mcp_oauth_start', { id: s.id });
          pendingOAuth = { serverId: s.id, verifier: start.code_verifier };
          byId<HTMLAnchorElement>('mcp-oauth-link').href = start.authorize_url;
          byId('mcp-oauth-box').hidden = false;
        } catch (err) {
          const msg = byId('mcp-message');
          msg.textContent = describeErr(err);
          msg.hidden = false;
        }
      });
      actions.append(oauthBtn);
    }

    const delBtn = make('button', 'button subtle', 'Удалить');
    delBtn.type = 'button';
    delBtn.addEventListener('click', async () => {
      await invoke('ext_mcp_remove', { id: s.id });
      await refreshMcpSection();
    });
    actions.append(delBtn);

    card.append(actions);
    host.append(card);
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
}

function toggleMcpAuthFields() {
  const auth = byId<HTMLSelectElement>('mcp-auth').value;
  byId('mcp-bearer-wrap').hidden = auth !== 'bearer';
  byId('mcp-header-wrap').hidden = auth !== 'header';
  byId('mcp-oauth-fields').hidden = auth !== 'oauth2';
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
      await invoke('ext_skill_import_folder', { folder: null });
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
  toggleMcpAuthFields();

  byId<HTMLFormElement>('mcp-form').addEventListener('submit', async (e) => {
    e.preventDefault();
    const msg = byId('mcp-message');
    msg.hidden = true;
    try {
      const transport_kind = byId<HTMLSelectElement>('mcp-transport').value as 'http' | 'stdio';
      const auth_kind = byId<HTMLSelectElement>('mcp-auth').value as 'none' | 'bearer' | 'header' | 'oauth2';
      const argsRaw = byId<HTMLInputElement>('mcp-args').value.trim();
      const secret = auth_kind === 'none' ? null : {
        bearer_token: byId<HTMLInputElement>('mcp-bearer').value.trim() || null,
        header_name: byId<HTMLInputElement>('mcp-header-name').value.trim() || null,
        header_value: byId<HTMLInputElement>('mcp-header-value').value.trim() || null,
        oauth_client_id: byId<HTMLInputElement>('mcp-oauth-client-id').value.trim() || null,
        oauth_auth_url: byId<HTMLInputElement>('mcp-oauth-auth-url').value.trim() || null,
        oauth_token_url: byId<HTMLInputElement>('mcp-oauth-token-url').value.trim() || null,
        oauth_scopes: byId<HTMLInputElement>('mcp-oauth-scopes').value.trim() || null,
      };
      await invoke('ext_mcp_save', {
        input: {
          alias: byId<HTMLInputElement>('mcp-alias').value.trim(),
          transport_kind,
          url: transport_kind === 'http' ? byId<HTMLInputElement>('mcp-url').value.trim() : null,
          executable: transport_kind === 'stdio' ? byId<HTMLInputElement>('mcp-executable').value.trim() : null,
          args: argsRaw ? argsRaw.split(/\s+/) : [],
          allowed_tools: [],
          enabled: true,
          permission_profile: byId<HTMLSelectElement>('mcp-permission').value,
          auth_kind,
          secret,
        },
      });
      byId<HTMLFormElement>('mcp-form').reset();
      toggleMcpTransportFields();
      toggleMcpAuthFields();
      await refreshMcpSection();
    } catch (err) {
      msg.textContent = describeErr(err);
      msg.hidden = false;
    }
  });

  byId('mcp-oauth-finish-btn').addEventListener('click', async () => {
    if (!pendingOAuth) return;
    const msg = byId('mcp-message');
    try {
      const code = byId<HTMLInputElement>('mcp-oauth-code').value.trim();
      await invoke('ext_mcp_oauth_finish', {
        id: pendingOAuth.serverId,
        code,
        codeVerifier: pendingOAuth.verifier,
      });
      pendingOAuth = null;
      byId('mcp-oauth-box').hidden = true;
      byId<HTMLInputElement>('mcp-oauth-code').value = '';
      await refreshMcpSection();
    } catch (err) {
      msg.textContent = describeErr(err);
      msg.hidden = false;
    }
  });

  byId('skill-router-btn')?.addEventListener('click', () => {
    const extNav = document.querySelector<HTMLButtonElement>('button[data-settings="extensions"]');
    extNav?.click();
    byId<HTMLDialogElement>('settings-dialog').showModal();
  });
}
