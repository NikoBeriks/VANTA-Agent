import { byId, make, readLocal, writeLocal } from './dom';
import { updateSnowfall } from './frost';
import { initEclipse } from './eclipse';

import { colorLabels, defaults, effectKeys, effectLabels, importTheme, normalizeColor, presets, sanitize, type Colors, type Theme } from './theme-definition';
import { initWallpaper, resetWallpaper, updateWallpaper } from './wallpaper';

const reducedMotion = window.matchMedia('(prefers-reduced-motion: reduce)');
let windowMinimized = false;
let theme = sanitize(readLocal('theme', null), true);
let updateEclipse: ReturnType<typeof initEclipse>;
let heroVisible = true;
let preview: Theme | undefined;
let importRevision = 0;
const shownTheme = () => preview ?? theme;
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

function showContrast(theme: Theme) {
  const warning = byId('contrast-warning');
  const ratios = [contrast(theme.text, theme.bg), contrast(theme.text, theme.panel), contrast(theme.secondary, theme.bg), contrast(theme.secondary, theme.panel)];
  warning.hidden = Math.min(...ratios) >= 4.5;
  warning.textContent = warning.hidden ? '' : 'Контраст текста ниже 4,5:1. Увеличьте разницу между цветом текста и фоном.';
}

function applyMotion() {
  const theme = shownTheme();
  const root = document.documentElement;
  const festive = (theme.preset === 'frost' || theme.preset === 'festive') && theme.festiveEffects && theme.motion > 0 && !reducedMotion.matches;
  const hidden = document.hidden || windowMinimized;
  const animate = theme.motion > 0 && !reducedMotion.matches && !hidden;
  root.dataset.motion = String(animate);
  root.dataset.festive = String(festive);
  root.dataset.snowfall = String(festive && theme.snowIntensity > 0 && !hidden);
  root.dataset.windowHidden = String(hidden);
  updateSnowfall(festive && !hidden, theme.snowIntensity);
  updateWallpaper(theme, animate);
  const active = heroVisible && !hidden && !document.querySelector('dialog[open]') && byId('wallpaper').dataset.active !== 'true';
  const animateEffects = animate && (theme.effectQuality === 'ultra' || theme.effectQuality === 'balanced');
  root.dataset.effectQuality = theme.effectQuality;
  root.dataset.effects = animateEffects ? effectKeys.filter((key) => theme[key]).join(' ') : '';
  root.dataset.heroActive = String(active);
  updateEclipse?.({ quality: theme.effectQuality, active, animated: animateEffects,
    horizon: theme.horizon / 100, particles: theme.eclipseParticles / 100, parallax: theme.eclipseParallax / 100,
    glow: theme.eclipseGlow / 100, pulse: theme.eclipsePulse });
}

export function setHeroVisible(visible: boolean) {
  if (heroVisible === visible) return;
  heroVisible = visible;
  applyMotion();
}

export function setWindowMinimized(minimized: boolean) {
  if (minimized === windowMinimized) return;
  windowMinimized = minimized;
  applyMotion();
}

function apply() {
  const theme = shownTheme();
  const root = document.documentElement;
  for (const key of Object.keys(colorLabels) as (keyof Colors)[]) root.style.setProperty('--' + key, theme[key]);
  root.style.setProperty('--ink', contrast('#000000', theme.accent) >= contrast('#ffffff', theme.accent) ? '#000000' : '#ffffff');
  root.style.setProperty('--logo-glyph', theme.logo !== 'auto' ? theme.logo : theme.preset === 'black' && theme.accent === presets.black.accent ? '#e5e5e5' : theme.accent);
  root.style.setProperty('--surface-opacity', String(theme.opacity) + '%');
  root.style.setProperty('--accent-glow', String(theme.glow) + 'px');
  root.style.setProperty('--text-size', String(theme.size) + 'px');
  root.style.setProperty('--motion', String(theme.motion * 1.6) + 'ms');
  root.style.setProperty('--effect-blur', String(theme.effectQuality === 'off' ? 0 : theme.effectBlur / 100));
  root.style.setProperty('--metal-intensity', String(theme.metalIntensity / 100));
  root.dataset.density = theme.density;
  root.dataset.font = theme.font;
  root.dataset.material = theme.material;
  root.dataset.scheme = luminance(theme.panel) > .42 ? 'light' : 'dark';
  root.dataset.theme = theme.preset;
  applyMotion();
  showContrast(theme);
}

