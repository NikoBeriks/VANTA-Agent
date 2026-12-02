import { getCurrentWindow } from '@tauri-apps/api/window';
import { isTauri } from '@tauri-apps/api/core';
import { byId, icon } from './dom';
import { setWindowMinimized } from './theme';

export function initWindow(report: (error: unknown) => void) {
  if (!isTauri()) return;
  const win = getCurrentWindow();
  const maximize = byId('window-maximize');
  let latestQuery = 0;
  let latestMinimizeQuery = 0;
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

  async function refreshMinimized() {
    const query = ++latestMinimizeQuery;
    const minimized = await win.isMinimized();
    if (query === latestMinimizeQuery) setWindowMinimized(minimized);
  }

  byId('window-controls').hidden = false;
  byId('window-minimize').addEventListener('click', () => {
    latestMinimizeQuery++;
    setWindowMinimized(true);
    void win.minimize().catch(report).then(refreshMinimized).catch(report);
  });
  maximize.addEventListener('click', () => void win.toggleMaximize().then(refreshMaximized).catch(report));
  byId('window-close').addEventListener('click', () => void win.close().catch(report));
  let frame = 0;
  window.addEventListener('resize', () => {
    if (frame) window.cancelAnimationFrame(frame);
    frame = window.requestAnimationFrame(() => { frame = 0; void refreshMaximized().catch(report); });
  });
  const syncMinimized = () => void refreshMinimized().catch(report);
  void win.onFocusChanged(syncMinimized).catch(report);
  void win.onResized(syncMinimized).catch(report);
  syncMinimized();
  void refreshMaximized().catch(report);
}
