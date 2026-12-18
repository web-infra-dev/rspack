import {
  bolt,
  box,
  clamp,
  ease,
  glow,
  label,
  line,
  mix,
  orange,
  random,
  type Context,
  type Point,
} from './graphics';

const icons = ['Arrow', 'Cloud', 'Star', 'Bolt', 'Moon', 'Heart', 'Search'];

function pulse(c: Context, x: number, y: number, r = 7) {
  c.save();
  c.globalCompositeOperation = 'lighter';
  glow(c, x, y, r * 7, '#ff520090');
  glow(c, x, y, r * 2, '#ff8025');
  c.beginPath();
  c.arc(x, y, r * 0.58, 0, Math.PI * 2);
  c.fillStyle = '#fff9db';
  c.fill();
  c.restore();
}

export function namespace(c: Context, p: number) {
  const turn = ease(p, 0.4, 1.02);
  const shake = ease(p, 0.94, 1.19);
  const flight = ease(p, 1.17, 1.44);
  const angle = turn * 0.85;
  const zoom = 1 + 0.7 * flight;
  c.save();
  c.scale(zoom, zoom);
  // A pinhole camera rotates around the middle export. The rows separate
  // in depth before the unused names disintegrate.
  const project = (x: number, y: number, z: number): Point => {
    const scale = 890 / (890 + z * Math.cos(angle) + x * Math.sin(angle));
    return [(x * Math.cos(angle) - z * Math.sin(angle)) * scale, y * scale];
  };
  const inlet = project(-240, 0, 18);
  const opacity = c.globalAlpha;
  c.globalAlpha *= 1 - ease(flight, 0, 0.65);
  glow(c, ...inlet, 120, '#ff690044');
  label(c, '*', inlet[0], inlet[1] + 8, 86, orange);
  label(c, 'Icons[key]', inlet[0], 53, 18, '#ffad7e');
  for (const [i, name] of icons.entries()) {
    const row = i - 3;
    const used = row === 0;
    const drop = used ? 0 : shake;
    const y = row * (48 + 21 * turn);
    const z = turn * row * 23;
    const [x0, y0] = project(-108, y, z);
    const [x1, y1] = project(108, y, z);
    const [x, y2] = project(0, y, z);
    c.save();
    c.globalAlpha *= (1 - drop) * (used ? 1 : 0.8);
    const color = used ? orange : '#96867c';
    c.beginPath();
    c.moveTo(inlet[0] + 32, 0);
    c.bezierCurveTo(-122, 0, x0 - 52, y0, x0 - 12, y0);
    c.strokeStyle = used ? orange : '#bcb6ae7d';
    c.lineWidth = used ? 2 : 1;
    c.stroke();
    line(
      c,
      [[x1 + 12, y1], project(240, y, z), project(328, y, -49 + z)],
      used ? orange : '#a08a7d77',
    );
    if (used) pulse(c, x1 + 12, y1, 7);
    c.translate(x + drop * 9 * Math.sin(p * 245 + i), y2);
    c.transform((x1 - x0) / 171, (y1 - y0) / 171, 0, 1, 0, 0);
    box(
      c,
      0,
      0,
      167,
      44,
      used ? '#ffad6b' : '#96867c68',
      used ? '#55200c' : '#171516',
    );
    if (used) glow(c, 0, 0, 101, '#ff58003f');
    label(c, name, 0, 2, 26, used ? '#fff2c8' : '#ded6d0');
    c.restore();
    if (drop > 0 && drop < 1) {
      c.save();
      c.globalAlpha = opacity * 4 * drop * (1 - drop);
      for (let j = 0; j < 116; j++) {
        const seed = i * 160 + j;
        c.fillStyle = j % 4 ? '#fda368' : '#ffedd3';
        const d = 1 + random(-seed) * 3;
        c.fillRect(
          x + (random(seed) - 0.5) * (110 + drop * 225),
          y2 + (random(seed + 1) - 0.5) * (24 + drop * 170) + drop * drop * 146,
          d,
          d,
        );
      }
      c.restore();
    }
  }
  c.globalAlpha = opacity * ease(flight, 0.35, 1);
  glow(c, 0, 0, 165, '#ff5b005c');
  label(c, 'import { BoltPath }', 0, -12, 20, '#fff4e6');
  label(c, "from './paths'", 0, 17, 20, '#ffa767');
  c.restore();
}

