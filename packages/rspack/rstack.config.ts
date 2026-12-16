import fs from 'node:fs';
import { createRequire } from 'node:module';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { type Edit, Lang, parse, type SgNode } from '@ast-grep/napi';
import type { Kinds, TypesMap } from '@ast-grep/napi/types/staticTypes';
import { define } from 'rstack';
import {
  type LibConfig,
  type RsbuildPlugin,
  type Rspack,
  rsbuild,
  rspack,
} from 'rstack/lib';
import { createNodeMinifyConfig } from '../../scripts/config/lib.ts';
import packageJson from './package.json' with { type: 'json' };
import prebundleConfig from './prebundle.config.js';

const require = createRequire(import.meta.url);

const merge = rsbuild.mergeRsbuildConfig;

const externalAlias: Rspack.Externals = ({ request }, callback) => {
  const { dependencies } = prebundleConfig;

  for (const item of dependencies) {
    if (typeof item === 'object' && item.dtsOnly) {
      continue;
    }

    const depName = typeof item === 'string' ? item : item.name;
    if (new RegExp(`^${depName}$`).test(request!)) {
      return callback(
        undefined,
        `node-commonjs ../compiled/${depName}/index.js`,
      );
    }
  }

  if (new RegExp(/^tinypool$/).test(request!)) {
    return callback(undefined, '../compiled/tinypool/dist/index.js');
  }

  return callback();
};

const commonLibConfig: LibConfig = {
  format: 'esm',
  syntax: ['es2023'],
  source: {
    define: {
      WEBPACK_VERSION: JSON.stringify(packageJson.webpackVersion),
      RSPACK_VERSION: JSON.stringify(packageJson.version),
      IS_BROWSER: JSON.stringify(false),
    },
  },
  output: {
    externals: [
      {
        '@rspack/binding': 'node-commonjs @rspack/binding',
      },
      '@rspack/binding/package.json',
      externalAlias,
    ],
    minify: {
      js: true,
      jsOptions: {
        minimizerOptions: {
          // preserve variable name and disable minify for easier debugging
          mangle: false,
          minify: false,
          compress: {
            // enable to compress import.meta.url shims in top level scope
            toplevel: true,
            // keep debugger so we can debug in the debug terminal without need to search in minified dist
            drop_debugger: false,
          },
        },
      },
    },
  },
};

const nodeLibConfig = merge(commonLibConfig, {
  output: {
    minify: createNodeMinifyConfig([
      // replaceBinding matches this helper in the emitted bundles.
      '__rspack_createRequire_require',
      // V8 infers the hook wrapper's name from the assignment to last.function.
      'last',
    ]),
  },
});

const mfRuntimePlugin: RsbuildPlugin = {
  name: 'mf-runtime',
  setup(api) {
    api.onAfterBuild(async () => {
      const { swc } = rspack.experiments;
      const runtime = await fs.promises.readFile(
        path.resolve(
          import.meta.dirname,
          'src/runtime/moduleFederationDefaultRuntime.js',
        ),
        'utf-8',
      );

      const { code: downgradedRuntime } = await swc.transform(runtime, {
        jsc: {
          target: 'es2015',
        },
      });

      const minimizedRuntime = await swc.minify(downgradedRuntime, {
        compress: false,
        mangle: false,
        ecma: 2015,
      });

      await fs.promises.writeFile(
        path.resolve(
          import.meta.dirname,
          'dist/moduleFederationDefaultRuntime.js',
        ),
        minimizedRuntime.code,
      );
    });
  },
};

