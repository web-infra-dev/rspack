import { barrels, iconPath } from './example';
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

// Only the highlighted route becomes methods in the example output.
const output = [
  { ids: ['342', 'v'], files: [{ name: 'main.tsx', ids: ['353', 'i'] }] },
  {
    ids: ['635', 'z'],
    files: [{ name: `${barrels[0].name}.ts`, ids: ['193', 'w'] }],
  },
  {
    ids: ['827', 'c'],
    files: [
      { name: `${barrels[1].name}.ts`, ids: ['139', 'u'] },
      { name: `${barrels[1].target}.tsx`, ids: ['432', 'T'] },
    ],
  },
];
const route = output.flatMap(({ files }, group) =>
  files.map((file, row) => ({ ...file, group, row })),
);
const leafIndex = route.length - 1;

function moduleLayout(portrait: boolean): Point[] {
  return route.map((_, i) => {
    const along = (i - leafIndex / 2) * 306;
    return portrait ? [0, along] : [along, 0];
  });
}

// Siblings belong to their barrel, never to the entry or to one another.
const branches = barrels.flatMap(({ before, after }, i) =>
  [before, after].flatMap((names, side) =>
    names.map((name, j) => ({
      name,
      parent: i + 1,
      along: (i - 0.5) * 384 + (j - (names.length - 1) / 2) * 256,
      side: side ? 1 : -1,
    })),
  ),
);

function skippedExports({ c, p, portrait }: Frame, graph: Point[]) {
  const fade = ease(p, 2.93, 3.4);
  if (fade === 1) return;
  c.save();
  c.globalAlpha *= ease(p, 0.9, 1.86) * (1 - fade);
  for (const { parent, name, along, side } of branches) {
    const from = graph[parent];
    const to: Point = portrait ? [side * 247, along] : [along, side * 219];
    const pos = point(to, from, fade * 0.32);
    c.save();
    c.setLineDash([6, 6]);
    line(c, [from, pos], '#827e7aab', 1.8);
    c.setLineDash([]);
    c.translate(...pos);
    c.scale(1 - fade * 0.48, 1 - fade * 0.48);
    box(c, 0, 0, portrait ? 186 : 198, 112, '#48474b', '#101011');
    label(c, name.toLowerCase() + '.tsx', 0, 27, 21, '#c0bfc4');
    c.translate(-21, -42);
    c.scale(1.75, 1.75);
    c.strokeStyle = '#99989d';
    c.lineWidth = 1.45;
    c.lineJoin = 'round';
    c.stroke(iconPath(name));
    c.restore();
  }
  c.restore();
}

// Positions of the three emitted files, with one row per module.
function outputLayout(portrait: boolean, group: number) {
  const size = portrait ? 36 : 25;
  const leading = portrait ? 48 : 49;
  const x = portrait ? 0 : (group - 1) * 438;
  const y = portrait ? (group - 1) * 302 - 30 : -4;
  const advance = size * 0.6;
  const left = x - 12.5 * advance;
  const titleSize = portrait ? 35 : 36;
  const titleY = y - (portrait ? 144 : 162);
  return { size, leading, x, y, left, advance, titleSize, titleY };
}

function settingLayout(portrait: boolean, index: number) {
  return { y: (portrait ? 435 : 167) + index * 47, size: portrait ? 30 : 29 };
}

