import { arrival, bindBarrel, flight, landed } from './flight';
import { clamp, ease, type Frame } from './graphics';
import { factory, modules } from './modules';
import { namespace } from './namespace';
import { opening, start } from './opening';
import {
  demoLayout,
  duration,
  needsMotion,
  explain,
  seek,
  stills,
  callProgress,
} from './timeline';

export function animate(stage: HTMLElement) {
  const canvas = stage.querySelector('canvas')!;
  const c = canvas.getContext('2d')!;
  const title = stage.querySelector('h1')!;
  const visual = canvas.parentElement!;
  const captions = new Map(
    Array.from(stage.querySelectorAll('section'), (el) => [
      el.dataset.caption,
      el,
    ]),
  );
  let frozen: number | undefined;
  let layout: ReturnType<typeof demoLayout> | undefined;
  const showing = new Set<HTMLElement>();
  function resetLayout() {
    for (const el of showing) el.style.visibility = 'hidden';
    showing.clear();
    layout = undefined;
    visual.style.transform = '';
  }
  const [entry, outer, inner, leaf] = stage.querySelectorAll('pre');
  const barrels = [outer, inner].map(bindBarrel);
  const read = namespace(entry);
  const reduced = matchMedia('(prefers-reduced-motion: reduce)');
  let ratio = 1,
    unit = 1,
    width = 0,
    height = 0,
    travel = 0;
  let target = start,
    scroll = start,
    time = 0,
    last = 0,
    frame = 0;
  let portrait = false;

  function render(p: number, time: number) {
    c.setTransform(1, 0, 0, 1, 0, 0);
    c.clearRect(0, 0, canvas.width, canvas.height);
    c.globalAlpha = 1;
    c.translate(canvas.width / 2, canvas.height / 2);
    c.scale(ratio * unit, ratio * unit);
    const shot: Frame = { c, p, time, width, height, unit, portrait };

    const entryOffset = opening(shot, title);
    if (p === start) entry.style.visibility = 'hidden';
    else read(shot, entryOffset);
    flight(shot, barrels, leaf);
    if (p < arrival) leaf.style.visibility = 'hidden';
    const calls = callProgress(p);
    if (calls) {
      leaf.style.visibility = 'hidden';
      const caption = captions.get('calls')!;
      layout ??= demoLayout('calls', caption, portrait, width, height, unit);
      factory(shot, layout, calls.zoom, calls.phase);
      showing.add(caption);
      caption.style.visibility = calls.zoom > 0.52 ? 'visible' : 'hidden';
      caption.style.opacity = String(ease(calls.zoom, 0.52, 0.96));
      caption.style.transform = `translateY(calc(-50% + ${layout.captionY * unit}px))`;
    } else if (p > landed) {
      modules({ ...shot, p: p - landed }, leaf);
    }
  }

  function draw(now: number) {
    frame = 0;
    const delta = Math.min(64, now - last);
    const still = reduced.matches;
    const idle = Math.abs(scroll - target) < 0.0001;
    if (!still && idle && delta < 30) {
      frame = requestAnimationFrame(draw);
      return;
    }
    last = now;
    if (still) {
      scroll = stills.reduce((best, v) =>
        Math.abs(v - target) < Math.abs(best - target) ? v : best,
      );
    } else if (idle) {
      scroll = target;
    } else {
      // Smooth wheel deltas and short flicks, but let a large jump (Home
      // or End) seek directly without waiting through the entire animation.
      const distance = target - scroll;
      const step = Math.max(0.0022, Math.abs(distance) * 0.002) * delta;
      scroll +=
        Math.sign(distance) *
        Math.min(step, Math.abs(distance) * (1 - Math.exp(-delta / 130)));
    }
    const { p, id, progress } = seek(scroll);
    const reading = Boolean(id);
    if (!reading || frozen !== p) {
      if (frozen !== undefined || (layout && !callProgress(p))) resetLayout();
      if (!reading) time += delta / 1000;
      render(p, still ? 0 : time);
    }
    frozen = reading ? p : undefined;
    if (id) {
      const caption = captions.get(id)!;
      showing.add(caption);
      explain(visual, caption, id, progress, portrait, height, unit);
    }
    if (!still && (scroll !== target || (!reading && needsMotion(p))))
      frame = requestAnimationFrame(draw);
  }
  function update() {
    if (!travel) return;
    const next = start + duration * clamp(window.scrollY / travel);
    if (next === target) return;
    target = next;
    // A jump to the reading sections should leave the last frame at rest.
    if (window.scrollY >= travel) scroll = target;
    title.toggleAttribute('data-scrolled', window.scrollY > 0);
    if (!frame) frame = requestAnimationFrame(draw);
  }
  function resize() {
    const w = stage.clientWidth,
      h = stage.clientHeight;
    if (!w || !h) return;
    travel = Math.max(1, stage.parentElement!.offsetHeight - h);
    target = start + duration * clamp(window.scrollY / travel);
    title.toggleAttribute('data-scrolled', window.scrollY > 0);
    if (!frame) frame = requestAnimationFrame(draw);
    scroll = target;
    resetLayout();
    frozen = undefined;
    portrait = w < 960 && w <= h;
    unit = portrait ? Math.min(w / 740, h / 1220) : Math.min(w / 1360, h / 800);
    width = w / unit;
    height = h / unit;
    ratio = Math.min(2, devicePixelRatio, Math.sqrt(4_000_000 / (w * h)));
    canvas.width = Math.round(w * ratio);
    canvas.height = Math.round(h * ratio);
    for (const file of [entry, outer, inner, leaf]) {
      const size = file === leaf ? (portrait ? 25 : 36) : portrait ? 33 : 49;
      file.style.fontSize = size * unit + 'px';
    }
  }
  // The observer supplies the initial measurements after layout, too.
  const observer = new ResizeObserver(resize);
  observer.observe(stage);
  observer.observe(stage.parentElement!);
  for (const caption of captions.values()) observer.observe(caption);
  window.addEventListener('scroll', update, { passive: true });
  reduced.addEventListener('change', resize);
  return () => {
    cancelAnimationFrame(frame);
    observer.disconnect();
    window.removeEventListener('scroll', update);
    reduced.removeEventListener('change', resize);
  };
}
