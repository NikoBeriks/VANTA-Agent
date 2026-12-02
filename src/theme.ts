import { byId, make, readLocal, writeLocal } from './dom';
import { updateSnowfall } from './frost';

const presets = {
  obsidian: { name: 'Obsidian', accent: '#a4ebc9', bg: '#141918', panel: '#191f1e', text: '#e8edea', secondary: '#a5b3ad' },
  emerald: { name: 'Emerald', accent: '#83e7a5', bg: '#101b15', panel: '#17261d', text: '#e5f3e7', secondary: '#a5bdad' },
  violet: { name: 'Violet', accent: '#c4a8f4', bg: '#191722', panel: '#221e2f', text: '#f0eaf7', secondary: '#b8abc8' },
  crimson: { name: 'Crimson', accent: '#f4a8ae', bg: '#211719', panel: '#2b1d21', text: '#f7eaec', secondary: '#c8a9ae' },
  midnight: { name: 'Midnight', accent: '#a5c8ff', bg: '#121a27', panel: '#172235', text: '#e5eef9', secondary: '#abbdd5' },
  frost: { name: 'Frost Edition', accent: '#8cd3ff', bg: '#0c1320', panel: '#121c2e', text: '#eaf2fb', secondary: '#9fb4cc' },
};
const colorLabels = { text: 'Текст', secondary: 'Вторичный текст', accent: 'Акцент', bg: 'Фон', panel: 'Панели' };
type Colors = Record<keyof typeof colorLabels, string>;

function defaults(preset: keyof typeof presets = 'obsidian') {
  const { accent, bg, panel, text, secondary } = presets[preset];
  const isFrost = preset === 'frost';
  return {
    preset, accent, bg, panel, text, secondary,
    opacity: isFrost ? 86 : 100,
    glow: isFrost ? 8 : 0,
    size: 14, font: 'system', density: 'regular', motion: 100,
    fit: 'cover', position: 'center', scale: 100, blur: 0, darken: 25, saturation: 100, visibility: 100,
    snowIntensity: isFrost ? 45 : 0,
    festiveEffects: isFrost,
  };
}

type Theme = ReturnType<typeof defaults>;
const numeric = { opacity: [45, 100], glow: [0, 30], size: [12, 20], motion: [0, 160], scale: [100, 180], blur: [0, 20], darken: [0, 90], saturation: [0, 160], visibility: [0, 100], snowIntensity: [0, 100] } as const;
const choices = { font: ['system', 'humanist', 'mono'], density: ['regular', 'compact'], fit: ['cover', 'contain'], position: ['center', 'top', 'bottom', 'left', 'right'] };
const reducedMotion = window.matchMedia('(prefers-reduced-motion: reduce)');
let windowMinimized = false;
let theme = sanitize(readLocal('theme', null));
let wallpaperUrl = '';

