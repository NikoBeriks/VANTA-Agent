interface Flake {
  x: number;
  y: number;
  r: number;
  vy: number;
  vx: number;
  alpha: number;
  phase: number;
}

let canvas: HTMLCanvasElement | null = null;
let ctx: CanvasRenderingContext2D | null = null;
let flakes: Flake[] = [];
let rafId = 0;
let lastTime = 0;
let nextPaint = 0;
let activeEnabled = false;
let activeIntensity = 0;
const PAINT_INTERVAL = 1000 / 30;

function ensureCanvas() {
  if (canvas) return;
  canvas = document.createElement('canvas');
  canvas.id = 'frost-snow';
  canvas.setAttribute('aria-hidden', 'true');
  document.body.prepend(canvas);
  ctx = canvas.getContext('2d');
  resizeCanvas();
}

function resizeCanvas() {
  if (!canvas) return;
  // Snow is a soft background effect. CSS-pixel resolution avoids a large backing store at high DPI.
  const width = Math.max(1, window.innerWidth);
  const height = Math.max(1, window.innerHeight);
  if (canvas.width !== width || canvas.height !== height) {
    canvas.width = width;
    canvas.height = height;
  }
  canvas.style.width = width + 'px';
  canvas.style.height = height + 'px';
}

function seedFlakes(count: number) {
  const w = window.innerWidth || 1280;
  const h = window.innerHeight || 720;
  flakes = Array.from({ length: count }, () => ({
    x: Math.random() * w,
    y: Math.random() * h,
    r: 0.9 + Math.random() * 1.7,
    vy: 14 + Math.random() * 22,
    vx: -6 + Math.random() * 12,
    alpha: 0.2 + Math.random() * 0.42,
    phase: Math.random() * Math.PI * 2,
  }));
}

function stopLoop() {
  if (rafId) {
    cancelAnimationFrame(rafId);
    rafId = 0;
  }
  lastTime = 0;
  nextPaint = 0;
}

function releaseCanvas() {
  if (canvas) {
    canvas.width = 1;
    canvas.height = 1;
    canvas.remove();
  }
  canvas = null;
  ctx = null;
  flakes = [];
}

function reconcileSnowfall() {
  if (!activeEnabled || activeIntensity === 0 || document.hidden) {
    stopLoop();
    if (!activeEnabled || activeIntensity === 0) releaseCanvas();
    return;
  }
  ensureCanvas();
  const targetCount = Math.max(1, Math.round(activeIntensity * 0.85));
  if (flakes.length !== targetCount) seedFlakes(targetCount);
  if (ctx && !rafId) rafId = requestAnimationFrame(tick);
}

function tick(now: number) {
  if (!ctx || document.hidden) {
    stopLoop();
    return;
  }
  rafId = requestAnimationFrame(tick);
  if (now + 1 < nextPaint) return;
  nextPaint = Math.max(nextPaint + PAINT_INTERVAL, now + PAINT_INTERVAL - 1);
  const dt = lastTime ? Math.min((now - lastTime) / 1000, 0.05) : 0.016;
  lastTime = now;
  const w = window.innerWidth;
  const h = window.innerHeight;

  ctx.clearRect(0, 0, w, h);
  ctx.fillStyle = '#dceeff';
  for (let i = 0; i < flakes.length; i += 1) {
    const f = flakes[i];
    f.phase += dt * 0.9;
    f.x += (f.vx + Math.sin(f.phase) * 7) * dt;
    f.y += f.vy * dt;
    if (f.y > h + 4) {
      f.y = -4;
      f.x = Math.random() * w;
    } else if (f.x < -6) {
      f.x = w + 4;
    } else if (f.x > w + 6) {
      f.x = -4;
    }
    ctx.globalAlpha = f.alpha;
    ctx.beginPath();
    ctx.arc(f.x, f.y, f.r, 0, Math.PI * 2);
    ctx.fill();
  }
  ctx.globalAlpha = 1;
}

export function updateSnowfall(enabled: boolean, intensity: number) {
  activeEnabled = enabled;
  activeIntensity = Math.max(0, Math.min(100, Math.round(intensity)));
  reconcileSnowfall();
}

window.addEventListener('resize', resizeCanvas);
