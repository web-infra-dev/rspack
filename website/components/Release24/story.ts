import {
  bolt,
  box,
  clamp,
  ease,
  glow,
  label,
  line,
  mix,
  orange,
  random,
  type Context,
  type Point,
} from './graphics';
import { barrels, graph, namespace } from './modules';

function calls(c: Context, p: number) {
  const start = ease(p, 3.4, 3.87);
  const end = ease(p, 3.98, 4.27);
  // Preserve one call's position while its wrapper breaks away.
  for (let i = -5; i <= 5; i++) {
    const offset = Math.abs(i);
    const y = i * 54;
    const t = ease(p, 3.79 + offset * 0.05, 4.1 + offset * 0.05);
    const name = ['react.useState', 'utils.format', 'react.useRef'][offset % 3];
    const argument = ['(0)', '(value)', '(null)'][offset % 3];
    const size = i === 0 ? 39 : 24;
    const advance = size * 0.6;
    const center = (-(argument.length - 2 * (1 - t)) * advance) / 2;
    c.save();
    c.translate(0, y * start);
    c.globalAlpha *= i === 0 ? 1 : start * (1 - offset * 0.18);
    if (!i) glow(c, 0, 0, 220, '#ff6f001c');
    label(c, name, center, 0, size);
    label(
      c,
      argument,
      center + ((name.length + argument.length) / 2 + (1 - t)) * advance,
      0,
      size,
      '#ffc397',
    );
    c.globalAlpha *= 1 - t;
    label(
      c,
      '(0,',
      center - (name.length / 2 + 2 + t) * advance,
      -t * t * 64,
      size * (1 + t),
      orange,
    );
    label(
      c,
      ')',
      center + (name.length / 2 + 0.5) * advance,
      -t * t * 80,
      size * (1 + t),
      orange,
    );
    c.restore();
  }
  if (end > 0) {
    c.save();
    c.globalAlpha *= end;
    for (let i = 0; i < 60; i++) {
      const x = (random(i) - 0.5) * 610;
      const y = (random(-i) - 0.5) * 520;
      c.fillStyle = '#ff74277d';
      c.fillRect(x, y - 83 * end, 2, 6);
    }
    c.restore();
  }
}

function assets(c: Context, p: number, time: number) {
  const spread = ease(p, 4.43, 4.94);
  const emit = ease(p, 5.28, 5.84);
  const bypass = ease(p, 5.79, 6.05);
  for (const side of [-1, 1]) {
    c.save();
    c.translate(-188 * emit, side * 122 * spread);
    c.transform(
      1,
      -0.2 * (1 - emit),
      0.5 * (1 - emit),
      0.73 + 0.27 * emit,
      0,
      0,
    );
    const color = side < 0 ? orange : '#87c6ff';
    const w = mix(416, 178, emit);
    const h = mix(205, 96, emit);
    glow(c, 0, 0, 200, color + '20');
    box(c, 0, 0, w, h, color, '#151515e0');
    const name = side < 0 ? 'main.js' : 'main.css';
    label(c, name, 0, mix(-65, 0, emit), 23, color);
    c.globalAlpha *= 1 - emit;
    const count = side < 0 ? 19 : 5;
    for (let i = 0; i < count; i++) {
      const x = (i / (count - 1) - 0.5) * 332;
      const y = (random(i) - 0.5) * 30;
      line(
        c,
        [
          [x, -20],
          [x + y, 30],
        ],
        color + '89',
      );
      box(c, x, -20, 7, 7, color, color);
      box(c, x + y, 30, 7, 7, color, color);
    }
    label(c, side < 0 ? 'source-map' : 'cheap-module-source-map', 0, 70, 20);
    c.restore();
  }

  if (!emit) return;
  c.save();
  c.globalAlpha *= emit;
  // Both routes leave the assets in place. Only the disk path moves.
  const via = mix(-72, 72, bypass);
  for (const side of [-1, 1]) {
    const vertices: Point[] = [
      [-99, side * 122],
      [-54, side * 122],
      [-2, via],
      [103, via],
      [171, 0],
      [220, 0],
    ];
    line(c, vertices, side > 0 ? '#87c6ff' : orange, 2);
    const t = ((((time + side * 0.31) % 1) + 1) % 1) * 5;
    const j = Math.floor(t);
    const from = vertices[j],
      to = vertices[j + 1];
    glow(
      c,
      mix(from[0], to[0], t - j),
      mix(from[1], to[1], t - j),
      19,
      side > 0 ? '#87c6ff' : orange,
    );
  }
  for (const side of [-1, 1]) {
    const on = side > 0 === bypass > 0.5;
    box(
      c,
      45,
      side * 72,
      124,
      64,
      on ? orange : '#827f7b',
      on ? '#44220e' : '#171615',
    );
    label(
      c,
      side > 0 ? 'Rust' : 'Node.js',
      45,
      side * 72,
      22,
      on ? '#ffd8ae' : '#ada7a2',
    );
  }
  glow(c, 230, 0, 94, '#ff631333');
  box(c, 242, 0, 119, 99, '#ffb070');
  label(c, 'dist/', 242, 0, 23);
  c.restore();
}

