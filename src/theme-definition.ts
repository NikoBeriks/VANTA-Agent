export const presets = {
  black: { name: 'VANTA Black', accent: '#ffffff', bg: '#030303', panel: '#101010', text: '#f5f5f5', secondary: '#a1a1a1', font: 'system', material: 'brushed', opacity: 96, glow: 9, motion: 120, horizon: 100 },
  core: { name: 'Core', accent: '#a4ebc9', bg: '#11181b', panel: '#1b262a', text: '#eaf2ef', secondary: '#a8bdb9', font: 'system', material: 'brushed', opacity: 100, glow: 3, motion: 90, horizon: 58 },
  frost: { name: 'Frost', accent: '#8cd3ff', bg: '#0d192b', panel: '#14283e', text: '#edf7ff', secondary: '#adcbdf', font: 'humanist', material: 'glass', opacity: 86, glow: 8, motion: 120, horizon: 66 },
  amber: { name: 'Amber', accent: '#ffba6b', bg: '#201711', panel: '#30231b', text: '#fff0de', secondary: '#ceb69e', font: 'humanist', material: 'matte', opacity: 100, glow: 6, motion: 105, horizon: 60 },
  ceramic: { name: 'Ceramic', accent: '#3e4a54', bg: '#e5e8eb', panel: '#f8f9fa', text: '#242a31', secondary: '#4d5862', font: 'system', material: 'porcelain', opacity: 100, glow: 0, motion: 100, horizon: 42 },
  festive: { name: 'Новогодняя', accent: '#e8d4a9', bg: '#0d0e17', panel: '#191925', text: '#fbf5e9', secondary: '#c4b8aa', font: 'system', material: 'glass', opacity: 90, glow: 8, motion: 120, horizon: 76 },
};
const legacy = new Map([
  ['obsidian', 'core'], ['emerald', 'core'], ['violet', 'core'], ['crimson', 'amber'], ['midnight', 'frost'],
] as const);

type Preset = keyof typeof presets;

function presetId(value: unknown): Preset | undefined {
  if (typeof value !== 'string') return;
  if (Object.hasOwn(presets, value)) return value as Preset;
  return legacy.get(value as Parameters<typeof legacy.get>[0]);
}

export const colorLabels = { text: 'Текст', secondary: 'Вторичный текст', accent: 'Акцент', bg: 'Фон', panel: 'Панели' };
export type Colors = Record<keyof typeof colorLabels, string>;

export function defaults(preset: Preset = 'black') {
  const { name: _name, ...appearance } = presets[preset];
  const snowy = preset === 'frost' || preset === 'festive';
  return {
    preset, ...appearance, logo: 'auto',
    size: 14, density: 'regular',
    fit: 'cover', position: 'center', scale: 100, blur: 0, darken: 25, saturation: 100, visibility: 100,
    snowIntensity: preset === 'festive' ? 34 : snowy ? 45 : 0,
    festiveEffects: snowy,
  };
}

export type Theme = ReturnType<typeof defaults>;
const numeric = { horizon: [0, 100], opacity: [45, 100], glow: [0, 30], size: [12, 20], motion: [0, 160], scale: [100, 180], blur: [0, 20], darken: [0, 90], saturation: [0, 160], visibility: [0, 100], snowIntensity: [0, 100] } as const;
const choices = { material: ['matte', 'glass', 'brushed', 'porcelain'], font: ['system', 'humanist', 'mono', 'serif'], density: ['regular', 'compact'], fit: ['cover', 'contain'], position: ['center', 'top', 'bottom', 'left', 'right'] };
export function normalizeColor(value: unknown): string | undefined {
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

export function sanitize(input: unknown): Theme {
  if (!input || typeof input !== 'object') return defaults();
  const data = input as Record<string, unknown>;
  const preset = presetId(data.preset) ?? (Object.hasOwn(data, 'preset') ? 'core' : 'black');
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
  next.logo = normalizeColor(data.logo) ?? 'auto';
  if (typeof data.festiveEffects === 'boolean') next.festiveEffects = data.festiveEffects;
  return next;
}


function record(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

export function importTheme(input: unknown): Theme {
  if (!record(input) || input.version !== 1 || !record(input.theme) ||
      Object.keys(input).some((key) => key !== 'version' && key !== 'theme')) {
    throw new Error('Ожидается JSON темы версии 1');
  }
  for (const [key, value] of Object.entries(input.theme)) {
    let valid: boolean;
    if (key === 'preset') valid = presetId(value) !== undefined;
    else if (key === 'logo') valid = value === 'auto' || normalizeColor(value) !== undefined;
    else if (key === 'festiveEffects') valid = typeof value === 'boolean';
    else if (Object.hasOwn(colorLabels, key)) valid = normalizeColor(value) !== undefined;
    else if (Object.hasOwn(numeric, key)) {
      const [min, max] = numeric[key as keyof typeof numeric];
      valid = typeof value === 'number' && Number.isFinite(value) && value >= min && value <= max;
    } else if (Object.hasOwn(choices, key)) {
      valid = typeof value === 'string' && choices[key as keyof typeof choices].includes(value);
    } else throw new Error('Неизвестное поле темы: ' + key);
    if (!valid) throw new Error('Проверьте значение поля темы: ' + key);
  }
  return sanitize(input.theme);
}
