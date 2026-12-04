import { byId, make, readLocal, writeLocal } from './dom';
import { updateSnowfall } from './frost';

import { colorLabels, defaults, importTheme, normalizeColor, presets, sanitize, type Colors, type Theme } from './theme-definition';
import { initWallpaper, resetWallpaper, updateWallpaper } from './wallpaper';

const reducedMotion = window.matchMedia('(prefers-reduced-motion: reduce)');
let windowMinimized = false;
let theme = sanitize(readLocal('theme', null));
const wallpaperValues = ['fit', 'position', 'scale', 'blur', 'darken', 'saturation', 'visibility'] as const;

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
  const animate = theme.motion > 0 && !reducedMotion.matches && !hidden;
  root.dataset.motion = String(animate);
  root.dataset.festive = String(festive);
  root.dataset.snowfall = String(festive && theme.snowIntensity > 0 && !hidden);
  root.dataset.windowHidden = String(hidden);
  updateSnowfall(festive && !hidden, theme.snowIntensity);
  updateWallpaper(theme, animate);
}

export function setWindowMinimized(minimized: boolean) {
  if (minimized === windowMinimized) return;
  windowMinimized = minimized;
  applyMotion();
}

function apply() {
  const root = document.documentElement;
  for (const key of Object.keys(colorLabels) as (keyof Colors)[]) root.style.setProperty('--' + key, theme[key]);
  root.style.setProperty('--ink', contrast('#000000', theme.accent) >= contrast('#ffffff', theme.accent) ? '#000000' : '#ffffff');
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
  root.dataset.material = theme.material;
  root.dataset.scheme = luminance(theme.panel) > .42 ? 'light' : 'dark';
  root.dataset.theme = theme.preset;
  applyMotion();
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
  writeLocal('theme', next);
  theme = next;
  apply();
  if (sync) syncControls();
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
      update({ ...presetTheme, ...Object.fromEntries(wallpaperValues.map((key) => [key, theme[key]])),
        size: theme.size, density: theme.density, motion: theme.motion === 0 ? 0 : presetTheme.motion });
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

  const importInput = byId<HTMLInputElement>('theme-import');
  importInput.addEventListener('change', async () => {
    const file = importInput.files?.[0];
    importInput.value = '';
    if (!file) return;
    const message = byId('theme-message');
    try {
      if (file.size > 16000) throw new Error('Размер файла темы превышает 16 КБ');
      update(importTheme(JSON.parse(await file.text())));
      message.textContent = 'Тема импортирована';
    } catch (error) {
      message.textContent = error instanceof Error ? error.message : String(error);
    }
  });

  reducedMotion.addEventListener('change', applyMotion);
  document.addEventListener('visibilitychange', applyMotion);
  apply();
  syncControls();
  initWallpaper(apply);
}

export function themeAction(action: string) {
  switch (action) {
    case 'wallpaper': byId<HTMLInputElement>('wallpaper-input').click(); return true;
    case 'wallpaper-clear': void resetWallpaper(); return true;
    case 'theme-import': byId<HTMLInputElement>('theme-import').click(); return true;
    case 'theme-reset': void resetWallpaper(() => update(defaults())); return true;
    case 'theme-export': {
      const anchor = make('a');
      anchor.download = 'vanta-agent-theme.json';
      anchor.href = URL.createObjectURL(new Blob([JSON.stringify({ version: 1, theme }, null, 2)], { type: 'application/json' }));
      anchor.click();
      window.setTimeout(() => URL.revokeObjectURL(anchor.href), 500);
      return true;
    }
  }
  return false;
}
