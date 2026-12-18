const RUNS_KEY = Symbol.for('rspack.test.build-info-extra-values.runs');

export default function (content) {
  globalThis[RUNS_KEY] = (globalThis[RUNS_KEY] || 0) + 1;
  const circular = { label: 'loop' };
  circular.self = circular;

  const info = this._module.buildInfo;
  info.plain = { ok: true, list: [1, 'two'] };
  info.largeNumber = 2 ** 53;
  info.exactFloat = 1.5777777777770001;
  info.loneSurrogate = '😀'.slice(0, 1);
  info.largeJson = { payload: 'x'.repeat(1024), count: 1024 };
  info.withUndefined = { keep: 'yes', missing: undefined };
  info.withMethod = { keep: 'yes', big: 42n, fn: () => 1 };
  info.big = 9007199254740993n;
  info.circular = circular;
  info.skippedFn = () => 'ignored';
  return content;
}
