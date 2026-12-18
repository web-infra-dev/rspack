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
