import { ease, glow, type Frame } from './graphics';
import { space } from './particles';

// The logo and the code travel together. Leave the last half screen
// for reading the stationary snippet before the camera turns.
export const start = -1.75;

export function opening(frame: Frame, title: HTMLElement) {
  const { c, height, p, unit } = frame;
  const scroll = ease(p, start, -0.55);
  const travel = height * 0.72;
  const offset = travel * scroll;
  const visible = 1 - ease(scroll, 0.45, 0.88);
  title.style.visibility = visible ? 'visible' : 'hidden';
  if (!visible) return travel - offset;

  title.style.opacity = String(visible);
  title.style.transform = `translateY(calc(-50% - ${offset * unit}px))`;
  space({ ...frame, time: scroll }, scroll * 0.35, visible * 0.68, 0);
  c.save();
  c.globalAlpha = visible;
  glow(c, 0, -offset - height * 0.07, 350, '#ff631116');
  c.restore();
  return travel - offset;
}
