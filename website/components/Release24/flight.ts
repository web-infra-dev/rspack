import { barrels } from './example';
import {
  anchor,
  curve,
  ease,
  flare,
  line,
  plane,
  point,
  type Frame,
  type Point,
} from './graphics';
import { launch } from './namespace';
import { charge, comet, space } from './particles';

const landing = 1.65;
const scanTime = 2.4;
const scanEnd = landing + scanTime;
const reachStar = 4.62;
const crossing = 6.5;
const flightTime = 2;
export const arrival = launch + crossing * barrels.length;
export const landed = arrival + flightTime;
export const graphStart = landed + 4.25;
export const barrelStills = barrels.flatMap(({ before, after }, index) => {
  const start = launch + index * crossing;
  const count = before.length + after.length;
  return [
    ...Array.from(
      { length: count },
      (_, i) => start + landing + ((i + 0.65) * scanTime) / count,
    ),
    start + 5.32,
  ];
});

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

// Each named re-export in these two files is a miss. Check the names in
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
  flare(
    c,
    travel(move),
    (portrait ? 8 : 12) * (1 + Math.sin(strike(t) * Math.PI) * 0.4),
  );
  c.restore();
  return { inlet, target: start };
}

// Center the camera on the actual path string as the code plane approaches.
function barrel(frame: Frame, refs: Barrel, local: number, side: number) {
  const { c, unit, portrait } = frame;
  const { file, path } = refs;
  const enter = ease(local, 0.61, landing);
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
  const cx =
    side * (1 - enter) * (portrait ? 150 : 370) - center * focus * zoom;
  const cy = side * (1 - enter) * -132 - lineY * focus * zoom;
  const tilt = (1 - focus) * side;
  plane(
    frame,
    file,
    cx,
    cy,
    zoom,
    tilt * (59 - 46 * enter),
    tilt * 7,
    enter * (1 - ease(dive, 0.35, 0.95)),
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
    flare(c, head, 12);
    c.restore();
    // Split one shock wave across the exit and entrance of consecutive shots.
    charge(
      frame,
      point(b, destination, hold),
      hold,
      ease(local, crossing - 0.34, crossing + 0.43),
    );
  }
  return target;
}

export function flight(frame: Frame, files: Barrel[], leaf: HTMLElement) {
  const { p, portrait } = frame;
  const index = Math.min(
    files.length,
    Math.max(0, Math.floor((p - launch) / crossing)),
  );
  const phase = p - launch - index * crossing;
  const enter = ease(phase, 0, landing);
  const direction = index % 2 === 0 ? 1 : -1;
  const velocity = Math.sin(Math.PI * enter);
  space(
    frame,
    index * 3 + enter * 3,
    ease(p, launch - 2.1, launch) *
      (1 - ease(p, arrival + 1.5, graphStart + 2.15)),
    velocity,
  );

  if (p < launch) {
    for (const { file } of files) file.style.visibility = 'hidden';
    return;
  }
  let target: Point = [0, 0];
  for (const [i, refs] of files.entries()) {
    if (i !== index) refs.file.style.visibility = 'hidden';
    else target = barrel(frame, refs, phase, direction);
  }
  if (phase > flightTime) return;
  if (index === files.length) {
    plane(
      frame,
      leaf,
      (portrait ? 110 : 360) * (1 - enter),
      -95 * (1 - enter),
      0.04 + 0.96 * enter,
      58 * (1 - enter),
      -12 * (1 - enter),
      ease(enter, 0.27, 1),
    );
    target = anchor(frame, leaf.querySelector<HTMLElement>('[data-bolt]')!);
  }

  // The export comes out of the previous portal, banks, then slows down
  // at the first name in the next file. It is the same motion in reverse.
  const bend = portrait ? 343 : 685;
  const path = (t: number) =>
    curve([0, 0], [-bend * direction, 535], [bend * direction, 230], target, t);
  charge(frame, [0, 0], 1, ease(phase, -0.34, 0.43));
  comet(
    frame,
    path,
    enter,
    ease(phase, 0.02, 0.35) * (1 - ease(phase, landing, flightTime)),
  );
}
