export type Context = CanvasRenderingContext2D;
export type Point = [number, number];

export const orange = '#ff7427';
export const mix = (a: number, b: number, t: number) => a + (b - a) * t;
export const clamp = (x: number) => Math.max(0, Math.min(1, x));
export function ease(x: number, from: number, to: number) {
  const t = clamp((x - from) / (to - from));
  return t * t * (3 - 2 * t);
}

// All the scattered geometry has to land in exactly the same places on rewind.
export function random(i: number) {
  const v = Math.sin(i * 78.233 + 12.9898) * 43758.5453;
  return v - Math.floor(v);
}

export function glow(
  c: Context,
  x: number,
  y: number,
  radius: number,
  color: string,
) {
  const gradient = c.createRadialGradient(x, y, 0, x, y, radius);
  gradient.addColorStop(0, color);
  gradient.addColorStop(1, 'transparent');
  c.fillStyle = gradient;
  c.fillRect(x - radius, y - radius, radius * 2, radius * 2);
}

export function line(c: Context, points: Point[], color: string, width = 1) {
  c.strokeStyle = color;
  c.lineWidth = width;
  c.beginPath();
  for (const p of points) c.lineTo(...p);
  c.stroke();
}

export function label(
  c: Context,
  text: string,
  x: number,
  y: number,
  size = 20,
  color = '#eeeae6',
) {
  c.font = `500 ${size}px "SFMono-Regular", "Liberation Mono", monospace`;
  c.textAlign = 'center';
  c.textBaseline = 'middle';
  c.fillStyle = color;
  c.fillText(text, x, y);
}

export function box(
  c: Context,
  x: number,
  y: number,
  w: number,
  h: number,
  border: string,
  fill = '#161515',
) {
  c.beginPath();
  c.roundRect(x - w / 2, y - h / 2, w, h, Math.min(8, h / 5));
  c.fillStyle = fill;
  c.fill();
  c.strokeStyle = border;
  c.lineWidth = 1.2;
  c.stroke();
}

export function bolt(c: Context, scale = 1) {
  c.save();
  c.scale(scale, scale);
  c.beginPath();
  c.moveTo(10, -110);
  c.lineTo(-77, 12);
  c.lineTo(-12, 12);
  c.lineTo(-50, 110);
  c.lineTo(82, -27);
  c.lineTo(19, -27);
  c.lineTo(70, -110);
  c.closePath();
  c.lineJoin = 'round';
  c.shadowColor = '#ff5900';
  c.shadowBlur = 32;
  c.strokeStyle = '#ff5a00';
  c.lineWidth = 8;
  c.stroke();
  c.fillStyle = '#ff8b15';
  c.fill();
  c.shadowBlur = 9;
  c.lineWidth = 2;
  c.strokeStyle = '#ffcd68';
  c.stroke();
  const g = c.createLinearGradient(0, -92, 0, 90);
  g.addColorStop(0, '#fff7d8');
  g.addColorStop(0.55, '#ffbb43');
  g.addColorStop(1, '#fff3bb');
  c.fillStyle = g;
  c.fill();
  c.restore();
}

export interface Frame {
  c: Context;
  p: number;
  time: number;
  width: number;
  height: number;
  unit: number;
  portrait: boolean;
}

// Positions in this scene are relative to the center of the viewport.
export function plane(
  { unit }: Frame,
  el: HTMLElement,
  x: number,
  y: number,
  size: number,
  yaw: number,
  pitch: number,
  opacity: number,
  light = 0,
) {
  el.style.visibility = opacity > 0 ? 'visible' : 'hidden';
  el.style.opacity = String(opacity);
  el.style.setProperty('--light', String(light));
  el.style.transform = `translate(-50%, -50%) translate(${x * unit}px, ${y * unit}px)
    perspective(${1300 * unit}px) rotateY(${yaw}deg) rotateX(${pitch}deg) scale3d(${size}, ${size}, ${size})`;
}

export function anchor(
  { unit, width, height }: Frame,
  target: HTMLElement,
): Point {
  const r = target.getBoundingClientRect();
  return [
    (r.left + r.width / 2) / unit - width / 2,
    (r.top + r.height / 2) / unit - height / 2,
  ];
}

export function flare(c: Context, [x, y]: Point, r: number) {
  if (r <= 0) return;
  c.save();
  c.translate(x, y);
  c.globalCompositeOperation = 'lighter';
  glow(c, 0, 0, r * 8, '#ff480038');
  glow(c, 0, 0, r * 3, '#ff62009a');
  glow(c, 0, 0, r, '#ffad49');
  c.scale(1, 0.045);
  glow(c, 0, 0, r * 8, '#ff83168a');
  c.restore();
}

export function point(a: Point, b: Point, t: number): Point {
  return [mix(a[0], b[0], t), mix(a[1], b[1], t)];
}

export function curve(
  a: Point,
  b: Point,
  c: Point,
  d: Point,
  t: number,
): Point {
  const m = point(b, c, t);
  return point(point(point(a, b, t), m, t), point(m, point(c, d, t), t), t);
}
