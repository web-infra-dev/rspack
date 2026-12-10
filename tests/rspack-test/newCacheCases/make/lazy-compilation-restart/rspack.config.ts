import assert from 'node:assert/strict';
import { IncomingMessage, ServerResponse } from 'node:http';
import { Socket } from 'node:net';
import { defineConfig, definePlugin } from '@rspack/cli';

const proxyPrefix = 'lazy-compilation-proxy|';
let compilerCount = 0;

export default defineConfig({
  mode: 'development',
  lazyCompilation: { entries: false },
  plugins: [
    definePlugin({
      apply(compiler) {
        const isRestart = compilerCount++ > 0;
        let activated = false;
        const trigger = compiler.rspack.lazyCompilationMiddleware(compiler);

        compiler.hooks.afterEmit.tapPromise(
          'ActivateLazyImport',
          async (compilation) => {
            const ids = [...compilation.modules].map((module) =>
              module.identifier(),
            );
            const proxy = ids.find((id) => id.startsWith(proxyPrefix));
            assert.ok(proxy);
            const pageId = proxy.slice(proxyPrefix.length);

            if (!isRestart && !activated) {
              expect(ids).not.toContain(pageId);
              activated = true;
              const req = Object.assign(new IncomingMessage(new Socket()), {
                method: 'POST',
                url: '/_rspack/lazy/trigger',
                body: proxy,
              });
              await trigger(req, new ServerResponse(req), () => {});
              compilation.hooks.needAdditionalPass.tap(
                'ActivateLazyImport',
                () => true,
              );
              return;
            }

            expect(ids).toContain(pageId);
          },
        );
      },
    }),
  ],
});
