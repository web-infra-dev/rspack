import {
  clamp,
  curve,
  ease,
  label,
  line,
  mix,
  orange,
  type Context,
  type Point,
} from './graphics';

const rust = '#8ae0f4';
const done = '#89e5b6';
const warm = '#ffab6d';
const dim = '#5c5552';

function arrow(
  c: Context,
  from: Point,
  to: Point,
  color: string,
  width = 2.4,
  dashed = false,
) {
  c.save();
  if (dashed) c.setLineDash([6, 5]);
  line(c, [from, to], color, width);
  c.setLineDash([]);
  const angle = Math.atan2(to[1] - from[1], to[0] - from[0]);
  c.translate(to[0], to[1]);
  c.rotate(angle);
  c.strokeStyle = color;
  c.lineWidth = width;
  c.beginPath();
  c.moveTo(-8, -5);
  c.lineTo(0, 0);
  c.lineTo(-8, 5);
  c.stroke();
  c.restore();
}

function bezierPath(
  c: Context,
  a: Point,
  b: Point,
  cp: Point,
  d: Point,
  color: string,
  width = 2.4,
  dashed = false,
) {
  c.save();
  if (dashed) c.setLineDash([6, 5]);
  c.strokeStyle = color;
  c.lineWidth = width;
  c.beginPath();
  c.moveTo(...a);
  c.bezierCurveTo(...b, ...cp, ...d);
  c.stroke();
  c.setLineDash([]);
  const tip = curve(a, b, cp, d, 0.99);
  const prev = curve(a, b, cp, d, 0.94);
  const angle = Math.atan2(tip[1] - prev[1], tip[0] - prev[0]);
  c.translate(d[0], d[1]);
  c.rotate(angle);
  c.beginPath();
  c.moveTo(-8, -5);
  c.lineTo(0, 0);
  c.lineTo(-8, 5);
  c.stroke();
  c.restore();
}

function packet(
  c: Context,
  [x, y]: Point,
  color: string,
  tag?: string,
  pulse = 0,
) {
  c.save();
  if (pulse > 0) {
    c.beginPath();
    c.arc(x, y, 10 + pulse * 5, 0, Math.PI * 2);
    c.fillStyle = color + '28';
    c.fill();
  }
  c.beginPath();
  c.arc(x, y, 8.5, 0, Math.PI * 2);
  c.fillStyle = '#0d0c0c';
  c.fill();
  c.strokeStyle = color;
  c.lineWidth = 2.5;
  c.stroke();
  c.beginPath();
  c.arc(x, y, 4.5, 0, Math.PI * 2);
  c.fillStyle = color;
  c.fill();
  if (tag) {
    label(c, tag, x, y - 16, 13, color);
  }
  c.restore();
}

function rustBox(
  c: Context,
  x: number,
  y: number,
  w: number,
  h: number,
  color: string,
  fontSize: number,
) {
  c.save();
  c.beginPath();
  c.roundRect(x - w / 2, y - h / 2, w, h, 8);
  const fill = c.createLinearGradient(
    x - w / 2,
    y - h / 2,
    x + w / 2,
    y + h / 2,
  );
  fill.addColorStop(0, color + '26');
  fill.addColorStop(1, color + '06');
  c.fillStyle = fill;
  c.fill();
  c.strokeStyle = color;
  c.lineWidth = 2.5;
  c.stroke();
  label(c, 'Rust', x, y + 1, fontSize, color);
  c.restore();
}

function workerBox(
  c: Context,
  x: number,
  y: number,
  w: number,
  h: number,
  name: string,
  progress: number,
  active: boolean,
  stalled: boolean,
  color: string,
  fontSize: number,
) {
  c.save();
  c.beginPath();
  c.roundRect(x - w / 2, y - h / 2, w, h, 8);
  c.fillStyle = active ? color + '1a' : '#161515';
  c.fill();
  c.strokeStyle = stalled ? orange : active ? color : '#5a5452';
  c.lineWidth = active || stalled ? 2.6 : 2;
  c.stroke();
  if (progress > 0) {
    c.clip();
    c.fillStyle = (stalled ? orange : color) + '38';
    c.fillRect(x - w / 2, y - h / 2, w * clamp(progress), h);
  }
  label(
    c,
    name,
    x,
    y + 1,
    fontSize,
    stalled ? '#ffd6b8' : active ? '#fff8ee' : '#9e9995',
  );
  c.restore();
}

