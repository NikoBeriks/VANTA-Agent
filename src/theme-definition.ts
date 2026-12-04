export const presets = {
  core: { name: 'Core', accent: '#a4ebc9', bg: '#11181b', panel: '#1b262a', text: '#eaf2ef', secondary: '#a8bdb9', font: 'system', material: 'brushed', opacity: 100, glow: 3, motion: 90 },
  frost: { name: 'Frost', accent: '#8cd3ff', bg: '#0d192b', panel: '#14283e', text: '#edf7ff', secondary: '#adcbdf', font: 'humanist', material: 'glass', opacity: 86, glow: 8, motion: 120 },
  amber: { name: 'Amber', accent: '#ffba6b', bg: '#201711', panel: '#30231b', text: '#fff0de', secondary: '#ceb69e', font: 'humanist', material: 'matte', opacity: 100, glow: 6, motion: 72 },
  ceramic: { name: 'Ceramic', accent: '#245b74', bg: '#edf0ed', panel: '#f9faf7', text: '#172c33', secondary: '#445b62', font: 'serif', material: 'porcelain', opacity: 100, glow: 0, motion: 52 },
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

export function defaults(preset: Preset = 'core') {
  const { name: _name, ...appearance } = presets[preset];
  const isFrost = preset === 'frost';
  return {
    preset, ...appearance,
    size: 14, density: 'regular',
    fit: 'cover', position: 'center', scale: 100, blur: 0, darken: 25, saturation: 100, visibility: 100,
    snowIntensity: isFrost ? 45 : 0,
    festiveEffects: isFrost,
  };
}

export type Theme = ReturnType<typeof defaults>;
const numeric = { opacity: [45, 100], glow: [0, 30], size: [12, 20], motion: [0, 160], scale: [100, 180], blur: [0, 20], darken: [0, 90], saturation: [0, 160], visibility: [0, 100], snowIntensity: [0, 100] } as const;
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
  const preset = presetId(data.preset) ?? 'core';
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
