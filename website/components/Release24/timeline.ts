import { barrelStills, landed } from './flight';
import { ease, mix } from './graphics';
import { outputBounds } from './modules';
import { launch } from './namespace';
import { start } from './opening';

// Keep the original animation clock independent of the reading pauses.
// Each unit of scroll is one viewport. Rewinding undoes the same pauses.
const ids = landed + 5;
export const storyStart = ids + 5.6;
const storyDuration = 17.4;
const end = storyStart + storyDuration;
const storyAt = (phase: number) =>
  storyStart + ((phase - 3.3) / 6.7) * storyDuration;
export const storyPhase = (p: number) =>
  mix(3.3, 10, (p - storyStart) / storyDuration);

export const chapters = [
  { id: 'tree', at: 3.55 },
  { id: 'barrel', at: launch + 5.28 },
  { id: 'ids', at: ids },
  { id: 'calls', at: storyAt(3.79) },
  { id: 'maps', at: storyAt(5.1) },
  { id: 'disk', at: storyAt(5.79) },
  { id: 'cache', at: storyAt(6.66) },
  { id: 'loader', at: storyAt(7.74) },
  { id: 'hmr', at: storyAt(8.73) },
] as const;
export type Chapter = (typeof chapters)[number]['id'];

const span = (id: Chapter) => (id === 'ids' ? 4.25 : 3);
function scrollAt(p: number) {
  return chapters.reduce(
    (scroll, chapter) => scroll + (chapter.at < p ? span(chapter.id) : 0),
    p,
  );
}
export const duration = scrollAt(end) - start;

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
    storyStart + 2.4,
    storyStart + 4.5,
    storyStart + 7.5,
    storyStart + 9.74,
    storyStart + 12.4,
    storyStart + 15,
    end,
  ].map(scrollAt),
  ...chapters.map(({ id, at }) => scrollAt(at) + span(id) / 2),
];

export function seek(scroll: number) {
  let p = scroll;
  for (const { id, at } of chapters) {
    if (p < at) break;
    if (p < at + span(id)) return { p: at, id, progress: (p - at) / span(id) };
    p -= span(id);
  }
  return { p, id: undefined, progress: 0 };
}

export const storyScale = (portrait: boolean) => (portrait ? 0.99 : 1.22);

// Content extents in the camera's coordinates, excluding the star field.
function bounds(id: Chapter, portrait: boolean) {
  if (id === 'ids') return outputBounds(portrait);
  if (id === 'tree') return portrait ? [-460, 440] : [-345, 275];
  if (id === 'barrel') return portrait ? [-146, 146] : [-213, 213];
  const half =
    { calls: 280, maps: 245, disk: 178, cache: 260, loader: 207, hmr: 275 }[
      id
    ] * storyScale(portrait);
  return [-half, half];
}

// Zoom the entire frozen frame, including the DOM code and canvas. Only
// the copy moves during the middle of the pause.
export function explain(
  visual: HTMLElement,
  caption: HTMLElement,
  id: Chapter,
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
  const gap = height * 0.07;
  const copy = caption.offsetHeight / unit;
  const room = Math.max(0, height * 0.9 - gap - copy);
  const scale = Math.min(
    id === 'ids' ? 0.94 : portrait ? 0.9 : 0.8,
    room / (bottom - top),
  );
  const shift = -(copy + gap + (bottom + top) * scale) / 2;
  visual.style.transform = `translateY(${shift * unit * dock}px) scale(${mix(1, scale, dock)})`;
  caption.style.visibility = opacity ? 'visible' : 'hidden';
  if (!opacity) return;
  caption.style.opacity = String(opacity);
  const y = shift + bottom * scale + gap * (1 - 0.6 * exit);
  caption.style.transform = `translateY(${(y + height * 0.4 * (1 - enter)) * unit}px)`;
}
