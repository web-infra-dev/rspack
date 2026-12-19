import {
  anchor,
  clamp,
  curve,
  ease,
  flare,
  glow,
  label,
  line,
  mix,
  orange,
  plane,
  point,
  random,
  type Context,
  type Frame,
  type Point,
} from './graphics';

const icons = [
  ['Arrow', 'M3 12h18m-8-8 8 8-8 8'],
  ['Cloud', 'M6 19a4 4 0 0 1-1-8 7 7 0 0 1 14-1 4.5 4.5 0 0 1-1 9Z'],
  ['Star', 'M12 2l3 6 7 1-5 5 1 7-6-3-6 3 1-7-5-5 7-1Z'],
  ['Bolt', 'M14 2 4 14h7l-1 8 10-12h-7Z'],
  ['Moon', 'M20 15A9 9 0 0 1 9 3a9.5 9.5 0 1 0 11 12Z'],
  ['Heart', 'M12 21 3 12C-2 4 7 0 12 7 17 0 26 4 21 12Z'],
  ['Search', 'M17 10a7 7 0 1 1-14 0 7 7 0 1 1 14 0m-2 5 6 6'],
];

function token(c: Context, name: string, path: Path2D, lit: boolean) {
  c.save();
  const color = lit ? orange : '#b6b6bc';
  c.translate(-76, -19);
  c.scale(1.5, 1.5);
  c.lineWidth = 1.5;
  c.strokeStyle = color;
  if (lit) {
    c.fillStyle = color;
    c.fill(path);
  } else c.stroke(path);
  c.restore();
  label(
    c,
    name,
    22 + (name.length - 4) * 11,
    1,
    37,
    lit ? '#ff9e59' : '#dfdfdf',
  );
}

// Sample the actual letterforms once. Each shard belongs to a particular
// point on a glyph, so rewinding the shake reconstructs the text exactly.
function exportsGeometry() {
  const surface = document.createElement('canvas');
  surface.width = 248;
  surface.height = 64;
  const ctx = surface.getContext('2d', { willReadFrequently: true })!;
  ctx.translate(94, 32);
  return icons.map(([name, svg], i) => {
    const path = new Path2D(svg);
    ctx.clearRect(-94, -32, 248, 64);
    token(ctx, name, path, false);
    const { data } = ctx.getImageData(0, 0, 248, 64);
    const shards = [];
    for (let y = 0; y < 64; y += 2) {
      for (let x = 0; x < 248; x += 2) {
        const seed = y * 248 + x;
        if (data[seed * 4 + 3] < 48) continue;
        shards.push({
          x: x - 94,
          y: y - 32,
          speed: random(seed + i),
          drift: random(-seed + i) - 0.5,
        });
      }
    }
    return { name, path, shards };
  });
}

export const launch = 5.5;

export function namespace(entry: HTMLElement) {
  const read = entry.querySelector<HTMLElement>('[data-read]')!;
  const source = entry.querySelector<HTMLElement>('[data-bolt]')!;
  const exports = exportsGeometry();

  return (frame: Frame) => {
    const { c, p, portrait } = frame;
    const turn = ease(p, 0.05, 1.06);
    const lift = ease(p, 4.06, 4.9);
    const pop = ease(p, 4.86, launch);
    const fade = 1 - ease(p, 4.28, 5.08);
    plane(
      frame,
      entry,
      portrait ? 14 * turn : -263 * turn,
      portrait ? -345 * turn : -55 * turn,
      1 - turn * 0.16,
      turn * (portrait ? 18 : 36),
      turn * 14,
      fade,
      ease(p, 0.35, 1.24),
    );
    source.style.opacity = String(1 - ease(p, 4.06, 4.25));
    if (p < 0.8 || p >= launch) return;

    const origin = anchor(frame, read);
    const from = anchor(frame, source);
    const focus: Point = portrait ? [0, 156] : [296, 0];
    const tap = ease(p, 0.8, 1.27);
    flare(c, origin, 17 * tap * fade);
    exports.forEach(({ name, path, shards }, i) => {
      const chosen = name === 'Bolt';
      const row = i - 3;
      const delay = Math.abs(row) * 0.09;
      const fan = ease(p, 0.94 + delay, 1.97 + delay);
      if (!fan) return;
      const noise = random(i) * 0.19;
      const vibration = ease(p, 2.39 + noise, 3.23 + noise);
      const fall = ease(p, 3.02 + noise, 4.13 + noise);
      const vanish = chosen ? 0 : fall;
      if (vanish >= 1) return;
      const depth = 1 / (1 + 0.047 * row);
      const end: Point = [
        focus[0] + row * (portrait ? -26 : 33),
        focus[1] + row * (portrait ? 94 : 90) * depth,
      ];
      const pos = point(origin, end, fan);
      const jitter = chosen ? 0 : vibration * (1 - vanish);
      pos[0] += jitter * 10 * Math.sin(p * 164 + i);
      pos[1] += jitter * 5 * Math.cos(p * 137 + i);
      const size = fan * depth;
      const tip: Point = [pos[0] - size * 95, pos[1]];
      c.save();
      c.globalAlpha = fade * fan * (1 - vanish);
      c.beginPath();
      c.moveTo(...origin);
      c.bezierCurveTo(
        origin[0] + (portrait ? -224 : 200) * fan,
        origin[1] + (portrait ? 100 : 0) * fan,
        tip[0] - (portrait ? 200 : 178) * fan,
        tip[1],
        ...tip,
      );
      c.strokeStyle = chosen ? '#ff8533' : '#aaaaac72';
      c.lineWidth = chosen ? 2 : 1.2;
      c.stroke();
      c.restore();

      if (chosen && p > 4.06) {
        // The literal leaves the source and meets the surviving export.
        const end = point(focus, [0, 0], pop);
        const text = curve(
          from,
          [from[0] + 45, from[1] - 96],
          [focus[0] - 140, focus[1] - 105],
          end,
          lift,
        );
        c.save();
        c.globalAlpha = ease(p, 4.06, 4.18);
        c.translate(...text);
        const boost = 1 + 0.44 * Math.sin(lift * Math.PI) + pop * 1.4;
        c.scale(boost, boost);
        flare(c, [0, 0], 13 + 10 * pop);
        label(c, 'Bolt', 0, 0, 38, '#ffe1b5');
        c.restore();
      }

      c.save();
      c.translate(...pos);
      c.transform(size, -row * 0.018 * size, 0, size, 0, 0);
      c.globalAlpha =
        fan * (chosen ? 1 - ease(lift, 0.73, 1) : 1 - ease(vanish, 0, 0.36));
      if (chosen) glow(c, 0, 0, 165, '#fc580033');
      token(c, name, path, chosen);
      if (vanish > 0) {
        for (const shard of shards) {
          const t = clamp(vanish * 1.18 - 0.18 * shard.speed);
          c.globalAlpha = fan * ease(vanish, 0, 0.17) * (1 - t);
          c.fillStyle = shard.speed > 0.76 ? '#ff8838' : '#f9dfcc';
          const x = shard.x + shard.drift * t * 370;
          const y = shard.y + (shard.speed - 0.6) * t * 250 + t * t * 170;
          c.fillRect(x, y, 2.2, 2.2 + t * 4);
        }
      }
      c.restore();
    });
  };
}
