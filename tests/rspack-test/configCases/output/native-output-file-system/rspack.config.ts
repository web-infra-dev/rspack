import fs from 'node:fs';
import path from 'node:path';
import { definePlugin } from '@rspack/cli';
import type { Compiler, RspackOptions } from '@rspack/core';

const entry = '../../../fixtures/a.js';

type OutputCase = {
  name: string;
  clean?: NonNullable<RspackOptions['output']>['clean'];
  prepare(outputPath: string, compiler: Compiler): void;
  verify?(outputPath: string): void;
};

const cases: OutputCase[] = [
  {
    name: 'missing/nested',
    prepare(outputPath) {
      expect(fs.existsSync(outputPath)).toBe(false);
    },
  },
  {
    name: 'file-at-output-path',
    prepare(outputPath) {
      fs.mkdirSync(path.dirname(outputPath), { recursive: true });
      fs.writeFileSync(outputPath, 'stale');
    },
  },
  {
    name: 'missing-with-keep',
    clean: { keep: 'cache' },
    prepare(outputPath) {
      expect(fs.existsSync(outputPath)).toBe(false);
    },
  },
  {
    name: 'disappearing-directory',
    clean: {
      keep(asset) {
        if (path.basename(asset) === 'gone') {
          fs.rmdirSync(asset);
        }
        return false;
      },
    },
    prepare(outputPath) {
      fs.mkdirSync(path.join(outputPath, 'gone'), { recursive: true });
    },
    verify(outputPath) {
      expect(fs.readdirSync(outputPath)).toEqual(['bundle.js']);
    },
  },
  {
    name: 'linked-output-root',
    clean: { keep: 'keep.txt' },
    prepare(outputPath) {
      const target = outputPath + '-target';
      fs.mkdirSync(target, { recursive: true });
      fs.writeFileSync(path.join(target, 'keep.txt'), 'preserved');
      fs.writeFileSync(path.join(target, 'stale.txt'), 'stale');
      fs.symlinkSync(
        target,
        outputPath,
        process.platform === 'win32' ? 'junction' : 'dir',
      );
    },
    verify(outputPath) {
      const target = outputPath + '-target';
      expect(fs.lstatSync(outputPath).isSymbolicLink()).toBe(true);
      expect(fs.readdirSync(target).sort()).toEqual(['bundle.js', 'keep.txt']);
      expect(fs.readFileSync(path.join(target, 'keep.txt'), 'utf8')).toBe(
        'preserved',
      );
    },
  },
  {
    name: 'links-with-keep',
    clean: { keep: 'keep' },
    prepare(outputPath) {
      const target = outputPath + '-target';
      fs.mkdirSync(target, { recursive: true });
      fs.writeFileSync(path.join(target, 'marker'), 'keep');
      fs.mkdirSync(outputPath, { recursive: true });
      fs.symlinkSync(
        target,
        path.join(outputPath, 'directory-link'),
        process.platform === 'win32' ? 'junction' : 'dir',
      );
      if (process.platform !== 'win32') {
        fs.symlinkSync(
          path.join(target, 'missing'),
          path.join(outputPath, 'dangling-link'),
        );
      }
    },
    verify(outputPath) {
      expect(fs.readdirSync(outputPath)).toEqual(['bundle.js']);
      expect(
        fs.readFileSync(path.join(outputPath + '-target', 'marker'), 'utf8'),
      ).toBe('keep');
    },
  },
  {
    name: 'write-only-output',
    clean: { keep: 'cache' },
    prepare(outputPath, compiler) {
      fs.mkdirSync(outputPath, { recursive: true });
      fs.writeFileSync(path.join(outputPath, 'stale'), 'unreadable metadata');
      const writeOnly = Object.create(fs);
      const denyMetadata = (
        _name: string,
        callback: (error: Error) => void,
      ) => {
        callback(
          Object.assign(new Error('Permission denied'), { code: 'EACCES' }),
        );
      };
      writeOnly.stat = denyMetadata;
      writeOnly.lstat = denyMetadata;
      compiler.outputFileSystem = writeOnly;
    },
    verify(outputPath) {
      expect(fs.readdirSync(outputPath).sort()).toEqual(['bundle.js', 'stale']);
    },
  },
  {
    name: 'pre-epoch-mtime',
    clean: false,
    prepare(outputPath) {
      fs.mkdirSync(outputPath, { recursive: true });
      const outputFile = path.join(outputPath, 'bundle.js');
      fs.writeFileSync(outputFile, 'stale');
      const timestamp = new Date('1969-12-31T23:59:59Z');
      fs.utimesSync(outputFile, timestamp, timestamp);
    },
    verify(outputPath) {
      expect(
        fs.readFileSync(path.join(outputPath, 'bundle.js'), 'utf8'),
      ).not.toBe('stale');
    },
  },
];

export default (
  _env: unknown,
  { testPath }: { testPath: string },
): RspackOptions[] => [
  ...cases.map(({ name, clean = true, prepare, verify }) => {
    const outputPath = path.join(testPath, name);
    return {
      name,
      entry,
      output: {
        path: outputPath,
        filename: 'bundle.js',
        clean,
        compareBeforeEmit: true,
      },
      plugins: [
        definePlugin((compiler) => {
          expect(compiler.outputFileSystem).toBe(fs);
          // Restore the initial filesystem state on cache replays.
          fs.rmSync(outputPath, { recursive: true, force: true });
          prepare(outputPath, compiler);
          compiler.hooks.done.tap('VerifyOutput', () => {
            expect(
              fs.statSync(path.join(outputPath, 'bundle.js')).isFile(),
            ).toBe(true);
            verify?.(outputPath);
          });
        }),
      ],
    };
  }),
  {
    name: 'no-output',
    entry,
    output: {
      path: path.join(testPath, 'no-output'),
      filename: 'bundle.js',
      clean: { keep: 'cache' },
    },
    plugins: [
      definePlugin((compiler) => {
        compiler.outputFileSystem = null;
        const events: string[] = [];
        compiler.hooks.emit.tap('NoOutput', () => {
          events.push('emit');
        });
        compiler.hooks.assetEmitted.tap('NoOutput', (filename, info) => {
          events.push(filename);
          expect(info.targetPath).toBe(
            path.join(testPath, 'no-output/bundle.js'),
          );
          expect(info.content).toEqual(info.source.buffer());
        });
        compiler.hooks.afterEmit.tap('NoOutput', () => {
          events.push('afterEmit');
        });
        compiler.hooks.done.tap('NoOutput', (stats) => {
          expect(events).toEqual(['emit', 'bundle.js', 'afterEmit']);
          expect(
            stats.toJson({ all: false, assets: true }).assets,
          ).toContainEqual(
            expect.objectContaining({ name: 'bundle.js', emitted: true }),
          );
          expect(fs.existsSync(compiler.outputPath)).toBe(false);
        });
      }),
    ],
  },
  {
    name: 'initialize',
    mode: 'none',
    entry,
    output: { path: path.join(testPath, 'initialize'), filename: 'bundle.js' },
    plugins: [
      definePlugin((compiler) => {
        expect(compiler.outputFileSystem).toBe(fs);
        compiler.outputFileSystem = null;
        compiler.hooks.beforeRun.tap('CheckInitialization', () => {
          expect(compiler.outputFileSystem).toBeNull();
          compiler.outputFileSystem = undefined;
          expect(compiler.outputFileSystem).toBe(fs);
        });
      }),
    ],
  },
];
