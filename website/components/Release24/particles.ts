import { ease, random } from './graphics';

// Spark positions remain on the GPU. Move the camera through the same field
// going forward and backward. The illustrated scenes also work without WebGL.
const vertex = `
  attribute vec3 seed;
  uniform vec2 scale;
  uniform float travel;
  uniform float time;
  uniform float density;
  varying float light;
  void main() {
    float z = 0.32 + mod(seed.z * 3.0 - travel, 3.0);
    vec2 xy = (seed.xy - 0.5) * vec2(4.8, 3.1);
    xy.y += sin(seed.x * 45.0 + time * 0.4) * 0.035;
    gl_Position = vec4(xy * scale, 0.0, z);
    gl_PointSize = clamp(density * (0.6 + seed.x * 3.0) / z, 1.0, 12.0);
    light = (0.6 + 0.4 * sin(time + seed.y * 100.0)) * (1.0 - smoothstep(1.5, 3.32, z)) * smoothstep(0.32, 0.55, z);
  }
`;
const fragment = `
  precision mediump float; // cspell:ignore mediump
  varying float light;
  void main() {
    float d = length(gl_PointCoord - vec2(0.5));
    gl_FragColor = vec4(1.0, 0.38 + 0.4 * light, 0.12, light * (1.0 - smoothstep(0.0, 0.5, d)));
  }
`;

export function starField(canvas: HTMLCanvasElement) {
  const gl = canvas.getContext('webgl', { depth: false, antialias: false });
  if (!gl) return;
  const program = gl.createProgram()!;
  for (const [type, source] of [
    [gl.VERTEX_SHADER, vertex],
    [gl.FRAGMENT_SHADER, fragment],
  ] as const) {
    const shader = gl.createShader(type)!;
    gl.shaderSource(shader, source);
    gl.compileShader(shader);
    gl.attachShader(program, shader);
    gl.deleteShader(shader);
  }
  gl.linkProgram(program);
  if (!gl.getProgramParameter(program, gl.LINK_STATUS)) {
    gl.deleteProgram(program);
    return;
  }
  gl.useProgram(program);
  const buffer = gl.createBuffer();
  gl.bindBuffer(gl.ARRAY_BUFFER, buffer);
  const count = 4200;
  gl.bufferData(
    gl.ARRAY_BUFFER,
    Float32Array.from({ length: count * 3 }, (_, i) => random(i)),
    gl.STATIC_DRAW,
  );
  const seed = gl.getAttribLocation(program, 'seed');
  gl.enableVertexAttribArray(seed);
  gl.vertexAttribPointer(seed, 3, gl.FLOAT, false, 0, 0);
  const scale = gl.getUniformLocation(program, 'scale');
  const travel = gl.getUniformLocation(program, 'travel');
  const time = gl.getUniformLocation(program, 'time');
  const density = gl.getUniformLocation(program, 'density');
  gl.enable(gl.BLEND);
  gl.blendFunc(gl.SRC_ALPHA, gl.ONE);

  return {
    draw(position: number, seconds: number, ratio: number) {
      gl.viewport(0, 0, canvas.width, canvas.height);
      gl.uniform2f(scale, canvas.height / canvas.width, 1);
      gl.uniform1f(travel, position * 0.35 + ease(position, 1.25, 2.65) * 3);
      gl.uniform1f(time, seconds);
      gl.uniform1f(density, ratio);
      gl.clear(gl.COLOR_BUFFER_BIT);
      gl.drawArrays(gl.POINTS, 0, count);
    },
    dispose() {
      gl.deleteBuffer(buffer);
      gl.deleteProgram(program);
    },
  };
}
