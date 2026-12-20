import {
  ease,
  flare,
  glow,
  label,
  line,
  mix,
  orange,
  type Context,
} from './graphics';

const cached = '#75e7ff';
const warm = '#ffa465';
const white = '#faf4ef';

function text(
  c: Context,
  value: string,
  x: number,
  y: number,
  size: number,
  color: string,
  align: CanvasTextAlign = 'center',
  weight = 500,
) {
  c.font = `${weight} ${size}px "Open Sans", system-ui, sans-serif`;
  c.textAlign = align;
  c.textBaseline = 'middle';
  c.fillStyle = color;
  c.fillText(value, x, y);
}

// Only a real loader run replaces the Less variable. A cache hit copies
// the finished rule, with the color already resolved.
function rule(c: Context, y: number, size: number, run: number, hit = false) {
  const advance = size * 0.6;
  const x = -12.5 * advance;
  const value = x + 18.5 * advance;
  const color = hit ? cached : orange;
  if (run > 0 && run < 1)
    flare(c, [value, y], size * 0.42 * Math.sin(run * Math.PI));
  label(c, '.bolt { color:', x + 7 * advance, y, size, white);
  label(c, '; }', x + 23.5 * advance, y, size, white);
  c.save();
  const swap = ease(run, 0.36, 0.64);
  c.globalAlpha *= run < 0.5 ? 1 - swap : swap;
  if (run < 0.5) label(c, '@brand', value, y - size * 0.5 * run, size, warm);
  else label(c, '#ff7427', value, y + size * 0.5 * (1 - run), size, color);
  c.restore();
}

function copyRule(
  c: Context,
  y: number,
  row: number,
  size: number,
  copy: number,
  portrait: boolean,
) {
  const half = size * 7.6;
  const bottom = y + row;
  const pulse = Math.sin(copy * Math.PI);
  c.save();
  if (portrait) {
    // A vertical copy would pass through the server label on narrow screens.
    // Scan the same range of both lines instead.
    const x = mix(-half, half, copy);
    if (copy < 1) {
      for (const center of [y, bottom]) {
        glow(c, x, center, 86, '#75e7ff45');
        line(
          c,
          [
            [x, center - 23],
            [x, center + 23],
          ],
          cached,
          2,
        );
      }
    }
    c.beginPath();
    c.rect(-half, bottom - size, x + half, size * 2);
    c.clip();
    rule(c, bottom, size, 1, true);
  } else {
    const center = mix(y, bottom, copy);
    c.globalAlpha *= ease(copy, 0, 0.25);
    if (copy < 1) {
      glow(c, 0, center, 250, '#75e7ff22');
      const under = center + size * 0.8;
      line(
        c,
        [
          [-half, under],
          [half, under],
        ],
        cached,
        2 * pulse,
      );
    }
    rule(c, center, size, 1, true);
  }
  c.restore();
}

function status(
  c: Context,
  x: number,
  y: number,
  title: string,
  size: number,
  hit: boolean,
) {
  const color = hit ? cached : warm;
  text(c, title, x, y, size, color, 'right', 600);
  c.save();
  c.translate(x - c.measureText(title).width - size, y);
  c.scale(size / 28, size / 28);
  c.strokeStyle = color;
  c.lineWidth = 2.4;
  c.lineCap = 'round';
  c.lineJoin = 'round';
  if (hit) {
    // Two identical sheets echo the copy that just landed.
    c.beginPath();
    c.roundRect(-6, -6, 17, 18, 3);
    c.stroke();
    line(
      c,
      [
        [-12, 5],
        [-12, -12],
        [4, -12],
      ],
      color,
      2.4,
    );
  } else {
    line(
      c,
      [
        [-10, 0],
        [-3, 7],
        [11, -8],
      ],
      color,
      3,
    );
  }
  c.restore();
}

