import {
  box,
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

// Each module follows its file from the graph to the emitted method.
const files = [
  { name: 'main.tsx', ids: ['353', 'i'] },
  { name: 'app.tsx', ids: ['711', 'E'] },
  { name: 'fonts.ts', ids: ['784', 'x'] },
  { name: 'theme.ts', ids: ['495', 'R'] },
  { name: 'icons.ts', ids: ['193', 'w'] },
  { name: 'header.tsx', ids: ['602', 'Y'] },
  { name: 'colors.ts', ids: ['870', 'f'] },
  { name: 'view.tsx', ids: ['247', 'S'] },
  { name: 'paths.ts', ids: ['139', 'u'] },
  { name: 'bolt.tsx', ids: ['432', 'T'] },
  { name: 'menu.tsx', ids: ['297', 'k'] },
  { name: 'jsx.js', ids: ['710', 'H'] },
];
const route = [0, 4, 8, 9];
const branches = [
  [0, 1],
  [0, 2],
  [0, 3],
  [1, 7],
  [7, 5],
  [3, 6],
  [5, 10],
  [9, 11],
];
const chunkIds = [
  ['342', 'v'],
  ['635', 'z'],
  ['827', 'c'],
];

function moduleLayout(portrait: boolean): Point[] {
  const positions: Point[] = [
    [-459, 0],
    [-459, -194],
    [-459, 194],
    [-153, 194],
    [-153, 0],
    [153, -194],
    [153, 194],
    [-153, -194],
    [153, 0],
    [459, 0],
    [459, -194],
    [459, 194],
  ];
  return portrait ? positions.map(([x, y]) => [y * 1.21, x]) : positions;
}

// Positions of the three emitted files, with one row per module.
function outputLayout(portrait: boolean, group: number) {
  const size = portrait ? 32 : 25;
  const leading = portrait ? 41 : 49;
  const x = portrait ? 0 : (group - 1) * 438;
  const y = portrait ? (group - 1) * 336 - 31 : 0;
  const advance = size * 0.6;
  const left = x - 12.5 * advance;
  return { size, leading, x, y, left, advance };
}

function fileNode(
  { c, portrait, p }: Frame,
  i: number,
  [x, y]: Point,
  live: number,
) {
  const active = route.includes(i);
  const compact = ease(p, 2.96, 3.53);
  const width = mix(portrait ? 204 : 228, 40, compact);
  const height = mix(132, 36, compact);
  c.save();
  c.translate(x, y);
  if (active) glow(c, 0, 0, width * 0.95, '#fc550024');
  box(
    c,
    0,
    0,
    width,
    height,
    active ? '#ff8138' : '#57555a',
    active ? '#1b0e08' : '#101011',
  );
  if (compact > 0) {
    c.save();
    c.globalAlpha *= compact;
    if (active) flare(c, [0, 0], 9);
    else {
      c.fillStyle = '#9ca0aa';
      c.fillRect(-4, -4, 8, 8);
    }
    c.restore();
  }
  c.globalAlpha *= 1 - ease(compact, 0, 0.25);
  label(c, files[i].name, 0, -42, 21, active ? '#ff9d64' : '#ceccd0');
  if (i === 9) c.globalAlpha *= 1 - live;
  for (let row = 0; row < 5; row++) {
    const left = -width * 0.39 + (row % 3) * 9;
    const length = width * (0.32 + 0.38 * random(i * 13 + row));
    c.fillStyle = active ? '#d5743e' : '#615d5c';
    c.fillRect(left, -17 + row * 14, length * 0.25, 4);
    c.fillStyle = active ? '#e9cab296' : '#a09fa48f';
    c.fillRect(left + length * 0.25 + 6, -17 + row * 14, length * 0.58, 4);
  }
  c.restore();
}

// Keep the left edge of the key fixed. The method body follows the last
// digit in as the numeric ID contracts into the compact one.
function identifier(
  c: Context,
  [numeric, compact]: string[],
  x: number,
  y: number,
  size: number,
  t: number,
  suffix: string,
) {
  const step = size * 0.6;
  const width = mix(numeric.length, compact.length, t) * step;
  const pulse = t < 1 ? Math.sin(t * Math.PI) : 0;
  const swap = ease(t, 0.14, 0.8);
  c.save();
  flare(c, [x + width / 2, y], size * 0.52 * pulse);
  if (swap < 1) {
    c.save();
    c.globalAlpha *= 1 - swap;
    for (let i = 0; i < numeric.length; i++) {
      label(
        c,
        numeric[i],
        x + step * (0.5 + i * (1 - t)),
        y - size * swap * 0.42,
        size,
        '#ffba79',
      );
    }
    c.restore();
  }
  if (swap > 0) {
    c.save();
    c.globalAlpha *= swap;
    label(
      c,
      compact,
      x + step / 2,
      y + (1 - swap) * size * 0.42,
      size * (1 + pulse * 0.18),
      '#ff8638',
    );
    c.restore();
  }
  label(c, suffix, x + width + (step * suffix.length) / 2, y, size, '#e8e4df');
  c.restore();
}

function chunks({ c, portrait, p }: Frame) {
  for (const [group, ids] of chunkIds.entries()) {
    const { size, leading, x, y, left, advance } = outputLayout(
      portrait,
      group,
    );
    const fold = ease(p - group * 0.25, 7.97, 8.97);
    const titleSize = portrait ? 35 : 36;
    const titleY = y - (portrait ? 174 : 219);
    c.save();
    c.globalAlpha *= ease(p, 3.8, 4.35);
    identifier(
      c,
      ids,
      x - (3 - fold) * titleSize * 0.6,
      titleY,
      titleSize,
      fold,
      '.js',
    );

    const top = y - leading * 2.5;
    label(c, 'const', left + advance * 2.5, top, size, '#ff8647');
    label(c, '_rspack_modules = {', left + advance * 15.5, top, size);
    label(c, '}', left + advance / 2, y + leading * 2.5, size);

    for (let row = 0; row < 4; row++) {
      const i = 4 * group + row;
      const rowY = y + (row - 1.5) * leading;
      const t = ease(p - i * 0.12, 5.21, 6.26);
      c.save();
      c.globalAlpha *= ease(p - row * 0.07, 4.04, 4.46);
      identifier(c, files[i].ids, left + advance * 2, rowY, size, t, '() {},');
      const comment = '// ' + files[i].name;
      label(
        c,
        comment,
        left + (12 + comment.length / 2) * advance,
        rowY,
        size,
        route.includes(i) ? '#efaf80' : '#88878c',
      );
      c.restore();
    }
    c.restore();
  }

  c.save();
  c.globalAlpha *= ease(p, 4.31, 4.85);
  const offset = portrait ? 487 : 230;
  for (const [i, option] of ['moduleIds', 'chunkIds'].entries()) {
    const t = i ? ease(p, 7.94, 8.52) : ease(p, 5.18, 5.76);
    const y = offset + i * 47;
    const size = portrait ? 30 : 29;
    const step = size * 0.6;
    label(c, option + ':', -(4 + option.length / 2) * step, y, size, '#ddd9d5');
    // Roll the two values through a single line so they never overprint.
    c.save();
    c.beginPath();
    c.rect(-3 * step, y - 0.7 * size, 17 * step, 1.4 * size);
    c.clip();
    const alpha = c.globalAlpha;
    c.globalAlpha = alpha * (1 - t);
    label(c, "'deterministic'", 5 * step, y - t * size * 1.4, size);
    c.globalAlpha = alpha * t;
    label(
      c,
      "'compact-hashed'",
      5.5 * step,
      y + (1 - t) * size * 1.4,
      size,
      orange,
    );
    c.restore();
  }
  c.restore();
}

export function modules(frame: Frame, leaf: HTMLElement) {
  const { p, c, unit, time, portrait } = frame;
  if (p >= 4.38) {
    leaf.style.visibility = 'hidden';
    chunks(frame);
    return;
  }
  const graph = moduleLayout(portrait);
  const pull = ease(p, 0.12, 2.36);
  const group = ease(p, 3.3, 4.25);
  const live = 1 - ease(p, 2.38, 2.97);
  const [lastX, lastY] = graph[9];
  // Pull the camera back from the actual code element until it fits in
  // the graph. Its center remains pinned to the same node throughout.
  const fit = ((portrait ? 178 : 199) * unit) / leaf.offsetWidth;
  const zoom = Math.pow(1 / fit, 1 - pull);
  const [x, y] = point([0, 0], [lastX, lastY], ease(p, 0.68, 2.36));
  plane(frame, leaf, x, y + 20 * pull, zoom * fit, 0, 0, live);

  c.save();
  c.translate(x, y);
  c.scale(zoom, zoom);
  c.translate(-lastX, -lastY);
  const alpha = c.globalAlpha;
  const positions = graph.map((pos, i) => {
    const { left, advance, y, leading } = outputLayout(
      portrait,
      Math.floor(i / 4),
    );
    return point(
      pos,
      [left + 3.5 * advance, y + ((i % 4) - 1.5) * leading],
      group,
    );
  });
  c.globalAlpha = alpha * ease(p, 0.48, 1.18) * (1 - ease(group, 0.14, 0.96));
  for (const [a, b] of branches) {
    line(c, [positions[a], positions[b]], '#75727298', 1.6);
  }
  for (let i = 1; i < route.length; i++) {
    const a = positions[route[i - 1]],
      b = positions[route[i]];
    line(c, [a, b], orange, 3);
    flare(c, point(a, b, (time * 0.66) % 1), 9);
  }
  c.globalAlpha = alpha * ease(p, 0.17, 0.84) * (1 - ease(p, 4.03, 4.38));
  if (c.globalAlpha)
    positions.forEach((pos, i) => fileNode(frame, i, pos, live));
  c.globalAlpha = alpha;
  if (group > 0) chunks(frame);
  c.restore();
}

export function cachedGraph(c: Frame['c'], p: number) {
  const positions = moduleLayout(false).map(([x, y]): Point => [
    x * 0.54,
    y * 0.76,
  ]);
  for (const [a, b] of branches)
    line(c, [positions[a], positions[b]], '#75655e98');
  line(
    c,
    route.map((i) => positions[i]),
    orange,
    2,
  );
  positions.forEach(([x, y], i) => {
    const changed = i === 9;
    c.save();
    c.globalAlpha *= ease(p, 6.55 + random(i) * 0.28, 7.15);
    if (changed) glow(c, x, y, 78, '#ff641e64');
    box(
      c,
      x,
      y,
      56,
      56,
      changed ? '#ffb579' : '#998579',
      changed ? '#b83d07' : '#211e1c',
    );
    label(c, changed ? '↻' : '✓', x, y, 25);
    c.restore();
  });
}
