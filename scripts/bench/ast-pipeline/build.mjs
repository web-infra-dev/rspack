import { registerHooks } from 'node:module';
import path from 'node:path';
import fs from 'node:fs';
import { pathToFileURL } from 'node:url';
import { createHash } from 'node:crypto';

const [projectPath, dirPath, mode, action] = process.argv.slice(2);
const dir = path.resolve(dirPath);
let project = path.resolve(projectPath);
const core = new URL('../../../packages/rspack/dist/index.js', import.meta.url);
const base = path.join(dir, mode);
if (action === 'hmr') {
  if (mode !== 'development') throw Error('Use development mode with hmr');
  fs.mkdirSync(base, { recursive: true });
  const container = fs.mkdtempSync(path.join(base, 'fixture-'));
  const work = path.join(container, 'arco-pro');
  fs.mkdirSync(work);
  fs.symlinkSync(
    path.resolve(project, '../../node_modules'),
    path.join(container, 'node_modules'),
    'dir',
  );
  for (const name of [
    'src',
    'index.html',
    'tsconfig.json',
    'rspack.config.js',
    'package.json',
  ]) {
    fs.cpSync(path.join(project, name), path.join(work, name), {
      recursive: true,
    });
  }
  fs.symlinkSync(
    path.join(project, 'node_modules'),
    path.join(work, 'node_modules'),
    'dir',
  );
  project = work;
}
process.chdir(project);
process.env.NODE_ENV = mode;
registerHooks({
  resolve(s, c, next) {
    return s === '@rspack/core'
      ? { url: core.href, shortCircuit: true }
      : next(s, c);
  },
});
const { rspack, experiments, Compilation } = await import(core);
const binding = process.env.NAPI_RS_NATIVE_LIBRARY_PATH;
if (
  !binding ||
  !process.report.getReport().sharedObjects.includes(fs.realpathSync(binding))
)
  throw Error('Check NAPI_RS_NATIVE_LIBRARY_PATH');
const { default: config } = await import(
  pathToFileURL(path.join(project, 'rspack.config.js'))
);
config.context = project;
config.mode = mode;
if (action === 'seed' || action === 'warm') {
  const location = process.env.AST_BENCH_CACHE;
  if (!location || !path.isAbsolute(location))
    throw Error('Missing cache path');
  config.cache = {
    type: 'persistent',
    storage: { type: 'filesystem', location },
    readonly: action === 'warm',
  };
} else {
  config.cache = false;
}
config.output = { ...config.output, path: path.join(base, 'out') };
fs.mkdirSync(base, { recursive: true });
if (action === 'trace')
  await experiments.globalTrace.register(
    'off,rspack_ast=info',
    'logger',
    path.join(base, 'trace.jsonl'),
  );
if (action === 'hmr')
  config.plugins.push(new rspack.HotModuleReplacementPlugin());
const compiler = rspack(config);
const files = [];
if (action === 'capture') {
  for (const folder of ['modules', 'frontend', 'chunks'])
    fs.mkdirSync(path.join(base, folder));
  compiler.hooks.compilation.tap('AstProbe', (comp) => {
    let count = 0;
    comp.hooks.finishModules.tap('AstProbe', (modules) => {
      for (const m of modules) {
        if (!m.type?.startsWith('javascript/')) continue;
        const text = m.originalSource()?.source();
        if (text == null) continue;
        fs.writeFileSync(
          path.join(base, 'modules', count + '.' + m.type.split('/').pop()),
          text,
        );
        const resource = m.resource?.split('?')[0];
        if (
          resource?.startsWith(path.join(project, 'src') + path.sep) &&
          /\.[jt]sx?$/.test(resource)
        )
          fs.copyFileSync(
            resource,
            path.join(base, 'frontend', count + path.extname(resource)),
          );
        count++;
      }
    });
    comp.hooks.processAssets.tap(
      {
        name: 'AstProbe',
        stage: Compilation.PROCESS_ASSETS_STAGE_OPTIMIZE_SIZE - 1,
      },
      (assets) => {
        const initial = new Set(
          [...comp.entrypoints.values()].flatMap((e) => e.getFiles()),
        );
        for (const name of Object.keys(assets).sort()) {
          if (!name.endsWith('.js')) continue;
          const file = files.length + '.js';
          fs.writeFileSync(
            path.join(base, 'chunks', file),
            assets[name].buffer(),
          );
          files.push({ file, initial: initial.has(name) });
        }
        fs.writeFileSync(path.join(base, 'chunks.json'), JSON.stringify(files));
      },
    );
  });
}
const start = performance.now();
const stats = await new Promise((ok, fail) =>
  compiler.run((e, s) => (e ? fail(e) : ok(s))),
);
const ms = performance.now() - start;
if (stats.hasErrors())
  throw Error(stats.toString({ all: false, errors: true }).slice(0, 1500));
