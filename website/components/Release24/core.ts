import {
  bolt,
  ease,
  glow,
  line,
  random,
  type Context,
  type Point,
} from './graphics';

const half = 176;

// Paint the traces just once. The camera projects this texture onto the lid.
export function circuitBoard() {
  const lid = document.createElement('canvas');
  lid.width = lid.height = 1024;
  const c = lid.getContext('2d')!;
  c.translate(512, 512);
  c.scale(512 / half, 512 / half);
  const surface = c.createLinearGradient(-170, -120, 145, 160);
  for (const [i, color] of [
    '#532711',
    '#211a18',
    '#151212',
    '#221713',
    '#613019',
  ].entries()) {
    surface.addColorStop(i / 4, color);
  }
  c.fillStyle = surface;
  c.fillRect(-half, -half, 352, 352);
  for (let i = 0; i < 22000; i++) {
    c.fillStyle = i % 2 ? '#ffffff0b' : '#00000019';
    c.fillRect(random(i) * 352 - half, random(-i) * 352 - half, 1, 1);
  }
  for (let side = 0; side < 4; side++) {
    c.rotate(Math.PI / 2);
    for (let i = -19; i <= 19; i++) {
      const x = i * 8;
      const y = -150 + random(side * 50 + i) * 39;
      const end = y + 10 + random(i) * 25;
      line(
        c,
        [
          [x, -167],
          [x, y],
          [x + 12, y + 12],
          [x + 12, end],
        ],
        i % 5 ? '#ffb36c35' : '#ff8e3b96',
        0.75,
      );
      c.fillStyle = i % 5 ? '#ffc69955' : '#ffb26c';
      c.fillRect(x + 11, end, 2, 2);
    }
    line(
      c,
      [
        [-80, -160],
        [80, -160],
      ],
      '#fff9',
      1,
    );
    line(
      c,
      [
        [-80, -164],
        [80, -164],
      ],
      '#ff9249',
      0.75,
    );
    line(
      c,
      [
        [-145, -137],
        [-145, -145],
        [-137, -145],
      ],
      '#ffdfbd',
      1.5,
    );
  }
  for (let i = -19; i <= 19; i++)
    for (let j = -19; j <= 19; j++) {
      c.fillStyle = i % 4 || j % 4 ? '#ffe0d036' : '#ffe0d0a0';
      c.fillRect(i * 8, j * 8, 1.1, 1.1);
    }
  for (const inset of [4, 10, 17, 65]) {
    c.strokeStyle = inset === 4 ? '#ffbd78' : '#fca4604a';
    c.beginPath();
    c.roundRect(
      inset - half,
      inset - half,
      352 - 2 * inset,
      352 - 2 * inset,
      10,
    );
    c.stroke();
  }
  c.globalCompositeOperation = 'lighter';
  glow(c, 0, 0, 172, '#ff420039');
  c.rotate(-0.57);
  c.globalCompositeOperation = 'source-over';
  bolt(c, 1.14);
  return lid;
}

