type Particle = { x: number; y: number; r: number; vx: number; vy: number; alpha: number };
type Frame = { width: number; height: number; dpr: number; time: number; x: number; y: number; opacity: number };

const margin = 8;
const vertex = '#version 300 es\n' + [
  'layout(location=0) in vec4 orbit;',
  'layout(location=1) in vec2 particle;',
  'uniform vec2 bounds;',
  'uniform vec2 viewport;',
  'uniform vec2 mouse;',
  'uniform float elapsed;',
  'uniform float ratio;',
  'out float radius;',
  'out float diameter;',
  'out float alpha;',
  'void main() {',
  '  vec2 position = mod(orbit.xy * bounds + orbit.zw * elapsed, bounds);',
  '  position += vec2(8.0) + mouse * 0.22 * particle.x;',
  '  gl_Position = vec4((position * ratio / viewport * 2.0 - 1.0) * vec2(1.0,-1.0), 0.0, 1.0);',
  '  radius = particle.x * ratio;',
  '  diameter = ceil(2.0 * radius + 2.0);',
  '  gl_PointSize = diameter;',
  '  alpha = particle.y;',
  '}',
].join('\n');

const fragment = '#version 300 es\n' + [
  'precision highp float;',
  'uniform float opacity;',
  'in float radius;',
  'in float diameter;',
  'in float alpha;',
  'out vec4 color;',
  'void main() {',
  '  float distance = length(gl_PointCoord - 0.5) * diameter;',
  '  float coverage = clamp(radius + 0.5 - distance, 0.0, 1.0);',
  '  color = vec4(226.0/255.0, 232.0/255.0, 240.0/255.0, alpha * opacity * coverage);',
  '}',
].join('\n');

function compile(gl: WebGL2RenderingContext, type: number, source: string) {
  const shader = gl.createShader(type);
  if (!shader) return null;
  gl.shaderSource(shader, source);
  gl.compileShader(shader);
  if (gl.getShaderParameter(shader, gl.COMPILE_STATUS)) return shader;
  gl.deleteShader(shader);
  return null;
}

function particleProgram(gl: WebGL2RenderingContext) {
  const program = gl.createProgram();
  const vs = compile(gl, gl.VERTEX_SHADER, vertex);
  const fs = compile(gl, gl.FRAGMENT_SHADER, fragment);
  if (!program || !vs || !fs) return null;
  gl.attachShader(program, vs);
  gl.attachShader(program, fs);
  gl.linkProgram(program);
  gl.deleteShader(vs);
  gl.deleteShader(fs);
  if (gl.getProgramParameter(program, gl.LINK_STATUS)) return program;
  gl.deleteProgram(program);
  return null;
}

function gpuDust(canvas: HTMLCanvasElement, gl: WebGL2RenderingContext, particles: Particle[]) {
  const program = particleProgram(gl);
  const buffer = gl.createBuffer();
  if (!program || !buffer) return;
  gl.useProgram(program);
  gl.bindBuffer(gl.ARRAY_BUFFER, buffer);
  gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(particles.flatMap(({ x, y, vx, vy, r, alpha }) => [x, y, vx, vy, r, alpha])), gl.STATIC_DRAW);
  gl.enableVertexAttribArray(0);
  gl.vertexAttribPointer(0, 4, gl.FLOAT, false, 24, 0);
  gl.enableVertexAttribArray(1);
  gl.vertexAttribPointer(1, 2, gl.FLOAT, false, 24, 16);
  gl.enable(gl.BLEND);
  gl.blendFuncSeparate(gl.SRC_ALPHA, gl.ONE_MINUS_SRC_ALPHA, gl.ONE, gl.ONE_MINUS_SRC_ALPHA);
  let previousX = 0;
  let previousY = 0;
  let previousOpacity = 0;
  const locations = Object.fromEntries(['bounds', 'viewport', 'mouse', 'elapsed', 'ratio', 'opacity'].map((name) => [name, gl.getUniformLocation(program, name)]));
  return ({ width, height, dpr, time, x, y, opacity }: Frame, resized: boolean) => {
    if (resized) {
      gl.viewport(0, 0, canvas.width, canvas.height);
      gl.uniform2f(locations.bounds, width, height);
      gl.uniform2f(locations.viewport, canvas.width, canvas.height);
      gl.uniform1f(locations.ratio, dpr);
    }
    gl.clear(gl.COLOR_BUFFER_BIT);
    if (!opacity) return;
    if (resized || x !== previousX || y !== previousY) {
      gl.uniform2f(locations.mouse, x, y);
      previousX = x;
      previousY = y;
    }
    gl.uniform1f(locations.elapsed, time);
    if (resized || opacity !== previousOpacity) {
      gl.uniform1f(locations.opacity, opacity);
      previousOpacity = opacity;
    }
    gl.drawArrays(gl.POINTS, 0, particles.length);
  };
}

function canvasDust(canvas: HTMLCanvasElement, particles: Particle[]) {
  const ctx = canvas.getContext('2d')!;
  return ({ width, height, dpr, time, x, y, opacity }: Frame, resized: boolean) => {
    if (resized) ctx.setTransform(dpr, 0, 0, dpr, margin * dpr, margin * dpr);
    ctx.clearRect(-margin, -margin, width + 2 * margin, height + 2 * margin);
    if (!opacity) return;
    ctx.fillStyle = '#e2e8f0';
    for (const particle of particles) {
      const px = particle.x * width + particle.vx * time;
      const py = particle.y * height + particle.vy * time;
      ctx.globalAlpha = particle.alpha * opacity;
      ctx.beginPath();
      ctx.arc(px - width * Math.floor(px / width) + x * .22 * particle.r,
        py - height * Math.floor(py / height) + y * .22 * particle.r, particle.r, 0, Math.PI * 2);
      ctx.fill();
    }
  };
}

export function initDust(canvas: HTMLCanvasElement) {
  const particles = Array.from({ length: 58 }, (): Particle => ({
    x: Math.random(), y: Math.random(), r: Math.random() * 1.1 + .3,
    vx: (Math.random() - .5) * .14, vy: -Math.random() * .12 - .02, alpha: Math.random() * .45 + .1,
  }));
  let element = canvas;
  let previous: Frame | undefined;
  const gl = canvas.getContext('webgl2', { alpha: true, antialias: false, depth: false, stencil: false });
  let render = gl && gpuDust(canvas, gl, particles);

  function fallback() {
    if (gl && element === canvas) {
      const replacement = canvas.cloneNode() as HTMLCanvasElement;
      canvas.replaceWith(replacement);
      element = replacement;
    }
    element.dataset.backend = 'canvas2d';
    previous = undefined;
    render = canvasDust(element, particles);
  }

  if (render) canvas.dataset.backend = 'webgl2';
  else fallback();

  canvas.addEventListener('webglcontextlost', () => {
    const frame = previous;
    fallback();
    if (frame) paint(frame);
  }, { once: true });

  function paint(frame: Frame) {
    const resized = !previous || frame.width !== previous.width || frame.height !== previous.height || frame.dpr !== previous.dpr;
    if (resized) {
      const width = frame.width + 2 * margin;
      const height = frame.height + 2 * margin;
      element.width = Math.ceil(width * frame.dpr);
      element.height = Math.ceil(height * frame.dpr);
      element.style.width = width + 'px';
      element.style.height = height + 'px';
    }
    if (resized || frame.opacity || previous?.opacity) render!(frame, resized);
    previous = frame;
  }

  return paint;
}
