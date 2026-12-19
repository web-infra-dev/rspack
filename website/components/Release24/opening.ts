import { iconNames, iconPath } from './example';
import { ease, flare, glow, type Frame } from './graphics';
import { space } from './particles';

// The heading and the code travel together. Leave the last half screen
// for reading the stationary snippet before the camera turns.
export const start = -1.75;

export function opening(frame: Frame, title: HTMLElement) {
  const { c, width, height, p, unit, portrait } = frame;
  const scroll = ease(p, start, -0.55);
  const travel = height * 0.72;
  const offset = travel * scroll;
  const visible = 1 - ease(scroll, 0.45, 0.88);
  title.style.visibility = visible ? 'visible' : 'hidden';
  if (!visible) return travel - offset;

  title.style.transform = `translateY(calc(-50% - ${offset * unit}px))`;
  // This shot rests between scrolls. Rewind the stars with the heading.
  space({ ...frame, time: scroll }, scroll * 0.35, visible * 0.58, 0);

  // Preview the same seven exports on a single arc of light.
  const gap = Math.min(width * 0.116, portrait ? 86 : 154);
  const rise = gap * 0.06;
  // A wrapped document heading needs more clearance on short screens.
  const titleBottom = title.offsetHeight / (2 * unit) - height * 0.1;
  const arc = Math.max(height * 0.11, titleBottom + height * 0.05 + 70);
  c.save();
  c.translate(0, arc - offset);
  const light = c.createLinearGradient(-gap * 4, 0, gap * 4, 0);
  light.addColorStop(0, 'transparent');
  light.addColorStop(0.5, '#ff913f');
  light.addColorStop(1, 'transparent');
  c.strokeStyle = light;
  c.lineWidth = 1.3;
  const radius = gap * 5;
  for (const depth of [0.72, 1, 1.4, 1.52]) {
    const edge = depth * rise * 25;
    c.globalAlpha = visible * (depth === 1 ? 0.92 : 0.19);
    c.beginPath();
    c.moveTo(-radius, edge);
    c.quadraticCurveTo(0, -edge, radius, edge);
    c.stroke();
  }
  c.globalAlpha = visible;
  glow(c, 0, 0, gap * 1.6, '#ff630027');
  flare(c, [0, 0], 15);
  for (const [i, name] of iconNames.entries()) {
    const position = i - (iconNames.length - 1) / 2;
    const active = name === 'Bolt';
    const scale = active ? 2.4 : 1.6;
    c.save();
    c.translate(position * gap, rise * position ** 2 - 46);
    c.scale(scale, scale);
    c.translate(-12, -12);
    if (active) {
      glow(c, 12, 12, 27, '#ff761c66');
      c.fillStyle = '#ffae5e';
      c.fill(iconPath(name));
    } else {
      c.globalAlpha *= 0.81 - Math.abs(position) * 0.16;
      c.strokeStyle = '#e5d9cf';
      c.lineJoin = 'round';
      c.lineWidth = 1.5;
      c.stroke(iconPath(name));
    }
    c.restore();
  }
  c.restore();
  return travel - offset;
}
