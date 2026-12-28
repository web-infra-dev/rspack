import fs from 'node:fs';
import path from 'node:path';
import type { Compiler } from '@rspack/core';
import { defineConfig } from '@rspack/cli';
import { container } from '@rspack/core';

const { ModuleFederationPlugin } = container;

// A resolved runtime plugin can have a real path while the context is a symlink.
const context = path.resolve(
  import.meta.dirname,
  '../../../js/mf-linked-context',
);
fs.mkdirSync(path.dirname(context), { recursive: true });
try {
  fs.symlinkSync(import.meta.dirname, context, 'junction');
} catch (error) {
  if ((error as NodeJS.ErrnoException).code !== 'EEXIST') throw error;
}

class AssertEncodedMFRuntimeDataUriPlugin {
  apply(compiler: Compiler) {
    let sawRuntime = false;
    compiler.hooks.compilation.tap(
      'AssertEncodedMFRuntimeDataUriPlugin',
      (_, { normalModuleFactory }) => {
        normalModuleFactory.hooks.beforeResolve.tap(
          'AssertEncodedMFRuntimeDataUriPlugin',
          (resolveData) => {
            const request = resolveData?.request;
            const prefix =
              '@module-federation/runtime/rspack.js!=!data:text/javascript,';

            if (!request || !request.startsWith(prefix)) {
              return;
            }

            const dataUriContent = request.slice(prefix.length);
            sawRuntime = true;
            expect(decodeURIComponent(dataUriContent)).toContain(
              'from "./runtime-plugin.js"',
            );

            expect(dataUriContent).toMatch(/%[0-9A-Fa-f]{2}/);
            expect(dataUriContent).not.toContain(
              'import __module_federation_bundler_runtime__ from',
            );
          },
        );
      },
    );
    compiler.hooks.done.tap('AssertEncodedMFRuntimeDataUriPlugin', () => {
      expect(sawRuntime).toBe(true);
    });
  }
}

export default defineConfig({
  context,
  externals: {
    './container.js': 'commonjs ./container.js',
  },
  plugins: [
    new ModuleFederationPlugin({
      name: 'container',
      filename: 'container.js',
      library: { type: 'commonjs-module' },
      exposes: ['./module'],
      runtimePlugins: [
        fs.realpathSync(path.join(context, 'runtime-plugin.js')),
      ],
    }),
    new AssertEncodedMFRuntimeDataUriPlugin(),
  ],
});
