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

const cyan = '#75e7ff';
const warm = '#ffa465';
const white = '#faf4ef';
const muted = '#b4adaa';

function text(
  c: Context,
  value: string,
  x: number,
  y: number,
  size: number,
  color = white,
) {
  c.font = `600 ${size}px "Open Sans", system-ui, sans-serif`;
  c.textAlign = 'center';
  c.textBaseline = 'middle';
  c.fillStyle = color;
  c.fillText(value, x, y);
}

// The same CSS value appears in both versions. Only an actual compilation
// replaces @brand. A cache hit transfers the already resolved value.
function color(
  c: Context,
  x: number,
  y: number,
  size: number,
  progress: number,
) {
  if (progress > 0 && progress < 1)
    flare(c, [x, y], size * 0.48 * Math.sin(progress * Math.PI));
  const swap = ease(progress, 0.25, 0.75);
  c.save();
  if (progress < 0.5) {
    c.globalAlpha *= 1 - swap;
    label(c, '@brand', x, y - size * progress, size, warm);
  } else {
    c.globalAlpha *= swap;
    c.translate(x, y + size * (1 - progress));
    c.fillStyle = orange;
    c.beginPath();
    c.roundRect(
      -2.62 * size,
      -0.36 * size,
      size * 0.66,
      size * 0.66,
      0.12 * size,
    );
    c.fill();
    label(c, '#ff7427', size * 0.48, 0, size);
  }
  c.restore();
}

export function loaderCache(c: Context, p: number, portrait: boolean) {
  const zh = document.documentElement.lang.startsWith('zh');
  const open = ease(p, 7.15, 7.31);
  const compile = ease(p, 7.35, 7.47);
  const saved = ease(p, 7.47, 7.53);
  const server = ease(p, 7.61, 7.71);
  const rerun = ease(p, 7.76, 7.88);
  const repeated = ease(p, 7.88, 7.94);
  const copy = ease(p, 7.99, 8.15);
  const reused = ease(p, 8.15, 8.21);
  const totals = ease(p, 8.22, 8.31);

  const edge = portrait ? 339 : 502;
  const step = (edge * 2) / 3;
  const size = portrait ? 34 : 32;
  const note = 27;
  const row = portrait ? 212 : 148;
  const clientY = -row * 0.5 - size * 0.65;
  const serverY = clientY + row;
  const gap = size * 1.55;

  // Split the same source variable into two side-by-side builds.
  const sourceSize = portrait ? 38 : 49;
  const advance = sourceSize * 0.6;
  if (open < 1) {
    c.save();
    c.globalAlpha *= 1 - ease(open, 0, 0.48);
    label(c, '// theme.less', -6 * advance, -108, sourceSize, muted);
    label(c, '@brand:', -9 * advance, -16, sourceSize, warm);
    label(c, '#ff7427;', -0.5 * advance, -16, sourceSize, orange);
    label(c, '.bolt { color:', -5.5 * advance, 67, sourceSize, white);
    label(c, '; }', 11 * advance, 67, sourceSize, white);
    c.restore();
  }
  const reveal = ease(open, 0.5, 1);
  if (reveal) {
    c.save();
    c.globalAlpha *= reveal;
    const top = -1.43 * row;
    label(c, 'theme.less', -step, top, note, muted);
    text(c, 'Rspack 2.3', 0, top, size, muted);
    text(c, 'Rspack 2.4', step, top, size, warm);
    for (const y of [-row, 0, row]) {
      line(
        c,
        [
          [-edge, y],
          [edge, y],
        ],
        '#393430',
        1.3,
      );
    }
    text(c, zh ? '客户端' : 'Client', -step, clientY, size);
    label(c, 'rules[0]', -step, clientY + gap, note, muted);
    c.restore();
  }

  const split = ease(open, 0.36, 1);
  for (const x of [0, step]) {
    c.save();
    if (x) c.globalAlpha *= ease(split, 0, 0.35);
    color(
      c,
      mix(6 * advance, x, split),
      mix(67, clientY, split),
      mix(sourceSize, size, split),
      compile,
    );
    c.globalAlpha *= saved;
    if (x) c.globalAlpha *= 1 - ease(copy, 0, 0.1) + ease(copy, 0.6, 0.76);
    text(c, zh ? '编译并缓存' : 'Cached CSS', x, clientY + gap, note, muted);
    c.restore();
  }
  if (!server) return;

  // Both compilers use the same options. Only the rule index changes.
  c.save();
  c.globalAlpha *= server;
  text(c, zh ? '服务端' : 'Server', -step, serverY, size);
  label(c, 'rules[2]', -step, serverY + gap, note, warm);
  color(c, 0, serverY, size, rerun);
  if (repeated) {
    c.globalAlpha *= repeated;
    text(c, zh ? '再次编译' : 'Recompiled', 0, serverY + gap, note, warm);
  }
  c.restore();
  if (!copy) return;

  // Keep the client CSS visible as the server reuses it. Fade its caption
  // while the duplicate passes through, then restore it with the result.
  c.save();
  const y = mix(clientY, serverY, copy);
  c.globalAlpha *= ease(copy, 0, 0.32);
  if (copy < 1) {
    glow(c, step, y, 136, '#75e7ff25');
    const under = y + size * 0.78;
    line(
      c,
      [
        [step - size * 2.8, under],
        [step + size * 2.8, under],
      ],
      cyan,
      2,
    );
  }
  color(c, step, y, size, 1);
  c.globalAlpha *= reused;
  text(c, zh ? '直接复用' : 'Reused CSS', step, serverY + gap, note, cyan);
  c.restore();

  if (!totals) return;
  c.save();
  c.globalAlpha *= totals;
  const bottom = 1.47 * row;
  label(c, 'less-loader', -step, bottom, note);
  text(c, zh ? '执行 2 次' : '2 runs', 0, bottom, size, muted);
  text(c, zh ? '执行 1 次' : '1 run', step, bottom, size, cyan);
  c.restore();
}
