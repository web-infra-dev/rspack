import {
  bolt,
  clamp,
  ease,
  glow,
  label,
  orange,
  random,
  type Context,
} from './graphics';
import { loaderCache } from './loader';
import { diskOutput } from './output';
import { cachedGraph } from './modules';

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

function cache(c: Context, p: number) {
  const change = ease(p, 6.32, 6.67);
  c.save();
  c.translate(0, 20);
  cachedGraph(c, change);
  c.restore();
  const key =
    change < 0.5
      ? 'Bolt'.slice(0, 4 - Math.round(change * 8))
      : 'Cloud'.slice(0, Math.round((change - 0.5) * 10));
  label(c, `const key = '${key}'`, 0, -231, 28, orange);
  label(c, "cache: { type: 'persistent' }", 0, 244, 20, '#ecbb9d');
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

export function story(
  c: Context,
  p: number,
  time: number,
  open: number,
  portrait: boolean,
) {
  // Scenes overlap for part of a viewport. All transitions are pure functions
  // of scroll position so even a jump or a reverse scroll is deterministic.
  function draw(alpha: number, render: () => void) {
    if (alpha <= 0) return;
    c.save();
    c.globalAlpha = clamp(alpha);
    render();
    c.restore();
  }
  draw(ease(p, 3.44, 3.66) * (1 - ease(p, 4.36, 4.65)), () => calls(c, p));
  draw(ease(p, 4.36, 4.65) * (1 - ease(p, 5.84, 6.1)), () =>
    diskOutput(c, p, portrait),
  );
  draw(ease(p, 5.84, 6.1) * (1 - ease(p, 6.8, 7.07)), () => cache(c, p));
  draw(ease(p, 6.8, 7.07) * (1 - ease(p, 8.46, 8.7)), () =>
    loaderCache(c, p, portrait),
  );
  draw(ease(p, 8.46, 8.7) * open, () => update(c, p, time));
}
