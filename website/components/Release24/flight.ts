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

const crossing = 3.5;
export const arrival = launch + crossing * 2;

// Center the camera on the actual path string as the code plane approaches.
function barrel(frame: Frame, file: HTMLElement, local: number, side: number) {
  const { c, unit, portrait } = frame;
  const star = file.querySelector<HTMLElement>('[data-star]')!;
  const path = file.querySelector<HTMLElement>('[data-path]')!;
  const enter = ease(local, 0.61, 1.65);
  const follow = ease(local, 1.7, 2.28);
  const hold = ease(local, 2.26, 3);
  const dive = ease(local, 3, crossing);
  const focus = ease(local, 2.46, 3.36);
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
    follow,
  );
  const inlet = anchor(frame, star);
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
  return inlet;
}

export function flight(frame: Frame, files: HTMLElement[], leaf: HTMLElement) {
  const { p, portrait } = frame;
  const index = Math.min(2, Math.max(0, Math.floor((p - launch) / crossing)));
  const phase = p - launch - index * crossing;
  const enter = ease(phase, 0, 1.65);
  const direction = index % 2 === 0 ? 1 : -1;
  const velocity = Math.sin(Math.PI * enter);
  space(
    frame,
    index * 3 + enter * 3,
    ease(p, launch - 2.1, launch) *
      (1 - ease(p, arrival + 1.5, arrival + 4.15)),
    velocity,
  );

  if (p < launch) {
    for (const file of files) file.style.visibility = 'hidden';
    return;
  }
  let target: Point = [0, 0];
  for (const [i, file] of files.entries()) {
    if (i !== index) file.style.visibility = 'hidden';
    else target = barrel(frame, file, phase, direction);
  }
  if (phase > 2) return;
  if (index === 2) {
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
  // at the star in the next file. It is the same motion in reverse.
  const bend = portrait ? 343 : 685;
  const path = (t: number) =>
    curve([0, 0], [-bend * direction, 535], [bend * direction, 230], target, t);
  charge(frame, [0, 0], 1, ease(phase, -0.34, 0.43));
  comet(
    frame,
    path,
    enter,
    ease(phase, 0.02, 0.35) * (1 - ease(phase, 1.65, 2)),
  );
}
