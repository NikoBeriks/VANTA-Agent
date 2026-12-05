export function byId<T extends HTMLElement = HTMLElement>(id: string): T {
  const match = document.getElementById(id);
  if (!match) throw new Error('Missing element: ' + id);
  return match as T;
}

export function make<T extends keyof HTMLElementTagNameMap>(tag: T, className = '', content = ''): HTMLElementTagNameMap[T] {
  const element = document.createElement(tag);
  if (className) element.className = className;
  if (content) element.textContent = content;
  return element;
}

const paths: Record<string, string> = {
  left: 'M4 5h16v14H4z M9 5v14',
  right: 'M4 5h16v14H4z M15 5v14',
  folder: 'M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z',
  chevron: 'm7 10 5 5 5-5',
  plus: 'M12 5v14M5 12h14',
  branch: 'M6 17V7m0 7c0-4 12-1 12-7M8 5a2 2 0 1 1-4 0 2 2 0 0 1 4 0Zm0 14a2 2 0 1 1-4 0 2 2 0 0 1 4 0ZM20 5a2 2 0 1 1-4 0 2 2 0 0 1 4 0Z',
  search: 'M16 10a6 6 0 1 1-12 0 6 6 0 0 1 12 0Zm-1.6 4.4L20 20',
  settings: 'M19 11 21 9l-2-3-3 1-1-3h-5L9 7 6 6 4 9l2 2v2l-2 2 2 3 3-1 1 3h5l1-3 3 1 2-3-2-2z M15 12a2.5 2.5 0 1 1-5 0 2.5 2.5 0 0 1 5 0Z',
  command: 'M5 5h14v14H5z M9 9l3 3-3 3m5 0h2',
  pin: 'm14 4 6 6-3 1-2 5-2 2-5-5-3 3m7-7 1-3z',
  play: 'm8 5 12 7-12 7z',
  undo: 'm7 5-4 5 4 5m-4-5h10a6 6 0 0 1 6 6v3',
  map: 'm3 6 5-2 7 2 6-2v14l-6 2-7-2-5 2z M8 4v14m7-12v14',
  'git-diff': 'M5 3h10l4 4v14H5z M8 10h5m-2.5-2.5v5M8 16h6',
  corner: 'M17 7v7H7m5-5-5 5 5 5',
  clip: 'm9 14 6-6a2 2 0 0 1 3 3l-8 8a4 4 0 0 1-6-6l9-9',
  bolt: 'm13 3-8 11h6l-1 7 9-11h-7z',
  send: 'M21 3 3 10l7 3 3 8 8-18ZM10 13l6-6',
  up: 'M12 19V5m-6 6 6-6 6 6',
  stop: 'M7 7h10v10H7z',
  terminal: 'M3 5h18v14H3z M7 9l3 3-3 3m6 0h4',
  close: 'm6 6 12 12M18 6 6 18',
  link: 'm9 9 2-2a4 4 0 0 1 6 6l-2 2m0-4-2 2m2 2-2 2a4 4 0 0 1-6-6l2-2',
  palette: 'M12 4a8 8 0 1 0 0 16h1a2 2 0 0 0 1-4l-1-1a1.5 1.5 0 0 1 1-2.5h3a3 3 0 0 0 3-3c0-3-3-5.5-8-5.5z M7.5 10h.1m3-2h.1m4 0h.1',
  file: 'M6 4h8l4 4v12H6z M14 4v5h4M9 13h6m-6 3h5',
  history: 'M3 12a9 9 0 1 1 2.4 6M3 6v6h6m3-5v5l3 2',
  refresh: 'M20 5v5h-5M4 19v-5h5m10-4a7 7 0 0 0-12-3m-2 7a7 7 0 0 0 12 3',
  check: 'm5 12 4 4 10-10',
  minimize: 'M6 12h12',
  maximize: 'M6 6h12v12H6z',
  restore: 'M9 6h9v9m-3 3H6V9h9z',
  key: 'M14 10a4 4 0 1 1-8 0 4 4 0 0 1 8 0Zm-1 3 6 6m-2-2 2-2',
  copy: 'M8 8h11v12H8z M5 16V4h11',
  download: 'M12 4v11m-4-4 4 4 4-4M5 17v3h14v-3',
};

export function icon(name: string): SVGSVGElement {
  const namespace = 'http://www.w3.org/2000/svg';
  const svg = document.createElementNS(namespace, 'svg');
  svg.setAttribute('viewBox', '0 0 24 24');
  svg.setAttribute('aria-hidden', 'true');
  svg.setAttribute('fill', 'none');
  svg.setAttribute('stroke', 'currentColor');
  svg.setAttribute('stroke-width', '1.65');
  svg.setAttribute('stroke-linecap', 'round');
  svg.setAttribute('stroke-linejoin', 'round');
  const path = document.createElementNS(namespace, 'path');
  path.setAttribute('d', paths[name] ?? paths.file);
  svg.append(path);
  return svg;
}

export function fillIcons() {
  document.querySelectorAll<HTMLElement>('[data-icon]').forEach((element) => {
    element.prepend(icon(element.dataset.icon ?? 'file'));
  });
}

export function readLocal<T>(key: string, fallback: T): T {
  try {
    return JSON.parse(localStorage.getItem('giga.' + key) ?? 'null') as T ?? fallback;
  } catch {
    return fallback;
  }
}

export function writeLocal(key: string, value: unknown) {
  localStorage.setItem('giga.' + key, JSON.stringify(value));
}
