import { invoke, isTauri } from '@tauri-apps/api/core';
import { byId, make } from './dom';

export type OrchestrationMode =
  | 'single_agent'
  | 'supervisor'
  | 'sequential_team'
  | 'parallel_team'
  | 'developer_reviewer';

export interface OrchestratorNode {
  id: string;
  title: string;
  profile_id: string;
  prompt: string;
  depends_on: string[];
  target_files: string[];
  token_budget: number;
  status: 'pending' | 'running' | 'completed' | 'failed' | 'cancelled';
  retries: number;
  tokens_used: number;
  output?: string | null;
  error?: string | null;
  changed_files: string[];
}

export interface BudgetSnapshot {
  total_token_budget: number;
  total_tokens_used: number;
  total_requests: number;
  subagent_tokens_used: Record<string, number>;
  subagent_limits: Record<string, number>;
  rate_limited_count: number;
}

export interface OrchestratorSession {
  session_id: string;
  task: string;
  mode: OrchestrationMode;
  status: string;
  allow_parallel: boolean;
  nodes: OrchestratorNode[];
  conflicts: { path: string; agents: string[]; reason: string }[];
  budget: BudgetSnapshot;
  final_summary: string;
  created_at: number;
  updated_at: number;
}

export interface OrchestratorLogEntry {
  id: number;
  session_id: string;
  node_id?: string | null;
  level: string;
  message: string;
  created_at: number;
}

export interface SubagentProfileView {
  id: string;
  name: string;
  role: string;
  mode: string;
  max_steps: number;
  token_budget: number;
  permission_profile: string;
}

export interface WorkflowPresetView {
  id: string;
  name: string;
  description: string;
  mode: string;
  max_tokens: number;
  steps: { id: string; title: string; depends_on: string[] }[];
}

export interface WorkflowRunView {
  instance_id: string;
  workflow_id: string;
  task: string;
  status: string;
  tokens_used: number;
  max_tokens: number;
  checkpoints: Record<string, { step_id: string; status: string; attempts: number; tokens_used: number; error?: string | null }>;
}

export interface PluginRecordView {
  manifest: { id: string; name: string; version: string; description: string; tools: { name: string; description: string }[] };
  state: string;
  operator_approved: boolean;
  crash_count: number;
  last_error?: string | null;
}

export interface HookRuleView {
  id: string;
  name: string;
  event: string;
  priority: number;
  requires_approval: boolean;
  enabled: boolean;
}

const modeLabels: Record<OrchestrationMode, string> = {
  single_agent: 'Одиночный агент',
  supervisor: 'Супервизор',
  sequential_team: 'Последовательная команда',
  parallel_team: 'Параллельная команда',
  developer_reviewer: 'Developer + Reviewer',
};

let activeTab: 'agents' | 'graph' | 'logs' | 'results' | 'catalog' | 'plugins' = 'agents';
let sessions: OrchestratorSession[] = [];
let selectedSessionId: string | null = null;
let logs: OrchestratorLogEntry[] = [];
let profiles: SubagentProfileView[] = [];
let workflows: WorkflowPresetView[] = [];
let workflowRuns: WorkflowRunView[] = [];
let plugins: PluginRecordView[] = [];
let hooks: HookRuleView[] = [];
let running = false;

function box<T extends keyof HTMLElementTagNameMap>(
  tag: T,
  className: string,
  children: (HTMLElement | string)[]
): HTMLElementTagNameMap[T] {
  const node = make(tag, className);
  for (const ch of children) {
    node.append(ch);
  }
  return node;
}

function currentSession(): OrchestratorSession | undefined {
  return sessions.find((s) => s.session_id === selectedSessionId) ?? sessions[0];
}

function setNotice(text: string, isError = false) {
  const el = byId('orch-notice');
  el.textContent = text;
  el.hidden = !text;
  el.classList.toggle('error', isError);
}

async function refreshData() {
  if (!isTauri()) {
    render();
    return;
  }
  try {
    sessions = await invoke<OrchestratorSession[]>('orch_list_sessions');
    if (!selectedSessionId && sessions.length > 0) {
      selectedSessionId = sessions[0].session_id;
    }
    const cur = currentSession();
    if (cur) {
      logs = await invoke<OrchestratorLogEntry[]>('orch_list_logs', {
        sessionId: cur.session_id,
        limit: 100,
      });
    } else {
      logs = [];
    }
    if (profiles.length === 0) {
      profiles = await invoke<SubagentProfileView[]>('orch_list_profiles');
    }
    if (workflows.length === 0) {
      workflows = await invoke<WorkflowPresetView[]>('orch_list_workflows');
    }
    workflowRuns = await invoke<WorkflowRunView[]>('wf_list_runs');
    plugins = await invoke<PluginRecordView[]>('ext_plugins_list');
    hooks = await invoke<HookRuleView[]>('ext_hooks_list');
  } catch (err) {
    setNotice(err instanceof Error ? err.message : String(err), true);
  }
  render();
}