function nodeBox(
  c: Context,
  x: number,
  y: number,
  w: number,
  h: number,
  busyFill: number,
  isBusy: boolean,
  bypassed: boolean,
  fontSize: number,
  busyText: string,
) {
  c.save();
  if (bypassed) c.globalAlpha *= 0.45;
  c.beginPath();
  c.roundRect(x - w / 2, y - h / 2, w, h, 8);
  c.fillStyle = isBusy ? orange + '1e' : '#161515';
  c.fill();
  c.strokeStyle = isBusy ? orange : bypassed ? '#5a5452' : orange + '99';
  c.lineWidth = isBusy ? 2.6 : 2;
  c.stroke();
  if (busyFill > 0) {
    c.save();
    c.clip();
    const fillW = w * clamp(busyFill);
    c.fillStyle = orange + '36';
    c.fillRect(x - w / 2, y - h / 2, fillW, h);
    c.beginPath();
    for (let i = 0; i < fillW + h; i += 11) {
      c.moveTo(x - w / 2 + i - h, y + h / 2);
      c.lineTo(x - w / 2 + i, y - h / 2);
    }
    c.strokeStyle = orange + '38';
    c.lineWidth = 1.4;
    c.stroke();
    c.restore();
  }
  label(
    c,
    isBusy ? busyText : 'Node.js',
    x,
    y + 1,
    fontSize,
    isBusy ? '#fff2e4' : '#ffd8b9',
  );
  c.restore();
}

function checkmark(c: Context, x: number, y: number, color: string) {
  line(
    c,
    [
      [x - 7, y],
      [x - 2, y + 5],
      [x + 8, y - 6],
    ],
    color,
    3,
  );
}

