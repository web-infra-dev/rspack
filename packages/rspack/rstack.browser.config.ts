import fs from 'node:fs/promises';
import path from 'node:path';
import vm from 'node:vm';
import { pluginNodePolyfill } from '@rsbuild/plugin-node-polyfill';
import { define } from 'rstack';
import { type RsbuildPlugin, rspack } from 'rstack/lib';
import packageJson from './package.json' with { type: 'json' };

const bindingDir = path.resolve('../../crates/node_binding');
const distDir = path.resolve('../rspack-browser/dist');

const MF_RUNTIME_CODE = await getModuleFederationRuntimeCode();

// This plugin removes `createRequire` usages from the code,
// since `createRequire` is not available in browser environment.
// The `createRequire` parser skips dynamic calls, so this transform is still required.
const removeCreateRequirePlugin: RsbuildPlugin = {
  name: 'remove-create-require',
  setup(api) {
    api.transform({ test: /\.(ts)$/ }, ({ code, resourcePath }) => {
      if (
        resourcePath.includes('node_modules') ||
        !code.includes('createRequire')
      ) {
        return code;
      }

      return (
        code
          // remove `import { createRequire } from 'node:module'`
          .replace(
            /import\s+\{\s*createRequire\s*\}\s+from\s+['"](node:)?module['"];?/g,
            '',
          )
          // remove `const require = createRequire(import.meta.url)`
          .replace(/const\s+require\s*=\s*createRequire\([^)]*\);?/g, '')
      );
    });
  },
};

define.lib({
  lib: [
    {
      format: 'esm',
      syntax: 'es2023',
      dts: {
        build: true,
      },
      output: {
        autoExternal: false,
      },
      source: {
        entry: {
          index: './src/browser/index.ts',
        },
      },
    },
    {
      format: 'iife',
      syntax: 'es2023',
      dts: false,
      source: {
        entry: {
          worker: {
            import: path.resolve(bindingDir, './wasi-worker-browser.mjs'),
            filename: 'wasi-worker-browser.mjs',
          },
        },
      },
    },
  ],
  output: {
    cleanDistPath: true,
    target: 'web',
    distPath: {
      root: distDir,
    },
    externals: [
      '@rspack/lite-tapable',
      {
        '@rspack/binding': 'module-import ./rspack.wasi-browser.js',
        // Watchpack reads performance.now() from perf_hooks.
        perf_hooks: 'var globalThis',
      },
    ],
    copy: {
      patterns: [
        path.resolve(bindingDir, 'napi-binding.d.ts'),
        path.resolve(bindingDir, 'binding.d.ts'),
        {
          from: path.resolve(bindingDir, 'rspack.browser.wasm'),
          to: 'rspack.wasm32-wasi.wasm',
          noErrorOnMissing: true,
        },
        // For CI
        {
          from: path.resolve(
            '../../artifacts/bindings-wasm32-wasip1-threads-browser/rspack.browser.wasm',
          ),
          to: 'rspack.wasm32-wasi.wasm',
          noErrorOnMissing: true,
        },
      ],
    },
  },
  plugins: [
    pluginNodePolyfill({
      overrides: {
        fs: path.resolve('./src/browser/fs'),
        buffer: path.resolve('./src/browser/buffer'),
      },
    }),
    replaceDtsPlugin(),
    copyRspackBrowserRuntimePlugin(),
    removeCreateRequirePlugin,
  ],
  source: {
    tsconfigPath: './tsconfig.browser.json',
    define: {
      WEBPACK_VERSION: JSON.stringify(packageJson.webpackVersion),
      RSPACK_VERSION: JSON.stringify(packageJson.version),
      IS_BROWSER: JSON.stringify(true),
      // emnapi probes this escape hatch for Node's native require.
      // Browser workers must not inject a node:module import into their IIFE.
      __non_webpack_require__: 'undefined',
      // In `@rspack/browser`, runtime code like loaders and hmr should be written into something like memfs ahead of time.
      // Requiring these files should resolve to `@rspack/browser/xx`
      'import.meta.dirname': JSON.stringify('@rspack/browser'),
      // Runtime code
      MF_RUNTIME_CODE: JSON.stringify(MF_RUNTIME_CODE),
    },
  },
  tools: {
    rspack: [
      {
        module: {
          parser: {
            javascript: {
              // TODO: Remove this override after upgrading Rslib, which enables the createRequire parser by default.
              createRequire: true,
            },
          },
        },
      },
      (config, { rspack }) => {
        config.plugins.push(
          new rspack.IgnorePlugin({
            resourceRegExp: /(moduleFederationDefaultRuntime|inspector)/,
          }),
          new rspack.NormalModuleReplacementPlugin(
            /src[/\\](?:worker[/\\]pool|loader-runner[/\\]parallel-v[12][/\\]service)\.ts/,
            path.resolve('./src/browser/service.ts'),
          ),
          new rspack.NormalModuleReplacementPlugin(
            /src[/\\]loader-runner[/\\]parallel\.ts/,
            path.resolve('./src/browser/parallel.ts'),
          ),
          new rspack.NormalModuleReplacementPlugin(
            /src[/\\]builtin-plugin[/\\]lazy-compilation[/\\]middleware\.ts/,
            path.resolve('./src/browser/middleware.ts'),
          ),
          new rspack.NormalModuleReplacementPlugin(
            /src[/\\]util[/\\]v8Serializer\.ts/,
            path.resolve('./src/browser/v8Serializer.ts'),
          ),
        );
      },
    ],
  },
});

