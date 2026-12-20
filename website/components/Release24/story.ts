import { clamp, mix } from './graphics';
import { loaderCache } from './loader';
import { diskOutput } from './output';
import { demoLayout } from './timeline';

// Each demo has its own sticky viewport. Only draw while it is on screen.
// The reading sections between them never go through the animation clock.
export function observeDemo(track: HTMLElement) {
  const canvas = track.querySelector('canvas')!;
  const stage = canvas.parentElement!;
  const caption = stage.querySelector('section')!;
  const id = track.dataset.demo;
  const c = canvas.getContext('2d')!;
  const reduced = matchMedia('(prefers-reduced-motion: reduce)');
  let frame = 0;
  let last = -1;
  let visible = false;
  function draw() {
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
    const progress = clamp(-rect.top / (rect.height - h));
    if (width !== canvas.width || height !== canvas.height) {
      canvas.width = width;
      canvas.height = height;
    } else if (last === progress) return;
    last = progress;
    c.save();
    c.clearRect(0, 0, width, height);
    c.translate(width / 2, height / 2);
    c.scale(unit * ratio, unit * ratio);
    const disk = id === 'disk';
    const layout = demoLayout(
      disk ? 'disk' : 'loader',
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
    if (disk)
      diskOutput(
        c,
        reduced.matches ? 5.22 : mix(4.54, 5.84, progress),
        portrait,
      );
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
      observer.observe(caption);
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