function cache(c: Context, p: number, time: number) {
  const change = ease(p, 6.57, 6.97);
  const focus = ease(p, 7.29, 7.74);
  c.save();
  c.translate(0, 20);
  c.scale(1 + focus, 1 + focus);
  c.globalAlpha *= 1 - focus;
  graph(c, p, time, true);
  c.restore();
  c.save();
  c.globalAlpha *= 1 - focus;
  const key =
    change < 0.5
      ? 'Bolt'.slice(0, 4 - Math.round(change * 8))
      : 'Cloud'.slice(0, Math.round((change - 0.5) * 10));
  label(c, `const key = '${key}'`, 0, -231, 28, orange);
  label(c, "cache: { type: 'persistent' }", 0, 244, 20, '#ecbb9d');
  c.restore();

  if (!focus) return;
  c.save();
  c.globalAlpha *= focus;
  const renew = ease(p, 7.72, 8.02);
  const y = -60;
  for (const side of [-1, 1]) {
    const x = side * 151;
    line(
      c,
      [
        [0, -165],
        [0, 66],
        [x, 66],
        [x, 145],
      ],
      '#f27c36',
      2,
    );
    const t = time % 1;
    glow(c, x * t, 66, 24, '#ff6813be');
    box(c, x, 156, 204, 80, '#ab7652');
    label(c, side < 0 ? 'Client' : 'SSR', x, 156, 24);
  }
  label(c, 'theme.less', 0, -191, 24);
  glow(c, 0, y, 197, '#ff701c3d');
  box(c, 0, y, 302, 136, orange, '#311709');
  label(c, 'less-loader', 0, y - 22, 30);
  label(
    c,
    `cache.version = '${renew > 0.5 ? 'v2' : 'v1'}'`,
    0,
    y + 24,
    21,
    '#ffad75',
  );
  glow(c, 0, y, 154, `rgba(255,100,24,${4 * renew * (1 - renew)})`);
  c.restore();
}

function update(c: Context, p: number, time: number) {
  const hot = ease(p, 8.77, 9.05);
  const spin = time * 0.3;
  for (let i = 0; i < 3; i++) {
    c.save();
    c.rotate(spin + i * 1.05);
    c.beginPath();
    c.ellipse(0, 0, 211, 119, 0, 0, 2 * Math.PI);
    c.strokeStyle = '#ff943d65';
    c.lineWidth = 1;
    c.stroke();
    const x = 211 * Math.cos(spin * 4 + i);
    const y = 119 * Math.sin(spin * 4 + i);
    glow(c, x, y, 27, '#ff7119');
    c.fillStyle = '#fff1c3';
    c.fillRect(x - 3, y - 3, 6, 6);
    c.restore();
  }
  glow(c, 0, 0, 171, '#ff722451');
  if (hot < 0.5) bolt(c, 1 - hot * 1.5);
  else {
    c.save();
    c.scale(1.5 * hot - 0.5, 1.5 * hot - 0.5);
    c.beginPath();
    c.moveTo(-55, 48);
    c.bezierCurveTo(-116, 48, -111, -28, -55, -28);
    c.bezierCurveTo(-38, -103, 52, -102, 66, -23);
    c.bezierCurveTo(119, -16, 110, 48, 62, 48);
    c.closePath();
    c.fillStyle = '#ffac37';
    c.shadowBlur = 44;
    c.shadowColor = orange;
    c.fill();
    c.restore();
  }
  label(
    c,
    hot > 0.5
      ? "const { Cloud } = require('./icons')"
      : "import { Bolt } from './icons'",
    0,
    -257,
    24,
  );
  label(c, "hot.accept('./icons', () => render())", 0, 257, 22, orange);
}

export function story(c: Context, p: number, time: number, open: number) {
  // Scenes overlap for part of a viewport. All transitions are pure functions
  // of scroll position so even a jump or a reverse scroll is deterministic.
  function draw(alpha: number, render: () => void, scale = 1) {
    if (alpha <= 0) return;
    c.save();
    c.globalAlpha = clamp(alpha);
    c.scale(scale, scale);
    render();
    c.restore();
  }
  draw(ease(p, 0.38, 0.74) * (1 - ease(p, 1.5, 1.61)), () => namespace(c, p));
  draw(ease(p, 1.52, 1.71) * (1 - ease(p, 2.55, 2.79)), () =>
    barrels(c, p, time),
  );
  draw(
    ease(p, 2.52, 2.74) * (1 - ease(p, 3.34, 3.61)),
    () => graph(c, p, time),
    1 + ease(p, 3.34, 3.65),
  );
  draw(ease(p, 3.37, 3.62) * (1 - ease(p, 4.36, 4.65)), () => calls(c, p));
  draw(ease(p, 4.36, 4.65) * (1 - ease(p, 6.36, 6.65)), () =>
    assets(c, p, time),
  );
  draw(ease(p, 6.36, 6.65) * (1 - ease(p, 8.3, 8.64)), () => cache(c, p, time));
  draw(ease(p, 8.3, 8.64) * open, () => update(c, p, time));
}
