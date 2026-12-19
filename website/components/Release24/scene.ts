import { circuitBoard, core, fibers } from './core';
import { arrival, barrelStills, bindBarrel, flight, landed } from './flight';
import { clamp, ease, mix, type Frame } from './graphics';
import { captionDuration, compactCaption, modules } from './modules';
import { namespace } from './namespace';
import { opening, start } from './opening';
import { story } from './story';

// One unit is one viewport of native scrolling. Pause after all three
// output files and both deterministic settings are visible.
const captionStart = landed + 5;
const idsStart = captionStart + captionDuration;
const storyStart = idsStart + 5.6;
const end = storyStart + 17.4;
export const duration = end - start;
const stills = [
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
  captionStart,
  captionStart + captionDuration / 2,
  idsStart + 2.8,
  idsStart + 5,
  storyStart + 2.4,
  storyStart + 4.5,
  storyStart + 7.5,
  storyStart + 9.74,
  storyStart + 12.4,
  storyStart + 15,
  end,
];

export function animate(stage: HTMLElement) {
  const canvas = stage.querySelector('canvas')!;
  const c = canvas.getContext('2d')!;
  const title = stage.querySelector('h1')!;
  const compact = stage.querySelector('section')!;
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
    p = start,
    last = 0,
    frame = 0;
  let portrait = false;

  function render(time: number) {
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
    const elapsed = p - captionStart;
    compactCaption(shot, compact, elapsed);
    if (p > landed) {
      const out = ease(p, storyStart, storyStart + 0.75);
      c.globalAlpha = 1 - out;
      c.scale(1 + out, 1 + out);
      // Freeze the output while the caption is on screen, in both directions.
      const pause = Math.max(0, Math.min(elapsed, captionDuration));
      if (out < 1) modules({ ...shot, p: p - landed - pause }, leaf);
      else leaf.style.visibility = 'hidden';
    }
    c.restore();
    if (p < storyStart) return;
    // Stretch the remaining build and rebuild sequences to 2.6 screens each.
    const phase = mix(3.3, 10, (p - storyStart) / (end - storyStart));
    const finish = ease(phase, 9.27, 9.97);
    c.save();
    const size = portrait ? 0.99 : 1.22;
    c.scale(size, size);
    story(c, phase, time, 1 - finish);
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
    const idle = Math.abs(p - target) < 0.0001;
    if (!still && idle && delta < 30) {
      frame = requestAnimationFrame(draw);
      return;
    }
    last = now;
    if (still) {
      p = stills.reduce((best, v) =>
        Math.abs(v - target) < Math.abs(best - target) ? v : best,
      );
    } else if (idle) {
      p = target;
    } else {
      // Smooth wheel deltas and short flicks, but let a large jump (Home
      // or End) seek directly without waiting through the entire animation.
      const distance = target - p;
      const step = Math.max(0.0022, Math.abs(distance) * 0.002) * delta;
      p +=
        Math.sign(distance) *
        Math.min(step, Math.abs(distance) * (1 - Math.exp(-delta / 130)));
    }
    render(still ? 0 : now / 1000);
    if (!still && (p !== target || p >= 5.9))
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
    p = target;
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
