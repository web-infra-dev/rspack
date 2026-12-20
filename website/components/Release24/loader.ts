import {
  curve,
  ease,
  flare,
  glow,
  label,
  line,
  mix,
  type Context,
  type Point,
} from './graphics';

const amber = '#ff9955';
const cyan = '#75e7ff';

function file(
  c: Context,
  x: number,
  name: string,
  size: number,
  color: string,
) {
  c.save();
  c.translate(x, 0);
  glow(c, 0, 0, 132, color + '30');
  const sheet = new Path2D(
    'M-35 -59 H15 L47 -27 V47 Q47 59 35 59 H-35 Q-47 59 -47 47 V-47 Q-47 -59 -35 -59 Z',
  );
  const fill = c.createLinearGradient(-43, -59, 47, 59);
  fill.addColorStop(0, color + '38');
  fill.addColorStop(1, color + '05');
  c.fillStyle = fill;
  c.fill(sheet);
  c.strokeStyle = color;
  c.lineWidth = 2.5;
  c.stroke(sheet);
  c.stroke(new Path2D('M15 -59 V-35 Q15 -27 23 -27 H47'));
  label(c, name.endsWith('.css') ? '{ }' : '</>', 0, 10, 34, color);
  label(c, name, 0, 102, size);
  c.restore();
}

function loader(c: Context, progress: number, size: number) {
  c.save();
  glow(c, 0, 0, 150, '#ff74273b');
  c.rotate(progress * Math.PI);
  c.strokeStyle = amber;
  c.lineWidth = 3;
  c.fillStyle = '#ff742721';
  c.beginPath();
  for (let i = 0; i < 10; i++) {
    c.rotate(Math.PI / 5);
    c.lineTo(-11, -43);
    c.lineTo(-8, -57);
    c.lineTo(8, -57);
    c.lineTo(11, -43);
  }
  c.closePath();
  c.moveTo(20, 0);
  c.arc(0, 0, 20, 0, 2 * Math.PI);
  c.fill('evenodd');
  c.stroke();
  c.restore();
  label(c, 'less-loader', 0, 102, size);
}

// The second pulse goes straight to the cached output, above the idle loader.
function shortcut(c: Context, side: number, progress: number) {
  const point = (t: number): Point =>
    curve([-side, -80], [-side, -219], [side, -219], [side, -80], t);
  const path = Array.from({ length: 49 }, (_, i) => point((progress * i) / 48));
  const tip = path[path.length - 1];
  line(c, path, '#75e7ff15', 18);
  line(c, path, '#75e7ff27', 8);
  line(c, path, cyan, 3);
  glow(c, ...tip, 65, '#75e7ff70');
  const before = path[path.length - 2];
  c.save();
  c.translate(...tip);
  c.rotate(Math.atan2(tip[1] - before[1], tip[0] - before[0]));
  c.strokeStyle = cyan;
  c.lineWidth = 3;
  c.stroke(new Path2D('M-14 -10 L0 0 L-14 10'));
  c.restore();
}

export function loaderCache(c: Context, p: number, portrait: boolean) {
  const zh = document.documentElement.lang.startsWith('zh');
  const side = portrait ? 246 : 352;
  const size = portrait ? 33 : 30;
  const run = ease(p, 7.14, 7.58);
  const again = ease(p, 7.67, 7.84);
  const hit = ease(p, 7.86, 8.22);
  const output = ease(run, 0.88, 1);
  c.lineCap = 'round';
  c.lineJoin = 'round';
  c.translate(0, mix(23, 64, again));

  c.save();
  c.globalAlpha *= 1 - again * 0.78;
  const x = mix(-side + 66, side - 66, run);
  for (const [start, end] of [
    [-side + 66, -74],
    [74, side - 66],
  ]) {
    line(
      c,
      [
        [start, 0],
        [end, 0],
      ],
      '#ffffff30',
      2,
    );
    if (x > start)
      line(
        c,
        [
          [start, 0],
          [Math.min(end, x), 0],
        ],
        amber,
        3,
      );
  }
  loader(c, ease(run, 0.25, 0.75), size);
  if (run > 0 && run < 1) flare(c, [x, 0], 12 * Math.sin(Math.PI * run));
  c.restore();

  file(c, -side, 'theme.less', size, amber);
  c.save();
  c.globalAlpha *= output;
  file(c, side, 'theme.css', size, hit > 0.94 ? cyan : amber);
  c.restore();

  if (hit) shortcut(c, side, hit);

  // Leave only the current build's status above its path.
  const y = mix(-142, -248, again);
  const [firstBuild, nextBuild, cacheHit] = zh
    ? ['首次构建', '再次构建', '缓存命中']
    : ['First build', 'Next build', 'Cache hit'];
  const status = hit > 0.5 ? cacheHit : again > 0.5 ? nextBuild : firstBuild;
  c.globalAlpha *= Math.abs(2 * again - 1) * Math.abs(2 * hit - 1);
  c.font = `600 ${portrait ? 43 : 38}px "Open Sans", system-ui, sans-serif`;
  c.textAlign = 'center';
  c.textBaseline = 'middle';
  c.fillStyle = hit > 0.5 ? cyan : '#faf4ef';
  c.fillText(status, hit > 0.5 ? 28 : 0, y);
  if (hit > 0.5) {
    c.translate(-c.measureText(status).width / 2 - 9, y);
    c.strokeStyle = cyan;
    c.lineWidth = 4;
    c.stroke(new Path2D('M-14 0 L-4 10 L16 -12'));
  }
}