function syncControls() {
  const theme = shownTheme();
  const logo = byId<HTMLInputElement>('logo-color');
  logo.value = theme.logo === 'auto' ? '' : theme.logo;
  logo.setCustomValidity('');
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
  importRevision++;
  if (preview) {
    setPreview(undefined, '');
    sync = true;
  }
  writeLocal('theme', next);
  theme = next;
  apply();
  if (sync) syncControls();
}

function setPreview(next: Theme | undefined, message: string) {
  preview = next;
  byId('theme-preview-actions').hidden = !preview;
  byId('theme-message').textContent = message;
  apply();
  syncControls();
}

export function initTheme() {
  updateEclipse = initEclipse();
  const visibility = new MutationObserver(applyMotion);
  for (const dialog of document.querySelectorAll('dialog')) visibility.observe(dialog, { attributes: true, attributeFilter: ['open'] });
  visibility.observe(byId('wallpaper'), { attributes: true, attributeFilter: ['data-active'] });

  const effects = byId('effect-controls');
  for (const key of effectKeys) {
    const label = make('label', 'checks-toggle');
    const control = make('input');
    control.type = 'checkbox';
    control.dataset.themeValue = key;
    label.append(control, effectLabels[key]);
    effects.append(label);
  }
  const presetsContainer = byId('theme-presets');
  for (const [id, preset] of Object.entries(presets)) {
    const button = make('button', 'theme-preset', preset.name);
    button.type = 'button';
    button.dataset.preset = id;
    button.style.setProperty('--preview', preset.accent);
    button.style.setProperty('--preview-surface', preset.panel);
    button.addEventListener('click', () => {
      const presetTheme = defaults(id as keyof typeof presets);
      const retained = [...wallpaperValues, ...effectKeys, 'effectQuality', 'eclipseParticles', 'eclipseParallax', 'eclipseGlow', 'effectBlur', 'metalIntensity'] as const;
      update({ ...presetTheme, ...Object.fromEntries(retained.map((key) => [key, theme[key]])),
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

  const logo = byId<HTMLInputElement>('logo-color');
  logo.addEventListener('input', () => logo.setCustomValidity(''));
  logo.addEventListener('change', () => {
    const value = logo.value.trim();
    const color = !value || value.toLowerCase() === 'auto' ? 'auto' : normalizeColor(value);
    if (color) update({ ...theme, logo: color });
    else {
      logo.setCustomValidity('Введите HEX, RGB или оставьте поле пустым');
      logo.reportValidity();
    }
  });

  byId('settings-dialog').addEventListener('close', () => {
    importRevision++;
    if (preview) setPreview(undefined, '');
  });
  const importInput = byId<HTMLInputElement>('theme-import');
  importInput.addEventListener('change', async () => {
    const file = importInput.files?.[0];
    importInput.value = '';
    if (!file) return;
    const revision = ++importRevision;
    try {
      if (file.size > 16000) throw new Error('Размер файла темы превышает 16 КБ');
      const candidate = importTheme(JSON.parse(await file.text()));
      if (revision === importRevision) setPreview(candidate, 'Предпросмотр. Примените тему, чтобы сохранить её.');
    } catch (error) {
      if (revision === importRevision) setPreview(undefined, error instanceof Error ? error.message : String(error));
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
    case 'theme-discard':
      importRevision++;
      setPreview(undefined, 'Предпросмотр отменён');
      return true;
    case 'theme-apply':
      if (preview) {
        update(preview);
        byId('theme-message').textContent = 'Тема импортирована';
      }
      return true;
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
