import { byId } from './dom';
import { initDust } from './eclipse-dust';

type Settings = {
  quality: 'ultra' | 'balanced' | 'static' | 'off';
  active: boolean;
  animated: boolean;
  horizon: number;
  particles: number;
  parallax: number;
  glow: number;
  pulse: boolean;
};

function context(canvas: HTMLCanvasElement) {
  return canvas.getContext('2d')!;
}

function configureCanvas(canvas: HTMLCanvasElement, width: number, height: number, dpr: number, centered = false) {
  canvas.width = Math.ceil(width * dpr);
  canvas.height = Math.ceil(height * dpr);
  canvas.style.width = width + 'px';
  canvas.style.height = height + 'px';
  if (centered) {
    canvas.style.left = -width / 2 + 'px';
    canvas.style.top = -height / 2 + 'px';
  }
  const ctx = context(canvas);
  ctx.setTransform(dpr, 0, 0, dpr, centered ? width * dpr / 2 : 0, centered ? height * dpr / 2 : 0);
  return ctx;
}

function arc(ctx: CanvasRenderingContext2D, radius: number, start: number, end: number) {
  ctx.beginPath();
  ctx.arc(0, radius, radius, Math.PI * start, Math.PI * end);
}

function drawCorona(canvas: HTMLCanvasElement, bloom: number, radius: number, dpr: number) {
  const size = Math.ceil((bloom + 17) * 2);
  const ctx = configureCanvas(canvas, size, size, dpr, true);
  const gradient = ctx.createRadialGradient(0, -4, 8, 0, 12, bloom);
  gradient.addColorStop(0, 'rgba(255,255,255,0.26)');
  gradient.addColorStop(.22, 'rgba(210,224,248,0.12)');
  gradient.addColorStop(.55, 'rgba(120,138,175,0.035)');
  gradient.addColorStop(1, 'rgba(3,3,5,0)');
  ctx.fillStyle = gradient;
  ctx.fillRect(-size / 2, -size / 2, size, size);
  // Cut out the dark planet. The workspace supplies the same Obsidian base color.
  ctx.globalCompositeOperation = 'destination-out';
  arc(ctx, radius, 1.15, 1.85);
  ctx.lineTo(size / 2, size / 2);
  ctx.lineTo(-size / 2, size / 2);
  ctx.closePath();
  ctx.fillStyle = '#000';
  ctx.fill();
}

function drawRim(canvas: HTMLCanvasElement, radius: number, dpr: number, shadow: boolean) {
  const width = 864;
  const height = 2 * Math.ceil(radius - Math.sqrt(radius ** 2 - 380 ** 2) + 52);
  const ctx = configureCanvas(canvas, width, height, dpr, true);
  if (shadow) {
    // Stroke outside the backing store so that this layer contains only its shadow.
    const offset = width + 140;
    ctx.translate(-offset, 0);
    ctx.shadowOffsetX = offset * dpr;
    ctx.shadowColor = 'rgba(235,245,255,0.75)';
    ctx.shadowBlur = 16;
  }
  const gradient = ctx.createLinearGradient(-380, 0, 380, 0);
  gradient.addColorStop(0, 'rgba(255,255,255,0)');
  gradient.addColorStop(.22, 'rgba(180,196,220,0.22)');
  gradient.addColorStop(.5, 'rgba(255,255,255,0.88)');
  gradient.addColorStop(.78, 'rgba(180,196,220,0.22)');
  gradient.addColorStop(1, 'rgba(255,255,255,0)');
  arc(ctx, radius, 1.24, 1.76);
  ctx.lineWidth = 1.4;
  ctx.strokeStyle = gradient;
  ctx.stroke();
}

