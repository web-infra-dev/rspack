const RUNS_KEY = Symbol.for('rspack.test.build-info-extra-values.runs');

export default function (content) {
  globalThis[RUNS_KEY] = (globalThis[RUNS_KEY] || 0) + 1;
  const circular = { label: 'loop' };
  circular.self = circular;

  const info = this._module.buildInfo;
  info.plain = { ok: true, list: [1, 'two'] };
  info.largeJson = { payload: 'x'.repeat(1024), count: 1024 };
  info.set = new Set(['a', 'b']);
  info.map = new Map([['k', 42]]);
  info.date = new Date('2026-01-01T00:00:00.000Z');
  info.regex = /foo/gi;
  info.bytes = new Uint8Array([1, 2, 3, 255]);
  info.big = 9007199254740993n;
  info.circular = circular;
  info.withMethod = { keep: 'yes', fn: () => 1 };
  info.skippedFn = () => 'ignored';
  return content;
}