function renderSessionPicker() {
  const select = byId<HTMLSelectElement>('orch-session-select');
  select.replaceChildren();
  if (sessions.length === 0) {
    const opt = make('option', '', 'Нет сессий');
    opt.value = '';
    select.append(opt);
    return;
  }
  for (const s of sessions) {
    const label = `[${modeLabels[s.mode] ?? s.mode}] ${s.task.slice(0, 42)} (${s.status})`;
    const opt = make('option', '', label);
    opt.value = s.session_id;
    if (s.session_id === selectedSessionId) opt.selected = true;
    select.append(opt);
  }
}

function renderSummary(cur?: OrchestratorSession) {
  const summary = byId('orch-summary');
  if (!cur) {
    summary.textContent = 'Выберите режим и запустите задачу в оркестраторе.';
    return;
  }
  const done = cur.nodes.filter((n) => n.status === 'completed').length;
  const total = cur.nodes.length;
  summary.textContent = `Статус: ${cur.status} · Прогресс: ${done}/${total} · Расход бюджета (данные и оценки): ${cur.budget.total_tokens_used}/${cur.budget.total_token_budget} · Запросов: ${cur.budget.total_requests}`;
}

function renderBody(cur?: OrchestratorSession) {
  const body = byId('orch-body');
  body.replaceChildren();

  if (activeTab === 'plugins') {
    const pHead = make('h4', '', `Плагины Runtime (${plugins.length})`);
    const pList = make('div', 'orch-list');
    if (plugins.length === 0) {
      pList.append(make('p', 'secondary', 'Нет установленных плагинов Runtime.'));
    } else {
      for (const p of plugins) {
        const card = box('div', 'orch-card', [
          box('div', 'orch-card-head', [
            make('strong', '', `${p.manifest.name} v${p.manifest.version}`),
            make('span', 'orch-badge', `${p.state} · ${p.operator_approved ? 'одобрен' : 'ожидает одобрения'}`),
          ]),
          make('p', 'secondary', `${p.manifest.description} (инструментов: ${p.manifest.tools.length})`),
        ]);
        const acts = make('div', 'orch-meta');
        if (!p.operator_approved) {
          const approveBtn = make('button', 'button subtle', 'Одобрить');
          approveBtn.type = 'button';
          approveBtn.addEventListener('click', () => {
            void invoke('ext_plugin_approve', { pluginId: p.manifest.id, approved: true }).then(() => refreshData());
          });
          acts.append(approveBtn);
        }
        const toggleBtn = make('button', 'button subtle', p.state === 'disabled' ? 'Включить' : 'Отключить');
        toggleBtn.type = 'button';
        toggleBtn.addEventListener('click', () => {
          const cmd = p.state === 'disabled' ? 'ext_plugin_enable' : 'ext_plugin_disable';
          void invoke(cmd, { pluginId: p.manifest.id }).then(() => refreshData());
        });
        acts.append(toggleBtn);
        card.append(acts);
        pList.append(card);
      }
    }

    const hHead = make('h4', '', `Правила Hooks (${hooks.length})`);
    const hList = make('div', 'orch-list');
    if (hooks.length === 0) {
      hList.append(make('p', 'secondary', 'Правила Hooks не настроены.'));
    } else {
      for (const h of hooks) {
        hList.append(
          box('div', 'orch-card', [
            box('div', 'orch-card-head', [
              make('strong', '', `${h.name} (${h.event})`),
              make('span', 'orch-badge', `prio ${h.priority} · ${h.enabled ? 'вкл' : 'выкл'}`),
            ]),
          ])
        );
      }
    }
    body.append(pHead, pList, hHead, hList);
    return;
  }

  if (activeTab === 'catalog') {
    const wfHead = make('h4', '', `Готовые Workflows (${workflows.length})`);
    const wfList = make('div', 'orch-list');
    for (const wf of workflows) {
      const runBtn = make('button', 'button subtle', 'Запустить Workflow');
      runBtn.type = 'button';
      runBtn.disabled = running;
      runBtn.addEventListener('click', async () => {
        const taskText = byId<HTMLTextAreaElement>('orch-task').value.trim();
        if (!taskText) {
          setNotice('Введите описание задачи в поле выше для запуска Workflow', true);
          return;
        }
        if (!isTauri()) return;
        running = true;
        setNotice(`Запуск Workflow «${wf.name}»...`);
        render();
        try {
          await invoke('wf_start_run', { workflowId: wf.id, task: taskText });
          setNotice('');
        } catch (err) {
          setNotice(err instanceof Error ? err.message : String(err), true);
        } finally {
          running = false;
          await refreshData();
        }
      });
      wfList.append(
        box('div', 'orch-card', [
          box('div', 'orch-card-head', [
            make('strong', '', wf.name),
            make('span', 'orch-badge', `${wf.steps.length} шагов · ${wf.max_tokens} tok`),
          ]),
          make('p', 'secondary', wf.description),
          box('div', 'orch-meta', [runBtn]),
        ])
      );
    }

    if (workflowRuns.length > 0) {
      const runsHead = make('h4', '', `Запуски Workflows (${workflowRuns.length})`);
      const runsList = make('div', 'orch-list');
      for (const wr of workflowRuns) {
        const acts = make('div', 'orch-meta');
        if (wr.status === 'waiting_approval') {
          const pendingStep = Object.values(wr.checkpoints).find((c) => c.status === 'pending');
          if (pendingStep) {
            const approveBtn = make('button', 'button subtle', `Подтвердить ${pendingStep.step_id}`);
            approveBtn.type = 'button';
            approveBtn.addEventListener('click', async () => {
              await invoke('wf_approve_step', { instanceId: wr.instance_id, stepId: pendingStep.step_id });
              await invoke('wf_resume_run', { instanceId: wr.instance_id });
              await refreshData();
            });
            acts.append(approveBtn);
          }
        } else if (['paused', 'interrupted', 'cancelled', 'failed'].includes(wr.status)) {
          const resumeBtn = make('button', 'button subtle', 'Продолжить');
          resumeBtn.type = 'button';
          resumeBtn.addEventListener('click', () => {
            void invoke('wf_resume_run', { instanceId: wr.instance_id }).then(() => refreshData());
          });
          acts.append(resumeBtn);
        }
        runsList.append(
          box('div', 'orch-card', [
            box('div', 'orch-card-head', [
              make('strong', '', `${wr.workflow_id}: ${wr.task.slice(0, 40)}`),
              make('span', 'orch-badge', `${wr.status} · расход ${wr.tokens_used}/${wr.max_tokens}`),
            ]),
            acts,
          ])
        );
      }
      body.append(runsHead, runsList);
    }

    const profHead = make('h4', '', `Профили субагентов (${profiles.length})`);
    const profList = make('div', 'orch-list');
    for (const p of profiles) {
      profList.append(
        box('div', 'orch-card', [
          box('div', 'orch-card-head', [
            make('strong', '', `${p.name} (${p.role})`),
            make('span', 'orch-badge', `${p.permission_profile} · ${p.token_budget} tok`),
          ]),
        ])
      );
    }
    body.append(wfHead, wfList, profHead, profList);
    return;
  }

  if (!cur) {
    body.append(make('p', 'secondary', 'Сессии оркестратора ещё не запускались.'));
    return;
  }

  if (activeTab === 'agents') {
    const list = make('div', 'orch-list');
    for (const node of cur.nodes) {
      const children: HTMLElement[] = [
        box('div', 'orch-card-head', [
          make('strong', '', node.title),
          make('span', 'orch-badge', `${node.profile_id} · ${node.status}`),
        ]),
        box('div', 'orch-meta', [
          make('span', '', `Расход: ${node.tokens_used}/${node.token_budget}`),
          make('span', '', `Повторы: ${node.retries}`),
          make('span', '', node.depends_on.length ? `Зависит от: ${node.depends_on.join(', ')}` : 'Корневой узел'),
        ]),
      ];
      if (node.error) children.push(make('p', 'error', node.error));
      list.append(box('div', `orch-card orch-status-${node.status}`, children));
    }
    body.append(list);
  } else if (activeTab === 'graph') {
    const graph = make('div', 'orch-graph');
    for (const node of cur.nodes) {
      const deps = node.depends_on.length ? `← ${node.depends_on.join(', ')}` : 'старт';
      graph.append(
        box('div', `orch-dag-node orch-status-${node.status}`, [
          make('div', 'orch-dag-id', `${node.id} (${node.status})`),
          make('div', 'orch-dag-role', node.profile_id),
          make('div', 'orch-dag-deps secondary', deps),
        ])
      );
    }
    body.append(graph);
  } else if (activeTab === 'logs') {
    if (logs.length === 0) {
      body.append(make('p', 'secondary', 'Журнал пуст.'));
      return;
    }
    const list = make('div', 'orch-logs');
    for (const entry of logs) {
      list.append(
        box('div', 'orch-log-row', [
          make('span', 'orch-badge', entry.level),
          make('span', '', entry.node_id ? `[${entry.node_id}] ` : ''),
          make('span', '', entry.message),
        ])
      );
    }
    body.append(list);
  } else if (activeTab === 'results') {
    if (cur.conflicts.length > 0) {
      body.append(
        make(
          'div',
          'notice error',
          `Обнаружены конфликты: ${cur.conflicts.map((c) => `${c.path} (${c.agents.join(', ')})`).join('; ')}`
        )
      );
    }
    body.append(make('pre', 'orch-result-pre', cur.final_summary || 'Итоговый результат ещё не сформирован.'));
  }
}