export function initEclipse() {
  const scene = byId('eclipse');
  const atmosphere = byId('eclipse-atmosphere');
  const corona = byId<HTMLCanvasElement>('eclipse-corona');
  const shadow = byId<HTMLCanvasElement>('eclipse-shadow');
  const rim = byId<HTMLCanvasElement>('eclipse-rim');
  let paintDust: ReturnType<typeof initDust> | undefined;
  let settings: Settings;
  let width = 0;
  let height = 0;
  let pixelRatio = 0;
  let newWidth = 0;
  let newHeight = 0;
  let spriteSize = '';
  let pointerX = 0;
  let pointerY = 0;
  let x = 0;
  let y = 0;
  let time = 0;
  let nextTransform = '';
  let frame = 0;
  let previousTime = 0;
  let cadence = 0;
  let pulseKey = '';
  let pulseAnimations: Animation[] = [];

  function syncPulse(state: string) {
    const key = `${settings.horizon}/${settings.glow}/${settings.pulse && settings.animated}`;
    if (key !== pulseKey || state === 'static' || state === 'off') {
      pulseKey = key;
      for (const animation of pulseAnimations) animation.cancel();
      pulseAnimations = [];
    }
    if (state !== 'running') {
      for (const animation of pulseAnimations) animation.pause();
    }
    const layers = [
      [corona, (strength: number) => strength * settings.glow],
      [rim, (strength: number) => strength],
      [shadow, (strength: number) => strength ** 2 * settings.glow],
    ] as const;
    for (const [layer, opacity] of layers) layer.style.opacity = String(opacity(settings.horizon * (.92 + Math.sin(.012) * .08)));
    if (state !== 'running' || !settings.pulse) return;
    if (!pulseAnimations.length) {
      // Sample the original sine curve for compositor interpolation.
      const duration = 2 * Math.PI / .012 * (1000 / 60);
      pulseAnimations = layers.map(([layer, opacity]) => {
        const keyframes = Array.from({ length: 65 }, (_, i) => ({
          opacity: opacity(settings.horizon * (.92 + Math.sin(.012 + i * Math.PI / 32) * .08)),
        }));
        const animation = layer.animate(keyframes, { duration, iterations: Infinity });
        animation.currentTime = (time * 1000 / 60) % duration;
        return animation;
      });
    } else {
      for (const animation of pulseAnimations) if (animation.playState === 'paused') animation.play();
    }
  }

  function draw(delta: number) {
    const dpr = Math.min(window.devicePixelRatio || 1, settings.quality === 'balanced' ? 1 : 2);
    if (newWidth <= 0 || newHeight <= 0) return;
    if (width !== newWidth || height !== newHeight || pixelRatio !== dpr) {
      width = newWidth;
      height = newHeight;
      pixelRatio = dpr;
      const bloom = Math.min(width * .44, 430);
      const radius = Math.max(width * .62, 620);
      const size = `${bloom}/${radius}/${dpr}`;
      if (size !== spriteSize) {
        spriteSize = size;
        drawCorona(corona, bloom, radius, dpr);
        drawRim(shadow, radius, dpr, true);
        drawRim(rim, radius, dpr, false);
      }
    }

    const ease = 1 - .94 ** delta;
    const parallax = settings.animated ? settings.parallax : 0;
    x += (pointerX * parallax - x) * ease;
    y += (pointerY * parallax - y) * ease;
    if (!parallax) x = y = 0;
    const transform = `translate3d(${(x * .65).toFixed(3)}px, ${(y * .3).toFixed(3)}px, 0)`;
    if (transform !== nextTransform) {
      atmosphere.style.transform = transform;
      nextTransform = transform;
    }
    time += delta;
    const breathe = .92 + Math.sin(settings.pulse && settings.animated ? (time + 1) * .012 : .012) * .08;
    const strength = settings.horizon * breathe;
    const opacity = settings.particles * strength;
    if (opacity && !paintDust) paintDust = initDust(byId<HTMLCanvasElement>('eclipse-dust'));
    paintDust?.({ width, height: height * .72, dpr, time, x, y, opacity });
  }

  function tick(now: number) {
    frame = requestAnimationFrame(tick);
    if (!previousTime) {
      previousTime = now;
      draw(0);
      return;
    }
    const interval = 1000 / (settings.quality === 'balanced' ? 30 : 60);
    let elapsed = now - previousTime;
    if (elapsed + cadence < interval - 1) return;
    cadence = Math.max(-1, Math.min(interval, cadence + elapsed - interval));
    previousTime = now;
    elapsed = Math.min(elapsed, 100);
    draw(elapsed / (1000 / 60));
  }

  function sync() {
    if (!settings) return;
    const enabled = settings.quality !== 'off' && settings.horizon > 0;
    scene.hidden = !enabled;
    const state = !enabled ? 'off' : !settings.active ? 'paused' : settings.animated ? 'running' : 'static';
    scene.dataset.render = state;
    syncPulse(state);
    if (state === 'running') {
      if (!frame) frame = requestAnimationFrame(tick);
      return;
    }
    if (frame) cancelAnimationFrame(frame);
    frame = previousTime = cadence = 0;
    if (state === 'static') draw(0);
  }

  new ResizeObserver(([entry]) => {
    ({ width: newWidth, height: newHeight } = entry.contentRect);
    if (settings?.active && !settings.animated && settings.quality !== 'off') sync();
  }).observe(scene);
  window.addEventListener('resize', () => { if (settings?.active && !settings.animated) sync(); });
  document.addEventListener('pointermove', (event) => {
    if (scene.dataset.render !== 'running' || !settings.parallax) return;
    pointerX = (event.clientX / window.innerWidth - .5) * 48;
    pointerY = (event.clientY / window.innerHeight - .5) * 18;
  }, { passive: true });
  document.documentElement.addEventListener('pointerleave', () => { pointerX = pointerY = 0; });
  return (next: Settings) => { settings = next; sync(); };
}