function fileNode({ c, portrait, p }: Frame, i: number, [x, y]: Point) {
  const compact = ease(p, 3.34, 3.72);
  const width = mix(portrait ? 204 : 228, 40, compact);
  const height = mix(132, 36, compact);
  c.save();
  c.translate(x, y);
  glow(c, 0, 0, width * 0.95, '#fc550024');
  box(c, 0, 0, width, height, '#ff8138', '#1b0e08');
  if (compact > 0) {
    c.save();
    c.globalAlpha *= compact;
    flare(c, [0, 0], 9);
    c.restore();
  }
  c.globalAlpha *= 1 - ease(compact, 0, 0.25);
  label(c, route[i].name, 0, -42, 21, '#ff9d64');
  if (i === leafIndex) {
    c.globalAlpha *= ease(p, 2.29, 2.49);
    glow(c, 0, 16, 54, '#ff742737');
    c.translate(-30, -14);
    c.scale(2.5, 2.5);
    c.fillStyle = '#ff913d';
    c.fill(iconPath('Bolt'));
    c.restore();
    return;
  }
  for (let row = 0; row < 5; row++) {
    const left = -width * 0.39 + (row % 3) * 9;
    const length = width * (0.32 + 0.38 * random(i * 13 + row));
    c.fillStyle = '#d5743e';
    c.fillRect(left, -17 + row * 14, length * 0.25, 4);
    c.fillStyle = '#e9cab296';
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
  for (const [group, { ids, files }] of output.entries()) {
    const { size, leading, x, y, left, advance, titleSize, titleY } =
      outputLayout(portrait, group);
    const fold = ease(p - group * 0.25, 7.97, 8.97);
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

    const top = y - leading * 1.5;
    label(c, 'const', left + advance * 2.5, top, size, '#ff8647');
    label(c, '_rspack_modules = {', left + advance * 15.5, top, size);
    label(c, '}', left + advance / 2, top + (files.length + 1) * leading, size);

    for (const [row, file] of files.entries()) {
      const rowY = top + (row + 1) * leading;
      const t = ease(p - (group + row) * 0.44, 5.21, 6.26);
      c.save();
      c.globalAlpha *= ease(p - row * 0.07, 4.04, 4.46);
      identifier(c, file.ids, left + advance * 2, rowY, size, t, '() {},');
      const comment = '// ' + file.name;
      label(
        c,
        comment,
        left + (12 + comment.length / 2) * advance,
        rowY,
        size,
        '#efaf80',
      );
      c.restore();
    }
    c.restore();
  }

  c.save();
  c.globalAlpha *= ease(p, 4.31, 4.85);
  for (const [i, option] of ['moduleIds', 'chunkIds'].entries()) {
    const t = i ? ease(p, 7.94, 8.52) : ease(p, 5.18, 5.76);
    const { y, size } = settingLayout(portrait, i);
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

export const captionDuration = 4.25;

export function compactCaption(
  { c, portrait, height, unit }: Frame,
  caption: HTMLElement,
  elapsed: number,
) {
  const dock =
    ease(elapsed, 0, 0.8) * (1 - ease(elapsed, 3.55, captionDuration));
  const enter = ease(elapsed, 0.8, 1.8);
  const exit = ease(elapsed, 3, 3.55);
  const opacity = enter * (1 - exit);
  caption.style.visibility = opacity ? 'visible' : 'hidden';
  if (!dock) return;

  // Fit the output from the first filename to the chunkIds line above the
  // actual wrapped text. Keep the files fixed while the caption slides in.
  const { titleY, titleSize } = outputLayout(portrait, 0);
  const last = settingLayout(portrait, 1);
  const top = titleY - titleSize / 2;
  const bottom = last.y + last.size / 2;
  const gap = height * 0.07;
  const copy = caption.offsetHeight / unit;
  const room = Math.max(0, height * 0.9 - gap - copy);
  const scale = Math.min(0.94, room / (bottom - top));
  const shift = -(copy + gap + (bottom + top) * scale) / 2;
  const zoom = mix(1, scale, dock);
  c.translate(0, shift * dock);
  c.scale(zoom, zoom);
  if (!opacity) return;
  caption.style.opacity = String(opacity);
  const y = shift + bottom * scale + gap * (1 - 0.6 * exit);
  caption.style.transform = `translateY(${(y + height * 0.4 * (1 - enter)) * unit}px)`;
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
  const group = ease(p, 3.6, 4.25);
  const live = 1 - ease(p, 2.02, 2.33);
  const [lastX, lastY] = graph[leafIndex];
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
  skippedExports(frame, graph);
  const positions = graph.map((pos, i) => {
    const file = route[i];
    const { left, advance, y, leading } = outputLayout(portrait, file.group);
    return point(
      pos,
      [left + 3.5 * advance, y + (file.row - 0.5) * leading],
      group,
    );
  });
  c.globalAlpha = alpha * ease(p, 0.48, 1.18) * (1 - ease(group, 0.14, 0.96));
  for (let i = 1; i < route.length; i++) {
    const a = positions[i - 1],
      b = positions[i];
    line(c, [a, b], orange, 3);
    flare(c, point(a, b, (time * 0.66) % 1), 9);
  }
  c.globalAlpha = alpha * ease(p, 0.17, 0.84) * (1 - ease(p, 4.03, 4.38));
  if (c.globalAlpha) positions.forEach((pos, i) => fileNode(frame, i, pos));
  c.globalAlpha = alpha;
  if (group > 0) chunks(frame);
  c.restore();
}

// Editing the key switches the live import from paths/bolt to icons/cloud.
export function cachedGraph(c: Context, change: number) {
  const positions = moduleLayout(false).map(([x]): Point => [x * 0.54, 0]);
  const cloud = branches.find(({ name }) => name === 'Cloud')!;
  const alternate: Point = [cloud.along * 0.54, cloud.side * 144];
  const parent = positions[cloud.parent];

  function node(pos: Point, name: string, changed: boolean) {
    c.save();
    c.translate(...pos);
    if (changed) glow(c, 0, 0, 78, '#ff641e64');
    box(
      c,
      0,
      0,
      56,
      56,
      changed ? '#ffb579' : '#998579',
      changed ? '#b83d07' : '#211e1c',
    );
    label(c, changed ? '↻' : '✓', 0, 0, 25);
    label(
      c,
      name,
      0,
      pos[1] < 0 ? -53 : 53,
      19,
      changed ? '#ffb579' : '#c9c5c1',
    );
    c.restore();
  }

  c.save();
  c.translate(135 * change, 62 * change);
  line(c, [positions[0], parent], orange, 2);
  c.save();
  c.globalAlpha *= 1 - change;
  line(c, positions.slice(cloud.parent), orange, 2);
  for (let i = cloud.parent + 1; i < route.length; i++)
    node(positions[i], route[i].name, false);
  c.restore();
  c.save();
  c.globalAlpha *= change;
  line(c, [parent, alternate], orange, 2);
  node(alternate, cloud.name.toLowerCase() + '.tsx', true);
  c.restore();
  node(positions[0], route[0].name, change > 0);
  node(parent, route[cloud.parent].name, false);
  c.restore();
}