// View the horizontal slices of the stack with an orthographic camera.
// Each face uses two projected basis vectors as its Canvas transform.
export function core(
  c: Context,
  lid: HTMLCanvasElement,
  time: number,
  open: number,
  yaw: number,
  pitch: number,
) {
  const angle = 0.65 + Math.sin(time * 0.34) * 0.065 + yaw * 0.12 + open * 1.14;
  const tilt = 0.54 + pitch * 0.06 + open * 0.6;
  const a = Math.cos(angle),
    b = Math.sin(angle);
  const depth = Math.sin(tilt),
    height = Math.cos(tilt);
  const u: Point = [a, b * depth],
    v: Point = [-b, a * depth];
  const offset = (p: Point, q: Point, x: number, y: number): Point => [
    p[0] * x + q[0] * y,
    p[1] * x + q[1] * y,
  ];

  c.save();
  c.translate(0, Math.sin(time * 0.91) * 6);
  c.globalCompositeOperation = 'lighter';
  glow(c, 0, 12, 355, '#ff500036');
  c.globalCompositeOperation = 'source-over';
  function plate(y: number, thickness: number, heat: number, top = false) {
    const h = thickness * height;
    c.save();
    c.translate(0, y * height);
    c.save();
    c.transform(...u, ...v, 0, 0);
    const plane = new Path2D();
    plane.roundRect(-half, -half, 352, 352, 12);
    const edge = c.createLinearGradient(-half, -half, half, half);
    edge.addColorStop(0, '#ffefe3');
    edge.addColorStop(0.29, '#935634');
    edge.addColorStop(0.52, '#ffd09c');
    edge.addColorStop(0.67, '#603c2d');
    edge.addColorStop(1, '#fff3da');
    c.fillStyle = heat ? '#ff711b' : '#17110f';
    c.shadowBlur = heat ? 20 : 6;
    c.shadowColor = heat ? '#ff5900' : '#ff701450';
    c.fill(plane);
    c.shadowBlur = 0;
    if (top) {
      c.save();
      c.clip(plane);
      c.drawImage(lid, -half, -half, 352, 352);
      c.restore();
    } else {
      for (let j = 0; j < 6; j++) {
        c.strokeStyle = heat ? '#ffdd7999' : '#ff721a88';
        c.lineWidth = 1;
        c.strokeRect(-170 + j * 6, -170 + j * 6, 340 - j * 12, 340 - j * 12);
      }
    }
    c.strokeStyle = edge;
    c.lineWidth = 2.5;
    c.stroke(plane);
    c.restore();
    const corner = offset(u, v, half, half);
    for (const [axis, other] of [
      [u, v],
      [v, u],
    ]) {
      c.save();
      const anchor = offset(axis, other, -half, half);
      c.transform(...axis, 0, 1, ...anchor);
      const g = c.createLinearGradient(0, 0, 352, 0);
      const colors = heat
        ? ['#e54a05', '#ffb64e', '#ff630a', '#ffa826', '#fc4d08', '#ffdb87']
        : ['#ad683c', '#1d1511', '#0c0b0b', '#261c18', '#141212', '#c9773f'];
      for (const [j, stop] of [0, 0.045, 0.29, 0.62, 0.96, 1].entries())
        g.addColorStop(stop, colors[j]);
      c.fillStyle = g;
      c.fillRect(0, 0, 352, h);
      if (thickness > 14) {
        const reflection = c.createLinearGradient(0, 0, 0, h);
        reflection.addColorStop(0, '#fff3d532');
        reflection.addColorStop(0.18, '#fff0');
        reflection.addColorStop(0.82, '#ff5e0711');
        reflection.addColorStop(1, '#ff7118a9');
        c.fillStyle = reflection;
        c.fillRect(0, 0, 352, h);
        for (let i = 5; i < 348; i += 4) {
          const lit = random(i + thickness) > 0.78;
          c.fillStyle = lit ? '#f98331cc' : '#ffba7629';
          c.fillRect(i, h * 0.29, 1.3, h * (0.12 + 0.38 * random(i)));
        }
        line(
          c,
          [
            [0, h - 3],
            [352, h - 3],
          ],
          '#ffd49569',
          0.65,
        );
        line(
          c,
          [
            [0, 3],
            [352, 3],
          ],
          '#ffe9c569',
          0.65,
        );
      }
      line(
        c,
        [
          [0, 0],
          [352, 0],
        ],
        heat ? '#fffcc9' : '#ffc884',
        1.6,
      );
      line(
        c,
        [
          [0, h],
          [352, h],
        ],
        '#ff6d14',
        1.1,
      );
      c.restore();
    }
    c.globalCompositeOperation = 'lighter';
    for (const [x, z] of [
      corner,
      offset(u, v, half, -half),
      offset(u, v, -half, half),
    ]) {
      glow(c, x, z + h, heat ? 60 : 31, heat ? '#ff5e0090' : '#ff760066');
      glow(c, x, z, 8, '#ffb369cc');
    }
    if (heat) {
      for (const axis of [u, v]) {
        c.save();
        c.translate(...corner);
        c.transform(...axis, 0, 1, 0, h * 0.5);
        c.scale(1, 0.22);
        glow(c, -155, 0, 200, '#ff5200a0');
        c.restore();
      }
    }
    c.restore();
  }

  // Fan out the layers as the viewer enters the namespace.
  const spread = 1 + open * 2.6;
  for (const [y, thickness, heat] of [
    [122, 22, 0],
    [107, 6, 0],
    [91, 6, 1],
    [58, 29, 0],
    [46, 4, 0],
    [10, 8, 1],
    [-12, 3, 1],
    [-54, 30, 0],
    [-70, 7, 0],
    [-91, 5, 1],
    [-130, 28, 0],
  ]) {
    plate(y * spread, thickness, heat, y === -130);
  }
  c.restore();
}

// Conduits meet the core at different heights. Pulses follow the same curves.
export function fibers(c: Context, time: number, energy: number) {
  c.save();
  c.globalCompositeOperation = 'lighter';
  for (let side = -1; side <= 1; side += 2) {
    c.save();
    c.scale(side, side);
    for (let i = 0; i < 78; i++) {
      const k = random(i + side);
      const band = (i % 3) - 1;
      const start = (k - 0.5) * 86 + band * 29;
      const path = new Path2D();
      path.moveTo(70, start);
      path.bezierCurveTo(
        365,
        start + band * 65,
        341 + k * 55,
        -170 + band * 156 - k * 65,
        592,
        -226 + band * 190 + (k - 0.5) * 250,
      );
      path.bezierCurveTo(
        755,
        -261 + band * 216 + (k - 0.5) * 330,
        950,
        -365 + band * 280 + (k - 0.5) * 420,
        1240,
        -280 + band * 320 + (k - 0.5) * 490,
      );
      c.strokeStyle =
        i % 11 === 0 ? '#ff8c388c' : i % 3 ? '#e657132d' : '#ff731436';
      c.lineWidth = 0.45 + k * 0.72;
      c.stroke(path);
      if (i % 2 === 0) {
        c.setLineDash([5 + k * k * 122, 540 + k * 397]);
        c.lineDashOffset = -time * (46 + 83 * k) - k * 770 - energy * 520;
        c.strokeStyle = i % 8 ? '#ff5c1e9e' : '#ffcd79d9';
        c.lineWidth = i % 8 ? 1.2 : 2;
        c.stroke(path);
        c.setLineDash([]);
      }
    }
    c.restore();
  }
  c.restore();
}
