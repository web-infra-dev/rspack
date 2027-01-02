import { barrelStills, landed } from './flight';
import { clamp, ease, mix } from './graphics';
import { outputBounds } from './modules';
import { launch } from './namespace';
import { start } from './opening';

// Keep the original animation clock independent of the reading pauses.
// Each unit of scroll is one viewport. Rewinding undoes the same pauses.
const ids = landed + 5;
const storyStart = ids + 5.6;
const zoomLength = 2.85;
const callsLength = 2.5;
const end = storyStart + zoomLength + callsLength;

export const needsMotion = (p: number) => p >= 5.9 && p < landed + 2.4;

const pauses = [
  { id: 'tree', at: 3.55, length: 3 },
  { id: 'barrel', at: launch + 5.28, length: 3 },
  { id: 'ids', at: ids, length: 4.25 },
] as const;
type Pause = (typeof pauses)[number]['id'];

export const tourChapters = [...pauses.map(({ id }) => id), 'calls'] as const;
type Demo = 'calls' | 'disk' | 'loader' | 'parallel';
export type Chapter = Pause | Demo | 'cache' | 'as' | 'hmr';

function scrollAt(p: number) {
  let scroll = p;
  for (const pause of pauses) {
    if (pause.at < p) scroll += pause.length;
  }
  return scroll;
}
export const duration = scrollAt(end) - start;

const chapterStops = [
  ...pauses.map(({ at, length }) => scrollAt(at) + length / 2),
  scrollAt(storyStart) + 2,
];

// The opening starts before timeline zero. Normalize the chapter links
// to document scroll distance, while animation stills use the scene clock.
export const chapterScrolls = chapterStops.map((stop) => stop - start);

export const stills = [
  ...[
    start,
    0,
    2.33,
    3.53,
    5.89,
    7.32,
    ...barrelStills,
    landed + 0.1,
    landed + 1.12,
    landed + 2.49,
    ids,
    ids + 2.8,
    ids + 5,
    end,
  ].map(scrollAt),
  ...chapterStops,
];

export function seek(scroll: number) {
  let p = scroll;
  for (const { id, at, length } of pauses) {
    if (p < at) break;
    if (p < at + length) return { p: at, id, progress: (p - at) / length };
    p -= length;
  }
  return { p };
}

export function callProgress(p: number) {
  const elapsed = p - storyStart;
  if (elapsed < 0) return;
  return {
    zoom: ease(elapsed, 0, 1.9),
    phase: mix(3.4, 4.36, clamp((elapsed - zoomLength) / callsLength)),
  };
}

// Fit the whole sequence once, including its tallest frame, so changing
// labels and adding build results never move the explanation.
export function demoLayout(
  id: Demo,
  caption: HTMLElement,
  portrait: boolean,
  width: number,
  height: number,
  unit: number,
) {
  const copy = caption.offsetHeight / unit;
  const loaderHeight = portrait ? 530 : 480;
  const parallelHeight = portrait ? 540 : 520;
  const extent =
    id === 'disk'
      ? 430
      : id === 'loader'
        ? loaderHeight
        : id === 'parallel'
          ? parallelHeight
          : 570;
  if (width * unit >= 960) {
    const span =
      id === 'disk'
        ? 800
        : id === 'loader'
          ? 930
          : id === 'parallel'
            ? 880
            : 660;
    return {
      id,
      caption,
      captionY: 0,
      x: width * 0.2,
      center: 0,
      scale: Math.min((width * 0.51) / span, (height * 0.76) / extent),
    };
  }
  const gap = height * 0.055;
  const room = Math.max(0, height * 0.91 - copy - gap - 46 / unit);
  const scale = Math.min(portrait ? 0.99 : 1.22, room / extent);
  return {
    id,
    caption,
    scale,
    x: 0,
    center: (copy + gap) / 2 + 23 / unit,
    captionY: -(extent * scale + gap) / 2 + 23 / unit,
  };
}

// Content extents in the camera's coordinates, excluding the star field.
function bounds(id: Pause, portrait: boolean) {
  if (id === 'ids') return outputBounds(portrait);
  if (id === 'tree') return portrait ? [-460, 440] : [-345, 275];
  return portrait ? [-146, 146] : [-213, 213];
}

// Zoom the entire frozen frame, including the DOM code and canvas. Only
// the copy moves during the middle of the pause.
export function explain(
  visual: HTMLElement,
  caption: HTMLElement,
  id: Pause,
  progress: number,
  portrait: boolean,
  height: number,
  unit: number,
) {
  const dock = ease(progress, 0, 0.19) * (1 - ease(progress, 0.835, 1));
  const enter = ease(progress, 0.19, 0.42);
  const exit = ease(progress, 0.706, 0.835);
  const opacity = enter * (1 - exit);
  const [top, bottom] = bounds(id, portrait);
  const width = visual.clientWidth;
  caption.style.visibility = opacity ? 'visible' : 'hidden';
  caption.style.opacity = String(opacity);
  if (width >= 960) {
    const scale = Math.min(0.53, (height * 0.76) / (bottom - top));
    const y = (-(top + bottom) * scale * unit) / 2;
    visual.style.transform = `translate(${width * 0.2 * dock}px, ${y * dock}px) scale(${mix(1, scale, dock)})`;
    caption.style.transform = `translateY(calc(-50% + ${24 * (1 - enter - exit)}px))`;
    return;
  }
  const gap = height * 0.055;
  const copy = caption.offsetHeight / unit;
  const room = Math.max(0, height * 0.9 - gap - copy - 46 / unit);
  const scale = Math.min(
    id === 'ids' ? 0.94 : portrait ? 0.9 : 0.8,
    room / (bottom - top),
  );
  const shift = 23 / unit - (copy + gap + (bottom + top) * scale) / 2;
  visual.style.transform = `translateY(${shift * unit * dock}px) scale(${mix(1, scale, dock)})`;
  if (!opacity) return;
  const y = shift + bottom * scale + gap * (1 - 0.6 * exit);
  caption.style.transform = `translateY(${(y + height * 0.4 * (1 - enter)) * unit}px)`;
}
