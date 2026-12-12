import { defineConfig } from '@rspack/cli';
import path from 'node:path';

export default defineConfig({
  externals: [
    async ({ context, getResolve }) => {
      const resolve = getResolve!();
      const request = './index.js?foo=1#bar=1';
      expect(
        await new Promise((promiseResolve, promiseReject) => {
          resolve(context!, request, (err, result, resolveRequest) => {
            if (err) {
              promiseReject(err);
              return;
            }
            if (resolveRequest) {
              resolveRequest.query = '?changed';
            }
            promiseResolve(result);
          });
        }),
      ).toBe(path.join(import.meta.dirname, './index.js') + '?foo=1#bar=1');

      expect(await resolve(context!, request)).toBe(
        path.join(import.meta.dirname, './index.js') + '?foo=1#bar=1',
      );

      const resolveIgnored = getResolve!({ alias: { ignored: false } });
      expect(await resolveIgnored(context!, 'ignored')).toBeUndefined();
      expect(
        await new Promise((promiseResolve, promiseReject) => {
          resolveIgnored(context!, 'ignored', (err, result) => {
            if (err) {
              promiseReject(err);
              return;
            }
            promiseResolve(result);
          });
        }),
      ).toBe(false);
      return false;
    },
  ],
});
