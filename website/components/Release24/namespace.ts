import {
  anchor,
  clamp,
  curve,
  ease,
  flare,
  glow,
  label,
  mix,
  orange,
  plane,
  point,
  random,
  type Context,
  type Frame,
  type Point,
} from './graphics';
import { charge, comet } from './particles';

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

export const launch = 8;

export function namespace(entry: HTMLElement) {
  const read = entry.querySelector<HTMLElement>('[data-read]')!;
  const binding = entry.querySelector<HTMLElement>('[data-binding]')!;
  const source = binding.querySelector<HTMLElement>('[data-bolt]')!;
  const path = entry.querySelector<HTMLElement>('[data-import]')!;
  const prefix = entry.querySelector<HTMLElement>('[data-prefix]')!;
  const call = entry.querySelector<HTMLElement>('[data-call]')!;
  const exports = exportsGeometry();

  return (frame: Frame) => {
    const { c, p, portrait, unit } = frame;
    if (p >= launch) {
      entry.style.visibility = 'hidden';
      return;
    }

    const turn = ease(p, 0.05, 1.06);
    const lift = ease(p, 2.27, 3.36);
    const lock = ease(p, 3.05, 3.39);
    const release = ease(p, 3.74, 4.18);
    const jump = ease(p, 5.9, 7.04);
    const focus = ease(p, 6.18, 7.18);
    const dive = ease(p, 7.5, launch);
    const fade = 1 - ease(p, 5.89, 6.36);
    // In portrait the binding passes over the call on its way down.
    const crossingCall = portrait
      ? ease(lift, 0, 0.045) * (1 - ease(lift, 0.2, 0.34))
      : 0;
    const yaw = turn * (portrait ? 18 : 36) * (1 - focus);
    const pitch = turn * 14 * (1 - focus);
    const scale = mix(1 - turn * 0.16, 1.38, focus) / (1 - 0.93 * dive);
    const dx = path.offsetLeft + path.offsetWidth / 2 - entry.offsetWidth / 2;
    const dy = path.offsetTop + path.offsetHeight / 2 - entry.offsetHeight / 2;
    const x = mix((portrait ? 14 : -263) * turn, (-dx * scale) / unit, focus);
    const y = mix((portrait ? -345 : -55) * turn, (-dy * scale) / unit, focus);
    plane(
      frame,
      entry,
      x,
      y,
      scale,
      yaw,
      pitch,
      1 - ease(dive, 0.35, 0.95),
      ease(p, 0.35, 1.24) * fade,
    );
    path.style.setProperty('--enter', String(jump));
    prefix.style.opacity = String(1 - ease(p, 6.18, 6.92));
    call.style.opacity = String(fade * (1 - crossingCall));

    const slot: Point = portrait ? [0, 156] : [296, 0];
    const target: Point = [slot[0] + 22, slot[1]];
    binding.style.opacity = String(1 - release);
    if (lift > 0 && release < 1) {
      // The middle line shares the plane's pivot. Undo its rotation as the
      // line lifts and align the literal (not the center of the line) to Bolt.
      const offset =
        source.offsetLeft + source.offsetWidth / 2 - binding.offsetWidth / 2;
      const size = (39 * unit) / parseFloat(entry.style.fontSize);
      const arc = Math.sin(Math.PI * lift);
      const tx =
        (target[0] - x - (offset * size) / unit) * lift -
        (portrait ? 64 : 0) * arc;
      const ty = (target[1] - y) * lift - (portrait ? 0 : 20) * arc;
      const zoom = portrait
        ? mix(1, size / scale, ease(lift, 0.78, 1))
        : mix(1, size / scale, lift) + 0.18 * arc;
      binding.style.transform = `
        rotateX(${-pitch}deg) rotateY(${-yaw}deg)
        translate(${(tx * unit) / scale}px, ${(ty * unit) / scale}px)
        rotateY(${yaw * (1 - lift)}deg) rotateX(${pitch * (1 - lift)}deg)
        scale(${zoom})`;
      binding.style.setProperty('--hit', String(lift));
      flare(
        c,
        anchor(frame, source),
        lift * (16 + Math.sin(lock * Math.PI) * 20),
      );
    } else {
      binding.style.transform = '';
      binding.style.removeProperty('--hit');
    }
    if (p < 0.8) return;

    if (p > 5.9) {
      // Follow the surviving export into the original import specifier.
      const dest = anchor(frame, path);
      const travel = (t: number) =>
        curve(
          target,
          [target[0] + (portrait ? 235 : 108), target[1] - 95],
          [dest[0] + 144, dest[1] + (portrait ? 162 : -195)],
          dest,
          t,
        );
      comet(
        frame,
        travel,
        jump,
        ease(jump, 0, 0.25) * (1 - ease(p, 6.9, 7.26)),
      );
      charge(
        frame,
        dest,
        ease(p, 6.92, 7.5),
        ease(p, launch - 0.34, launch + 0.43),
      );
    }
    if (!fade) return;
    const origin = anchor(frame, read);
    const tap = ease(p, 0.8, 1.27);
    flare(c, origin, 17 * tap * fade * (1 - crossingCall));
    const passing = ease(lift, 0, 0.3) * (1 - ease(lift, 0.87, 1));
    exports.forEach(({ name, path, shards }, i) => {
      const chosen = name === 'Bolt';
      const row = i - 3;
      const delay = Math.abs(row) * 0.09;
      const fan = ease(p, 0.94 + delay, 1.97 + delay);
      if (!fan) return;
      const noise = random(i) * 0.19;
      const vibration = ease(p, 3.95 + noise, 4.79 + noise);
      const fall = ease(p, 4.58 + noise, 5.69 + noise);
      const vanish = chosen ? 0 : fall;
      if (vanish >= 1) return;
      const depth = 1 / (1 + 0.047 * row);
      const end: Point = [
        slot[0] +
          row * (portrait ? -26 : 33) +
          (portrait && !chosen ? 100 * passing : 0),
        slot[1] + row * (portrait ? 94 : 90) * depth,
      ];
      const pos = point(origin, end, fan);
      const jitter = chosen ? 0 : vibration * (1 - vanish);
      pos[0] += jitter * 10 * Math.sin(p * 164 + i);
      pos[1] += jitter * 5 * Math.cos(p * 137 + i);
      const size = fan * depth;
      const occupied = chosen
        ? ease(lift, 0.32, 0.97) * (1 - ease(release, 0.68, 1))
        : 0;
      const tip: Point = [pos[0] - size * (95 + 242 * occupied), pos[1]];
      c.save();
      c.globalAlpha =
        fade * fan * (1 - vanish) * (1 - 0.9 * passing) * (1 - crossingCall);
      c.beginPath();
      c.moveTo(...origin);
      c.bezierCurveTo(
        origin[0] + (portrait ? -224 : 200) * fan,
        origin[1] + (portrait ? 100 : 0) * fan,
        tip[0] - (portrait ? 200 * (1 - occupied) : 178) * fan,
        tip[1],
        ...tip,
      );
      c.strokeStyle = chosen ? '#ff8533' : '#aaaaac72';
      c.lineWidth = chosen ? 2 : 1.2;
      c.stroke();
      c.restore();

      c.save();
      c.translate(...pos);
      c.transform(size, -row * 0.018 * size, 0, size, 0, 0);
      c.globalAlpha =
        fan *
        (chosen
          ? (1 - ease(lift, 0.51, 0.85) + release) * fade
          : 1 - ease(vanish, 0, 0.36));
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