const { maxRSS } = process.resourceUsage();
const heapUsed = process.memoryUsage().heapUsed;
let cacheRecovery;
if (action === 'warm') {
  // A restored module can still need code generation. StatsModule.cached
  // combines both stages and cannot confirm a persistent graph hit alone.
  const { logging } = stats.toJson({ all: false, logging: 'verbose' });
  const entries = Object.values(logging).flatMap((group) =>
    group.entries.map((entry) => entry.message),
  );
  if (!entries.includes('make persistent cache recovery succeeded'))
    throw Error('Module graph was not restored');
  const minimize = entries.find((s) =>
    s?.startsWith('minimize persistent cache:'),
  );
  if (mode === 'production' && !minimize?.includes('100.0%'))
    throw Error('Expected a full minimizer cache hit, got ' + minimize);
  cacheRecovery = { make: true, minimize };
}
const hash = createHash('sha256');
const licenses = [];
const assets = stats.compilation.getAssets();
const initial = new Set(
  [...stats.compilation.entrypoints.values()].flatMap((e) => e.getFiles()),
);
const filesOut = assets
  .map((a) => a.name)
  .sort()
  .filter((n) => n.endsWith('.js'));
if (!filesOut.length) throw Error('No JS assets');
for (const name of filesOut)
  hash.update(fs.readFileSync(path.join(base, 'out', name)));
for (const { name } of assets)
  if (name.endsWith('.LICENSE.txt'))
    licenses.push(
      createHash('sha256')
        .update(fs.readFileSync(path.join(base, 'out', name)))
        .digest('hex'),
    );
if (action === 'trace')
  fs.writeFileSync(
    path.join(base, 'emitted.json'),
    JSON.stringify(
      filesOut.map((file) => ({ file, initial: initial.has(file) })),
    ),
  );
if (action === 'hmr') {
  const changes = [
    'utils/checkLogin.tsx',
    'utils/useLocale.ts',
    'context.tsx',
  ].map((file, i) => {
    const name = path.join(project, 'src', file);
    if (
      !fs.lstatSync(name).isFile() ||
      !fs.realpathSync(name).startsWith(fs.realpathSync(project) + path.sep)
    )
      throw Error('Expected a local fixture file');
    return {
      name,
      kind: ['leaf', 'shared', 'exports'][i],
      original: fs.readFileSync(name, 'utf8'),
    };
  });
  const samples = [];
  for (let i = 0; i < 50; ++i) {
    const { name, kind, original } = changes[i % changes.length];
    const edit =
      kind === 'exports'
        ? 'export const probe' + i + '=' + i + ';'
        : 'globalThis.__probe=' + i + ';';
    fs.writeFileSync(name, original + '\n' + edit + '\n');
    const start = performance.now();
    const updated = await new Promise((resolve, reject) =>
      compiler.run((e, s) => (e ? reject(e) : resolve(s)), {
        modifiedFiles: new Set([name]),
      }),
    );
    const ms = performance.now() - start;
    if (updated.hasErrors())
      throw Error(
        updated.toString({ all: false, errors: true }).slice(0, 1200),
      );
    const updates = updated.compilation
      .getAssets()
      .filter((a) => a.name.includes('hot-update'));
    if (!updates.some((a) => a.name.endsWith('.js')))
      throw Error('Missing hot update ' + i);
    samples.push({
      i,
      kind,
      ms,
      updates: updates.length,
      maxRSS: process.resourceUsage().maxRSS,
    });
  }
  fs.writeFileSync(path.join(base, 'hmr.json'), JSON.stringify(samples));
}
await new Promise((ok, fail) => compiler.close((e) => (e ? fail(e) : ok())));
if (action === 'trace') await experiments.globalTrace.cleanup();
console.log(
  JSON.stringify({
    mode,
    action,
    backend: process.env.RSPACK_AST_BENCH,
    ms,
    maxRSS,
    heapUsed,
    cacheRecovery,
    hash: hash.digest('hex'),
    js: filesOut.length,
    licenses: licenses.sort(),
    node: process.version,
    binding,
  }),
);
