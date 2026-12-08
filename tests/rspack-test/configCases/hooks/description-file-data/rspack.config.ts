import path from 'node:path';
import { types } from 'node:util';
import { defineConfig, definePlugin } from '@rspack/cli';
import { NormalModule } from '@rspack/core';

export default defineConfig({
  plugins: [
    definePlugin((compiler) => {
      compiler.hooks.compilation.tap(
        'test',
        (compilation, { normalModuleFactory }) => {
          let entry: NormalModule['resourceResolveData'];
          normalModuleFactory.hooks.createModule.tap(
            'test',
            ({ resourceResolveData }) => {
              if (
                resourceResolveData.path ===
                path.join(import.meta.dirname, 'index.js')
              ) {
                entry = resourceResolveData;
              }
            },
          );
          normalModuleFactory.hooks.resolveForScheme
            .for('data')
            .tap('test', (resource) => {
              expect(Object.hasOwn(resource, 'descriptionFileData')).toBe(
                false,
              );
              Object.defineProperty(resource, 'descriptionFileData', {
                get() {
                  throw new Error(
                    'resolveForScheme read unused metadata on return',
                  );
                },
              });
            });
          compilation.hooks.finishModules.tap('test', (modules) => {
            const data = entry?.descriptionFileData;
            expect(types.isProxy(data)).toBe(true);
            expect(data['\ud800']).toBeUndefined();
            expect(data['\ufffd']).toBe('replacement');
            expect(data.inherited).toBe(42);
            expect(Object.hasOwn(data, '__proto__')).toBe(false);
            expect(data.name).toBe('hook-description-data');
            expect(data.nullable).toBeNull();
            expect(data.absent).toBeUndefined();
            const custom = data.custom;
            custom.items.push(2);
            expect({ ...data }).toEqual({
              name: 'hook-description-data',
              custom: { items: [1, null, 2] },
              nullable: null,
              '\ufffd': 'replacement',
            });
            expect(data.custom).toBe(custom);
            const entryModule = [...modules].find(
              (module): module is NormalModule =>
                module instanceof NormalModule &&
                module.resource === entry?.resource,
            );
            const snapshot =
              entryModule?.resourceResolveData?.descriptionFileData;
            expect(types.isProxy(snapshot)).toBe(true);
            expect(snapshot.custom.items).toEqual([1, null]);
          });
        },
      );
    }),
  ],
});