function normalizeColor(value: unknown): string | undefined {
  if (typeof value !== 'string') return;
  if (/^#[0-9a-f]{6}$/i.test(value)) return value.toLowerCase();
  const match = /^rgb\(\s*(\d{1,3})\s*,\s*(\d{1,3})\s*,\s*(\d{1,3})\s*\)$/i.exec(value);
  if (match) {
    const channels = match.slice(1).map(Number);
    if (channels.every((channel) => channel <= 255)) {
      return '#' + channels.map((channel) => channel.toString(16).padStart(2, '0')).join('');
    }
  }
}

function sanitize(input: unknown): Theme {
  if (!input || typeof input !== 'object') return defaults();
  const data = input as Record<string, unknown>;
  const preset = typeof data.preset === 'string' && Object.hasOwn(presets, data.preset) ? data.preset as keyof typeof presets : 'obsidian';
  const next = defaults(preset);
  for (const key of Object.keys(colorLabels) as (keyof Colors)[]) {
    next[key] = normalizeColor(data[key]) ?? presets[next.preset][key];
  }
  for (const key of Object.keys(numeric) as (keyof typeof numeric)[]) {
    const value = data[key];
    if (typeof value === 'number' && Number.isFinite(value)) next[key] = Math.max(numeric[key][0], Math.min(numeric[key][1], value));
  }
  for (const key of Object.keys(choices) as (keyof typeof choices)[]) {
    const value = data[key];
    if (typeof value === 'string' && choices[key].includes(value)) next[key] = value;
  }
  if (typeof data.festiveEffects === 'boolean') next.festiveEffects = data.festiveEffects;
  return next;
}

function luminance(color: string) {
  const match = color.slice(1).match(/.{2}/g) ?? [];
  const linear = match.map((hex) => {
    const channel = Number.parseInt(hex, 16) / 255;
    return channel <= 0.04045 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * linear[0] + 0.7152 * linear[1] + 0.0722 * linear[2];
}

function contrast(first: string, second: string) {
  const a = luminance(first) + 0.05;
  const b = luminance(second) + 0.05;
  return Math.max(a, b) / Math.min(a, b);
}

function showContrast() {
  const warning = byId('contrast-warning');
  const ratios = [contrast(theme.text, theme.bg), contrast(theme.text, theme.panel), contrast(theme.secondary, theme.bg), contrast(theme.secondary, theme.panel)];
  warning.hidden = Math.min(...ratios) >= 4.5;
  warning.textContent = warning.hidden ? '' : 'Контраст текста ниже 4,5:1. Увеличьте разницу между цветом текста и фоном.';
}

function applyMotion() {
  const root = document.documentElement;
  const festive = theme.preset === 'frost' && theme.festiveEffects && theme.motion > 0 && !reducedMotion.matches;
  const hidden = document.hidden || windowMinimized;
  root.dataset.festive = String(festive);
  root.dataset.snowfall = String(festive && theme.snowIntensity > 0 && !hidden);
  root.dataset.windowHidden = String(hidden);
  updateSnowfall(festive && !hidden, theme.snowIntensity);
}

export function setWindowMinimized(minimized: boolean) {
  if (minimized === windowMinimized) return;
  windowMinimized = minimized;
  applyMotion();
}

function apply() {
  const root = document.documentElement;
  for (const key of Object.keys(colorLabels) as (keyof Colors)[]) root.style.setProperty('--' + key, theme[key]);
  root.style.setProperty('--ink', contrast('#111814', theme.accent) >= 4.5 ? '#111814' : '#ffffff');
  const darkPlate = '#121a18';
  const lightPlate = '#f3f6f5';
  const panelContrast = contrast(theme.accent, theme.panel);
  const logoBg = panelContrast >= 3.2
    ? 'color-mix(in srgb, var(--panel), var(--bg) 35%)'
    : contrast(theme.accent, darkPlate) >= contrast(theme.accent, lightPlate)
      ? darkPlate
      : lightPlate;
  root.style.setProperty('--logo-bg', logoBg);
  root.style.setProperty('--logo-glyph', theme.accent);
  root.style.setProperty('--logo-border', 'color-mix(in srgb, var(--border), var(--accent) 26%)');
  root.style.setProperty('--surface-opacity', String(theme.opacity) + '%');
  root.style.setProperty('--accent-glow', String(theme.glow) + 'px');
  root.style.setProperty('--text-size', String(theme.size) + 'px');
  root.style.setProperty('--motion', String(theme.motion * 1.6) + 'ms');
  root.dataset.density = theme.density;
  root.dataset.font = theme.font;
  root.dataset.theme = theme.preset;
  applyMotion();
  const wallpaper = byId('wallpaper');
  wallpaper.style.backgroundImage = wallpaperUrl ? 'url("' + wallpaperUrl + '")' : '';
  wallpaper.style.backgroundSize = theme.fit;
  wallpaper.style.backgroundPosition = theme.position;
  wallpaper.style.transform = 'scale(' + theme.scale / 100 + ')';
  wallpaper.style.transformOrigin = theme.position;
  wallpaper.style.opacity = String(theme.visibility / 100);
  wallpaper.style.filter = wallpaperUrl ? 'blur(' + theme.blur + 'px) brightness(' + (100 - theme.darken) + '%) saturate(' + theme.saturation + '%)' : '';
  showContrast();
}

function syncControls() {
  document.querySelectorAll<HTMLInputElement | HTMLSelectElement>('[data-theme-value]').forEach((control) => {
    const key = control.dataset.themeValue as keyof Theme;
    if (control instanceof HTMLInputElement && control.type === 'checkbox') {
      control.checked = Boolean(theme[key]);
    } else {
      control.value = String(theme[key]);
    }
  });
  document.querySelectorAll<HTMLButtonElement>('[data-preset]').forEach((control) => {
    control.setAttribute('aria-pressed', String(control.dataset.preset === theme.preset));
  });
  document.querySelectorAll<HTMLInputElement>('[data-color]').forEach((control) => {
    control.value = theme[control.dataset.color as keyof Colors];
    control.setCustomValidity('');
  });
}

function update(next: Theme, sync = true) {
  theme = next;
  writeLocal('theme', theme);
  apply();
  if (sync) syncControls();
}

function openWallpaperDb(): Promise<IDBDatabase> {
  return new Promise((resolve, reject) => {
    const request = indexedDB.open('giga-personalization', 1);
    request.onupgradeneeded = () => request.result.createObjectStore('images');
    request.onerror = () => reject(new Error('Хранилище изображений недоступно'));
    request.onsuccess = () => resolve(request.result);
  });
}

async function wallpaperTransaction(file?: File | null) {
  const db = await openWallpaperDb();
  try {
    return await new Promise<Blob | undefined>((resolve, reject) => {
      const mode = file === undefined ? 'readonly' : 'readwrite';
      const transaction = db.transaction('images', mode);
      const store = transaction.objectStore('images');
      const request = file === undefined ? store.get('wallpaper') : file ? store.put(file, 'wallpaper') : store.delete('wallpaper');
      transaction.onerror = () => reject(new Error('Не удалось сохранить фон'));
      transaction.onabort = () => reject(new Error('Изменение фона прервано'));
      transaction.oncomplete = () => {
        const value = file === undefined ? request.result : file;
        resolve(value instanceof Blob ? value : undefined);
      };
    });
  } finally {
    db.close();
  }
}

function displayWallpaper(file?: Blob) {
  if (wallpaperUrl) URL.revokeObjectURL(wallpaperUrl);
  wallpaperUrl = file ? URL.createObjectURL(file) : '';
  apply();
}

async function setWallpaper(file: File | null) {
  const notice = byId('theme-message');
  try {
    if (file) {
      if (!['image/png', 'image/jpeg', 'image/webp'].includes(file.type) || file.size > 18 * 1024 * 1024) {
        throw new Error('Выберите PNG, JPG или WebP размером до 18 МБ');
      }
      const bitmap = await createImageBitmap(file).catch(() => { throw new Error('Не удалось открыть изображение'); });
      const size = bitmap.width * bitmap.height;
      bitmap.close();
      if (size > 32_000_000) throw new Error('Выберите изображение до 32 мегапикселей');
    }
    const image = await wallpaperTransaction(file);
    if (image && theme.opacity === 100) update({ ...theme, opacity: 82 });
    displayWallpaper(image);
    notice.textContent = file ? 'Фон сохранён на устройстве' : 'Фон удалён';
  } catch (error) {
    notice.textContent = error instanceof Error ? error.message : String(error);
  }
}

export function initTheme() {
  const presetsContainer = byId('theme-presets');
  for (const [id, preset] of Object.entries(presets)) {
    const button = make('button', 'theme-preset', preset.name);
    button.type = 'button';
    button.dataset.preset = id;
    button.style.setProperty('--preview', preset.accent);
    button.addEventListener('click', () => {
      const presetTheme = defaults(id as keyof typeof presets);
      const { preset: name, accent, bg, panel, text, secondary, opacity, glow, snowIntensity, festiveEffects } = presetTheme;
      const frost = name === 'frost' && theme.preset !== 'frost' ? { opacity, glow, snowIntensity, festiveEffects } : {};
      update({ ...theme, ...frost, preset: name, accent, bg, panel, text, secondary });
    });
    presetsContainer.append(button);
  }

  const colors = byId('theme-colors');
  for (const key of Object.keys(colorLabels) as (keyof Colors)[]) {
    const label = make('div', 'color-name');
    const title = make('span', 'color-label', colorLabels[key]);
    const swatch = make('input');
    const text = make('input');
    swatch.type = 'color';
    swatch.dataset.color = key;
    swatch.setAttribute('aria-label', colorLabels[key] + ', палитра');
    text.type = 'text';
    text.spellcheck = false;
    text.dataset.color = key;
    text.setAttribute('aria-label', colorLabels[key] + ', HEX или RGB');
    swatch.addEventListener('input', () => update({ ...theme, [key]: swatch.value }));
    text.addEventListener('change', () => {
      const normalized = normalizeColor(text.value.trim());
      if (!normalized) {
        text.setCustomValidity('Введите #RRGGBB или rgb(r, g, b)');
        text.reportValidity();
        return;
      }
      update({ ...theme, [key]: normalized });
    });
    text.addEventListener('input', () => text.setCustomValidity(''));
    label.append(title, swatch, text);
    colors.append(label);
  }

  document.querySelectorAll<HTMLInputElement | HTMLSelectElement>('[data-theme-value]').forEach((control) => {
    control.addEventListener('input', () => {
      const key = control.dataset.themeValue as keyof Theme;
      let value: unknown = control.value;
      if (control instanceof HTMLInputElement) {
        if (control.type === 'range') value = Number(control.value);
        else if (control.type === 'checkbox') value = control.checked;
      }
      update(sanitize({ ...theme, [key]: value }), false);
    });
  });

  const wallpaperInput = byId<HTMLInputElement>('wallpaper-input');
  wallpaperInput.addEventListener('change', () => {
    const file = wallpaperInput.files?.[0];
    wallpaperInput.value = '';
    if (file) void setWallpaper(file);
  });
  const importInput = byId<HTMLInputElement>('theme-import');
  importInput.addEventListener('change', async () => {
    const file = importInput.files?.[0];
    importInput.value = '';
    if (!file) return;
    const message = byId('theme-message');
    try {
      if (file.size > 16000) throw new Error('Размер файла темы превышает 16 КБ');
      const raw = JSON.parse(await file.text()) as { version?: number; theme?: unknown };
      if (raw?.version !== 1 || typeof raw.theme !== 'object' || raw.theme === null) throw new Error('Некорректный файл темы Giga Harness');
      update(sanitize(raw.theme));
      message.textContent = 'Тема импортирована';
    } catch (error) {
      message.textContent = error instanceof Error ? error.message : String(error);
    }
  });

  reducedMotion.addEventListener('change', applyMotion);
  document.addEventListener('visibilitychange', applyMotion);
  apply();
  syncControls();
  void wallpaperTransaction().then(displayWallpaper).catch(() => undefined);
}

export function themeAction(action: string) {
  switch (action) {
    case 'wallpaper': byId<HTMLInputElement>('wallpaper-input').click(); return true;
    case 'wallpaper-clear': void setWallpaper(null); return true;
    case 'theme-import': byId<HTMLInputElement>('theme-import').click(); return true;
    case 'theme-reset': update({ ...defaults(), opacity: wallpaperUrl ? 82 : 100 }); byId('theme-message').textContent = 'Настройки темы сброшены'; return true;
    case 'theme-export': {
      const anchor = make('a');
      anchor.download = 'giga-harness-theme.json';
      anchor.href = URL.createObjectURL(new Blob([JSON.stringify({ version: 1, theme }, null, 2)], { type: 'application/json' }));
      anchor.click();
      window.setTimeout(() => URL.revokeObjectURL(anchor.href), 500);
      return true;
    }
  }
  return false;
}
