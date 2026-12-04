import { byId } from './dom';
import type { Theme } from './theme-definition';

const images = ['image/png', 'image/jpeg', 'image/webp'];
const videos = ['video/mp4', 'video/webm'];
let url = '';
let videoWallpaper = false;
let changed = () => {};
let queue = Promise.resolve();

function video() {
  return byId<HTMLVideoElement>('wallpaper-video');
}

export function updateWallpaper(theme: Theme, animate: boolean) {
  const panel = byId('wallpaper');
  const media = video();
  panel.style.backgroundImage = url && !videoWallpaper ? 'url("' + url + '")' : '';
  panel.style.backgroundSize = media.style.objectFit = theme.fit;
  panel.style.backgroundPosition = media.style.objectPosition = theme.position;
  panel.style.transform = 'scale(' + theme.scale / 100 + ')';
  panel.style.transformOrigin = theme.position;
  panel.style.opacity = String(theme.visibility / 100);
  panel.style.filter = url ? 'blur(' + theme.blur + 'px) brightness(' + (100 - theme.darken) + '%) saturate(' + theme.saturation + '%)' : '';
  if (videoWallpaper && animate && theme.visibility > 0) {
    if (media.paused) void media.play().catch(() => undefined);
  } else media.pause();
}

function show(file?: Blob) {
  const media = video();
  media.pause();
  media.removeAttribute('src');
  media.load();
  if (url) URL.revokeObjectURL(url);
  url = file ? URL.createObjectURL(file) : '';
  byId('wallpaper').dataset.active = String(Boolean(file));
  videoWallpaper = Boolean(file && videos.includes(file.type));
  media.hidden = !videoWallpaper;
  if (videoWallpaper) {
    media.muted = true;
    media.src = url;
  }
  changed();
}

async function transaction(file?: File | null) {
  const db = await new Promise<IDBDatabase>((resolve, reject) => {
    const request = indexedDB.open('giga-personalization', 1);
    request.onupgradeneeded = () => request.result.createObjectStore('images');
    request.onerror = () => reject(new Error('Хранилище обоев недоступно'));
    request.onsuccess = () => resolve(request.result);
  });
  try {
    return await new Promise<Blob | undefined>((resolve, reject) => {
      const tx = db.transaction('images', file === undefined ? 'readonly' : 'readwrite');
      const store = tx.objectStore('images');
      const request = file === undefined ? store.get('wallpaper') : file ? store.put(file, 'wallpaper') : store.delete('wallpaper');
      tx.onabort = tx.onerror = () => reject(new Error('Не удалось сохранить обои'));
      tx.oncomplete = () => resolve(file === undefined && request.result instanceof Blob ? request.result : undefined);
    });
  } finally {
    db.close();
  }
}

async function validateVideo(file: File) {
  const probe = document.createElement('video');
  const candidate = URL.createObjectURL(file);
  let timeout = 0;
  try {
    await new Promise<void>((resolve, reject) => {
      const fail = () => reject(new Error('Не удалось открыть видео'));
      probe.onloadeddata = () => resolve();
      probe.onerror = fail;
      timeout = window.setTimeout(fail, 7000);
      probe.muted = true;
      probe.preload = 'auto';
      probe.src = candidate;
    });
    if (probe.videoWidth * probe.videoHeight > 8_847_360) throw new Error('Выберите видео с разрешением до 4K');
  } finally {
    window.clearTimeout(timeout);
    probe.removeAttribute('src');
    probe.load();
    URL.revokeObjectURL(candidate);
  }
}

async function set(file: File | null, after?: () => void) {
  const notice = byId('theme-message');
  try {
    if (file && videos.includes(file.type)) {
      if (file.size > 64 * 1024 * 1024) throw new Error('Выберите MP4 или WebM размером до 64 МБ');
      await validateVideo(file);
    } else if (file && images.includes(file.type)) {
      if (file.size > 18 * 1024 * 1024) throw new Error('Выберите изображение размером до 18 МБ');
      const bitmap = await createImageBitmap(file).catch(() => { throw new Error('Не удалось открыть изображение'); });
      const size = bitmap.width * bitmap.height;
      bitmap.close();
      if (size > 32_000_000) throw new Error('Выберите изображение до 32 мегапикселей');
    } else if (file) throw new Error('Выберите PNG, JPG, WebP, MP4 или WebM');

    await transaction(file);
    show(file ?? undefined);
    after?.();
    notice.textContent = file ? 'Фон сохранён на устройстве' : after ? 'Настройки темы сброшены' : 'Фон удалён';
  } catch (error) {
    notice.textContent = error instanceof Error ? error.message : String(error);
  }
}

export function initWallpaper(onChange: () => void) {
  changed = onChange;
  queue = transaction().then(show).catch(() => {
    byId('theme-message').textContent = 'Не удалось прочитать сохранённые обои';
  });
  const input = byId<HTMLInputElement>('wallpaper-input');
  input.addEventListener('change', () => {
    const file = input.files?.[0];
    input.value = '';
    if (file) queue = queue.then(() => set(file));
  });
}

export function resetWallpaper(after?: () => void) {
  queue = queue.then(() => set(null, after));
  return queue;
}
