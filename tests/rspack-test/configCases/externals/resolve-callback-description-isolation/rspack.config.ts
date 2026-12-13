import { defineConfig } from '@rspack/cli';

export default defineConfig({
  externals: [
    ({ context, request, getResolve }) => {
      if (request !== 'external-first' && request !== 'external-second') {
        return false;
      }
      const resolveFunction = getResolve!();
      return new Promise<string>((resolve, reject) => {
        resolveFunction(
          context!,
          'shared-ext',
          (err, resource, resolveData) => {
            if (err) {
              reject(err);
              return;
            }
            const seenType = resolveData?.descriptionFileData?.type;
            if (resolveData?.descriptionFileData) {
              resolveData.descriptionFileData.type = 'mutated';
            }
            resolveFunction(context!, 'shared-ext').then(
              (promiseResource) => {
                resolve(
                  `var ${JSON.stringify({
                    resource,
                    promiseMatches: promiseResource === resource,
                    seenType,
                  })}`,
                );
              },
              (promiseErr) => reject(promiseErr),
            );
          },
        );
      });
    },
  ],
});
