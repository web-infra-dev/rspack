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

const warm = '#ff9a56';
const cyan = '#75e7ff';
const muted = '#b4adaa';

function text(
  c: Context,
  value: string,
  x: number,
  y: number,
  size: number,
  color = '#faf4ef',
  align: CanvasTextAlign = 'center',
) {
  c.font = `600 ${size}px "Open Sans", system-ui, sans-serif`;
  c.textAlign = align;
  c.textBaseline = 'middle';
  c.fillStyle = color;
  c.fillText(value, x, y);
}

function segment(
  c: Context,
  x: number,
  y: number,
  endX: number,
  endY: number,
  color: string,
  width = 2,
) {
  line(
    c,
    [
      [x, y],
      [endX, endY],
    ],
    color,
    width,
  );
}

function file(c: Context, x: number, y: number, color: string, alpha: number) {
  if (alpha <= 0) return;
  c.save();
  c.translate(x, y);
  c.globalAlpha *= alpha;
  glow(c, 0, 0, 106, color + '35');
  c.fillStyle = color + '16';
  c.strokeStyle = color;
  c.lineWidth = 2.4;
  const paper = new Path2D(
    'M-31 -48 H14 L39 -23 V40 Q39 48 31 48 H-31 Q-39 48 -39 40 V-40 Q-39 -48 -31 -48 Z',
  );
  c.fill(paper);
  c.stroke(paper);
  c.stroke(new Path2D('M14 -48 V-29 Q14 -23 20 -23 H39'));
  label(c, 'CSS', 0, 10, 29, color);
  c.restore();
}

// A vertical pulse is one less-loader run. Reusing the client result never
// sends a second pulse through the server rule.
function compile(c: Context, x: number, start: number, end: number, t: number) {
  if (!t) return;
  const y = mix(start, end, t);
  segment(c, x, start, x, y, orange);
  segment(c, x - 8, y - 8, x, y, warm, 2.5);
  segment(c, x + 8, y - 8, x, y, warm, 2.5);
  flare(c, [x, y], 10 * Math.sin(t * Math.PI));
}

