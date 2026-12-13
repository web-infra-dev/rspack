import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { promisify } from 'node:util';
import { rspack, type Compiler } from '@rspack/core';
import { afterAll, beforeAll, describe, expect, it } from 'rstack/test';
import { fileURLToPath, isFileURL, toPath } from '../src/util/fileURLToPath';

describe('Resolver enhanced-resolve API alignment', () => {
  let compiler: Compiler;
  let factory: Compiler['resolverFactory'];
  let tempDir: string;
  let existingFile: string;
  let ignoredFile: string;
  let packageJson: string;
  let missingTarget: string;

  beforeAll(() => {
    compiler = rspack({});
    factory = compiler.resolverFactory;

    tempDir = fs.realpathSync(
      fs.mkdtempSync(path.join(os.tmpdir(), 'rspack-resolver-align-')),
    );
    existingFile = path.join(tempDir, 'existing.js');
    ignoredFile = path.join(tempDir, 'ignored.js');
    packageJson = path.join(tempDir, 'package.json');
    missingTarget = path.join(tempDir, 'missing-target');

    fs.writeFileSync(existingFile, 'export default 1;\n');
    fs.writeFileSync(ignoredFile, 'export default 2;\n');
    fs.writeFileSync(
      packageJson,
      JSON.stringify({
        name: 'resolver-align-test',
        browser: {
          './ignored.js': false,
        },
      }),
    );
  });

  afterAll(async () => {
    await promisify(compiler.close.bind(compiler))();
    fs.rmSync(tempDir, { recursive: true, force: true });
  });

  it('supports all 4 resolve() overloads from enhanced-resolve', async () => {
    const resolver = factory.get('normal', { aliasFields: ['browser'] });

    const threeArg = await new Promise<{
      err: Error | null;
      res: string | false | undefined;
    }>((done) => {
      resolver.resolve(tempDir, './existing.js', (err, res) => {
        done({ err, res });
      });
    });
    expect(threeArg.err).toBeNull();
    expect(threeArg.res).toBe(existingFile);

    const fourArgDeps = new Set<string>();
    const fourArgWithResolveContext = await new Promise<{
      err: Error | null;
      res: string | false | undefined;
    }>((done) => {
      resolver.resolve(
        tempDir,
        './existing.js',
        { fileDependencies: fourArgDeps },
        (err, res) => {
          done({ err, res });
        },
      );
    });
    expect(fourArgWithResolveContext.err).toBeNull();
    expect(fourArgWithResolveContext.res).toBe(existingFile);
    expect(fourArgDeps.has(existingFile)).toBe(true);

    const fourArgWithContext = await new Promise<{
      err: Error | null;
      res: string | false | undefined;
    }>((done) => {
      resolver.resolve({}, tempDir, './existing.js', (err, res) => {
        done({ err, res });
      });
    });
    expect(fourArgWithContext.err).toBeNull();
    expect(fourArgWithContext.res).toBe(existingFile);

    const fiveArgDeps = new Set<string>();
    const fiveArg = await new Promise<{
      err: Error | null;
      res: string | false | undefined;
    }>((done) => {
      resolver.resolve(
        {},
        tempDir,
        './existing.js',
        { fileDependencies: fiveArgDeps },
        (err, res) => {
          done({ err, res });
        },
      );
    });
    expect(fiveArg.err).toBeNull();
    expect(fiveArg.res).toBe(existingFile);
    expect(fiveArgDeps.has(existingFile)).toBe(true);

    // 5-arg with null/undefined context or resolveContext falls back safely
    const nullResolveCtx = await new Promise<{
      err: Error | null;
      res: string | false | undefined;
    }>((done) => {
      (resolver.resolve as any)(
        null,
        tempDir,
        './existing.js',
        undefined,
        (err: Error | null, res?: string | false) => {
          done({ err, res });
        },
      );
    });
    expect(nullResolveCtx.err).toBeNull();
    expect(nullResolveCtx.res).toBe(existingFile);
  });

  it('supports file: URL instances and file: URL strings in resolve()', async () => {
    const resolver = factory.get('normal');
    const dirUrl = pathToFileURL(tempDir);
    const fileUrl = pathToFileURL(existingFile);

    const fromUrlParent = await new Promise<{
      err: Error | null;
      res: string | false | undefined;
    }>((done) => {
      resolver.resolve(dirUrl, './existing.js', (err, res) => {
        done({ err, res });
      });
    });
    expect(fromUrlParent.err).toBeNull();
    expect(fromUrlParent.res).toBe(existingFile);

    const urlDeps = new Set<string>();
    const fromUrlParentWithResolveCtx = await new Promise<{
      err: Error | null;
      res: string | false | undefined;
    }>((done) => {
      resolver.resolve(
        dirUrl,
        fileUrl,
        { fileDependencies: urlDeps },
        (err, res) => {
          done({ err, res });
        },
      );
    });
    expect(fromUrlParentWithResolveCtx.err).toBeNull();
    expect(fromUrlParentWithResolveCtx.res).toBe(existingFile);
    expect(urlDeps.has(existingFile)).toBe(true);

    const fromUrlStrings = await new Promise<{
      err: Error | null;
      res: string | false | undefined;
    }>((done) => {
      resolver.resolve({}, dirUrl.href, fileUrl.href, (err, res) => {
        done({ err, res });
      });
    });
    expect(fromUrlStrings.err).toBeNull();
    expect(fromUrlStrings.res).toBe(existingFile);

    const nonFileUrlErr = await new Promise<Error | null>((done) => {
      resolver.resolve(
        new URL('https://example.com/dir'),
        './existing.js',
        (err) => {
          done(err);
        },
      );
    });
    expect(nonFileUrlErr).toBeInstanceOf(TypeError);
    expect(nonFileUrlErr?.message).toContain('scheme file');

    const encodedSepErr = await new Promise<Error | null>((done) => {
      resolver.resolve(tempDir, new URL('file:///tmp/bad%2fpath.js'), (err) => {
        done(err);
      });
    });
    expect(encodedSepErr).toBeInstanceOf(TypeError);
  });

  it('validates resolve() arguments like enhanced-resolve', async () => {
    const resolver = factory.get('normal');

    expect(() => {
      (resolver.resolve as any)(tempDir, './existing.js');
    }).toThrow(new TypeError('callback argument is not a function'));

    const invalidPathErr = await new Promise<Error | null>((done) => {
      (resolver.resolve as any)(
        {},
        123,
        './existing.js',
        (err: Error | null) => {
          done(err);
        },
      );
    });
    expect(invalidPathErr).toBeInstanceOf(Error);
    expect(invalidPathErr?.message).toBe('path argument is not a string');

    const invalidRequestErr = await new Promise<Error | null>((done) => {
      (resolver.resolve as any)({}, tempDir, 456, (err: Error | null) => {
        done(err);
      });
    });
    expect(invalidRequestErr).toBeInstanceOf(Error);
    expect(invalidRequestErr?.message).toBe('request argument is not a string');
  });

  it('supports resolveContext.yield in resolve()', async () => {
    const resolver = factory.get('normal');
    const yielded: Array<{
      path: string;
      descriptionFilePath?: string;
      descriptionName?: unknown;
    }> = [];

    const okOutcome = await new Promise<{
      err: Error | null;
      argCount: number;
      res: string | false | undefined;
    }>((done) => {
      resolver.resolve(
        tempDir,
        './existing.js',
        {
          yield: (req) => {
            yielded.push({
              path: req.path,
              descriptionFilePath: req.descriptionFilePath,
              descriptionName: req.descriptionFileData?.name,
            });
          },
        },
        function (err, res) {
          done({ err, argCount: arguments.length, res });
        },
      );
    });
    expect(okOutcome.err).toBeNull();
    expect(okOutcome.argCount).toBe(1);
    expect(okOutcome.res).toBeUndefined();
    expect(yielded).toEqual([
      {
        path: existingFile,
        descriptionFilePath: tempDir,
        descriptionName: 'resolver-align-test',
      },
    ]);

    const yieldedOnErr: unknown[] = [];
    const errOutcome = await new Promise<Error | null>((done) => {
      resolver.resolve(
        tempDir,
        './missing-target',
        {
          yield: (req) => yieldedOnErr.push(req),
        },
        (err) => done(err),
      );
    });
    expect(errOutcome).toBeInstanceOf(Error);
    expect(yieldedOnErr).toEqual([]);
  });

  it('supports resolveSync() overloads and URL arguments', () => {
    const resolver = factory.get('normal', { aliasFields: ['browser'] });
    const dirUrl = pathToFileURL(tempDir);
    const fileUrl = pathToFileURL(existingFile);

    expect(resolver.resolveSync(tempDir, './existing.js')).toBe(existingFile);
    expect(resolver.resolveSync({}, tempDir, './existing.js')).toBe(
      existingFile,
    );
    expect(resolver.resolveSync(dirUrl, './existing.js')).toBe(existingFile);
    expect(resolver.resolveSync(dirUrl, fileUrl, {})).toBe(existingFile);
    expect(resolver.resolveSync(tempDir, './ignored.js')).toBe(false);
    expect(() => resolver.resolveSync(tempDir, './missing-target')).toThrow();
  });

  it('supports resolvePromise() overloads, resolveContext, and URL arguments', async () => {
    const resolver = factory.get('normal', { aliasFields: ['browser'] });
    const dirUrl = pathToFileURL(tempDir);
    const fileUrl = pathToFileURL(existingFile);

    await expect(
      resolver.resolvePromise(tempDir, './existing.js'),
    ).resolves.toBe(existingFile);
    await expect(
      resolver.resolvePromise({}, tempDir, './existing.js'),
    ).resolves.toBe(existingFile);

    const fileDeps = new Set<string>();
    await expect(
      resolver.resolvePromise(dirUrl, fileUrl, { fileDependencies: fileDeps }),
    ).resolves.toBe(existingFile);
    expect(fileDeps.has(existingFile)).toBe(true);

    const missingDeps = new Set<string>();
    await expect(
      resolver.resolvePromise({}, tempDir, './missing-target', {
        missingDependencies: missingDeps,
      }),
    ).rejects.toBeInstanceOf(Error);
    expect(missingDeps.has(missingTarget)).toBe(true);

    await expect(
      resolver.resolvePromise(tempDir, './ignored.js'),
    ).resolves.toBe(false);
  });

  it('handles POSIX and Windows fileURLToPath edge cases', () => {
    expect(isFileURL('file:///a/b.js')).toBe(true);
    expect(isFileURL('FILE:///a/b.js')).toBe(true);
    expect(isFileURL('/tmp/profile:1.js')).toBe(false);

    expect(fileURLToPath('file:///foo/bar%20baz.js', { windows: false })).toBe(
      '/foo/bar baz.js',
    );
    expect(
      fileURLToPath('file:///C:/dir/my%20file.js', { windows: true }),
    ).toBe('C:\\dir\\my file.js');
    expect(fileURLToPath('file://server/share/a.js', { windows: true })).toBe(
      '\\\\server\\share\\a.js',
    );

    expect(() =>
      fileURLToPath('file://other-host/a.js', { windows: false }),
    ).toThrow(TypeError);
    expect(() => fileURLToPath('file:///a%2fb.js', { windows: false })).toThrow(
      TypeError,
    );
    expect(() =>
      fileURLToPath('file:///C:/a%5cb.js', { windows: true }),
    ).toThrow(TypeError);
    expect(() =>
      fileURLToPath('file:///relative/path.js', { windows: true }),
    ).toThrow(TypeError);
    expect(() =>
      fileURLToPath('https://example.com/a.js', { windows: false }),
    ).toThrow(TypeError);
    expect(toPath('/plain/path.js')).toBe('/plain/path.js');
  });
});