export function loaderCache(c: Context, p: number, portrait: boolean) {
  const zh = document.documentElement.lang.startsWith('zh');
  const row = portrait ? 202 : 142;
  const edge = portrait ? 322 : 494;
  const size = portrait ? 38 : 30;
  const open = ease(p, 7.11, 7.22);
  const compile = ease(p, 7.255, 7.37);
  const saved = ease(p, 7.37, 7.43);
  const server = ease(p, 7.55, 7.65);
  const copy = ease(p, 7.67, 7.79);
  const reused = ease(p, 7.79, 7.835);
  const version = ease(p, 8.02, 8.12);
  const rerun = ease(p, 8.17, 8.29);
  const rebuilt = ease(p, 8.29, 8.35);

  // Leave each completed build on screen so the differences line up.
  const first = (-row * (1 + server + version)) / 2;
  const codeY = first + (portrait ? 36 : 0);
  const openingSize = portrait ? 38 : 49;
  if (open < 1) {
    const advance = openingSize * 0.6;
    c.save();
    c.globalAlpha *= 1 - ease(open, 0, 0.55);
    c.translate(0, -65 * open);
    label(c, '// theme.less', -6 * advance, -108, openingSize, '#aaa3a0');
    label(c, '@brand:', -9 * advance, -16, openingSize, warm);
    label(c, '#ff7427;', -0.5 * advance, -16, openingSize, orange);
    c.restore();
  }
  rule(c, mix(67, codeY, open), mix(openingSize, size, open), compile);
  if (!open) return;

  const builds = [
    [
      zh ? '客户端' : 'Client',
      zh ? '首次构建' : 'First build',
      zh ? '编译并缓存' : 'Cached CSS',
      ease(open, 0.55, 1),
      saved,
    ],
    [
      zh ? '服务端' : 'Server',
      zh ? '规则顺序不同' : 'Rules reordered',
      zh ? '直接复用' : 'Reused CSS',
      ease(server, 0.4, 1),
      reused,
    ],
    [
      zh ? '服务端' : 'Server',
      zh ? '缓存版本 v1 → v2' : 'Cache v1 → v2',
      zh ? '重新编译' : 'Recompiled',
      ease(version, 0.4, 1),
      rebuilt,
    ],
  ] as const;
  for (const [i, [target, change, result, enter, done]] of builds.entries()) {
    if (!enter) break;
    const y = first + i * row;
    const head = y - (portrait ? 40 : 18);
    c.save();
    c.globalAlpha *= enter;
    c.translate(0, (1 - enter) * 24);
    text(c, target, -edge, head, portrait ? 34 : 31, white, 'left', 600);
    text(
      c,
      change,
      portrait ? -10 : -edge,
      portrait ? head : y + 24,
      portrait ? 27 : 22,
      i === 2 ? warm : '#aea6a0',
      portrait ? 'center' : 'left',
    );
    if (i === 2) rule(c, codeY + 2 * row, size, rerun);
    c.save();
    if (!i && !portrait) c.globalAlpha *= 1 - Math.sin(copy * Math.PI);
    line(
      c,
      [
        [-edge, y + row / 2],
        [edge, y + row / 2],
      ],
      '#393430',
      1.2,
    );
    c.restore();
    if (done) {
      c.globalAlpha *= done;
      status(c, edge, portrait ? head : y, result, portrait ? 28 : 25, i === 1);
    }
    c.restore();
  }

  // Carry the client's exact CSS down into the server build. The loader
  // counter stays at one for this entire second build.
  if (copy > 0) copyRule(c, codeY, row, size, copy, portrait);
  // Count only finished builds. Clear the previous total before making
  // room for a new row, especially when the layout is stacked.
  const opacity =
    saved * (1 - ease(server, 0, 0.35)) +
    reused * (1 - ease(version, 0, 0.35)) +
    rebuilt;
  if (!opacity) return;
  const count = rebuilt ? 3 : reused ? 2 : 1;
  const summary = zh
    ? `${count} 次构建，less-loader ${count === 2 ? '只' : ''}执行了 ${rebuilt ? 2 : 1} 次`
    : `${count} ${count === 1 ? 'build' : 'builds'} · less-loader ran ${rebuilt ? 'twice' : 'once'}`;
  c.save();
  c.globalAlpha *= opacity;
  text(
    c,
    summary,
    0,
    -first,
    portrait ? 36 : 34,
    count === 2 ? cached : white,
    'center',
    600,
  );
  c.restore();
}
