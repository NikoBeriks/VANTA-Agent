import { invoke } from '@tauri-apps/api/core';
import { byId, make } from './dom';

type StudioKeyProfile = {
  id: string;
  name: string;
  is_primary: boolean;
  checked_at: number | null;
  requests: number;
  failed_requests: number;
  tokens: number;
  usage_reports: number;
  cooldown_until: number | null;
};

const list = byId('studio-key-list');
const form = byId<HTMLFormElement>('studio-key-form');
const nameField = byId<HTMLInputElement>('studio-key-name');
const secretField = byId<HTMLInputElement>('studio-key-secret');
const notice = byId('studio-key-message');
const picker = byId<HTMLSelectElement>('run-key');
const number = new Intl.NumberFormat('ru-RU');
const date = new Intl.DateTimeFormat('ru-RU', { dateStyle: 'short', timeStyle: 'short' });
let profiles: StudioKeyProfile[] = [];
let busy = false;
let refreshId = 0;
let editing: string | undefined;
let refreshConnection: (() => Promise<void>) | undefined;

function message(text: string, error = false) {
  notice.textContent = text;
  notice.hidden = !text;
  notice.classList.toggle('error', error);
}

function action(label: string, onClick: () => void) {
  const control = make('button', 'button subtle', label);
  control.type = 'button';
  control.addEventListener('click', onClick);
  return control;
}

function renderPicker() {
  const previous = picker.value;
  const automatic = new Option('Автовыбор профиля', '');
  picker.replaceChildren(automatic, ...profiles.map((profile) => new Option(profile.name, profile.id)));
  if (profiles.some((profile) => profile.id === previous)) picker.value = previous;
}

function renderProfiles(focusId?: string) {
  form.querySelectorAll('input, button').forEach((input) => (input as HTMLInputElement | HTMLButtonElement).disabled = busy);
  list.replaceChildren();
  if (!profiles.length) list.append(make('p', 'panel-message', 'Сохранённых профилей пока нет'));
  for (const profile of profiles) {
    const row = make('section', 'studio-key-row');
    const heading = make('div', 'studio-key-heading');
    heading.append(make('h4', '', profile.name));
    if (profile.is_primary) heading.append(make('span', 'key-primary', 'Основной'));
    const state = profile.cooldown_until && profile.cooldown_until * 1000 > Date.now()
      ? 'Пауза до ' + date.format(profile.cooldown_until * 1000)
      : profile.checked_at ? 'Проверен ' + date.format(profile.checked_at * 1000) : 'Ожидает проверки';
    const stats = 'Запросы ' + number.format(profile.requests) + ' · Ошибки ' + number.format(profile.failed_requests)
      + ' · Токены ' + (profile.usage_reports ? number.format(profile.tokens) : '—');
    row.append(heading, make('p', 'secondary', state), make('p', 'key-stats', stats));
    if (editing === profile.id) {
      const editor = make('form', 'key-editor');
      const rename = make('input');
      rename.value = profile.name;
      rename.required = true;
      rename.maxLength = nameField.maxLength;
      rename.setAttribute('aria-label', 'Новое название профиля');
      const save = make('button', 'button', 'Сохранить');
      save.type = 'submit';
      rename.disabled = save.disabled = busy;
      editor.append(rename, save, action('Отмена', () => { editing = undefined; renderProfiles(profile.id); }));
      editor.addEventListener('submit', (event) => {
        event.preventDefault();
        const name = rename.value.trim();
        if (!name) return;
        if ([...name].length > 64) { message('Название должно содержать до 64 символов', true); return; }
        void mutate('studio_key_rename', { id: profile.id, name }, 'Название сохранено', profile.id);
      });
      row.append(editor);
      list.append(row);
      if (!busy && focusId === profile.id) { rename.focus(); rename.select(); }
      continue;
    }
    const controls = make('div', 'form-actions');
    const check = action('Проверить', () => void mutate('studio_key_check', { id: profile.id }, 'Ключ AI Studio проверен', profile.id));
    controls.append(check);
    if (!profile.is_primary) controls.append(action('Сделать основным', () => void mutate('studio_key_primary', { id: profile.id }, 'Основной профиль назначен', profile.id)));
    controls.append(action('Переименовать', () => { editing = profile.id; renderProfiles(profile.id); }));
    controls.append(action('Удалить', () => {
      if (window.confirm('Удалить ключ профиля «' + profile.name + '»?')) {
        void mutate('studio_key_remove', { id: profile.id }, 'Профиль удалён');
      }
    }));
    controls.querySelectorAll('button').forEach((button) => button.disabled = busy);
    row.append(controls);
    list.append(row);
    if (!busy && focusId === profile.id) check.focus();
  }
}

async function mutate(command: string, params: Record<string, string>, success: string, focusId?: string) {
  if (busy) return;
  busy = true;
  ++refreshId;
  renderProfiles();
  message('Выполняется…');
  try {
    profiles = await invoke<StudioKeyProfile[]>(command, params);
    editing = undefined;
    renderPicker();
    if (command === 'studio_key_add') nameField.value = '';
    if (command !== 'studio_key_rename') await refreshConnection?.();
    message(success);
  } catch (error) {
    const text = error instanceof Error ? error.message : String(error);
    message(params.key ? text.split(params.key).join('••••') : text, true);
  } finally {
    busy = false;
    renderProfiles(focusId);
  }
}

export async function refreshStudioKeys(announce = false) {
  if (busy) return;
  const request = ++refreshId;
  try {
    const next = await invoke<StudioKeyProfile[]>('studio_keys');
    if (request !== refreshId) return;
    profiles = next;
    renderPicker();
    renderProfiles();
  } catch (error) {
    if (announce && request === refreshId) message(error instanceof Error ? error.message : String(error), true);
  }
}

export function updateKeyPicker(available: boolean, running: boolean) {
  byId('run-key-wrap').hidden = !available;
  picker.disabled = !available || running;
}

export function chosenStudioKey() {
  return picker.disabled || !picker.value ? undefined : picker.value;
}

export function clearStudioKeyForm() {
  secretField.value = '';
  editing = undefined;
  if (!busy) message('');
}

export function initStudioKeys(onConnectionChanged: () => Promise<void>) {
  refreshConnection = onConnectionChanged;
  form.addEventListener('submit', (event) => {
    event.preventDefault();
    const name = nameField.value.trim();
    const key = secretField.value.trim();
    if (!name || !key) return;
    if ([...name].length > 64) { message('Название должно содержать до 64 символов', true); return; }
    secretField.value = '';
    void mutate('studio_key_add', { name, key }, 'Профиль добавлен');
  });
}