// Compare parallel-v1 (main-thread relay) against parallel-v2 (direct Rust to
// worker dispatch). Both panels face the exact same Node.js main-thread busy
// window so the throughput difference is immediately visible.
export function parallelLoader(c: Context, phase: number, portrait: boolean) {
  const zh = document.documentElement.lang.startsWith('zh');
  const t = ease(phase, 0.04, 0.96);
  const left = portrait ? -325 : -415;
  const right = -left;
  const font = portrait ? 18 : 17;
  const headerFont = portrait ? 26 : 26;

  const rustW = portrait ? 116 : 132;
  const midW = portrait ? 174 : 210;
  const workerW = portrait ? 138 : 158;
  const rustX = left + rustW / 2 + 4;
  const midX = portrait ? -10 : -12;
  const workerX = right - workerW / 2 - 4;

  const busyStart = 0.24;
  const busyEnd = 0.66;
  const busyFill =
    t >= busyStart && t <= busyEnd
      ? (t - busyStart) / (busyEnd - busyStart)
      : t > busyEnd
        ? 1
        : 0;
  const isBusy = t >= busyStart && t <= busyEnd;
  const pulse = 0.5 + 0.5 * Math.sin(t * Math.PI * 16);

  const busyLabel = zh ? 'Node.js 繁忙' : 'Node.js busy';
  const blockedLabel = zh ? '主线程阻塞' : 'main thread busy';
  const bypassedLabel = zh ? '绕过主线程' : 'bypassed';
  const directLabel = zh ? '直连 Worker' : 'direct dispatch';
  const doneSuffix = zh ? '完成' : 'done';

  c.lineCap = 'round';
  c.lineJoin = 'round';
  // Subtle horizontal divider between parallel-v1 and parallel-v2
  line(
    c,
    [
      [left, 0],
      [right, 0],
    ],
    '#ffffff1e',
    1.5,
  );

  // =========================================================================
  // TOP PANEL: parallel-v1 (Rust -> Node.js -> Worker -> Node.js -> Rust)
  // =========================================================================
  const v1HeaderY = portrait ? -236 : -224;
  const v1Y = portrait ? -122 : -114;
  const v1W1Y = v1Y - 34;
  const v1W2Y = v1Y + 34;

  const v1Done = (t >= 0.82 ? 1 : 0) + (t >= 0.86 ? 1 : 0);

  label(c, 'parallel-v1', left + 82, v1HeaderY, headerFont, '#eeeae6');
  label(
    c,
    `${v1Done}/4 ${doneSuffix}`,
    right - (portrait ? 54 : 52),
    v1HeaderY,
    font + 1,
    v1Done > 0 ? warm : '#9e9995',
  );
  if (isBusy) {
    label(c, blockedLabel, midX, v1HeaderY, font - 1, orange);
  }

  // Static connection lines for v1 (all traffic funnels through Node.js)
  const rustRight = rustX + rustW / 2;
  const midLeft = midX - midW / 2;
  const midRight = midX + midW / 2;
  const workerLeft = workerX - workerW / 2;

  arrow(c, [rustRight + 4, v1Y - 8], [midLeft - 4, v1Y - 8], '#ffffff38', 2.2);
  arrow(
    c,
    [midLeft - 4, v1Y + 10],
    [rustRight + 4, v1Y + 10],
    '#ffffff2c',
    2,
    true,
  );

  // Two smooth S-curve arcs connecting Node.js to Worker 1 and Worker 2
  const v1ArcFrom: Point = [midRight + 4, v1Y];
  const v1ArcTo1: Point = [workerLeft - 4, v1W1Y];
  const v1ArcTo2: Point = [workerLeft - 4, v1W2Y];
  const v1ArcCp = (v1ArcTo1[0] - v1ArcFrom[0]) * 0.48;
  const v1Arc1: [Point, Point, Point, Point] = [
    v1ArcFrom,
    [v1ArcFrom[0] + v1ArcCp, v1ArcFrom[1]],
    [v1ArcTo1[0] - v1ArcCp, v1ArcTo1[1]],
    v1ArcTo1,
  ];
  const v1Arc2: [Point, Point, Point, Point] = [
    v1ArcFrom,
    [v1ArcFrom[0] + v1ArcCp, v1ArcFrom[1]],
    [v1ArcTo2[0] - v1ArcCp, v1ArcTo2[1]],
    v1ArcTo2,
  ];
  bezierPath(c, ...v1Arc1, '#ffffff38', 2.2);
  bezierPath(c, ...v1Arc2, '#ffffff38', 2.2);

  // Worker states for v1
  const v1W1Prog =
    t >= 0.18 && t < 0.66
      ? clamp((t - 0.18) / (0.42 - 0.18))
      : t >= 0.84
        ? clamp((t - 0.84) / 0.26)
        : 0;
  const v1W1Stalled = t >= 0.42 && t < 0.66;
  const v1W1Active = (t >= 0.18 && t < 0.42) || t >= 0.84;

  const v1W2Prog =
    t >= 0.22 && t < 0.68
      ? clamp((t - 0.22) / (0.48 - 0.22))
      : t >= 0.88
        ? clamp((t - 0.88) / 0.26)
        : 0;
  const v1W2Stalled = t >= 0.48 && t < 0.68;
  const v1W2Active = (t >= 0.22 && t < 0.48) || t >= 0.88;

  // Draw v1 boxes
  rustBox(c, rustX, v1Y, rustW, 54, rust, font + 1);

  nodeBox(c, midX, v1Y, midW, 58, busyFill, isBusy, false, font, busyLabel);

  workerBox(
    c,
    workerX,
    v1W1Y,
    workerW,
    44,
    'Worker 1',
    v1W1Prog,
    v1W1Active,
    v1W1Stalled,
    warm,
    font,
  );
  workerBox(
    c,
    workerX,
    v1W2Y,
    workerW,
    44,
    'Worker 2',
    v1W2Prog,
    v1W2Active,
    v1W2Stalled,
    warm,
    font,
  );

  // Animate v1 packets
  // Task 1
  if (t >= 0.02 && t < 0.1) {
    const k = (t - 0.02) / 0.08;
    packet(c, [mix(rustRight, midLeft, k), v1Y - 8], warm, '#1');
  } else if (t >= 0.1 && t < 0.18) {
    const k = (t - 0.1) / 0.08;
    packet(c, curve(...v1Arc1, k), warm, '#1');
  } else if (t >= 0.42 && t < 0.66) {
    // Stalled waiting to return through busy Node.js
    packet(c, curve(...v1Arc1, 0.22), orange, '#1', pulse);
  } else if (t >= 0.66 && t < 0.74) {
    const k = (t - 0.66) / 0.08;
    packet(c, curve(...v1Arc1, 1 - k), warm);
  } else if (t >= 0.74 && t < 0.82) {
    const k = (t - 0.74) / 0.08;
    packet(c, [mix(midLeft, rustRight, k), v1Y + 10], done);
  }

  // Task 2
  if (t >= 0.06 && t < 0.14) {
    const k = (t - 0.06) / 0.08;
    packet(c, [mix(rustRight, midLeft, k), v1Y - 8], warm, '#2');
  } else if (t >= 0.14 && t < 0.22) {
    const k = (t - 0.14) / 0.08;
    packet(c, curve(...v1Arc2, k), warm, '#2');
  } else if (t >= 0.48 && t < 0.68) {
    packet(c, curve(...v1Arc2, 0.22), orange, '#2', pulse);
  } else if (t >= 0.68 && t < 0.78) {
    const k = (t - 0.68) / 0.1;
    packet(c, curve(...v1Arc2, 1 - k), warm);
  } else if (t >= 0.78 && t < 0.86) {
    const k = (t - 0.78) / 0.08;
    packet(c, [mix(midLeft, rustRight, k), v1Y + 10], done);
  }

  // Task 3 (queued behind busy Node.js!)
  if (t >= 0.26 && t < 0.68) {
    const qX = midLeft - 18;
    packet(c, [qX, v1Y - 12], orange, '#3', pulse);
  } else if (t >= 0.68 && t < 0.76) {
    const k = (t - 0.68) / 0.08;
    packet(c, [mix(rustRight, midLeft, k), v1Y - 8], warm, '#3');
  } else if (t >= 0.76 && t < 0.84) {
    const k = (t - 0.76) / 0.08;
    packet(c, curve(...v1Arc1, k), warm, '#3');
  }

  // Task 4 (queued behind busy Node.js!)
  if (t >= 0.3 && t < 0.72) {
    const qX = midLeft - 42;
    packet(c, [qX, v1Y - 12], orange, '#4', pulse);
  } else if (t >= 0.72 && t < 0.8) {
    const k = (t - 0.72) / 0.08;
    packet(c, [mix(rustRight, midLeft, k), v1Y - 8], warm, '#4');
  } else if (t >= 0.8 && t < 0.88) {
    const k = (t - 0.8) / 0.08;
    packet(c, curve(...v1Arc2, k), warm, '#4');
  }

  // =========================================================================
  // BOTTOM PANEL: parallel-v2 (Rust <-> Worker directly, bypassing Node.js)
  // =========================================================================
  const v2HeaderY = portrait ? 36 : 32;
  const v2NodeY = portrait ? 96 : 90;
  const v2LineY = portrait ? 166 : 158;
  const v2W1Y = v2LineY - 32;
  const v2W2Y = v2LineY + 32;

  const v2Done =
    (t >= 0.44 ? 1 : 0) +
    (t >= 0.48 ? 1 : 0) +
    (t >= 0.74 ? 1 : 0) +
    (t >= 0.78 ? 1 : 0);
  const v2AllDone = v2Done === 4;

  label(c, 'parallel-v2', left + 82, v2HeaderY, headerFont, warm);
  label(
    c,
    `${v2Done}/4 ${doneSuffix}`,
    right - (portrait ? 54 : 52),
    v2HeaderY,
    font + 1,
    v2AllDone ? done : v2Done > 0 ? rust : '#9e9995',
  );
  if (v2AllDone) {
    checkmark(c, right - (portrait ? 114 : 108), v2HeaderY, done);
  } else {
    label(c, directLabel, midX, v2HeaderY, font - 1, rust);
  }

  // Bypassed Node.js box (equally busy, completely untouched!)
  nodeBox(
    c,
    midX,
    v2NodeY,
    midW,
    40,
    busyFill,
    isBusy,
    true,
    font - 1,
    busyLabel,
  );
  label(
    c,
    bypassedLabel,
    midX + midW / 2 + (portrait ? 46 : 56),
    v2NodeY + 1,
    font - 3,
    dim,
  );

  // Two smooth S-curve arcs connecting Rust directly to Worker 1 and Worker 2,
  // matching the bezier style of ESM Tree Shaking.
  const arcFrom: Point = [rustRight + 4, v2LineY];
  const arcTo1: Point = [workerLeft - 4, v2W1Y];
  const arcTo2: Point = [workerLeft - 4, v2W2Y];
  const arcCp = (arcTo1[0] - arcFrom[0]) * 0.48;
  const arc1: [Point, Point, Point, Point] = [
    arcFrom,
    [arcFrom[0] + arcCp, arcFrom[1]],
    [arcTo1[0] - arcCp, arcTo1[1]],
    arcTo1,
  ];
  const arc2: [Point, Point, Point, Point] = [
    arcFrom,
    [arcFrom[0] + arcCp, arcFrom[1]],
    [arcTo2[0] - arcCp, arcTo2[1]],
    arcTo2,
  ];
  bezierPath(c, ...arc1, rust + '99', 2.6);
  bezierPath(c, ...arc2, rust + '99', 2.6);

  // Direct return arc underneath from Workers straight back to Rust
  const retA: Point = [workerX - 10, v2W2Y + 24];
  const retB: Point = [workerX - 60, v2W2Y + 58];
  const retC: Point = [rustX + 60, v2W2Y + 58];
  const retD: Point = [rustX + 10, v2LineY + 29];
  bezierPath(c, retA, retB, retC, retD, done + '78', 2.4, true);

  // Worker states for v2
  const v2W1Prog =
    t >= 0.14 && t < 0.36
      ? clamp((t - 0.14) / (0.36 - 0.14))
      : t >= 0.44 && t < 0.66
        ? clamp((t - 0.44) / (0.66 - 0.44))
        : 0;
  const v2W1Active = (t >= 0.14 && t < 0.36) || (t >= 0.44 && t < 0.66);

  const v2W2Prog =
    t >= 0.16 && t < 0.4
      ? clamp((t - 0.16) / (0.4 - 0.16))
      : t >= 0.48 && t < 0.7
        ? clamp((t - 0.48) / (0.7 - 0.48))
        : 0;
  const v2W2Active = (t >= 0.16 && t < 0.4) || (t >= 0.48 && t < 0.7);

  // Draw v2 boxes
  rustBox(c, rustX, v2LineY, rustW, 54, v2AllDone ? done : rust, font + 1);

  workerBox(
    c,
    workerX,
    v2W1Y,
    workerW,
    44,
    'Worker 1',
    v2W1Prog,
    v2W1Active,
    false,
    rust,
    font,
  );
  workerBox(
    c,
    workerX,
    v2W2Y,
    workerW,
    44,
    'Worker 2',
    v2W2Prog,
    v2W2Active,
    false,
    rust,
    font,
  );

  // Animate v2 packets (gliding directly along the two arcs Rust -> Worker -> Rust)
  // Task 1
  if (t >= 0.02 && t < 0.14) {
    const k = (t - 0.02) / 0.12;
    packet(c, curve(...arc1, k), rust, '#1');
  } else if (t >= 0.36 && t < 0.44) {
    const k = (t - 0.36) / 0.08;
    packet(c, curve(retA, retB, retC, retD, k), done);
  }

  // Task 2
  if (t >= 0.04 && t < 0.16) {
    const k = (t - 0.04) / 0.12;
    packet(c, curve(...arc2, k), rust, '#2');
  } else if (t >= 0.4 && t < 0.48) {
    const k = (t - 0.4) / 0.08;
    packet(c, curve(retA, retB, retC, retD, k), done);
  }

  // Task 3 (dispatched directly to Worker 1 while Node.js is busy!)
  if (t >= 0.32 && t < 0.44) {
    const k = (t - 0.32) / 0.12;
    packet(c, curve(...arc1, k), rust, '#3');
  } else if (t >= 0.66 && t < 0.74) {
    const k = (t - 0.66) / 0.08;
    packet(c, curve(retA, retB, retC, retD, k), done);
  }

  // Task 4 (dispatched directly to Worker 2 while Node.js is busy!)
  if (t >= 0.36 && t < 0.48) {
    const k = (t - 0.36) / 0.12;
    packet(c, curve(...arc2, k), rust, '#4');
  } else if (t >= 0.7 && t < 0.78) {
    const k = (t - 0.7) / 0.08;
    packet(c, curve(retA, retB, retC, retD, k), done);
  }
}
