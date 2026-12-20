import { ease, glow, label, orange, random, type Context } from './graphics';
import { loaderCache } from './loader';
import { diskOutput } from './output';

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
    // Keep the top row's fragments below the pinned explanation.
    const lift = t * t * Math.min(80, y + 280);
    label(
      c,
      '(0,',
      center - (name.length / 2 + 2 + t) * advance,
      -lift * 0.8,
      size * (1 + t),
      orange,
    );
    label(
      c,
      ')',
      center + (name.length / 2 + 0.5) * advance,
      -lift,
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
      const y = (random(-i) - 0.5) * 440;
      c.fillStyle = '#ff74277d';
      c.fillRect(x, y - 65 * end, 2, 6);
    }
    c.restore();
  }
}

export function story(c: Context, p: number, portrait: boolean) {
  if (p < 4.5) calls(c, p);
  else if (p < 6) diskOutput(c, p, portrait);
  else loaderCache(c, p, portrait);
}
