import { barrels } from './example';
import {
  anchor,
  curve,
  ease,
  marker,
  line,
  plane,
  point,
  type Frame,
  type Point,
} from './graphics';
import { launch } from './namespace';
import { charge, space } from './particles';
import { horizon, passage, traveler } from './passage';

const landing = 1.65;
const scanTime = 2.4;
const scanEnd = landing + scanTime;
const reachStar = 4.62;
const crossing = 6.5;
const through = launch + crossing;
const flightTime = 2;
export const arrival = through + 4.5;
export const landed = arrival + flightTime;
const count = barrels[0].before.length + barrels[0].after.length;
export const barrelStills = [
  ...Array.from(
    { length: count },
    (_, i) => launch + landing + ((i + 0.65) * scanTime) / count,
  ),
  launch + 5.32,
  through + 1.6,
  through + 2.5,
  through + 3.52,
];

export function bindBarrel(file: HTMLElement) {
  return {
    file,
    star: file.querySelector<HTMLElement>('[data-star]')!,
    path: file.querySelector<HTMLElement>('[data-path]')!,
    rows: Array.from(
      file.querySelectorAll<HTMLElement>('[data-export]'),
      (row) => ({
        row,
        name: row.querySelector<HTMLElement>('[data-name]')!,
      }),
    ),
  };
}

type Barrel = ReturnType<typeof bindBarrel>;

// Each named re-export in icons.ts is a miss. Check the names in
// source order, including the ones below export *, before following the star.
function compareExports(frame: Frame, { rows, star }: Barrel, local: number) {
  const { c, portrait, unit } = frame;
  const cursor = ((local - landing) * rows.length) / scanTime;
  const current = Math.max(0, Math.min(rows.length - 1, Math.floor(cursor)));
  const t = cursor - current;
  const last = current === rows.length - 1;
  const move = last ? ease(local, scanEnd, reachStar) : ease(t, 0.66, 1);
  const strike = (age: number) => ease(age, 0.26, 0.63);

  for (const [i, { row }] of rows.entries()) {
    const age = cursor - i;
    const leave =
      i === rows.length - 1
        ? ease(local, scanEnd, 4.46)
        : ease(age, 0.76, 0.94);
    row.style.setProperty(
      '--check',
      String(ease(age, -0.06, 0.12) * (1 - leave)),
    );
    row.style.setProperty('--strike', String(strike(age)));
    row.style.setProperty('--reject', String(ease(age, 0.57, 0.96)));
  }
  const inlet = anchor(frame, star);
  if (local >= 5) return { inlet, target: inlet };

  // Measure the letters on the tilted plane. The incoming comet ends at
  // the first name and its head then draws the strike on each actual token.
  function edge(index: number, progress: number): Point {
    const { left, width, top, height } =
      rows[index].name.getBoundingClientRect();
    return [
      (left + width * progress) / unit - frame.width / 2,
      (top + height / 2) / unit - frame.height / 2,
    ];
  }
  const start = edge(current, strike(t));
  if (local < landing) return { inlet, target: start };
  const end = last ? inlet : edge(current + 1, 0);
  const bend = portrait ? 38 : 60;
  const travel = (u: number) =>
    curve(
      start,
      [start[0] + bend, start[1] + bend],
      [end[0] - bend, end[1] + (last ? 1 : -1) * bend],
      end,
      u,
    );
  c.save();
  c.globalAlpha = ease(local, landing, 1.95) * (1 - ease(local, 4.69, 5));
  if (move > 0 && move < 1) {
    const tail = Array.from({ length: 14 }, (_, i) =>
      travel(Math.max(0, move - i * 0.032)),
    );
    line(c, tail, `rgba(255, 156, 85, ${0.7 * Math.sin(move * Math.PI)})`, 2);
  }
  marker(
    c,
    travel(move),
    (portrait ? 3 : 4) * (1 + Math.sin(strike(t) * Math.PI) * 0.4),
  );
  c.restore();
  return { inlet, target: start };
}

