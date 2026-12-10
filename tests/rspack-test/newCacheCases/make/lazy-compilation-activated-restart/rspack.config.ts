import assert from 'node:assert/strict';
import { IncomingMessage, ServerResponse } from 'node:http';
import { Socket } from 'node:net';
import { defineConfig, definePlugin } from '@rspack/cli';

const proxyPrefix = 'lazy-compilation-proxy|';

export default defineConfig({
  mode: 'development',
  lazyCompilation: { entries: false },
  plugins: [
    definePlugin({
      apply(compiler) {
        // Each compiler must receive its own activation, even with a warm cache.
        let pageId: string | undefined;
        const trigger = compiler.rspack.lazyCompilationMiddleware(compiler);
        compiler.hooks.afterEmit.tapPromise(
          'ActivateLazyImport',
          async (compilation) => {
            const ids = [...compilation.modules].map((module) =>
              module.identifier(),
            );
            if (pageId !== undefined) {
              expect(
                ids,
                'activated page.js is missing from the module graph',
              ).toContain(pageId);
              return;
            }

            const proxy = ids.find((id) => id.startsWith(proxyPrefix));
            assert.ok(proxy);
            pageId = proxy.slice(proxyPrefix.length);
            expect(ids).not.toContain(pageId);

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
          },
        );
      },
    }),
  ],
});
