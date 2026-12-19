import {
  ease,
  flare,
  glow,
  point,
  random,
  type Frame,
  type Point,
} from './graphics';

// The vanishing point is shared by the stars, the light trail and the
// approaching file. Bank in opposite directions, then level out for Bolt.
export function horizon({ portrait }: Frame, index: number, t: number): Point {
  const side = 1 - index;
  const bank = side * Math.sin(Math.PI * t * 1.32);
  return [
    (portrait ? 82 : 186) * bank,
    -(portrait ? 152 : 96) * Math.sin(Math.PI * t),
  ];
}

function streaks(
  { c, width, height }: Frame,
  focus: Point,
  distance: number,
  speed: number,
) {
  // Project both ends of each exposure. A star close to the camera
  // travels much farther on screen than a star near the vanishing point.
  for (let i = 1; i <= 290; i++) {
    const z = (random(i) * 3 + 9 - distance) % 3;
    const x = (random(310 + i) - 0.5) * width * 1.42;
    const y = (random(-i) - 0.5) * height * 1.42;
    const far = 1 / (z + speed * (0.13 + random(i + 20) * 0.32));
    const near = 1 / Math.max(0.04, z);
    if (Math.abs(x * far) > width * 0.72 || Math.abs(y * far) > height * 0.74)
      continue;
    const k = random(2 * i);
    c.globalAlpha =
      speed * ease(z, 0, 0.34) * (1 - ease(z, 1.55, 3)) * (0.12 + 0.62 * k * k);
    const tailX = focus[0] + x * far,
      tailY = focus[1] + y * far;
    const dx = focus[0] + x * near,
      dy = focus[1] + y * near;
    const radius =
      ((0.5 + k) * Math.min(1.6, Math.sqrt(near))) / Math.hypot(x, y);
    c.fillStyle = i % 3 === 0 ? '#ff9550' : i % 4 === 0 ? '#adcbff' : '#fff3d9';
    c.beginPath();
    c.moveTo(tailX, tailY);
    c.lineTo(dx + y * radius, dy - x * radius);
    c.lineTo(dx - y * radius, dy + x * radius);
    c.fill();
    if (k > 0.91) glow(c, dx, dy, 12, '#ffe8c658');
  }
}

// Follow the selected export along a bundle of filaments. Sample the
// route in inverse depth, so the foreground sweeps past the camera while
// the far end stays attached to the module we are approaching.
export function passage(
  frame: Frame,
  index: number,
  phase: number,
  t: number,
  origin: Point,
  target: Point,
) {
  const { c, portrait, height } = frame;
  const speed = ease(phase, -0.31, 0.34) * (1 - ease(phase, 0.74, 1.22));
  const visible = ease(phase, -0.29, 0.03) * (1 - ease(phase, 1.62, 1.9));
  if (!visible) return;
  const focus = point(origin, target, ease(phase, 0.53, 1.4));
  const turn = [1, -1, 0.25][index] * (portrait ? 240 : 520);
  const rise = Math.min(height * 0.255, portrait ? 395 : 250);
  const travel = t * 4.2;
  function lane(q: number): Point {
    const angle = travel + 2.45 / (q + 0.42) - 0.82;
    return [
      focus[0] + q * turn * (0.59 * Math.sin(angle) - 0.14),
      focus[1] + q * rise * (1 + 0.15 * Math.cos(angle)),
    ];
  }

  c.save();
  c.globalCompositeOperation = 'lighter';
  if (speed > 0) {
    streaks(frame, focus, travel, speed);
    c.globalAlpha = speed;
    glow(c, focus[0] - turn * 0.56, focus[1] - 61, 405, '#717dff13');
    glow(c, ...focus, 375, '#ff61001d');
    flare(c, focus, 21);

    // More samples at the far end keep the crest smooth on high-DPI displays.
    const path = Array.from({ length: 97 }, (_, i) => {
      const q = 3 * (i / 96) ** 2;
      const [x, y] = lane(q);
      return { x, y, q, rotation: travel + 3 / (q + 0.28) };
    });
    c.lineJoin = 'round';
    for (let strand = 0; strand < 36; strand++) {
      const seed = random(strand + 15);
      const width = strand === 0 ? 0 : seed * seed * 133;
      const angle = random(strand + 2) * Math.PI * 2;
      c.beginPath();
      for (const { x, y, q, rotation } of path) {
        const a = angle + rotation;
        c.lineTo(
          x + q * width * Math.cos(a),
          y + q * width * Math.sin(a) * 0.49,
        );
      }
      if (strand === 0) {
        // A few translucent strokes give the core a soft bloom without
        // a full-screen blur or an extra render buffer.
        c.strokeStyle = '#ff4e00';
        for (const radius of [150, 98, 64, 42, 28, 18, 12, 8, 5]) {
          c.lineWidth = radius;
          c.globalAlpha = (speed * 1.15) / radius;
          c.stroke();
        }
      }
      c.lineWidth = strand === 0 ? 2.4 : 1.15 - seed * 0.58;
      c.globalAlpha = speed * (strand === 0 ? 1 : 0.68 - seed * 0.52);
      c.strokeStyle =
        strand === 0 ? '#fff9c4' : strand % 5 === 0 ? '#ffb553' : '#fd5a0c';
      c.stroke();
    }
    for (let i = 0; i < 164; i++) {
      const z = (random(-i) * 3 + 9 - travel) % 3;
      if (z < 0.34) continue;
      const q = 1 / z;
      const [x, y] = lane(q);
      const size = q * (0.5 + random(i) * 1.5);
      c.globalAlpha = speed * ease(z, 0.34, 0.68) * (1 - ease(z, 1.8, 3));
      c.fillStyle = i % 4 === 0 ? '#fff5c5' : '#ff8124';
      c.fillRect(
        x + q * (random(i + 18) - 0.5) * 329,
        y + q * (random(i + 140) - 0.5) * 152,
        size,
        size * 2,
      );
    }
  }

  const chase = ease(phase, -0.15, 0.4) * (1 - ease(phase, 0.85, 1.62));
  // On the second barrel keep the name in flight as it passes through *.
  const head = point(focus, lane(1), chase);
  c.globalAlpha = visible;
  flare(c, head, 13 + 9 * chase);
  const size = index === 1 ? Math.max(chase, ease(phase, 0.38, 0.79)) : chase;
  if (size > 0) {
    const above = index === 1 ? ease(phase, 0.94, 1.56) : 0;
    traveler(frame, [head[0], head[1] - size * (65 - above * 110)], size);
  }
  c.restore();
}

export function traveler({ c, portrait }: Frame, at: Point, size: number) {
  c.save();
  c.translate(...at);
  c.scale(size, size);
  c.globalCompositeOperation = 'source-over';
  glow(c, 0, 0, 83, '#100700f0');
  c.font = `600 ${portrait ? 41 : 36}px "SFMono-Regular", "Liberation Mono", monospace`;
  c.textAlign = 'center';
  c.textBaseline = 'middle';
  c.shadowColor = '#ff6500';
  c.shadowBlur = 15;
  c.fillStyle = '#fff4dc';
  c.fillText('Bolt', 0, 0);
  c.restore();
}