// Center the camera on the actual path string as the code plane approaches.
function barrel(frame: Frame, refs: Barrel, local: number, focusPoint: Point) {
  const { c, unit, portrait } = frame;
  const { file, path } = refs;
  const enter = ease(local, 0.38, landing);
  const selected = ease(local, 4.14, reachStar);
  const follow = ease(local, 4.7, 5.28);
  const hold = ease(local, 5.26, 6);
  const dive = ease(local, 6, crossing);
  const focus = ease(local, 5.46, 6.36);
  const zoom = (0.04 + 0.96 * enter + 0.13 * hold) / (1 - 0.93 * dive);
  const center =
    (path.offsetLeft + path.offsetWidth / 2 - file.offsetWidth / 2) / unit;
  const lineY =
    (path.offsetTop + path.offsetHeight / 2 - file.offsetHeight / 2) / unit;
  const cx = focusPoint[0] * (1 - enter) - center * focus * zoom;
  const cy = focusPoint[1] * (1 - enter) - lineY * focus * zoom;
  const tilt = 1 - focus;
  plane(
    frame,
    file,
    cx,
    cy,
    zoom,
    tilt * (38 - 25 * enter),
    tilt * 7,
    ease(enter, 0.1, 0.97) * (1 - ease(dive, 0.35, 0.95)),
    selected,
  );
  const { inlet, target } = compareExports(frame, refs, local);
  const destination = anchor(frame, path);
  const offset = (portrait ? 27 : 39) * zoom;
  const a: Point = [inlet[0], inlet[1] + offset];
  const b: Point = [destination[0], destination[1] + offset];
  if (follow > 0 && dive < 1) {
    const head = point(a, b, follow);
    c.save();
    c.globalAlpha = (1 - dive) * ease(follow, 0, 0.12);
    line(c, [a, head], '#ff872d', 1.5 + hold);
    marker(c, head, 4);
    c.restore();
    charge(frame, point(b, destination, hold), hold, dive);
  }
  return target;
}

// Keep moving through paths.ts. The non-matching names part together,
// leaving a channel for the same requested name underneath export *.
function forward(
  frame: Frame,
  { file, star, path }: Barrel,
  t: number,
  origin: Point,
): Point {
  const { c, unit, portrait } = frame;
  const enter = ease(t, 0.32, landing);
  const split = ease(t, 1.28, 2.54);
  const follow = ease(t, 1.93, 3.19);
  const power = ease(t, 3.15, 4);
  const dive = ease(t, 4, 4.5);
  const focus = ease(t, 2.72, 4.28);
  const scale = (0.04 + 0.96 * enter + 0.14 * split) / (1 - 0.93 * dive);
  const x =
    (path.offsetLeft + path.offsetWidth / 2 - file.offsetWidth / 2) / unit;
  const y =
    (star.offsetTop + star.offsetHeight / 2 - file.offsetHeight / 2) / unit;
  file.style.setProperty('--split', String(split));
  // Bring the lower exports in behind Bolt as it rises to the wildcard.
  file.style.setProperty('--approach', String(ease(t, 1, landing)));
  file.style.setProperty('--strike', String(ease(t, 1.62, 2.22)));
  plane(
    frame,
    file,
    origin[0] * (1 - enter) - x * focus * scale,
    origin[1] * (1 - enter) - y * enter * scale,
    scale,
    (-38 + 54 * enter) * (1 - focus),
    -9 * (1 - focus),
    ease(enter, 0.1, 0.97) * (1 - ease(dive, 0.35, 0.95)),
    enter,
  );

  const inlet = anchor(frame, star);
  const destination = anchor(frame, path);
  const gap = (portrait ? 34 : 47) * scale;
  const from: Point = [inlet[0], inlet[1] + gap];
  if (t < landing) return from;
  const end: Point = [destination[0], destination[1] + gap];
  const head = point(from, end, follow);
  c.save();
  c.globalAlpha = 1 - dive;
  line(c, [inlet, from, head], '#ff822c', 2);
  marker(c, head, 4);
  if (power < 1) traveler(frame, [head[0], head[1] + 45], 1 - power);
  c.restore();
  charge(frame, point(end, destination, power), power, dive);
  return head;
}

export function flight(
  frame: Frame,
  [outer, inner]: Barrel[],
  leaf: HTMLElement,
) {
  const { p } = frame;
  // Start accelerating during the last half-screen of the outgoing shot.
  const index = p < through - 0.5 ? 0 : p < arrival - 0.5 ? 1 : 2;
  const phase = p - [launch, through, arrival][index];
  const t = ease(phase, -0.5, landing);
  const focus = horizon(frame, index, t);
  frame.c.save();
  frame.c.translate(focus[0] * Math.sin(Math.PI * t), focus[1]);
  space(
    frame,
    (index + t) * 3,
    ease(p, launch - 2.1, launch) * (1 - ease(p, arrival + 1.5, landed + 2.15)),
    Math.sin(Math.PI * t),
  );
  frame.c.restore();

  let target: Point = [0, 0];
  if (p >= launch && p < through)
    target = barrel(frame, outer, p - launch, focus);
  else outer.file.style.visibility = 'hidden';
  if (p >= through && p < arrival)
    target = forward(frame, inner, p - through, focus);
  else inner.file.style.visibility = 'hidden';
  if (phase > flightTime || (index === 1 && phase >= landing)) return;
  if (p >= arrival) {
    const enter = ease(phase, 0.32, landing);
    plane(
      frame,
      leaf,
      focus[0] * (1 - enter),
      focus[1] * (1 - enter),
      0.04 + 0.96 * enter,
      29 * (1 - enter),
      -9 * (1 - enter),
      ease(enter, 0.12, 0.97),
    );
    target = anchor(frame, leaf.querySelector<HTMLElement>('[data-bolt]')!);
  }
  passage(frame, index, phase, t, focus, target);
}