// Use the same projected path for the moving camera and its pullback.
// When the camera reaches the overhead view, the path is part of the graph.
export function barrels(c: Context, p: number, time: number) {
  const fly = ease(p, 1.55, 2.25);
  const overhead = ease(p, 2.14, 2.44);
  const distance = 7.8 * fly;
  const camera = (x: number, y: number, z: number): Point => {
    const scale = 2.25 / (z - distance + 2.65);
    return [
      mix((x + (z - distance) * 54 - 80) * scale, (z - 5) * 56, overhead),
      mix((y - (z - distance) * 20 + 26) * scale, x, overhead),
    ];
  };
  // The two-icon benchmark from PR #17069. Gather the module field
  // onto a grid, leaving just the 39 built modules lit.
  const grid = ease(p, 2.12, 2.34);
  const reveal = ease(p, 2.28, 2.44);
  c.save();
  const leave = ease(p, 2.47, 2.67);
  const angle = (1 - overhead) * 1.22;
  const tilt = Math.sin(angle);
  const height = Math.cos(angle);
  for (let i = 0; i < 1697; i++) {
    const z = random(i) * 11;
    if (z < distance - 0.3 && !grid) continue;
    const [x, y] = camera(
      (random(-i) - 0.5) * 1640,
      (random(i + 27) - 0.5) * 1450,
      Math.max(z, distance - 0.3),
    );
    const row = (Math.floor(i / 53) - 16) * 10;
    const depth = 580 / (580 + row * tilt);
    const u = mix(x, ((i % 53) - 26) * 11 * depth, grid);
    const v = mix(y, row * height * depth - 68 * (1 - leave), grid);
    if (Math.abs(u) > 358 || Math.abs(v) > 308) continue;
    const size = mix(28 / (Math.max(0, z - distance) + 2.65), 6, grid);
    // One continuous run of lit modules becomes the path on pullback.
    const keep = Math.abs(i - (16 * 53 + 26)) <= 19;
    c.fillStyle = keep ? '#ff9f45' : '#f6762c';
    c.globalAlpha = grid * (keep ? 1 : (1 - reveal) * 0.73 + 0.1) * (1 - leave);
    if (grid) c.fillRect(u - size / 2, v - size / 2, size, size);
    if (grid < 1) {
      c.globalAlpha = (1 - grid) * 0.31 * ease(p, 1.51, 1.67);
      c.strokeStyle = '#ffb076';
      c.lineWidth = 1;
      c.strokeRect(u, v, size, size);
    }
  }
  c.globalAlpha = reveal * (1 - leave);
  line(
    c,
    [
      [-214, -68 * (1 - leave)],
      [214, -68 * (1 - leave)],
    ],
    orange,
    2,
  );
  pulse(c, mix(-214, 214, leave), -68 * (1 - leave), 5);
  c.globalAlpha = reveal * (1 - ease(p, 2.49, 2.6));
  label(c, '−97.7%', 0, 178, 83, orange);
  label(c, '@ant-design/icons  ·  2 imports', 0, 246, 24);
  c.restore();
  c.save();
  c.globalAlpha *= 1 - grid;
  for (let lane = -2; lane <= 2; lane++) {
    const start = camera(lane * 88, 0, distance - 0.65);
    const end = camera(lane * 88, 0, 10);
    line(c, [start, end], lane ? '#ff87402e' : '#ff741d', lane ? 1 : 3);
  }

  for (const [z, name] of [
    [9, 'BoltPath'],
    [6.5, "export * from './all'"],
    [3.2, "export * from './paths'"],
  ] as const) {
    const d = z - distance;
    if (d < -1) continue;
    const [x, y] = camera(0, 0, z);
    const s = 4.1 / (d + 2.5);
    c.save();
    c.translate(x, y);
    c.scale(s, s);
    c.globalAlpha *=
      ease(d, -1, -0.18) * (1 - overhead) * (0.15 + 0.85 * ease(d, 4.9, 1.6));
    c.transform(1, -0.12 + 0.1 * fly, 0, 1, 0, 0);
    glow(c, 0, 0, 247, '#ff570029');
    box(c, 0, 0, 415, 323, '#ff8438', '#271008c5');
    box(c, 0, 0, 394, 301, '#fa7e2a70', '#0f0b094a');
    label(c, name, 0, -112, 27, '#ffd8ad');
    if (z === 9) bolt(c, 0.68);
    else {
      // Exports not requested stay unlit.
      for (let col = -3; col <= 3; col++)
        for (let row = -1; row <= 2; row++) {
          if (!row && !col) continue;
          box(c, col * 50, row * 54, 34, 34, '#ffb47a5c', '#20191885');
        }
      glow(c, 0, 0, 48, '#ff520088');
    }
    c.restore();
  }
  const [x, y] = camera(0, 0, distance + 1.2);
  pulse(c, x, y, 10 + Math.sin(time * 3));
  c.globalAlpha *= 1 - ease(p, 2.04, 2.15);
  label(c, 'BoltPath', x, y + 40, 28, '#ffba80');
  c.restore();
}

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
const prefixes = ['i', 'E', 'x', 'R', 'w', 'Y', 'f', 'S', 'u', 'T', 'k', 'H'];

