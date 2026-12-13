const RUNS_KEY = Symbol.for('rspack.test.build-info-pitch-object.runs');

export function pitch(_remaining, _preceding, data) {
  const meta = { status: 'pitch' };
  this._module.savedMeta = meta;
  data.meta = meta;
  this._module.buildInfo.custom = meta;
}

export default function loader(source) {
  globalThis[RUNS_KEY] = (globalThis[RUNS_KEY] ?? 0) + 1;
  // Mutate the object via saved reference without touching buildInfo Proxy
  this._module.savedMeta.status = 'normal';
  return source;
}
