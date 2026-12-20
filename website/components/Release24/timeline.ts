import { barrelStills, landed } from './flight';
import { clamp, ease, mix } from './graphics';
import { outputBounds } from './modules';
import { launch } from './namespace';
import { start } from './opening';

// Keep the original animation clock independent of the reading pauses.
// Each unit of scroll is one viewport. Rewinding undoes the same pauses.
const ids = landed + 5;
const storyStart = ids + 5.6;
const storyDuration = 17.4;
// Give the first build and cache hit room to play without slowing the cuts.
const loaderExtension = 2;
const loaderIn = 7.07;
const loaderOut = 8.46;
const storyAt = (phase: number) =>
  storyStart +
  ((phase - 3.3) / 6.7) * storyDuration +
  loaderExtension * clamp((phase - loaderIn) / (loaderOut - loaderIn));
const end = storyAt(10);
const loaderStart = storyAt(loaderIn);
const loaderLength = storyAt(loaderOut) - loaderStart;
export function storyPhase(p: number) {
  const progress = clamp((p - loaderStart) / loaderLength);
  return mix(
    3.3,
    10,
    (p - storyStart - loaderExtension * progress) / storyDuration,
  );
}

// The middle scenes depend only on scroll position. Leave the canvas
// untouched while the reader studies a path or stops on a cache result.
export const needsMotion = (p: number) =>
  (p >= 5.9 && p < landed + 2.4) || p > storyAt(9.4);

// The first three explanations stay attached to a frame of the Bolt journey.
// The last page of each introduction stays above the demo that follows it.
const pauses = [
  { id: 'tree', at: 3.55, length: 3 },
  { id: 'barrel', at: launch + 5.28, length: 3 },
  { id: 'ids', at: ids, length: 4.25 },
] as const;
type Pause = (typeof pauses)[number]['id'];

const introductions = [
  { at: storyStart, resume: storyAt(3.4), pages: ['calls'] },
  { at: storyAt(4.36), resume: storyAt(4.54), pages: ['disk'] },
  { at: storyAt(5.84), resume: storyAt(7.07), pages: ['cache', 'loader'] },
  { at: storyAt(8.46), resume: storyAt(8.68), pages: ['as', 'hmr'] },
] as const;
type Introduction = (typeof introductions)[number];
type Page = Introduction['pages'][number];
export type Chapter = Pause | Page;
export const chapters = [
  ...pauses.map(({ id }) => id),
  ...introductions.flatMap(({ pages }) => pages),
];

const slide = 0.85;
const read = 1.15;
const pageLength = slide + read;
const length = (intro: Introduction) => slide + intro.pages.length * pageLength;

function scrollAt(p: number) {
  let scroll = p;
  for (const pause of pauses) {
    if (pause.at < p) scroll += pause.length;
  }
  for (const intro of introductions) {
    if (intro.at < p) scroll += length(intro) - (intro.resume - intro.at);
  }
  return scroll;
}
export const duration = scrollAt(end) - start;

const chapterStops = [
  ...pauses.map(({ at, length }) => scrollAt(at) + length / 2),
  ...introductions.flatMap(({ at, pages }) =>
    pages.map(
      (id, i) =>
        scrollAt(at) + (id === 'calls' ? 2 : slide + read / 2 + i * pageLength),
    ),
  ),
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
    storyAt(3.78),
    storyAt(4.25),
    storyAt(4.93),
    storyAt(5.22),
    storyAt(5.8),
    storyAt(7.08),
    storyAt(7.61),
    storyAt(7.85),
    storyAt(8.36),
    storyAt(9.1),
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
  let demo: Page | undefined;
  for (const intro of introductions) {
    if (p < intro.at) break;
    const next = intro.pages[intro.pages.length - 1];
    const elapsed = p - intro.at;
    if (elapsed < length(intro)) {
      // Zoom directly out of the compact output instead of sliding in a title.
      if (next === 'calls') {
        return { p: intro.at, demo: next, zoom: ease(elapsed, 0, 1.9) };
      }
      const index = Math.floor(elapsed / pageLength);
      const page = index + ease(elapsed - index * pageLength, 0, slide);
      // Keep the outgoing caption with its frame until both are off screen.
      return {
        p: page < 1 ? intro.at : intro.resume,
        demo: page < 1 ? demo : next,
        pages: intro.pages,
        reveal: ease(
          elapsed,
          intro.pages.length * pageLength - read,
          intro.pages.length * pageLength,
        ),
        page,
      };
    }
    demo = next;
    p -= length(intro) - (intro.resume - intro.at);
  }
  return { p, demo };
}

// Fit the whole sequence once, including its tallest frame, so changing
// labels and adding build results never move the explanation.
export function demoLayout(
  id: Page,
  caption: HTMLElement,
  portrait: boolean,
  width: number,
  height: number,
  unit: number,
) {
  if (id === 'hmr')
    return { id, caption, captionY: 0, x: 0, center: 0, scale: 1 };
  const copy = caption.offsetHeight / unit;
  const loaderHeight = portrait ? 530 : 480;
  const extent = id === 'disk' ? 430 : id === 'loader' ? loaderHeight : 570;
  if (width * unit >= 960) {
    const span = id === 'disk' ? 800 : id === 'loader' ? 930 : 660;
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
