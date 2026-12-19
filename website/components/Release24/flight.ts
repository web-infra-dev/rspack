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
import { charge, space } from './particles';
import { horizon, passage } from './passage';

const landing = 1.65;
const scanTime = 2.4;
const scanEnd = landing + scanTime;
const reachStar = 4.62;
const crossing = 6.5;
const flightTime = 2;
export const arrival = launch + crossing * barrels.length;
export const landed = arrival + flightTime;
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
function barrel(
  frame: Frame,
  refs: Barrel,
  local: number,
  side: number,
  focusPoint: Point,
) {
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
  const tilt = (1 - focus) * side;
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
    flare(c, head, 12);
    c.restore();
    charge(frame, point(b, destination, hold), hold, dive);
  }
  return target;
}

export function flight(frame: Frame, files: Barrel[], leaf: HTMLElement) {
  const { p } = frame;
  // Start accelerating during the last half-screen of the outgoing shot.
  const index = Math.max(
    0,
    Math.min(files.length, Math.floor((p - launch + 0.5) / crossing)),
  );
  const phase = p - launch - index * crossing;
  const active = phase < 0 ? index - 1 : index;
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
  for (const [i, refs] of files.entries()) {
    if (i !== active) refs.file.style.visibility = 'hidden';
    else
      target = barrel(
        frame,
        refs,
        p - launch - i * crossing,
        i % 2 === 0 ? 1 : -1,
        focus,
      );
  }
  if (phase > flightTime) return;
  if (active === files.length) {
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
