import { iconPath } from './example';
import {
  curve,
  ease,
  glow,
  label,
  line,
  mix,
  orange,
  point,
  type Context,
  type Point,
} from './graphics';

const cyan = '#75e7ff';
const amber = '#ffa561';
const muted = '#918b88';
const tau = 2 * Math.PI;
type Route = (t: number) => Point;

// A completed path keeps its direction when scrolling stops. Fade it out
// between builds. Only the rejected request travels back to the source.
function trace(
  c: Context,
  route: Route,
  progress: number,
  color: string,
  opacity = 1,
  payload = '',
) {
  const path = (end: number) =>
    Array.from({ length: 41 }, (_, i) => route((i * end) / 40));
  const track = path(1);
  line(c, track, '#3c3735', 1.6);
  if (!progress || !opacity) return;
  c.save();
  c.globalAlpha *= opacity;
  const lit = progress === 1 ? track : path(progress);
  line(c, lit, color + '16', 11);
  line(c, lit, color, 2.2);

  if (progress > 0.55) {
    const [x, y] = track[21];
    c.save();
    c.translate(x, y);
    c.rotate(Math.atan2(y - track[20][1], x - track[20][0]));
    c.globalAlpha *= ease(progress, 0.55, 0.86);
    line(
      c,
      [
        [-7, -6],
        [0, 0],
        [-7, 6],
      ],
      color,
      2.7,
    );
    c.restore();
  }
  if (progress < 1) {
    const [x, y] = route(progress);
    glow(c, x, y, 65, color + '77');
    glow(c, x, y, 14, color);
    c.fillStyle = '#fff';
    c.beginPath();
    c.arc(x, y, 4, 0, tau);
    c.fill();
    if (payload) {
      c.globalAlpha *=
        ease(progress, 0.06, 0.32) * (1 - ease(progress, 0.7, 0.94));
      label(c, payload, x, y - 38, 25, '#fff0d5');
    }
  }
  c.restore();
}

function file(c: Context, [x, y]: Point, input: boolean, ready: number) {
  c.save();
  c.translate(x, y);
  const tint = input ? amber : orange;
  glow(c, 0, 0, 100, tint + '22');
  const outline: Point[] = [
    [-35, -44],
    [12, -44],
    [35, -21],
    [35, 44],
    [-35, 44],
    [-35, -44],
  ];
  line(c, outline, ready ? tint : '#69625f', 2.3);
  c.fillStyle = ready ? '#20140e' : '#0c0a09';
  c.fill();
  line(
    c,
    [
      [12, -44],
      [12, -21],
      [35, -21],
    ],
    ready ? tint : '#69625f',
    2,
  );
  c.globalAlpha *= ready;
  if (input) label(c, '@', -1, 5, 47, amber);
  else {
    c.translate(-24, -19);
    c.scale(2, 2);
    c.fillStyle = orange;
    c.fill(iconPath('Bolt'));
  }
  c.restore();
}

// The wheel turns once per actual transform. Its count and rotation stay
// fixed throughout the entire SSR hit, including while the camera pulls back.
function wheel(c: Context, y: number, runs: number, skipped: number) {
  const pulse = Math.abs(Math.sin(runs * Math.PI));
  c.save();
  c.translate(0, y);
  c.scale(1 + 0.13 * pulse, 1 + 0.13 * pulse);
  c.save();
  c.globalAlpha *= 1 - 0.75 * skipped;
  glow(c, 0, 0, 119 + 50 * pulse, '#ff650033');
  c.beginPath();
  c.arc(0, 0, 49, 0, tau);
  c.strokeStyle = '#b96229';
  c.lineWidth = 1.6;
  c.stroke();
  c.fillStyle = '#1d100a';
  c.fill();
  c.rotate(runs * tau);
  if (pulse > 0.001) {
    glow(c, 0, -60, 44, '#ff8523bc');
    c.beginPath();
    c.arc(0, 0, 56, -0.51 * tau, -0.25 * tau);
    c.strokeStyle = '#ffe1a6';
    c.lineWidth = 3;
    c.stroke();
  }
  for (let i = 0; i < 48; i++) {
    c.rotate(tau / 48);
    c.fillStyle = i % 12 < 4 ? amber : '#ff742754';
    c.fillRect(-1, 55, 2, i % 12 === 0 ? 12 : 6);
  }
  c.restore();
  glow(c, 0, 0, 75, 'rgba(255,104,21,' + pulse * 0.5 + ')');
  label(
    c,
    `× ${Math.ceil(runs)}`,
    0,
    1,
    35,
    skipped > 0.5 ? '#e0dcd7' : '#ffbc89',
  );
  c.restore();
}

