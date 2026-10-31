import assert from 'node:assert/strict';
import fs from 'node:fs';
import { createRequire } from 'node:module';
import path from 'node:path';
import vm from 'node:vm';
import { rspack } from '@rspack/core';

async function wait(promise) {
  let timer;
  try {
    return await Promise.race([
      promise,
      new Promise((_, reject) => {
        timer = setTimeout(() => reject(new Error('HMR did not settle')), 2000);
      }),
    ]);
  } finally {
    clearTimeout(timer);
  }
}

export default ['webpack', 'rspack'].flatMap((runtimeMode) =>
  [
    'manifest-error',
    'update-error',
    'async-prepare',
    'prepare-throw',
    'prepare-reject',
    'ready-throw',
    'ready-reject',
    'ready-waits-import',
    'ready-apply',
    'dynamic-update-error',
    'ordinary-load-error',
  ].map((scenario) => ({
    name: `${runtimeMode}-${scenario}`,
    description: 'keeps update preparation pending and propagates its failures',
    options(context) {
      return {
        context: context.getDist('input'),
        entry: './index.js',
        mode: 'development',
        devtool: false,
        cache: false,
        target: 'web',
        experiments: { runtimeMode },
        output: {
          path: context.getDist('output'),
          filename: '[name].js',
          chunkFilename: '[name].js',
          publicPath: '/',
        },
        optimization: { moduleIds: 'named', chunkIds: 'named' },
        plugins: [new rspack.HotModuleReplacementPlugin()],
      };
    },
    async build(context, compiler) {
      const input = context.getDist('input');
      fs.mkdirSync(input, { recursive: true });
      fs.writeFileSync(path.join(input, 'package.json'), '{"type":"commonjs"}');
      fs.writeFileSync(
        path.join(input, 'index.js'),
        `var moduleRequire = __webpack_require__;
        globalThis.app = {
          hot: module.hot,
          chunk: () => import(/* webpackChunkName: "page" */ './page'),
          load: () => (moduleRequire.e || __webpack_require__.e)('page'),
          value: () => require('./trigger')
        };
        require('./trigger');
        module.hot.accept('./trigger');`,
      );
      const assets = {};
      const build = async (version) => {
        for (const name of ['trigger', 'page']) {
          fs.writeFileSync(path.join(input, `${name}.js`), `module.exports = ${version};`);
        }
        const stats = await new Promise((resolve, reject) =>
          compiler.run((error, stats) => error ? reject(error) : resolve(stats), {
            modifiedFiles: new Set(['trigger.js', 'page.js'].map((name) => path.join(input, name))),
          }),
        );
        assert.equal(stats.hasErrors(), false, stats.toString());
        for (const asset of stats.compilation.getAssets()) {
          assets[asset.name] = asset.source.source().toString();
        }
      };
      await build(1);
      // Keep the ordinary response compatible with the running runtime. This
      // suite tests preparation; future chunk responses have separate coverage.
      const pageSource = assets['page.js'];
      const sandbox = vm.createContext({ console, setTimeout, clearTimeout });
      sandbox.self = sandbox;
      sandbox.fetch = async (url) => {
        if (scenario === 'manifest-error') throw new Error('manifest failed');
        const source = assets[path.basename(url.split('?')[0])];
        return { status: source ? 200 : 404, ok: Boolean(source), json: async () => JSON.parse(source) };
      };
      const scripts = [];
      const pending = [];
      let notify;
      const head = {
        appendChild(script) {
          scripts.push(script);
          script.parentNode = head;
          const name = path.basename(script.src.split('?')[0]);
          const source = name === 'page.js' ? pageSource : assets[name];
          pending.push({
            name,
            deliver() {
              vm.runInContext(source, sandbox, { filename: name });
              script.onload?.({ type: 'load', target: script });
            },
            fail() { script.onerror?.({ type: 'error', target: script }); },
          });
          notify?.();
        },
        removeChild(script) { scripts.splice(scripts.indexOf(script), 1); },
      };
      sandbox.document = {
        head,
        getElementsByTagName: () => scripts,
        createElement: () => ({
          setAttribute(key, value) { this[key] = value; },
          getAttribute(key) { return this[key]; },
        }),
      };
      const take = (pattern) => wait((async () => {
        while (true) {
          const index = pending.findIndex(({ name }) => pattern.test(name));
          if (index >= 0) return pending.splice(index, 1)[0];
          await new Promise((resolve) => { notify = resolve; });
        }
      })());
      vm.runInContext(assets['main.js'], sandbox);
      const { app } = sandbox;
      const statuses = [];
      app.hot.addStatusHandler((status) => statuses.push(status));
      await build(2);
      let releasePrepare;
      const prepare = new Promise((resolve) => { releasePrepare = resolve; });
      let load;
      let update;
      let ordinary;
      const autoApply =
        scenario !== 'ready-waits-import' &&
        scenario !== 'ready-apply' &&
        scenario !== 'async-prepare';
      let firstPrepare = true;
      if (scenario === 'ready-apply') {
        const once = (status) => {
          if (status === 'ready') app.hot.removeStatusHandler(once);
        };
        app.hot.addStatusHandler(once);
      }
      app.hot.addStatusHandler((status) => {
        if (status === 'prepare' && firstPrepare && scenario.startsWith('prepare-')) {
          firstPrepare = false;
          load = app.load();
          load.catch(() => {});
          if (scenario === 'prepare-throw') throw new Error('prepare failed');
          return Promise.reject(new Error('prepare failed'));
        }
        if (status === 'prepare' && firstPrepare && scenario === 'async-prepare') {
          firstPrepare = false;
          load = app.load();
          return load.then(() => prepare);
        }
        if (status === 'ready' && scenario === 'ready-throw') throw new Error('ready failed');
        if (status === 'ready' && scenario === 'ready-reject') return Promise.reject(new Error('ready failed'));
        if (status === 'ready' && scenario === 'ready-waits-import') return load;
        if (status === 'ready' && scenario === 'ready-apply') return app.hot.apply();
      });
      try {
        update = app.hot.check(autoApply);
        update.catch(() => {});
        if (scenario === 'manifest-error') {
          await assert.rejects(wait(update), /manifest failed/);
          assert.equal(app.hot.status(), 'fail');
          return;
        }
        if (scenario.startsWith('prepare-')) {
          ordinary = await take(/^page\.js$/);
          await assert.rejects(wait(update), /prepare failed/);
          assert.equal(app.hot.status(), 'fail');
          ordinary.deliver(); ordinary = undefined;
          await wait(load.catch(() => {}));
          assert.equal(app.hot.status(), 'fail', 'late downloads must not revive failed preparation');
          return;
        }
        if (scenario === 'async-prepare') {
          ordinary = await take(/^page\.js$/);
          ordinary.deliver(); ordinary = undefined;
          await wait(load);
          await new Promise((resolve) => setImmediate(resolve));
          assert.equal(app.hot.status(), 'prepare');
          assert.equal(pending.length, 0, 'update downloads must wait for the prepare handler');
          releasePrepare();
        }
        const main = await take(/^main\..*\.hot-update\.js$/);
        if (scenario === 'update-error') {
          main.fail();
          await assert.rejects(wait(update), /Loading hot update chunk/);
          assert.equal(app.hot.status(), 'fail');
          load = app.load();
          ordinary = await take(/^page\.js$/);
          ordinary.deliver(); ordinary = undefined;
          await wait(load);
          assert.equal(
            pending.length,
            0,
            'failed preparation must not download hot updates for later imports',
          );
          return;
        }
        if (scenario !== 'async-prepare') {
          load = app.load();
          load.catch(() => {});
          ordinary = await take(/^page\.js$/);
        }
        const pageUpdate = await take(/^page\..*\.hot-update\.js$/);
        if (scenario === 'dynamic-update-error') pageUpdate.fail();
        else pageUpdate.deliver();
        main.deliver();
        await new Promise((resolve) => setImmediate(resolve));
        if (ordinary) {
          if (scenario === 'ordinary-load-error') ordinary.fail();
          else ordinary.deliver();
          ordinary = undefined;
        }
        if (scenario === 'dynamic-update-error') {
          await assert.rejects(wait(load), /Loading hot update chunk/);
          await assert.rejects(wait(update), /Loading hot update chunk/);
          assert.equal(statuses.includes('ready'), false);
          assert.equal(app.hot.status(), 'fail');
        } else if (scenario === 'ready-throw' || scenario === 'ready-reject') {
          await assert.rejects(wait(update), /ready failed/);
          assert.equal(app.hot.status(), 'fail');
        } else {
          if (scenario === 'ordinary-load-error') await assert.rejects(wait(load), /Loading chunk/);
          else await wait(load);
          await wait(update);
          if (!autoApply && scenario !== 'ready-apply') {
            assert.equal(app.hot.status(), 'ready');
            assert.deepEqual(statuses, ['check', 'prepare', 'ready']);
            await wait(app.hot.apply());
          }
          assert.equal(app.hot.status(), 'idle');
          assert.deepEqual(statuses, ['check', 'prepare', 'ready', 'dispose', 'apply', 'idle']);
          assert.equal(app.value(), 2);
        }
      } finally {
        releasePrepare();
        ordinary?.fail();
        for (const item of pending.splice(0)) item.fail();
        load?.catch(() => {});
        update?.catch(() => {});
      }
    },
  })),
).concat(
  ['node', 'webworker'].flatMap((target) =>
    ['webpack', 'rspack'].flatMap((runtimeMode) =>
      [
        'sync-dynamic-update',
        'sync-dynamic-update-error',
        'sync-initial-update-error',
      ].map((scenario) => ({
        name: `${target}-${runtimeMode}-${scenario}`,
        description:
          'tracks synchronous dynamic hot-update loaders and propagates their errors',
        compiler(_context, compiler) {
          compiler.outputFileSystem = fs;
        },
        options(context) {
          return {
            context: context.getDist('input'),
            entry: './index.js',
            mode: 'development',
            devtool: false,
            cache: false,
            target,
            experiments: { runtimeMode },
            output: {
              path: context.getDist('output'),
              filename: '[name].js',
              chunkFilename: '[name].js',
              publicPath: '/',
              globalObject: 'globalThis',
            },
            optimization: { moduleIds: 'named', chunkIds: 'named' },
            plugins: [new rspack.HotModuleReplacementPlugin()],
          };
        },
        async build(context, compiler) {
          const input = context.getDist('input');
          const output = context.getDist('output');
          fs.mkdirSync(input, { recursive: true });
          fs.writeFileSync(
            context.getDist('package.json'),
            '{"type":"commonjs"}',
          );
          fs.writeFileSync(
            path.join(input, 'index.js'),
            `var moduleRequire = __webpack_require__;
            globalThis.syncPrepApp = {
              hot: module.hot,
              chunk: () => import(/* webpackChunkName: "page" */ './page'),
              load: () => (moduleRequire.e || __webpack_require__.e)('page'),
              value: () => require('./trigger')
            };
            require('./trigger');
            module.hot.accept(['./trigger', './page']);`,
          );
          const assets = {};
          const build = async (version) => {
            for (const name of ['trigger', 'page']) {
              fs.writeFileSync(
                path.join(input, `${name}.js`),
                `module.exports = ${version};`,
              );
            }
            const stats = await new Promise((resolve, reject) =>
              compiler.run(
                (error, stats) => (error ? reject(error) : resolve(stats)),
                {
                  modifiedFiles: new Set(
                    ['trigger.js', 'page.js'].map((name) =>
                      path.join(input, name),
                    ),
                  ),
                },
              ),
            );
            assert.equal(stats.hasErrors(), false, stats.toString());
            for (const asset of stats.compilation.getAssets()) {
              assets[asset.name] = asset.source.source().toString();
            }
          };
          await build(1);
          const pageSource = assets['page.js'];
          const sandbox =
            target === 'node'
              ? globalThis
              : vm.createContext({ console, setTimeout, clearTimeout });
          if (target === 'node') {
            createRequire(import.meta.url)(path.join(output, 'main.js'));
          } else {
            sandbox.importScripts = (url) => {
              const name = path.basename(url.split('?')[0]);
              const source = name === 'page.js' ? pageSource : assets[name];
              if (!source) throw new Error(`Loading update chunk ${name} failed`);
              vm.runInContext(source, sandbox, { filename: name });
            };
            sandbox.fetch = async (url) => {
              const source = assets[path.basename(url.split('?')[0])];
              return {
                status: source ? 200 : 404,
                ok: Boolean(source),
                json: async () => JSON.parse(source),
              };
            };
            vm.runInContext(assets['main.js'], sandbox);
          }
          try {
            const app = sandbox.syncPrepApp;
            await build(2);
            // Keep V1 ordinary chunk compatible with V1 runtime before apply.
            fs.writeFileSync(path.join(output, 'page.js'), pageSource);
            if (scenario.endsWith('-error')) {
              const prefix =
                scenario === 'sync-initial-update-error' ? /^main\./ : /^page\./;
              for (const name of Object.keys(assets)) {
                if (prefix.test(name) && /\.hot-update\.js$/.test(name)) {
                  delete assets[name];
                  fs.rmSync(path.join(output, name), { force: true });
                }
              }
            }
            if (scenario === 'sync-initial-update-error') {
              await assert.rejects(wait(app.hot.check(true)));
              assert.equal(app.hot.status(), 'fail');
              await wait(app.load());
              assert.equal((await wait(app.chunk())).default, 1);
              return;
            }
            await wait(app.hot.check(false));
            assert.equal(app.hot.status(), 'ready');
            if (scenario === 'sync-dynamic-update-error') {
              await assert.rejects(wait(app.load()));
              await new Promise((resolve) => setImmediate(resolve));
              assert.equal(app.hot.status(), 'fail');
            } else {
              await wait(app.load());
              await new Promise((resolve) => setImmediate(resolve));
              assert.equal(app.hot.status(), 'ready');
              await wait(app.hot.apply());
              assert.equal(app.hot.status(), 'idle');
              assert.equal(app.value(), 2);
              assert.equal((await wait(app.chunk())).default, 2);
            }
          } finally {
            if (target === 'node') delete sandbox.syncPrepApp;
          }
        },
      })),
    ),
  ),
);
