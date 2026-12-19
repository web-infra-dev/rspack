import {
  ease,
  flare,
  glow,
  line,
  mix,
  random,
  type Frame,
  type Point,
} from './graphics';

// The bright stars have a diffuse halo and a small diffraction spike.
// A change in camera depth stretches distant pinpoints into short streaks.
export function space(
  { c, time, width, height }: Frame,
  depth: number,
  brightness: number,
  speed: number,
) {
  if (!brightness) return;
  c.save();
  c.globalCompositeOperation = 'lighter';
  for (let i = 1; i <= 165; i++) {
    const z = 0.35 + ((random(i) * 4 + 120 - depth) % 4);
    const x = ((random(-i) - 0.5) * width * 3) / z;
    const y = ((random(i + 192) - 0.5) * height * 3) / z;
    if (Math.abs(x) > width * 0.54 || Math.abs(y) > height * 0.54) continue;
    const star = i % 11 === 0;
    const size = (star ? 4 : 1.7) / Math.sqrt(z);
    c.globalAlpha =
      brightness *
      ease(z, 0.35, 0.72) *
      (1 - ease(z, 3.4, 4.35)) *
      (0.72 + 0.26 * Math.sin(time + i));
    const clearance = Math.max(
      Math.abs(y) / height,
      (Math.abs(x) / width) * 0.56,
    );
    c.globalAlpha *= mix(
      0.16,
      1,
      ease(clearance, 0.12, 0.27) + speed * (1 - ease(clearance, 0.12, 0.27)),
    );
    if (star) {
      glow(c, x, y, size * 16, i % 2 ? '#b7caff4a' : '#ffd6a35e');
      glow(c, x, y, size * 4, '#ffead79b');
      line(
        c,
        [
          [x - size * 5, y],
          [x + size * 5, y],
        ],
        '#fff9ee94',
        0.8,
      );
      line(
        c,
        [
          [x, y - size * 5],
          [x, y + size * 5],
        ],
        '#ffffff70',
        0.8,
      );
    }
    const tail = 1 + (speed * 0.16) / z;
    line(
      c,
      [
        [x, y],
        [x * tail + 0.3, y * tail + 0.3],
      ],
      star ? '#fffbee' : '#dfdeeaac',
      size,
    );
  }
  c.restore();
}

// Gather light along the resolved path before the camera crosses it.
export function charge(
  { c, portrait }: Frame,
  center: Point,
  power: number,
  dive: number,
) {
  if (!power || dive === 1) return;
  c.save();
  c.translate(...center);
  c.globalCompositeOperation = 'lighter';
  const strength = power * (1 - ease(dive, 0.4, 1));
  const width = portrait ? 93 : 136;
  c.globalAlpha = strength;
  glow(c, 0, 0, width * 1.5, '#ff640030');
  for (let i = 0; i < 54; i++) {
    const angle = random(i) * 2 * Math.PI;
    const radius = width * (0.68 + random(-i) * 1.26) * (1 - 0.92 * power) + 12;
    const x = Math.cos(angle) * radius * 1.6;
    const y = Math.sin(angle) * radius;
    c.globalAlpha = strength * (0.24 + random(54 + i) * 0.66);
    line(
      c,
      [
        [x, y],
        [x * 1.16, y * 1.16],
      ],
      i % 3 === 0 ? '#fff0be' : '#ff812c',
      1,
    );
  }
  c.globalAlpha = strength;
  c.scale(1 + 3 * dive, 0.27 + 0.65 * dive);
  flare(c, [0, 0], 9 + 24 * power + 41 * dive);
  c.restore();
}

// A set of tapered filaments traces the path of the one surviving export.
export function comet(
  { c, time }: Frame,
  path: (t: number) => Point,
  progress: number,
  intensity: number,
) {
  if (!intensity) return;
  const head = path(progress);
  c.save();
  c.globalCompositeOperation = 'lighter';
  const points = Array.from({ length: 57 }, (_, i) =>
    path(Math.max(0, progress - i / 74)),
  );
  for (let strand = 0; strand < 27; strand++) {
    const phase = random(strand) * Math.PI * 2 + time * 0.5;
    c.beginPath();
    for (let i = 0; i < points.length; i++) {
      const [x, y] = points[i];
      const spread = (strand === 0 ? 0 : random(-strand)) * i * 1.38;
      const phaseShift = phase + i * 0.12;
      c.lineTo(
        x + spread * Math.cos(phaseShift),
        y + spread * Math.sin(phaseShift),
      );
    }
    const tail = points[points.length - 1];
    const fade = c.createLinearGradient(...head, ...tail);
    fade.addColorStop(0, strand === 0 ? '#fffcd6' : '#ff792c');
    fade.addColorStop(0.6, '#ff550042');
    fade.addColorStop(1, '#ff410000');
    c.globalAlpha = intensity * (strand === 0 ? 1 : 0.51);
    c.strokeStyle = fade;
    c.lineWidth = strand === 0 ? 3 : 1;
    c.stroke();
  }
  for (let i = 0; i < points.length; i += 2) {
    c.globalAlpha = intensity * (1 - i / points.length) * 0.45;
    glow(c, ...points[i], 34, '#ff500054');
  }
  c.globalAlpha = intensity;
  flare(c, head, 24);
  c.fillStyle = '#fffae4';
  c.beginPath();
  c.arc(...head, 6, 0, 2 * Math.PI);
  c.fill();
  c.restore();
}
