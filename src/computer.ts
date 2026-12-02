import { invoke } from '@tauri-apps/api/core';
import { byId, icon, make } from './dom';

type WindowInfo = { handle: string; pid: number; title: string };
type Control = { id: string; name: string; kind: string; automation_id: string; depth: number; enabled: boolean; can_invoke: boolean; can_set_value: boolean };
type Inspection = { elements: Control[]; truncated: boolean };
type Monitor = { id: string; primary: boolean; x: number; y: number; width: number; height: number };

const dialog = byId<HTMLDialogElement>('computer-dialog');
const list = byId('computer-windows');
const tree = byId('computer-tree');
const notice = byId('computer-message');
const title = byId('computer-selection');
const scan = byId<HTMLButtonElement>('computer-scan');
const refresh = byId<HTMLButtonElement>('computer-refresh');
const handoff = byId<HTMLButtonElement>('computer-handoff');
const focus = byId<HTMLButtonElement>('computer-focus');
const screen = byId<HTMLDetailsElement>('computer-screen');
const monitorSelect = byId<HTMLSelectElement>('computer-monitor');
const screenshot = byId<HTMLImageElement>('computer-image');
const pointForm = byId<HTMLFormElement>('computer-point');
const pointX = byId<HTMLInputElement>('computer-x');
const pointY = byId<HTMLInputElement>('computer-y');
const inputButtons = [...dialog.querySelectorAll<HTMLButtonElement>(
  '#computer-point button, #computer-text-form button, #computer-key-form button',
)];
let monitors: Monitor[] = [];
let previewUrl: string | undefined;
let selected: WindowInfo | undefined;
let handedOff: WindowInfo | undefined;
let delegate: ((title: string) => void) | undefined;
let busy = false;

function updateControls() {
  refresh.disabled = busy;
  for (const control of [scan, handoff, focus, ...inputButtons]) {
    control.disabled = busy || !selected || (pointForm.contains(control) && !monitors.length);
  }
}

function clearPreview() {
  if (previewUrl) URL.revokeObjectURL(previewUrl);
  previewUrl = undefined;
  screenshot.hidden = true;
  screenshot.removeAttribute('src');
}

function currentMonitor() {
  return monitors.find(({ id }) => id === monitorSelect.value);
}

function monitorChanged() {
  clearPreview();
  const monitor = currentMonitor();
  pointX.max = monitor ? String(monitor.width - 1) : '';
  pointY.max = monitor ? String(monitor.height - 1) : '';
  pointX.value = pointY.value = '';
}

async function loadMonitors() {
  const previous = monitorSelect.value;
  monitors = await invoke<Monitor[]>('computer_monitors');
  monitorSelect.replaceChildren(...monitors.map((monitor) => {
    const option = make('option', '', `${monitor.primary ? 'Основной' : monitor.id} · ${monitor.width} × ${monitor.height}`);
    option.value = monitor.id;
    return option;
  }));
  if (monitors.some(({ id }) => id === previous)) monitorSelect.value = previous;
  monitorChanged();
}

function message(text: string, error = false) {
  notice.textContent = text;
  notice.classList.toggle('error', error);
}

function button(label: string, name: string) {
  const item = make('button', 'button', label);
  item.type = 'button';
  item.prepend(icon(name));
  return item;
}

async function perform(operation: () => Promise<void>) {
  if (busy) return;
  busy = true;
  updateControls();
  try {
    await operation();
  } catch (error) {
    message(error instanceof Error ? error.message : String(error), true);
  } finally {
    busy = false;
    updateControls();
  }
}

function renderTree(inspection: Inspection) {
  tree.replaceChildren();
  if (!inspection.elements.length) tree.append(make('p', 'panel-message', 'Доступные элементы не найдены'));
  for (const control of inspection.elements) {
    const row = make('div', 'computer-control');
    row.style.setProperty('--control-depth', String(Math.min(control.depth, 6)));
    const copy = make('div', 'computer-control-name');
    copy.append(make('strong', '', control.name || control.kind || 'Элемент'));
    copy.append(make('small', '', [control.kind, control.automation_id].filter(Boolean).join(' · ')));
    row.append(copy);
    if (control.enabled && control.can_invoke) {
      const click = button('Нажать', 'play');
      click.addEventListener('click', () => void perform(async () => {
        await invoke('computer_invoke', { id: control.id });
        message('Нажатие передано в «' + selected?.title + '»');
      }));
      row.append(click);
    }
    if (control.enabled && control.can_set_value) {
      const form = make('form', 'computer-value');
      const value = make('input');
      value.type = 'text';
      value.placeholder = 'Новый текст';
      value.maxLength = 4000;
      value.setAttribute('aria-label', 'Текст для элемента ' + (control.name || control.kind));
      const submit = button('Ввести', 'check');
      submit.type = 'submit';
      form.append(value, submit);
      form.addEventListener('submit', (event) => {
        event.preventDefault();
        void perform(async () => {
          await invoke('computer_set_value', { id: control.id, value: value.value });
          value.value = '';
          message('Текст передан в «' + selected?.title + '»');
        });
      });
      row.append(form);
    }
    tree.append(row);
  }
  if (inspection.truncated) tree.append(make('p', 'panel-message', 'Показана часть дерева элементов'));
}

function inspect() {
  void perform(async () => {
    const contents = await invoke<Inspection>('computer_inspect');
    renderTree(contents);
    message('Элементы получены');
  });
}

