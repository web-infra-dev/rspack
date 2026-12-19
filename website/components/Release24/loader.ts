import {
  curve,
  ease,
  glow,
  label,
  line,
  orange,
  type Context,
  type Point,
} from './graphics';

const hit = '#8ae0f4';
const css = '#ff7427';

// The two builds use the same resource, loader and options. Only the
// rule index differs. Copy the actual CSS value on a hit, then replay
// the transform when that loader's version changes.
export function loaderCache(c: Context, phase: number, portrait: boolean) {
  const run = ease(phase, 7.1, 7.38);
  const request = ease(phase, 7.34, 7.53);
  const transfer = ease(phase, 7.53, 7.85);
  const version = ease(phase, 7.96, 8.08);
  const rerun = ease(phase, 8.18, 8.37);
  const edge = portrait ? 305 : 354;
  const size = portrait ? 31 : 34;
  const advance = size * 0.6;
  const start = -12.5 * advance - 26;
  const valueX = start + 18.5 * advance;
  const copied = ease(transfer, 0.66, 1);
  const first = 8,
    second = 192;
  const count = Number(run > 0) + Number(rerun > 0);
  const badge =
    1 + 0.22 * (Math.sin(run * Math.PI) + Math.sin(rerun * Math.PI));
  label(c, 'theme.less', -182, -215, 29, '#fff6ec');
  label(c, '→', -66, -215, 29, '#a4978d');
  label(c, 'less-loader', 61, -215, 29, '#fff6ec');
  glow(c, 230, -215, 76, '#ff762535');
  label(c, `× ${count}`, 230, -215, 34 * badge, '#ff974b');
  label(
    c,
    `cache: { version: 'v${version > 0.5 ? 2 : 1}' }`,
    0,
    -159,
    25,
    version > 0.5 ? orange : '#ffc397',
  );

  function value(y: number, result: number) {
    // Roll the variable out and its resolved color in through one opening.
    const shift = size * 1.28;
    c.save();
    c.beginPath();
    c.rect(valueX - 4 * advance, y - shift / 2, 8 * advance, shift);
    c.clip();
    label(c, '@brand', valueX, y - result * shift, size, '#efc297');
    label(c, css, valueX, y + (1 - result) * shift, size, '#ff9d63');
    c.restore();
    c.save();
    c.globalAlpha *= result;
    glow(c, edge - 34, y, 49, '#ff6a1633');
    c.fillStyle = css;
    c.beginPath();
    c.roundRect(edge - 48, y - 14, 28, 28, 6);
    c.fill();
    c.restore();
  }
  for (const ssr of [false, true]) {
    const y = ssr ? second : first;
    const cached = ssr && version < 0.5;
    const color = cached ? hit : orange;
    c.save();
    c.globalAlpha *= ssr ? request : 1;
    line(
      c,
      [
        [-edge, y - 106],
        [edge, y - 106],
      ],
      '#565053',
    );
    label(c, ssr ? 'SSR' : 'Client', -edge + (ssr ? 23 : 45), y - 60, 25);
    label(
      c,
      `rules[${ssr ? 2 : 0}] · v${ssr && version > 0.5 ? 2 : 1}`,
      0,
      y - 60,
      24,
      '#b1adb2',
    );
    let state = run === 1 ? 'BUILT' : run ? 'RUN' : 'READY';
    if (ssr) {
      if (cached) state = transfer === 1 ? 'CACHE HIT' : 'LOOKUP';
      else state = rerun === 1 ? 'REBUILT' : rerun ? 'RUN' : 'CACHE MISS';
    }
    label(c, state, edge - 7.2 * state.length, y - 60, 24, color);
    label(c, '.bolt { color:', start + 7 * advance, y, size, '#f6e5d7');
    label(c, '; }', start + 23.5 * advance, y, size, '#f6e5d7');
    const result = ssr ? copied * (1 - version) + rerun : run;
    value(y, result);
    c.restore();
  }
  if (transfer && version < 1) {
    c.save();
    c.globalAlpha *= 1 - version;
    // Route the cached result around the labels, swatch to swatch.
    const route = (t: number): Point =>
      curve(
        [edge - 14, first],
        [edge + 48, first],
        [edge + 48, second],
        [edge - 14, second],
        t,
      );
    const path = Array.from({ length: 31 }, (_, i) =>
      route((transfer * (1 - version) * i) / 30),
    );
    line(c, path, hit, 2);
    const [x, y] = path[path.length - 1];
    glow(c, x, y, 36, '#92f6ff99');
    c.fillStyle = hit;
    c.fillRect(x - 3, y - 3, 6, 6);
    c.restore();
  }
}
