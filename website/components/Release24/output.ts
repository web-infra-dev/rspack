import {
  clamp,
  ease,
  flare,
  glow,
  label,
  line,
  orange,
  type Context,
} from './graphics';

const rust = '#8ae0f4';
const done = '#89e5b6';

// Both compilers share the Node.js thread. The same asset becomes ready
// at the same point in both traces. Only the thread writing it changes.
export function diskOutput(c: Context, phase: number, portrait: boolean) {
  const cursor = ease(phase, 4.62, 5.78);
  const emit = 0.18;
  const busyUntil = 0.66;
  const write = 0.25;
  const left = portrait ? -303 : -390;
  const start = left + 126;
  const width = -left - start;
  const x = (t: number) => start + t * width;
  const step = portrait ? 24 : 21;

  function task(
    y: number,
    begin: number,
    end: number,
    name: string,
    color: string,
  ) {
    const w = x(end) - x(begin);
    const fill = clamp((cursor - begin) / (end - begin));
    c.save();
    c.translate(x(begin), y);
    c.beginPath();
    c.roundRect(0, -23, w, 46, 7);
    c.fillStyle = color + '18';
    c.fill();
    c.strokeStyle = color + '6e';
    c.stroke();
    c.clip();
    c.fillStyle = color + '46';
    c.fillRect(0, -23, w * fill, 46);
    if (begin === 0) {
      c.beginPath();
      for (let i = 0; i < w * fill; i += 11) {
        c.moveTo(i - 24, 23);
        c.lineTo(i, -23);
      }
      c.strokeStyle = color + '2c';
      c.stroke();
    }
    if (fill > 0 && fill < 1) glow(c, w * fill, 0, 52, color + '67');
    label(c, name, w / 2, 1, step, fill ? '#fff8ee' : '#9e9995');
    c.restore();
  }

  const play = x(cursor);
  for (const native of [false, true]) {
    const top = native ? 27 : -195;
    const js = top + 65;
    const second = js + 64;
    const begin = native ? emit : busyUntil;
    const written = cursor >= begin + write;
    const state = written
      ? 'written'
      : cursor >= begin
        ? 'writing'
        : cursor >= emit
          ? 'queued'
          : '';
    const tint = written ? done : native ? rust : orange;
    const title = native ? 'Rspack 2.4' : 'Rspack 2.3';
    label(c, title, left + 84, top, 28, native ? '#ffab6d' : '#eeeae6');
    if (state) {
      label(c, 'main.js', -left - step * 8.3, top, step, '#efe5dc');
      label(c, state, -left - step * 2.12, top, step, tint);
      if (state === 'queued') {
        const center = -left - step * 5.33;
        c.beginPath();
        c.arc(center, top, 8, 0, Math.PI * 2);
        c.strokeStyle = orange;
        c.lineWidth = 1.5;
        c.stroke();
        line(
          c,
          [
            [center, top - 5],
            [center, top],
            [center + 4, top + 2],
          ],
          orange,
          1.5,
        );
      }
      if (written)
        line(
          c,
          [
            [-left - step * 5.61, top],
            [-left - step * 5.41, top + 5],
            [-left - step * 5.04, top - 5],
          ],
          done,
          2,
        );
    }
    for (const y of [js, second]) {
      line(
        c,
        [
          [start, y],
          [-left, y],
        ],
        '#383336',
      );
      for (let i = 0; i <= 10; i++)
        line(
          c,
          [
            [x(i / 10), y - 4],
            [x(i / 10), y + 4],
          ],
          '#524843',
        );
    }
    label(c, 'Node.js', left + 48, js, step, '#ffd8b9');
    task(js, 0, busyUntil, 'sync loader', orange);
    label(
      c,
      native ? 'Rust' : 'Queue',
      left + 48,
      second,
      step,
      native ? rust : '#ffc593',
    );
    if (!native && cursor > emit) {
      // Queue time lasts exactly until the synchronous loader releases Node.
      const waiting = x(Math.min(cursor, busyUntil));
      c.save();
      c.setLineDash([5, 5]);
      line(
        c,
        [
          [x(emit), second],
          [waiting, second],
          [waiting, second - (cursor >= busyUntil ? 40 : 0)],
        ],
        orange,
        2,
      );
      c.restore();
      if (cursor < busyUntil) flare(c, [waiting, second], 10);
    }
    task(
      native ? second : js,
      begin,
      begin + write,
      'write',
      native ? rust : orange,
    );
    line(
      c,
      [
        [x(emit), second - 9],
        [x(emit), second + 9],
      ],
      '#ffe1b5',
      2,
    );
    line(
      c,
      [
        [play, js - 33],
        [play, second + 33],
      ],
      '#ffdda380',
      1.4,
    );
    glow(c, play, js - 33, 12, '#ffb46aaa');
    c.fillStyle = '#fff6df';
    c.fillRect(play - 2.5, js - 35, 5, 5);
  }
}
