import { circuitBoard, core, fibers } from './core';
import { arrival, bindBarrel, flight, landed } from './flight';
import { clamp, ease, type Frame } from './graphics';
import { factory, modules } from './modules';
import { namespace } from './namespace';
import { opening, start } from './opening';
import { story } from './story';
import {
  demoLayout,
  duration,
  needsMotion,
  explain,
  seek,
  stills,
  storyPhase,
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

  function render(p: number, time: number, phase: number, zoom: number) {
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
    if (!layout) {
      if (p > landed) modules({ ...shot, p: p - landed }, leaf);
      return;
    }
    leaf.style.visibility = 'hidden';
    if (layout.id === 'calls') {
      factory(shot, layout, zoom, phase);
      return;
    }
    if (layout.id !== 'hmr') {
      c.save();
      c.translate(layout.x, layout.center);
      c.scale(layout.scale, layout.scale);
      story(c, phase, portrait);
      c.restore();
      return;
    }
    const finish = ease(phase, 9.4, 9.97);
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

  function place(caption: HTMLElement, y: number, opacity = 1) {
    showing.add(caption);
    const visible = opacity > 0 && Math.abs(y) < height;
    caption.style.visibility = visible ? 'visible' : 'hidden';
    if (!visible) return;
    caption.style.opacity = String(opacity);
    caption.style.transform = `translateY(calc(-50% + ${y * unit}px))`;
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
    const {
      p,
      id,
      progress,
      pages,
      page,
      demo,
      reveal,
      zoom = 1,
    } = seek(scroll);
    const phase = demo ? storyPhase(p) : 0;
    const opacity = ease(zoom, 0.52, 0.96) * (1 - ease(phase, 9.27, 9.7));
    const reading = Boolean(id || pages);
    if (!reading || frozen !== p) {
      if (frozen !== undefined || layout?.id !== demo) resetLayout();
      if (demo)
        layout ??= demoLayout(
          demo,
          captions.get(demo)!,
          portrait,
          width,
          height,
          unit,
        );
      if (!reading) time += delta / 1000;
      render(p, still ? 0 : time, phase, zoom);
    }
    frozen = reading ? p : undefined;
    if (id) {
      const caption = captions.get(id)!;
      showing.add(caption);
      explain(visual, caption, id, progress, portrait, height, unit);
    }
    let offset = 0;
    if (pages) {
      offset = page < 1 ? -page : pages.length + 1 - page;
      // In the two-column layout, bring the diagram alongside the text
      // during its reading pause. Stacked screens need the full next slide.
      const shift = layout?.x && page >= pages.length ? 1 - reveal : offset;
      visual.style.transform = `translateY(${shift * height * unit}px)`;
      pages.forEach((name, i) => {
        if (name !== demo) place(captions.get(name)!, (i + 1 - page) * height);
      });
    }
    if (layout) {
      // Keep the caption with the outgoing demo.
      const y =
        offset > 1
          ? (offset - 1) * height
          : offset > 0
            ? (1 - offset) * layout.captionY
            : layout.captionY + offset * height;
      place(layout.caption, y, opacity);
    }
    if (!still && (scroll !== target || (!reading && needsMotion(p))))
      frame = requestAnimationFrame(draw);
  }
  function update() {
    if (!travel) return;
    title.toggleAttribute('data-scrolled', window.scrollY > 0);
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
  reduced.addEventListener('change', update);
  return () => {
    cancelAnimationFrame(frame);
    observer.disconnect();
    window.removeEventListener('scroll', update);
    reduced.removeEventListener('change', update);
  };
}
