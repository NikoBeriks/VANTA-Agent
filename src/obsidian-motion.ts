import { byId } from './dom';

function initWordmark() {
  const word = byId('wordmark-text');
  const heading = word.parentElement!;
  const canvas = document.createElement('canvas');
  const ctx = canvas.getContext('2d');
  if (!ctx) return;
  let signature = '';

  function update() {
    const { width, height } = heading.getBoundingClientRect();
    if (!width || !height || !ctx) return;
    const style = getComputedStyle(heading);
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const font = `${style.fontWeight} ${style.fontSize} ${style.fontFamily}`;
    const key = [width, height, dpr, font, style.letterSpacing, style.paddingLeft].join('/');
    if (key === signature) return;
    signature = key;
    canvas.width = Math.ceil(width * dpr);
    canvas.height = Math.ceil(height * dpr);
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.font = font;
    ctx.letterSpacing = style.letterSpacing;
    const text = word.textContent ?? '';
    const metrics = ctx.measureText(text);
    const baseline = (height + metrics.fontBoundingBoxAscent - metrics.fontBoundingBoxDescent) / 2;
    ctx.fillText(text, parseFloat(style.paddingLeft), baseline);
    heading.style.setProperty('--wordmark-mask', `url(${canvas.toDataURL()})`);
    heading.dataset.wordmark = 'ready';
  }

  new ResizeObserver(update).observe(heading);
  window.addEventListener('resize', update);
  void document.fonts.ready.then(() => { signature = ''; update(); });
  document.fonts.addEventListener('loadingdone', () => { signature = ''; update(); });
}

export function initObsidianMotion() {
  initWordmark();
  let frame = 0;
  let target: HTMLElement | null = null;
  let pointerX = 0;
  let pointerY = 0;

  document.addEventListener('pointermove', (event) => {
    const root = document.documentElement;
    if (!root.dataset.effects?.split(' ').includes('spotlight') || !(event.target instanceof Element)) return;
    target = event.target.closest<HTMLElement>('.spotlight, .history-item, .trace-event, .response.agent-response, .plan-step');
    if (!target) return;
    pointerX = event.clientX;
    pointerY = event.clientY;
    if (frame) return;
    frame = requestAnimationFrame(() => {
      frame = 0;
      if (!target?.isConnected) return;
      const bounds = target.getBoundingClientRect();
      target.style.setProperty('--mouse-x', pointerX - bounds.left + 'px');
      target.style.setProperty('--mouse-y', pointerY - bounds.top + 'px');
    });
  }, { passive: true });

  const composer = byId('composer');
  composer.addEventListener('focusin', (event) => {
    if (event.relatedTarget instanceof Node && composer.contains(event.relatedTarget)) return;
    composer.style.setProperty('--aura-delay', -((performance.now() % 6000) / 1000) + 's');
  });
}
