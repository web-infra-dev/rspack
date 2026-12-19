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

export function charge(
  { c, time }: Frame,
  center: Point,
  power: number,
  burst: number,
) {
  if (power <= 0 || burst >= 1) return;
  c.save();
  c.translate(...center);
  c.globalCompositeOperation = 'lighter';
  c.globalAlpha = power * (1 - burst);
  for (let i = 0; i < 96; i++) {
    const angle = random(i) * Math.PI * 2 + time * 0.2;
    const radius =
      (1 - power) * random(-i) * 218 +
      14 +
      random(i + 112) * 51 +
      burst * burst * 920;
    const a = Math.cos(angle),
      b = Math.sin(angle);
    const length = 2 + (1 - power) * random(i) * 22 + burst * 75;
    line(
      c,
      [
        [a * radius, b * radius],
        [a * (radius + length), b * (radius + length)],
      ],
      i % 4 === 0 ? '#fff2b6' : '#ff7426a6',
      0.65 + random(i) * 1.2,
    );
  }
  for (let i = 0; i < 3; i++) {
    const r =
      26 + (3 - i) * (1 - power) * 59 + i * 9 + burst * burst * (540 + i * 124);
    c.beginPath();
    c.arc(0, 0, r, time * (i + 1) * 0.5 + i, time * (i + 1) * 0.5 + i + 5.4);
    c.lineWidth = i === 0 ? 2 : 1;
    c.strokeStyle = i === 0 ? '#fff5cecc' : '#fe70268c';
    c.stroke();
  }
  // Leave the text readable until the moment the light bursts through it.
  c.globalAlpha *= 0.28 + 0.72 * ease(burst, 0, 0.45);
  flare(c, [0, 0], mix(16, 40, power) + burst * 132);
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