function render() {
  renderSessionPicker();
  const cur = currentSession();
  renderSummary(cur);
  renderBody(cur);
  byId<HTMLButtonElement>('orch-start').disabled = running;
  byId<HTMLButtonElement>('orch-pause').disabled = !cur || cur.status !== 'running';
  byId<HTMLButtonElement>('orch-cancel').disabled = !running;
  byId<HTMLButtonElement>('orch-rerun').disabled = running || !cur;
}

export function openOrchestrator(task?: string) {
  const dialog = byId<HTMLDialogElement>('orchestrator-dialog');
  if (task !== undefined) byId<HTMLTextAreaElement>('orch-task').value = task;
  setNotice('');
  if (!dialog.open) dialog.showModal();
  void refreshData();
}

export function initOrchestratorUi() {
  const btn = document.getElementById('orchestrator-btn');
  const dialog = document.getElementById('orchestrator-dialog') as HTMLDialogElement | null;
  if (!btn || !dialog) return;

  btn.addEventListener('click', () => openOrchestrator());

  byId('orch-close').addEventListener('click', () => dialog.close());

  document.querySelectorAll<HTMLButtonElement>('[data-orch-tab]').forEach((tabBtn) => {
    tabBtn.addEventListener('click', () => {
      activeTab = tabBtn.dataset.orchTab as typeof activeTab;
      document.querySelectorAll<HTMLButtonElement>('[data-orch-tab]').forEach((b) => {
        b.setAttribute('aria-pressed', String(b === tabBtn));
      });
      render();
    });
  });

  byId<HTMLSelectElement>('orch-session-select').addEventListener('change', (e) => {
    selectedSessionId = (e.target as HTMLSelectElement).value || null;
    void refreshData();
  });

  const runTask = async (taskText: string) => {
    if (!taskText.trim()) {
      setNotice('Введите описание задачи для оркестратора', true);
      return;
    }
    if (!isTauri()) {
      setNotice('Оркестратор доступен в настольном приложении Giga Harness', false);
      return;
    }
    running = true;
    setNotice('Запуск оркестратора...');
    render();
    try {
      const mode = byId<HTMLSelectElement>('orch-mode').value as OrchestrationMode;
      const allowParallel = byId<HTMLInputElement>('orch-parallel').checked;
      const budgetVal = Number.parseInt(byId<HTMLInputElement>('orch-budget').value, 10) || 120000;
      const created = await invoke<OrchestratorSession>('orch_start_session', {
        task: taskText.trim(),
        mode,
        allowParallel,
        totalTokenBudget: budgetVal,
      });
      selectedSessionId = created.session_id;
      setNotice('');
    } catch (err) {
      setNotice(err instanceof Error ? err.message : String(err), true);
    } finally {
      running = false;
      await refreshData();
    }
  };

  byId('orch-start').addEventListener('click', () => {
    const task = byId<HTMLTextAreaElement>('orch-task').value;
    void runTask(task);
  });

  byId('orch-rerun').addEventListener('click', () => {
    const cur = currentSession();
    if (cur) {
      byId<HTMLTextAreaElement>('orch-task').value = cur.task;
      void runTask(cur.task);
    }
  });

  byId('orch-pause').addEventListener('click', () => {
    const cur = currentSession();
    if (cur && isTauri()) {
      void invoke('orch_pause_session', { sessionId: cur.session_id }).then(() => refreshData());
    }
  });

  byId('orch-cancel').addEventListener('click', () => {
    if (isTauri()) {
      void invoke('orch_cancel_session').then(() => refreshData());
    }
  });
}