export function loaderCache(c: Context, p: number, portrait: boolean) {
  const zh = document.documentElement.lang.startsWith('zh');
  const first = ease(p, 7.11, 7.26);
  const split = ease(p, 7.32, 7.46);
  const insert = ease(p, 7.51, 7.63);
  const miss = ease(p, 7.65, 7.73);
  const repeat = ease(p, 7.75, 7.86);
  const missVisible = miss * (1 - ease(p, 7.98, 8.03));
  const hit = ease(p, 8.03, 8.1);
  const reuse = ease(p, 8.1, 8.27);

  const side = portrait ? 190 : 262;
  const titleY = portrait ? -304 : -212;
  const row = portrait ? 86 : 62;
  const resultY = portrait ? 65 : 45;
  const size = portrait ? 34 : 29;
  const client = mix(0, -side, split);
  const server = side;
  c.translate(0, (1 - miss) * (portrait ? 96 : 66));
  c.lineCap = 'round';
  c.lineJoin = 'round';

  function rule(x: number, y: number, index: number, svg: boolean) {
    const number = x - size * 3.72;
    const accent = svg ? muted : missVisible ? warm : hit ? '#777370' : muted;
    c.beginPath();
    c.arc(number, y, size * 0.65, 0, 2 * Math.PI);
    c.fillStyle = accent + '16';
    c.fill();
    c.strokeStyle = accent;
    c.lineWidth = 1.5;
    c.stroke();
    label(c, String(index), number, y + 1, size * 0.82, accent);
    if (svg) {
      text(
        c,
        zh ? 'SVG 规则' : 'SVG rule',
        x + size * 0.96,
        y,
        size * 0.91,
        muted,
      );
    } else {
      label(c, 'less-loader', x + size * 0.96, y, size, hit ? cyan : '#fff4e9');
    }
  }

  function config(x: number, isServer: boolean) {
    c.save();
    if (isServer) c.globalAlpha *= ease(split, portrait ? 0.6 : 0.05, 1);
    const title = isServer
      ? zh
        ? '服务端'
        : 'Server'
      : zh
        ? '客户端'
        : 'Client';
    text(c, title, x + 30, titleY, size * 1.13);
    c.save();
    c.translate(x - c.measureText(title).width / 2 - 8, titleY);
    c.strokeStyle = warm;
    c.lineWidth = 2.6;
    if (isServer) {
      for (const dy of [-17, 3]) {
        c.beginPath();
        c.roundRect(-20, dy, 40, 14, 4);
        c.stroke();
        segment(c, -13, dy + 7, -10, dy + 7, warm, 3);
      }
    } else {
      c.beginPath();
      c.roundRect(-20, -16, 40, 28, 4);
      c.stroke();
      c.stroke(new Path2D('M0 12 V20 M-10 20 H10'));
    }
    c.restore();

    // Insert an unrelated SVG rule above the same transform. Keep the
    // original row moving continuously so the change in position is visible.
    const y = titleY + row;
    const shift = isServer ? insert : 0;
    rule(x, y + shift * row, shift > 0.5 ? 2 : 1, false);
    if (shift) {
      c.globalAlpha *= ease(shift, 0.61, 1);
      rule(x, y, 1, true);
    }
    c.restore();
  }

  config(client, false);
  compile(c, client, titleY + row + 30, resultY - 62, first);
  file(c, client, resultY, warm, ease(first, 0.7, 1));
  if (!split) return;
  config(server, true);

  // Replay the same server request under 2.4. The client keeps its CSS
  // throughout, and the 2.3 outcome stays on screen for comparison.
  const left = client + 60;
  if (missVisible) {
    c.save();
    c.globalAlpha *= missVisible;
    c.setLineDash([6, 9]);
    segment(c, left, resultY, -28, resultY, '#ff99568a');
    segment(c, 28, resultY, server - 60, resultY, '#ff99568a');
    c.setLineDash([]);
    glow(c, 0, resultY, 60, '#ff702829');
    for (const dy of [-11, 11]) {
      segment(c, -11, resultY - dy, 11, resultY + dy, warm, 4);
    }
    text(c, zh ? '缓存未命中' : 'Cache miss', 0, resultY - 48, size, warm);
    compile(c, server, titleY + row * 2 + 28, resultY - 62, repeat);
    file(c, server, resultY, warm, ease(repeat, 0.7, 1));
    c.restore();
  }

  if (hit) {
    c.save();
    c.globalAlpha *= hit;
    // Copy the existing file across the gap, keeping the original in cache.
    const copy = mix(client, server, reuse);
    const head = copy - 60;
    segment(c, left, resultY, server - 60, resultY, '#75e7ff35');
    if (head > left + 11) {
      segment(c, left, resultY, head, resultY, cyan, 3);
      segment(c, head - 11, resultY - 10, head, resultY, cyan, 3);
      segment(c, head - 11, resultY + 10, head, resultY, cyan, 3);
    }
    text(c, zh ? '复用缓存' : 'Cache hit', 0, resultY - 82, size, cyan);
    file(c, copy, resultY, cyan, ease(copy - client, 62, 108));
    c.restore();
  }

  function outcome(
    version: string,
    detail: string,
    y: number,
    color: string,
    alpha: number,
  ) {
    if (!alpha) return;
    c.save();
    c.globalAlpha *= alpha;
    const font = portrait ? (zh ? 30 : 25) : 27;
    const start = zh ? -11 * font : -12.4 * font;
    text(c, version, start, y, font, color, 'left');
    text(c, detail, start + 6.9 * font, y, font, color, 'left');
    c.restore();
  }
  outcome(
    'Rspack 2.3',
    zh
      ? '规则位置变了，服务端再编译一次'
      : 'The rule moved, so Less runs again.',
    portrait ? 222 : 158,
    hit ? muted : warm,
    miss,
  );
  outcome(
    'Rspack 2.4',
    zh ? '忽略规则位置，服务端直接用缓存' : 'The server reuses the cached CSS.',
    portrait ? 297 : 216,
    cyan,
    hit,
  );
}