// The same three plates open to accept a write or release a cached result.
function stack(
  c: Context,
  y: number,
  version: string,
  color: string,
  lift: number,
) {
  c.save();
  c.translate(0, y);
  glow(c, 0, 0, 128, color + '28');
  for (let i = 1; i >= -1; i--) {
    const dy = i * (15 + 9 * lift);
    line(
      c,
      [
        [-66, dy],
        [0, dy - 32],
        [66, dy],
        [0, dy + 32],
        [-66, dy],
      ],
      color,
      2,
    );
    c.fillStyle = i === -1 ? '#10161b' : '#0b0a0a';
    c.fill();
  }
  label(c, version, 0, -14 - 9 * lift, 25, color);
  c.restore();
}

// Keep the same line of Less on screen from the close-up to the final CSS.
// Only the variable is replaced. A read from cache reveals the same value.
function source(c: Context, portrait: boolean, open: number, result: number) {
  const size = mix(portrait ? 38 : 49, portrait ? 36 : 34, open);
  const advance = size * 0.6;
  const x = -12.5 * advance;
  const y = mix(67, portrait ? 346 : 230, open);
  c.save();
  c.globalAlpha *= 1 - ease(open, 0, 0.6);
  label(c, '// theme.less', x + advance * 6.5, -108, size, muted);
  label(c, '@brand:', x + advance * 3.5, -16, size, amber);
  label(c, '#ff7427;', x + advance * 12, -16, size, orange);
  c.restore();
  label(c, '.bolt { color:', x + 7 * advance, y, size, '#faecde');
  label(c, '; }', x + 23.5 * advance, y, size, '#faecde');
  const valueX = x + 18.5 * advance;
  c.save();
  c.beginPath();
  c.rect(valueX - 4 * advance, y - size * 0.65, 8 * advance, size * 1.3);
  c.clip();
  label(c, '@brand', valueX, y - size * 1.3 * result, size, amber);
  label(c, '#ff7427', valueX, y + size * 1.3 * (1 - result), size, orange);
  c.restore();
}

