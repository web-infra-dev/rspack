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
  type Frame,
  type Point,
} from './graphics';

const files = [
  'main.tsx',
  'app.tsx',
  'fonts.ts',
  'theme.ts',
  'icons.ts',
  'header.tsx',
  'colors.ts',
  'view.tsx',
  'paths.ts',
  'bolt.tsx',
  'menu.tsx',
  'jsx.js',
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
const ids = [
  '353',
  '711',
  '784',
  '495',
  '193',
  '602',
  '870',
  '247',
  '139',
  '432',
  '297',
  '710',
];
const hashes = [
  'iBr',
  'EwM',
  'xLp',
  'RHj',
  'wxv',
  'Ynf',
  'fTu',
  'SQa',
  'uNk',
  'ToG',
  'kKt',
  'Hvg',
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

function groupCenter(portrait: boolean, group: number): Point {
  return portrait ? [0, (group - 1) * 272] : [(group - 1) * 396, 0];
}

function chunkLayout(portrait: boolean, i: number): Point {
  const [x, y] = groupCenter(portrait, Math.floor(i / 4));
  return [
    x + ((i % 2) - 0.5) * (portrait ? 218 : 166),
    y + ((Math.floor(i / 2) % 2) - 0.5) * (portrait ? 82 : 104),
  ];
}

function fileNode(
  frame: Frame,
  i: number,
  pos: Point,
  progress: number,
  live: number,
) {
  const { c, portrait, p } = frame;
  const active = route.includes(i);
  // Keep a small moving tile between the two layouts so filenames never cross.
  const compact = ease(p, 17.46, 18.03) * (1 - ease(p, 18.45, 18.99));
  const width = mix(
    mix(portrait ? 204 : 228, portrait ? 206 : 156, progress),
    40,
    compact,
  );
  const height = mix(mix(132, portrait ? 74 : 94, progress), 36, compact);
  const [x, y] = pos;
  const folded = ease(p, 19.61 + i * 0.033, 20.3 + i * 0.033);
  const numbered = ease(p, 19.16, 19.5);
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
  c.globalAlpha *= (1 - numbered) * (1 - ease(compact, 0, 0.25));
  const titleY = mix(-42, 0, progress);
  label(
    c,
    files[i],
    0,
    titleY,
    mix(21, 19, progress),
    active ? '#ff9d64' : '#ceccd0',
  );
  c.save();
  c.globalAlpha *= (1 - progress) * (i === 9 ? 1 - live : 1);
  for (let row = 0; row < 5; row++) {
    const left = -width * 0.39 + (row % 3) * 9;
    const length = width * (0.32 + 0.38 * random(i * 13 + row));
    c.fillStyle = active ? '#d5743e' : '#615d5c';
    c.fillRect(left, -17 + row * 14, length * 0.25, 4);
    c.fillStyle = active ? '#e9cab296' : '#a09fa48f';
    c.fillRect(left + length * 0.25 + 6, -17 + row * 14, length * 0.58, 4);
  }
  c.restore();
  c.restore();

  if (!numbered) return;
  const id =
    folded === 0 ? ids[i] : hashes[i].slice(0, 3 - Math.round(folded * 2));
  c.save();
  c.globalAlpha *= numbered;
  flare(c, pos, 16 * Math.sin(Math.PI * folded));
  label(c, id, x, y, mix(32, 42, folded), active ? '#ffb07c' : '#e1dfdc');
  c.restore();
}

function chunks(frame: Frame, progress: number) {
  const { p, c, portrait } = frame;
  c.save();
  c.globalAlpha *= ease(progress, 0.48, 0.96);
  for (let i = 0; i < 3; i++) {
    const [x, y] = groupCenter(portrait, i);
    const fold = ease(p, 20.56 + i * 0.1, 21.19 + i * 0.1);
    const id =
      fold > 0
        ? ['vRP', 'Zbw', 'cMw'][i].slice(0, 3 - Math.round(2 * fold))
        : [342, 635, 827][i];
    box(
      c,
      x,
      y,
      portrait ? 452 : 364,
      portrait ? 186 : 230,
      '#b865358c',
      '#1f130d99',
    );
    label(c, id + '.js', x, y - (portrait ? 119 : 155), 28, '#ffaf79');
  }
  c.globalAlpha *= ease(p, 19.1, 19.47);
  const offset = portrait ? 432 : 215;
  for (const [i, option] of ['moduleIds', 'chunkIds'].entries()) {
    const value = p > (i ? 20.98 : 20.16) ? 'compact-hashed' : 'deterministic';
    label(
      c,
      `${option}: '${value}'`,
      0,
      offset + i * 44,
      portrait ? 28 : 31,
      value === 'deterministic' ? '#dbd9d7' : orange,
    );
  }
  c.restore();
}

export function modules(frame: Frame, leaf: HTMLElement) {
  const { p, c, unit, time, portrait } = frame;
  const graph = moduleLayout(portrait);
  const pull = ease(p, 14.62, 16.86);
  const group = ease(p, 17.8, 18.75);
  const live = 1 - ease(p, 16.88, 17.47);
  const [lastX, lastY] = graph[9];
  // Pull the camera back from the actual code element until it fits in
  // the graph. Its center remains pinned to the same node throughout.
  const fit = ((portrait ? 178 : 199) * unit) / leaf.offsetWidth;
  const zoom = Math.pow(1 / fit, 1 - pull);
  const [x, y] = point([0, 0], [lastX, lastY], ease(p, 15.18, 16.86));
  plane(frame, leaf, x, y + 20 * pull, zoom * fit, 0, 0, live);

  c.save();
  c.translate(x, y);
  c.scale(zoom, zoom);
  c.translate(-lastX, -lastY);
  const alpha = c.globalAlpha;
  const positions = graph.map((pos, i) =>
    point(pos, chunkLayout(portrait, i), group),
  );
  c.globalAlpha = alpha * ease(p, 14.98, 15.68) * (1 - ease(group, 0.14, 0.96));
  for (const [a, b] of branches) {
    line(c, [positions[a], positions[b]], '#75727298', 1.6);
  }
  for (let i = 1; i < route.length; i++) {
    const a = positions[route[i - 1]],
      b = positions[route[i]];
    line(c, [a, b], orange, 3);
    flare(c, point(a, b, (time * 0.66) % 1), 9);
  }
  c.globalAlpha = alpha;
  if (group > 0) chunks(frame, group);
  positions.forEach((pos, i) => {
    c.globalAlpha = alpha * ease(p, 14.67, 15.34);
    fileNode(frame, i, pos, group, live);
  });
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
