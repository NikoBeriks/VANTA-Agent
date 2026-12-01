import { invoke } from '@tauri-apps/api/core';
import { byId, icon, make } from './dom';

type WindowInfo = { handle: string; pid: number; title: string };
type Control = { id: string; name: string; kind: string; automation_id: string; depth: number; enabled: boolean; can_invoke: boolean; can_set_value: boolean };
type Inspection = { elements: Control[]; truncated: boolean };

const dialog = byId<HTMLDialogElement>('computer-dialog');
const list = byId('computer-windows');
const tree = byId('computer-tree');
const notice = byId('computer-message');
const title = byId('computer-selection');
const scan = byId<HTMLButtonElement>('computer-scan');
const refresh = byId<HTMLButtonElement>('computer-refresh');
const handoff = byId<HTMLButtonElement>('computer-handoff');
let selected: WindowInfo | undefined;
let handedOff: WindowInfo | undefined;
let delegate: ((title: string) => void) | undefined;
let busy = false;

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
  refresh.disabled = true;
  scan.disabled = true;
  handoff.disabled = true;
  try {
    await operation();
  } catch (error) {
    message(error instanceof Error ? error.message : String(error), true);
  } finally {
    busy = false;
    refresh.disabled = false;
    scan.disabled = !selected;
    handoff.disabled = !selected;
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
  scan.disabled = !selected;
  handoff.disabled = !selected;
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
  scan.disabled = true;
  handoff.disabled = true;
  message('');
  await invoke('computer_clear').catch(() => undefined);
}

export function initComputer(onDelegate: (title: string) => void) {
  delegate = onDelegate;
  byId('computer-close').addEventListener('click', () => dialog.close());
  refresh.addEventListener('click', reloadWindows);
  scan.addEventListener('click', inspect);
  handoff.addEventListener('click', () => {
    if (!selected) return;
    handedOff = selected;
    dialog.close('handoff');
    delegate?.(computerTarget());
  });
  dialog.addEventListener('close', () => {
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
