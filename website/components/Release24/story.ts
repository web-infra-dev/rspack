import { circuitBoard, core, fibers } from './core';
import { clamp, ease, mix } from './graphics';
import { loaderCache } from './loader';
import { diskOutput } from './output';
import { parallelLoader } from './parallel';
import { demoLayout } from './timeline';

// Each demo has its own sticky viewport. Only draw while it is on screen.
// The reading sections between them never go through the animation clock.
export function observeDemo(track: HTMLElement) {
  const canvas = track.querySelector('canvas')!;
  const stage = canvas.parentElement!;
  const caption = stage.querySelector('section');
  const id = track.dataset.demo;
  const c = canvas.getContext('2d')!;
  const reduced = matchMedia('(prefers-reduced-motion: reduce)');
  let lid: HTMLCanvasElement | undefined;
  let frame = 0;
  let last = -1;
  let visible = false;
  function draw(now: number) {
    frame = 0;
    const rect = track.getBoundingClientRect();
    const w = stage.clientWidth;
    const h = stage.clientHeight;
    if (!w || !h) return;
    const portrait = w < 960 && w <= h;
    const unit = portrait
      ? Math.min(w / 740, h / 1220)
      : Math.min(w / 1360, h / 800);
    const ratio = Math.min(2, devicePixelRatio, Math.sqrt(4_000_000 / (w * h)));
    const width = Math.round(w * ratio);
    const height = Math.round(h * ratio);
    const progress = caption
      ? clamp(-rect.top / (rect.height - h))
      : clamp(1 - rect.top / h);
    if (!caption && progress !== last) {
      canvas.style.opacity = String(ease(progress, 0.35, 0.72));
    }
    if (!caption && progress <= 0.35) {
      last = progress;
      return;
    }
    if (width !== canvas.width || height !== canvas.height) {
      canvas.width = width;
      canvas.height = height;
    } else if (last === progress && caption) return;
    last = progress;
    c.save();
    c.clearRect(0, 0, width, height);
    c.translate(width / 2, height / 2);
    c.scale(unit * ratio, unit * ratio);
    if (caption) {
      const demo = id as 'disk' | 'loader' | 'parallel';
      const layout = demoLayout(
        demo,
        caption,
        portrait,
        w / unit,
        h / unit,
        unit,
      );
      caption.style.visibility = 'visible';
      caption.style.transform = `translateY(calc(-50% + ${layout.captionY * unit}px))`;
      c.translate(layout.x, layout.center);
      c.scale(layout.scale, layout.scale);
      if (demo === 'disk')
        diskOutput(
          c,
          reduced.matches ? 5.22 : mix(4.54, 5.84, progress),
          portrait,
        );
      else if (demo === 'parallel')
        parallelLoader(c, reduced.matches ? 0.82 : progress, portrait);
      else
        loaderCache(
          c,
          reduced.matches
            ? progress < 0.5
              ? 7.61
              : 8.36
            : mix(7.07, 8.46, progress),
          portrait,
        );
    } else {
      lid ??= circuitBoard();
      const time = reduced.matches ? 0 : now / 1000;
      const open = reduced.matches ? 0 : 1 - ease(progress, 0.24, 1);
      c.translate(0, -52);
      fibers(c, time, open);
      core(c, lid, time, open, 0, 0);
      c.fillStyle = '#faf8f6';
      c.textAlign = 'center';
      c.font = '600 50px system-ui, sans-serif';
      c.fillText('Rspack 2.4', 0, 349);
      if (!reduced.matches) schedule();
    }
    c.restore();
  }
  function schedule() {
    if (visible && !frame) frame = requestAnimationFrame(draw);
  }
  function resize() {
    last = -1;
    schedule();
  }
  const observer = new ResizeObserver(resize);
  const onscreen = new IntersectionObserver(([entry]) => {
    visible = entry.isIntersecting;
    if (visible) {
      observer.observe(stage);
      if (caption) observer.observe(caption);
      window.addEventListener('scroll', schedule, { passive: true });
      resize();
    } else {
      observer.disconnect();
      window.removeEventListener('scroll', schedule);
      cancelAnimationFrame(frame);
      frame = 0;
    }
  });
  onscreen.observe(stage);
  reduced.addEventListener('change', resize);
  return () => {
    onscreen.disconnect();
    observer.disconnect();
    window.removeEventListener('scroll', schedule);
    reduced.removeEventListener('change', resize);
    cancelAnimationFrame(frame);
  };
}
