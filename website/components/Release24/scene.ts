import { lastScene, stops } from './chapters';
import { circuitBoard, core, fibers } from './core';
import { ease, mix, glow } from './graphics';
import { starField } from './particles';
import { story } from './story';

export function animate(
  view: HTMLElement,
  copy: HTMLElement,
  canvas: HTMLCanvasElement,
  background: HTMLCanvasElement,
  onChapter: (index: number) => void,
) {
  const c = canvas.getContext('2d')!;
  const lid = circuitBoard();
  const stars = starField(background);
  const reduced = matchMedia('(prefers-reduced-motion: reduce)');
  let width = 0,
    height = 0,
    ratio = 1;
  let target = 0,
    position = 0,
    index = 0;
  let x = 0,
    y = 0,
    yaw = 0,
    pitch = 0;
  let frame = 0,
    last = 0;

  function update() {
    target = Math.max(
      0,
      Math.min(
        lastScene,
        (lastScene * view.scrollTop) /
          Math.max(1, view.scrollHeight - view.clientHeight),
      ),
    );
    if (!frame) frame = requestAnimationFrame(draw);
  }
  function resize() {
    width = view.clientWidth;
    height = view.clientHeight;
    // Cap the backing store on high-density desktops.
    ratio = Math.min(
      2,
      devicePixelRatio,
      Math.sqrt(4_000_000 / (width * height)),
    );
    for (const layer of [canvas, background]) {
      layer.width = Math.round(width * ratio);
      layer.height = Math.round(height * ratio);
    }
    update();
  }

  function move(event: PointerEvent) {
    x = event.clientX / width - 0.5;
    y = event.clientY / height - 0.5;
  }

  function draw(now: number) {
    frame = 0;
    const still = reduced.matches;
    const time = still ? 0 : now / 1000;
    // At rest keep the ambient light moving without repainting at 120 Hz.
    if (!still && position === target && now - last < 30) {
      frame = requestAnimationFrame(draw);
      return;
    }
    const delta = Math.min(96, now - last);
    last = now;
    position = still
      ? stops[Math.round(target)]
      : mix(position, target, 1 - Math.exp(-delta / 84));
    if (Math.abs(position - target) < 0.0001) position = target;
    yaw = still ? 0 : mix(yaw, x, 0.065);
    pitch = still ? 0 : mix(pitch, y, 0.065);
    const page = Math.round(position);
    if (page !== index) {
      onChapter(page);
      index = page;
    }
    const portrait = width <= height;
    const scale = portrait
      ? Math.min(0.00133 * width, 0.000705 * height)
      : Math.min(0.000715 * width, 0.00121 * height);
    const cx = portrait ? width * 0.5 : width * 0.717;
    const cy = portrait ? height * 0.674 : height * 0.5;
    const distance = still ? 0 : position - page;
    copy.style.opacity = String(1 - 0.56 * ease(Math.abs(distance), 0.39, 0.5));
    copy.style.translate = '0 ' + -distance * 42 + 'px';
    const code = page === 0 ? copy.querySelector<HTMLElement>('pre') : null;
    if (code) {
      const enter = ease(position, 0.07, 0.62);
      code.style.setProperty('--key-light', String(ease(position, 0, 0.17)));
      code.style.transform = `rotateY(${enter * -55}deg) translateX(${enter * 35}%)`;
    }

    stars?.draw(position, time, ratio);
    c.setTransform(1, 0, 0, 1, 0, 0);
    c.clearRect(0, 0, canvas.width, canvas.height);
    c.scale(ratio, ratio);
    // Track the source character as it flies into the opening stack.
    if (code && position > 0) {
      const key = code.querySelector('strong')!.getBoundingClientRect();
      const start = key.right + 10;
      const top = key.y + key.height / 2;
      const t = ease(position, 0, 0.5);
      const path = new Path2D();
      path.moveTo(start, top);
      path.bezierCurveTo(
        start + width * 0.14,
        top,
        cx - width * 0.18,
        cy,
        cx,
        cy,
      );
      c.save();
      c.globalAlpha = 4 * t * (1 - t);
      c.strokeStyle = '#ff722f';
      c.lineWidth = 1.6;
      c.stroke(path);
      const k = 1 - t;
      glow(
        c,
        k * k * k * start +
          3 * k * k * t * (start + width * 0.14) +
          3 * k * t * t * (cx - width * 0.18) +
          t * t * t * cx,
        mix(top, cy, t * t * (3 - 2 * t)),
        24,
        '#ff9c40',
      );
      c.restore();
    }
    c.translate(cx, cy);
    c.scale(scale, scale);

    const open = ease(Math.min(position, lastScene - position), 0.06, 0.78);
    if (open < 1) {
      c.save();
      c.globalAlpha = 1 - open;
      fibers(c, time, open);
      core(c, lid, time, open, yaw, pitch);
      c.restore();
    }
    story(c, position, time, open);
    if (!still) frame = requestAnimationFrame(draw);
  }

  const observer = new ResizeObserver(resize);
  observer.observe(view);
  view.addEventListener('scroll', update);
  view.addEventListener('pointermove', move);
  reduced.addEventListener('change', update);
  resize();
  return () => {
    cancelAnimationFrame(frame);
    stars?.dispose();
    observer.disconnect();
    view.removeEventListener('scroll', update);
    view.removeEventListener('pointermove', move);
    reduced.removeEventListener('change', update);
  };
}
