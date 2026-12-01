import { getCurrentWindow } from '@tauri-apps/api/window';
import { isTauri } from '@tauri-apps/api/core';
import { byId, icon } from './dom';

export function initWindow(report: (error: unknown) => void) {
  if (!isTauri()) return;
  const win = getCurrentWindow();
  const maximize = byId('window-maximize');
  let latestQuery = 0;
  let shownMaximized: boolean | undefined;

  async function refreshMaximized() {
    const query = ++latestQuery;
    const maximized = await win.isMaximized();
    if (query !== latestQuery || maximized === shownMaximized) return;
    shownMaximized = maximized;
    const label = maximized ? 'Восстановить размер' : 'Развернуть';
    maximize.replaceChildren(icon(maximized ? 'restore' : 'maximize'));
    maximize.setAttribute('aria-label', label);
    maximize.title = label;
  }

  byId('window-controls').hidden = false;
  byId('window-minimize').addEventListener('click', () => void win.minimize().catch(report));
  maximize.addEventListener('click', () => void win.toggleMaximize().then(refreshMaximized).catch(report));
  byId('window-close').addEventListener('click', () => void win.close().catch(report));
  let frame = 0;
  window.addEventListener('resize', () => {
    if (frame) window.cancelAnimationFrame(frame);
    frame = window.requestAnimationFrame(() => { frame = 0; void refreshMaximized().catch(report); });
  });
  void refreshMaximized().catch(report);
}