function reloadWindows() {
  void perform(async () => {
    message('Получаю список окон…');
    const windows = await invoke<WindowInfo[]>('computer_windows');
    list.replaceChildren();
    for (const entry of windows) {
      const option = button(entry.title || 'Окно без названия', 'command');
      option.title = entry.title;
      option.addEventListener('click', () => void perform(async () => {
        await invoke('computer_select', { handle: entry.handle, pid: entry.pid });
        selected = entry;
        title.textContent = entry.title || 'Окно без названия';
        [...list.children].forEach((item) => item.setAttribute('aria-pressed', String(item === option)));
        const contents = await invoke<Inspection>('computer_inspect');
        renderTree(contents);
        message('Элементы получены');
      }));
      list.append(option);
    }
    message(windows.length ? 'Выберите окно для просмотра и действий' : 'Подходящие окна не найдены');
  });
}

export function openComputer() {
  if (dialog.open) return;
  updateControls();
  dialog.showModal();
}

export function computerTarget() {
  return handedOff?.title || (handedOff ? 'Окно без названия' : '');
}

export async function clearComputerTarget() {
  handedOff = undefined;
  selected = undefined;
  title.textContent = 'Окно не выбрано';
  list.replaceChildren();
  tree.replaceChildren();
  updateControls();
  message('');
  await invoke('computer_clear').catch(() => undefined);
}

export function initComputer(onDelegate: (title: string) => void) {
  delegate = onDelegate;
  byId('computer-close').addEventListener('click', () => dialog.close());
  refresh.addEventListener('click', reloadWindows);
  scan.addEventListener('click', inspect);
  focus.addEventListener('click', () => void perform(async () => {
    await invoke('computer_input', { input: { type: 'focus' } });
    message('Окно активировано');
  }));
  byId<HTMLFormElement>('computer-launch').addEventListener('submit', (event) => {
    event.preventDefault();
    const app = byId<HTMLSelectElement>('computer-app');
    void perform(async () => {
      await invoke('computer_launch', { app: app.value });
      message('Windows приняла запрос на запуск. Обновите список окон.');
    });
  });
  screen.addEventListener('toggle', () => {
    if (screen.open && !monitors.length) void perform(loadMonitors);
  });
  byId('computer-displays').addEventListener('click', () => void perform(loadMonitors));
  monitorSelect.addEventListener('change', monitorChanged);
  byId('computer-capture').addEventListener('click', () => void perform(async () => {
    const monitor = currentMonitor();
    if (!monitor) throw new Error('Выберите монитор');
    const bytes = await invoke<ArrayBuffer>('computer_capture', { monitor });
    if (!dialog.open || currentMonitor() !== monitor) return;
    clearPreview();
    previewUrl = URL.createObjectURL(new Blob([bytes], { type: 'image/bmp' }));
    screenshot.src = previewUrl;
    screenshot.hidden = false;
    message('Снимок доступен в этом окне до закрытия');
  }));
  screenshot.addEventListener('click', (event) => {
    const monitor = currentMonitor();
    if (!monitor) return;
    const bounds = screenshot.getBoundingClientRect();
    pointX.value = String(Math.min(monitor.width - 1, Math.max(0,
      Math.floor((event.clientX - bounds.left) * monitor.width / bounds.width))));
    pointY.value = String(Math.min(monitor.height - 1, Math.max(0,
      Math.floor((event.clientY - bounds.top) * monitor.height / bounds.height))));
  });
  pointForm.addEventListener('submit', (event) => {
    event.preventDefault();
    const monitor = currentMonitor();
    if (!monitor || !selected) return;
    const click = event.submitter?.getAttribute('name') === 'click';
    const x = pointX.valueAsNumber;
    const y = pointY.valueAsNumber;
    if (click && !window.confirm(`Нажать в окне «${selected.title}» на координатах монитора ${x}, ${y}?`)) return;
    void perform(async () => {
      await invoke('computer_point', { monitor, x, y, click });
      message(click ? 'Нажатие передано' : 'Указатель перемещён');
    });
  });
  byId<HTMLFormElement>('computer-text-form').addEventListener('submit', (event) => {
    event.preventDefault();
    const text = byId<HTMLInputElement>('computer-text');
    void perform(async () => {
      await invoke('computer_input', { input: { type: 'text', text: text.value } });
      text.value = '';
      message('Текст передан активному полю');
    });
  });
  byId<HTMLFormElement>('computer-key-form').addEventListener('submit', (event) => {
    event.preventDefault();
    const key = byId<HTMLSelectElement>('computer-key').value;
    void perform(async () => {
      await invoke('computer_input', { input: { type: 'key', key } });
      message('Клавиша передана');
    });
  });
  handoff.addEventListener('click', () => {
    if (!selected) return;
    handedOff = selected;
    dialog.close('handoff');
    delegate?.(computerTarget());
  });
  dialog.addEventListener('close', () => {
    clearPreview();
    byId<HTMLInputElement>('computer-text').value = '';
    if (dialog.returnValue === 'handoff') {
      dialog.returnValue = '';
      return;
    }
    if (handedOff && (selected?.handle !== handedOff.handle || selected.pid !== handedOff.pid)) {
      handedOff = undefined;
      delegate?.('');
    }
    if (!handedOff) void clearComputerTarget();
  });
}
