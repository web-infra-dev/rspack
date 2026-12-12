import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { promisify } from 'node:util';
import { type Compiler, rspack } from '@rspack/core';
import { describe, expect, it } from 'rstack/test';

type ResolverInstance = ReturnType<Compiler['resolverFactory']['get']>;
type ResolvedRequest = Parameters<
  Parameters<ResolverInstance['resolve']>[4]
>[2];

function resolveAsync(
  resolver: ResolverInstance,
  context: string,
  request: string,
) {
  return new Promise<{
    error: Error | null;
    result: string | false | undefined;
    req: ResolvedRequest;
  }>((resolve) => {
    resolver.resolve({}, context, request, {}, (error, result, req) => {
      resolve({ error, result, req });
    });
  });
}

describe('Resolver.resolve lazy descriptionFileData', () => {
  it('supports lazy field reads, isolated snapshots, and reads after compiler close', async () => {
    const tempDir = fs.realpathSync(
      fs.mkdtempSync(path.join(os.tmpdir(), 'rspack-resolver-lazy-desc-')),
    );
    const compiler = rspack({});
    try {
      const target = path.join(tempDir, 'index.js');
      const packageJson = path.join(tempDir, 'package.json');
      fs.writeFileSync(target, 'export default 1;\n');
      fs.writeFileSync(
        packageJson,
        JSON.stringify({
          name: 'lazy-pkg',
          type: 'module',
          sideEffects: false,
          exports: { '.': './index.js' },
        }),
      );

      const resolver = compiler.resolverFactory.get('normal');
      const first = await resolveAsync(resolver, tempDir, './index.js');
      expect(first.error).toBeNull();
      expect(first.result).toBe(target);
      expect(first.req?.descriptionFilePath).toBe(tempDir);
      expect(first.req?.descriptionFileData?.name).toBe('lazy-pkg');

      // Mutating one snapshot must not leak into subsequent resolves.
      if (first.req?.descriptionFileData) {
        first.req.descriptionFileData.name = 'mutated';
        delete first.req.descriptionFileData.sideEffects;
      }

      const second = await resolveAsync(resolver, tempDir, './index.js');
      expect(second.error).toBeNull();
      expect(second.req?.descriptionFileData?.name).toBe('lazy-pkg');
      expect(second.req?.descriptionFileData?.sideEffects).toBe(false);
      expect(Object.keys(second.req?.descriptionFileData ?? {})).toContain(
        'type',
      );
      expect({ ...second.req?.descriptionFileData }).toMatchObject({
        name: 'lazy-pkg',
        type: 'module',
        sideEffects: false,
      });

      const retained = await resolveAsync(resolver, tempDir, './index.js');
      await promisify(compiler.close.bind(compiler))();

      // Reading an unread field after compiler.close still works, and resolver
      // instances also continue resolving without a live Compiler.
      expect(retained.req?.descriptionFileData?.type).toBe('module');
      const afterClose = await resolveAsync(resolver, tempDir, './index.js');
      expect(afterClose.error).toBeNull();
      expect(afterClose.req?.descriptionFileData?.name).toBe('lazy-pkg');
    } finally {
      await promisify(compiler.close.bind(compiler))().catch(() => {});
      fs.rmSync(tempDir, { recursive: true, force: true });
    }
  });
});