export function loaderCache(c: Context, p: number, portrait: boolean) {
  // Client computes and stores the first result.
  const open = ease(p, 7.09, 7.225);
  const first = ease(p, 7.235, 7.31);
  const run = ease(p, 7.31, 7.39);
  const output = ease(p, 7.39, 7.46);
  const write = ease(p, 7.46, 7.54);

  // SSR changes only the rule index. Follow the upper route past the loader.
  const ssr = ease(p, 7.56, 7.635);
  const lookup = ease(p, 7.64, 7.755);
  const read = ease(p, 7.775, 7.89);

  // Change the loader's own version. Reject v1, run again and store v2.
  const edit = ease(p, 7.965, 8.025);
  const check = ease(p, 8.025, 8.1);
  const back = ease(p, 8.13, 8.19);
  const retry = ease(p, 8.19, 8.24);
  const rerun = ease(p, 8.24, 8.31);
  const emit = ease(p, 8.31, 8.37);
  const replace = ease(p, 8.37, 8.43);
  const stored = write === 1 && back < 1;
  const saving = (write > 0 && write < 1) || (replace > 0 && replace < 1);
  const reused = lookup === 1 && edit === 0;
  const ready =
    ease(output, 0.7, 1) * (1 - ssr) +
    ease(read, 0.7, 1) * (1 - edit) +
    ease(emit, 0.7, 1);
  source(c, portrait, open, ready);
  if (!open) return;

  const x = portrait ? 228 : 356;
  const y = portrait ? 67 : 48;
  const cacheY = portrait ? -146 : -102;
  const fileY = y + (portrait ? 90 : 94);
  const size = portrait ? 30 : 26;
  const left: Point = [-x, y],
    right: Point = [x, y];
  const branch =
    (sign: number): Route =>
    (t) =>
      curve(
        [sign * x, y - 44],
        [sign * x, y - 154],
        [sign * 167, cacheY],
        [sign * 65, cacheY],
        t,
      );
  const miss = check === 1 && replace === 0;
  const tint = miss ? amber : write ? cyan : muted;
  c.save();
  c.globalAlpha *= ease(open, 0.36, 1);
  c.translate(0, (1 - open) * -110);
  c.lineJoin = 'round';
  c.lineCap = 'round';

  // Keep source, result and number of executions in fixed positions.
  const bypass = ssr - back;
  const direct = 1 - 0.84 * bypass;
  const send = (t: number) => point([-x + 35, y], [-58, y], t);
  const receive = (t: number) => point([58, y], [x - 35, y], t);
  trace(c, send, ssr === 1 ? retry : first, orange, direct);
  trace(c, receive, ssr === 1 ? emit : output, orange, direct);

  const retrieve = branch(1);
  if (edit === 1)
    trace(c, branch(-1), check * (1 - back), miss ? amber : cyan, 1, 'v2');
  else trace(c, branch(-1), lookup, cyan, 1 - edit, 'v1');
  if (ssr === 1 && edit < 1) {
    trace(c, (t) => retrieve(1 - t), read, cyan, 1 - edit, orange);
  } else {
    trace(
      c,
      retrieve,
      ssr === 1 ? replace : write,
      cyan,
      ssr === 1 ? 1 : 1 - ssr,
      orange,
    );
  }

  file(c, left, true, 1);
  file(c, right, false, ready);
  label(c, 'theme.less', -x, fileY, size, amber);
  label(c, 'CSS', x, fileY, size, ready ? amber : muted);
  wheel(c, y, run + rerun, bypass);
  label(
    c,
    'less-loader',
    0,
    portrait ? 232 : fileY,
    size,
    bypass > 0.5 ? muted : amber,
  );

  const lift = Math.sin(Math.PI * (write + read + back + replace));
  stack(
    c,
    cacheY,
    replace === 1 ? 'v2' : stored ? 'v1' : '–',
    tint,
    Math.abs(lift),
  );
  if (miss && stored) {
    line(
      c,
      [
        [-21, cacheY - 14],
        [mix(-21, 21, ease(p, 8.1, 8.13)), cacheY - 14],
      ],
      orange,
      3,
    );
  }
  let status = stored || replace === 1 ? 'CACHED' : 'CACHE';
  if (saving) status = 'SAVING';
  if (reused) status = 'CACHE HIT';
  if (miss) status = 'CACHE MISS';
  label(c, status, 0, cacheY - (portrait ? 97 : 82), size, tint);

  const top = portrait ? -382 : -247;
  const titleX = portrait ? 0 : -208;
  const swap = Math.sin(ssr * Math.PI);
  c.save();
  c.globalAlpha *= 1 - swap;
  c.translate(0, swap * (ssr > 0.5 ? 18 : -18));
  label(c, ssr > 0.5 ? 'SSR' : 'Client', titleX - 92, top, size + 2);
  label(c, '/', titleX - 12, top, size, muted);
  label(
    c,
    ssr > 0.5 ? 'rules[2]' : 'rules[0]',
    titleX + 87,
    top,
    size,
    ssr > 0.5 ? cyan : amber,
  );
  c.restore();
  const versionX = portrait ? 0 : 198;
  const versionY = portrait ? -326 : top;
  label(c, 'cache.version =', versionX - size * 1.5, versionY, size, '#cdc4bf');
  const valueX = versionX + size * 4.8;
  if (edit) glow(c, valueX, versionY, 76, '#ff641632');
  label(
    c,
    edit > 0.5 ? "'v2'" : "'v1'",
    valueX,
    versionY,
    size,
    edit > 0.5 ? amber : '#fff4db',
  );
  c.restore();
}