/**
 * This plugin applies a workaround by modifying the napi-generated JavaScript glue code for WebAssembly (rspack.wasi-browser.js).
 * It enables proper initialization of @rspack/browser workers in CORS-restricted environments,
 * for example, where users deploy their applications on a CDN (see: https://github.com/web-infra-dev/rspack/discussions/11716)
 * by performing the following:
 * 1. Fetches the worker bundle once and starts classic workers from a local Blob URL.
 * 2. Allows the host to configure the WebAssembly URL and worker pool size.
 */
function copyRspackBrowserRuntimePlugin(): RsbuildPlugin {
  return {
    name: 'copy-rspack-browser-runtime-plugin',
    setup(api) {
      api.onAfterBuild(async () => {
        const runtimeCode = await fs.readFile(
          path.resolve(bindingDir, 'rspack.wasi-browser.js'),
        );
        const workerUrl = `new URL('./wasi-worker-browser.mjs', import.meta.url)`;
        const modifiedRuntimeCode = runtimeCode
          .toString()
          .replace(`type: 'module'`, `type: 'classic'`)
          .replace(workerUrl, '__getWorkerUrl()')
          .replace(
            'const __wasmUrl =',
            'const __wasmUrl = globalThis.RSPACK_WASM_URL ||',
          )
          .replace(
            'const __wasmResponse = await globalThis.fetch(__wasmUrl)',
            `async function __fetchWorker(url) {
  const response = await globalThis.fetch(url)
  if (!response.ok) {
    throw new Error('Failed to fetch WASI worker ' + url + ': ' + response.status + ' ' + response.statusText)
  }
  return new Blob([await response.arrayBuffer()], { type: 'text/javascript' })
}
const [__wasmResponse, __workerBlob] = await Promise.all([
  globalThis.fetch(__wasmUrl),
  __fetchWorker(${workerUrl}),
])
let __workerUrl
function __getWorkerUrl() {
  if (!__workerUrl) {
    __workerUrl = URL.createObjectURL(__workerBlob)
    // Share the URL across synchronous pool creation. Later workers can reuse the Blob.
    queueMicrotask(() => {
      URL.revokeObjectURL(__workerUrl)
      __workerUrl = undefined
    })
  }
  return __workerUrl
}`,
          )
          .replace(
            'const __workerPoolSize =',
            `const __poolSize = globalThis.RSPACK_WORKER_POOL_SIZE
const __workerPoolSize = Number.isSafeInteger(__poolSize) && __poolSize >= 2 ? __poolSize :`,
          );

        await fs.writeFile(
          path.resolve(distDir, './rspack.wasi-browser.js'),
          modifiedRuntimeCode,
        );
      });
    },
  };
}

/**
 * Since `@rspack/browser` doesn't depend on `@rspack/binding`, we should directly bundle the type declarations to it.
 * This plugin will replace the usages of `@rspack/binding` to the relative dts path in the generated .d.ts files.
 * The `binding.d.ts` and the `napi.binding.d.ts` will be copied to the output directory with RspackCopyPlugin.
 *
 * The reason that we don't use `paths` in `tsconfig.json` is that it can't rewrite the module idents in `declare module`,
 * so we decided to simply replace all instances of it.
 */
function replaceDtsPlugin(): RsbuildPlugin {
  return {
    name: 'replace-dts-plugin',
    setup(api) {
      api.onAfterBuild(async () => {
        const outFiles = await fs.readdir(distDir, { recursive: true });
        for (const file of outFiles) {
          // Filter *.d.ts
          if (!file.endsWith('.d.ts')) {
            continue;
          }
          const filePath = path.join(distDir, file);

          const dts = (await fs.readFile(filePath)).toString();
          let relativeBindingDts = path.relative(
            path.dirname(filePath),
            path.join(distDir, 'binding.js'),
          );

          // Ensure relative path starts with "./"
          if (!relativeBindingDts.startsWith('../')) {
            relativeBindingDts = `./${relativeBindingDts}`;
          }

          // There are three cases that @rspack/binding may be used
          // 1. import("@rspack/binding").XXX
          // 2. import { XX } from '@rspack/binding'
          // 3. declare module '@rspack/binding' { XX }
          const replacedDts = dts
            .replaceAll(
              'import("@rspack/binding")',
              `import("${relativeBindingDts}")`,
            )
            .replaceAll(
              `from '@rspack/binding'`,
              `from '${relativeBindingDts}'`,
            )
            .replaceAll(
              `declare module '@rspack/binding'`,
              `declare module '${relativeBindingDts}'`,
            );
          await fs.writeFile(filePath, replacedDts);
        }
      });
    },
  };
}

async function getModuleFederationRuntimeCode() {
  const { swc } = rspack.experiments;
  const runtime = await fs.readFile(
    path.resolve(
      import.meta.dirname,
      'src/runtime/moduleFederationDefaultRuntime.js',
    ),
    'utf-8',
  );

  const { code: downgradedRuntime } = await swc.transform(runtime, {
    jsc: {
      target: 'es2015',
      parser: {
        syntax: 'ecmascript',
      },
    },
    module: {
      type: 'commonjs',
    },
  });

  const minimizedRuntime = await swc.minify(downgradedRuntime, {
    compress: false,
    mangle: false,
    ecma: 2015,
  });

  const exports = {};
  const module = { exports };
  const sandbox = {
    module,
    exports,
    console,
  };

  vm.createContext(sandbox);
  vm.runInContext(minimizedRuntime.code, sandbox);

  // @ts-expect-error
  const runtimeExport = module.exports.default || module.exports;

  const originalToString = runtimeExport.toString;
  runtimeExport.toString = function () {
    return originalToString
      .call(this)
      .replace(/^function\s+[\w$]+/, 'function');
  };

  const functionContent = rspack.Template.getFunctionContent(runtimeExport);
  return functionContent;
}