// Each module keeps its index between graph, chunks and the cached rebuild.
export function graph(c: Context, p: number, time: number, rebuild = false) {
  const group = rebuild ? 0 : ease(p, 2.72, 3.01);
  const hash = ease(p, 3.02, 3.23);
  const phase = rebuild ? ease(p, 6.55, 7.17) : 1;
  const coords: Point[] = [
    [-220, 0],
    [-123, -143],
    [-116, 0],
    [-110, 142],
    [20, -179],
    [20, 0],
    [30, 96],
    [157, -76],
    [224, 0],
    [161, 158],
    [232, -165],
    [243, 102],
  ];
  const positions = coords.map(([x, y], i): Point => [
    mix(x, ((i % 2) - 0.5) * 94 + (Math.floor(i / 4) - 1) * 215, group),
    mix(y, ((Math.floor(i / 2) % 2) - 0.5) * 83, group),
  ]);
  const trace = [0, 2, 5, 8];
  const alpha = c.globalAlpha;
  for (const [from, to] of [
    [0, 1],
    [0, 3],
    [0, 2],
    [2, 4],
    [1, 4],
    [2, 5],
    [5, 7],
    [5, 6],
    [5, 8],
    [8, 11],
    [3, 6],
    [6, 9],
    [7, 10],
    [11, 9],
  ]) {
    c.globalAlpha = alpha * (1 - group);
    const hot = trace.includes(from) && trace.includes(to);
    const a = positions[from],
      b = positions[to];
    line(c, [a, b], hot ? orange : '#f8dac266', hot ? 3 : 1.4);
    if (hot) {
      const t = time % 1;
      pulse(c, mix(a[0], b[0], t), mix(a[1], b[1], t), 6);
    }
  }
  c.globalAlpha = alpha * group;
  for (let i = 0; i < 3; i++) {
    const x = (i - 1) * 215;
    box(c, x, 0, 202, 196, '#ffa46483', '#26181290');
    label(
      c,
      'chunk ' + (hash > 0.5 ? ['v', 'Z', 'c'][i] : [342, 635, 827][i]),
      x,
      -125,
      19,
      '#ecb693',
    );
  }
  if (group > 0) {
    label(
      c,
      hash > 0.5 ? 'compact-hashed' : 'deterministic',
      0,
      156,
      27,
      orange,
    );
  }
  positions.forEach(([x, y], i) => {
    const hot = trace.includes(i) && (!rebuild || i === 8);
    c.globalAlpha =
      alpha *
      (rebuild ? ease(phase, random(i) * 0.5, random(i) * 0.5 + 0.4) : 1);
    if (hot) glow(c, x, y, 78, '#ff641e64');
    const size = mix(46, 78, group);
    box(
      c,
      x,
      y,
      size,
      size,
      hot ? '#ffb579' : '#998579',
      hot ? '#b83d07' : '#211e1c',
    );
    if (!group) {
      if (i === 8 && !rebuild) {
        c.save();
        c.translate(x, y);
        bolt(c, 0.14);
        c.restore();
      } else label(c, rebuild ? (hot ? '↻' : '✓') : '', x, y, 25);
    } else {
      const fold = clamp(1.45 * hash - i * 0.036);
      const suffix =
        prefixes[(i + 1) % prefixes.length] +
        prefixes[(i + 4) % prefixes.length];
      label(
        c,
        fold === 0
          ? ids[i]
          : prefixes[i] + suffix.slice(0, Math.round(2 * (1 - fold))),
        x,
        y,
        22 + fold * 7,
      );
    }
  });
  c.globalAlpha = alpha;
}
