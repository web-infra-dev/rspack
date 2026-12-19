import { circuitBoard, core, fibers } from './core';
import { arrival, bindBarrel, flight, landed } from './flight';
import { clamp, ease, type Frame } from './graphics';
import { modules } from './modules';
import { namespace } from './namespace';
import { opening, start } from './opening';
import { story } from './story';
import {
  duration,
  explain,
  seek,
  stills,
  storyPhase,
  storyScale,
  storyStart,
  type Chapter,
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
  let paused: Chapter | undefined;
  const [entry, outer, inner, leaf] = stage.querySelectorAll('pre');
  const barrels = [outer, inner].map(bindBarrel);
  const read = namespace(entry);
  const reduced = matchMedia('(prefers-reduced-motion: reduce)');
  let lid: HTMLCanvasElement | undefined;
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
    c.save();
    if (p > landed) {
      const out = ease(p, storyStart, storyStart + 0.75);
      c.globalAlpha = 1 - out;
      c.scale(1 + out, 1 + out);
      if (out < 1) modules({ ...shot, p: p - landed }, leaf);
      else leaf.style.visibility = 'hidden';
    }
    c.restore();
    if (p < storyStart) return;
    // Stretch the remaining build and rebuild sequences to 2.6 screens each.
    const phase = storyPhase(p);
    const finish = ease(phase, 9.27, 9.97);
    c.save();
    const size = storyScale(portrait);
    c.scale(size, size);
    story(c, phase, time, 1 - finish, portrait);
    c.restore();
    if (finish > 0) {
      lid ??= circuitBoard();
      c.globalAlpha = finish;
      c.translate(0, -52);
      fibers(c, time, 1 - finish);
      core(c, lid, time, 1 - finish, 0, 0);
      c.fillStyle = '#faf8f6';
      c.textAlign = 'center';
      c.font = '600 50px system-ui, sans-serif';
      c.fillText('Rspack 2.4', 0, 349);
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
    if (paused && paused !== id) {
      captions.get(paused)!.style.visibility = 'hidden';
      visual.style.transform = '';
    }
    if (!id || paused !== id) {
      if (!id) time += delta / 1000;
      render(p, still ? 0 : time);
    }
    paused = id;
    if (id)
      explain(visual, captions.get(id)!, id, progress, portrait, height, unit);
    if (!still && (scroll !== target || (!id && p >= 5.9)))
      frame = requestAnimationFrame(draw);
  }
  function update() {
    if (!travel) return;
    target = start + duration * clamp(window.scrollY / travel);
    if (!frame) frame = requestAnimationFrame(draw);
  }
  function resize() {
    const w = stage.clientWidth,
      h = stage.clientHeight;
    if (!w || !h) return;
    travel = Math.max(1, stage.parentElement!.offsetHeight - h);
    update();
    scroll = target;
    if (paused) captions.get(paused)!.style.visibility = 'hidden';
    paused = undefined;
    visual.style.transform = '';
    portrait = w <= h;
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
  window.addEventListener('scroll', update, { passive: true });
  reduced.addEventListener('change', update);
  return () => {
    cancelAnimationFrame(frame);
    observer.disconnect();
    window.removeEventListener('scroll', update);
    reduced.removeEventListener('change', update);
  };
}