const codmodPlugin: RsbuildPlugin = {
  name: 'codmod',
  setup(api) {
    /**
     * Replaces `@rspack/binding` to code that reads env `RSPACK_BINDING` as the custom binding.
     */
    function replaceBinding(root: SgNode<TypesMap, Kinds>): Edit[] {
      const binding = root.find(
        `__rspack_createRequire_require("@rspack/binding")`,
      );
      if (!binding) {
        throw new Error(
          'Cannot find any binding require statements to replace',
        );
      }

      return [
        binding.replace(
          `__rspack_createRequire_require(process.env.RSPACK_BINDING || "@rspack/binding")`,
        ),
      ];
    }

    api.onAfterBuild(() => {
      for (const filename of [
        'index.js',
        'parallelV1Worker.js',
        'parallelV2Worker.js',
      ]) {
        const distPath = require.resolve(
          path.resolve(import.meta.dirname, 'dist', filename),
        );
        const dist = fs.readFileSync(distPath, 'utf-8');
        const root = parse(Lang.JavaScript, dist).root();
        const edits = [...replaceBinding(root)];

        fs.writeFileSync(distPath, root.commitEdits(edits));
      }
    });
  },
};

/*
 * Remove `export { rspack as 'module.exports' }` to:
 * 1. avoid parse errors in TypeScript < 5.6.2.
 * 2. prevent namespace imports from degrading under `moduleResolution: 'NodeNext'`, which can break `Rspack.*` type access.
 */
const removeDtsExportPlugin: RsbuildPlugin = {
  name: 'remove-dts-export',
  setup(api) {
    api.onAfterBuild(async () => {
      const dtsPath = path.resolve(import.meta.dirname, 'dist/index.d.ts');
      if (fs.existsSync(dtsPath)) {
        const content = await fs.promises.readFile(dtsPath, 'utf-8');
        const newContent = content.replace(
          "export { rspack, rspack as 'module.exports' };",
          'export { rspack };',
        );
        await fs.promises.writeFile(dtsPath, newContent);
      }
    });
  },
};

define.lib({
  exports: {
    include: ['index'],
    custom: {
      './hot/*': './hot/*.js',
      './hot/*.js': './hot/*.js',
      './package.json': './package.json',
      './module': './module.d.ts',
    },
  },
  tools: {
    rspack: {
      module: {
        parser: {
          javascript: {
            // TODO: Remove this override after upgrading Rslib, which enables the createRequire parser by default.
            createRequire: true,
          },
        },
      },
    },
  },
  plugins: [mfRuntimePlugin, codmodPlugin, removeDtsExportPlugin],
  lib: [
    merge(nodeLibConfig, {
      dts: {
        build: true,
        tsgo: true,
        typescriptPath: fileURLToPath(
          import.meta.resolve('@typescript/native'),
        ),
        alias: {
          // alias to pre-bundled types as they are public API
          open: './compiled/open',
          'connect-next': './compiled/connect-next',
          '@rspack/lite-tapable': './compiled/@rspack/lite-tapable/dist',
          'http-proxy-middleware': './compiled/http-proxy-middleware',
          // Use the public type entry, which exports Source classes as both values and types.
          'webpack-sources': './compiled/webpack-sources/index',
        },
      },
      redirect: {
        dts: {
          extension: true,
        },
      },
      source: {
        entry: {
          index: './src/index.ts',
        },
        tsconfigPath: './tsconfig.build.json',
      },
      output: {
        externals: [externalAlias, './moduleFederationDefaultRuntime.js'],
      },
    }),
    merge(nodeLibConfig, {
      source: {
        entry: {
          cssExtractLoader: './src/builtin-plugin/css-extract/loader.ts',
        },
      },
    }),
    merge(commonLibConfig, {
      syntax: 'es2015',
      source: {
        entry: {
          cssExtractHmr: './src/runtime/cssExtractHmr.ts',
        },
      },
    }),
    merge(nodeLibConfig, {
      source: {
        entry: {
          parallelV1Worker: './src/loader-runner/parallel-v1/worker.ts',
        },
      },
    }),
    merge(nodeLibConfig, {
      source: {
        entry: {
          parallelV2Worker: './src/loader-runner/parallel-v2/worker.ts',
        },
      },
    }),
  ],
});

define.test({
  include: ['tests/**/*.test.ts'],
});
