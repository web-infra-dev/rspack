import { once } from 'node:events';
import path from 'node:path';
import { buffer } from 'node:stream/consumers';
import { promisify } from 'node:util';
import binding from '@rspack/binding';
import { MemoryOutputFileSystem, rspack, sources } from '@rspack/core';
import {
  closeCompiler,
  runCompiler,
} from '@rspack/test-tools/helper/lifecycle';

/** @type {import('@rspack/test-tools').TCompilerCaseConfig[]} */
export default [
  {
    name: 'native-emit',
    description:
      'should publish lazy files before assetEmitted and serve byte ranges',
    options(context) {
      return {
        mode: 'development',
        devtool: 'cheap-module-source-map',
        output: {
          path: context.getDist(),
          filename: 'js/main.js',
          clean: true,
        },
      };
    },
    async build(context, compiler) {
      const fs = new MemoryOutputFileSystem();
      compiler.outputFileSystem = fs;
      const dir = context.getDist();
      const file = context.getDist('js/main.js');
      const binary = context.getDist('data.bin');
      const bytes = Buffer.from([0, 255, 128, 1]);
      fs.mkdirSync(dir, { recursive: true });
      fs.writeFileSync(context.getDist('stale.js'), 'stale');
      const events = [];
      compiler.hooks.emit.tap('Test', (compilation) => {
        events.push('emit');
        compilation.emitAsset('data.bin?query', new sources.RawSource(bytes));
      });
      compiler.hooks.assetEmitted.tap('Test', (name, info) => {
        events.push(name);
        expect(fs.readFileSync(info.targetPath)).toEqual(info.content);
      });
      compiler.hooks.afterEmit.tap('Test', () => events.push('afterEmit'));
      const stats = await runCompiler(compiler);
      expect(stats.hasErrors()).toBe(false);
      expect(events[0]).toBe('emit');
      expect(events.at(-1)).toBe('afterEmit');
      expect(events.slice(1, -1).sort()).toEqual([
        'data.bin?query',
        'js/main.js',
        'js/main.js.map',
      ]);
      expect(fs.readdirSync(dir)).toEqual(['data.bin', 'js']);
      expect(fs.statSync(dir).isDirectory()).toBe(true);
      expect(fs.statSync(file).isFile()).toBe(true);
      expect(fs.statSync(file).size).toBe(fs.readFileSync(file).length);
      expect(fs.readFileSync(file, 'utf8')).toContain(
        'sourceMappingURL=main.js.map',
      );
      expect(JSON.parse(fs.readFileSync(file + '.map', 'utf8')).version).toBe(
        3,
      );
      const js = fs.readFileSync(file);
      const boundary = js.indexOf('//# sourceMappingURL');
      expect(boundary).toBeGreaterThan(0);
      expect(
        await buffer(
          fs.createReadStream(file, {
            start: boundary - 5,
            end: boundary + 4,
            highWaterMark: 3,
          }),
        ),
      ).toEqual(js.subarray(boundary - 5, boundary + 5));
      fs.readFileSync(binary).fill(0);
      expect(await promisify(fs.readFile.bind(fs))(binary)).toEqual(bytes);
      expect(
        await buffer(fs.createReadStream(binary, { start: 1, end: 2 })),
      ).toEqual(bytes.subarray(1, 3));
      expect(
        fs.statSync(context.getDist('missing'), { throwIfNoEntry: false }),
      ).toBeUndefined();
      await expect(
        promisify(fs.stat.bind(fs))(context.getDist('missing')),
      ).rejects.toMatchObject({ code: 'ENOENT' });
    },
  },
  {
    name: 'lazy-clean',
    description:
      'should clean unread sources without computing their sizes and respect wrapped unlink',
    options(context) {
      return {
        mode: 'development',
        incremental: false,
        devtool: 'source-map',
        output: { path: context.getDist(), clean: true },
      };
    },
    async build(context, compiler) {
      const fs = new MemoryOutputFileSystem();
      compiler.outputFileSystem = fs;
      const size = binding.JsMemoryFile.prototype.size;
      let calls = 0;
      binding.JsMemoryFile.prototype.size = function () {
        calls++;
        return size.call(this);
      };
      try {
        expect((await runCompiler(compiler)).hasErrors()).toBe(false);
        expect((await runCompiler(compiler)).hasErrors()).toBe(false);
        expect(calls).toBe(0);
        expect(fs.statSync(context.getDist('main.js')).size).toBeGreaterThan(0);
        expect(calls).toBe(1);
      } finally {
        binding.JsMemoryFile.prototype.size = size;
      }
      const unlink = fs.unlink;
      const removed = [];
      fs.unlink = (name, callback) => {
        removed.push(path.basename(name));
        unlink(name, callback);
      };
      expect((await runCompiler(compiler)).hasErrors()).toBe(false);
      expect(removed.sort()).toEqual(['main.js', 'main.js.map']);
    },
  },
  {
    name: 'late-update',
    description: 'should compare the final bytes after late asset updates',
    options(context) {
      return {
        mode: 'development',
        incremental: false,
        devtool: false,
        output: { path: context.getDist(), filename: 'main.js' },
      };
    },
    async build(context, compiler) {
      const fs = new MemoryOutputFileSystem();
      compiler.outputFileSystem = fs;
      const file = context.getDist('main.js');
      let text = 'foo';
      compiler.hooks.emit.tap('Update', (compilation) => {
        compilation.updateAsset('main.js', new sources.RawSource(text));
      });
      async function build() {
        const stats = await runCompiler(compiler);
        expect(stats.hasErrors()).toBe(false);
        return stats
          .toJson({ all: false, assets: true, cachedAssets: true })
          .assets.find((asset) => asset.name === 'main.js').emitted;
      }
      expect(await build()).toBe(true);
      const before = fs.statSync(file);
      text = 'bar';
      expect(await build()).toBe(true);
      const after = fs.statSync(file);
      expect(after.mtimeMs).toBeGreaterThan(before.mtimeMs);
      expect(fs.readFileSync(file, 'utf8')).toBe('bar');
      expect(await build()).toBe(false);
      expect(fs.statSync(file).mtimeMs).toBe(after.mtimeMs);
    },
  },
  {
    name: 'volume',
    description:
      'should use one volume for lazy assets, open files and JS mutations',
    options(context) {
      return {
        mode: 'development',
        devtool: 'source-map',
        output: {
          path: context.getDist('dist'),
          filename: 'main.js',
          sourceMapFilename: '../maps/[file].map',
        },
      };
    },
    async build(context, compiler) {
      const fs = new MemoryOutputFileSystem();
      compiler.outputFileSystem = fs;
      expect((await runCompiler(compiler)).hasErrors()).toBe(false);
      const dir = context.getDist('dist');
      const file = context.getDist('dist/main.js');
      const map = context.getDist('maps/main.js.map');
      expect(fs.readdirSync(dir)).toEqual(['main.js']);
      expect(fs.readdirSync(dir, { withFileTypes: true })[0].isFile()).toBe(
        true,
      );
      expect((await fs.promises.stat(file, { bigint: true })).size).toBe(
        BigInt(fs.readFileSync(file).length),
      );
      const stream = fs.createReadStream(map);
      await once(stream, 'open');
      fs.unlinkSync(map);
      await promisify(fs.writeFile)(map, '0304', 'hex');
      expect(JSON.parse((await buffer(stream)).toString()).version).toBe(3);
      expect(fs.readFileSync(map)).toEqual(Buffer.from([3, 4]));
      const fd = fs.openSync(file, 'r+');
      const bytes = Buffer.alloc(18);
      expect(fs.readSync(fd, bytes, 2, 10, 7)).toBe(10);
      expect(bytes.subarray(2, 12)).toEqual(
        fs.readFileSync(file).subarray(7, 17),
      );
      fs.writeSync(fd, Buffer.from('updated'), 0, 7, 2);
      fs.closeSync(fd);
      expect(fs.readFileSync(file, 'utf8').slice(2, 9)).toBe('updated');
      const alias = context.getDist('linked.js');
      fs.linkSync(file, alias);
      fs.chmodSync(alias, 0o755);
      expect(fs.statSync(file).mode & 0o777).toBe(0o755);
      const original = fs.readFileSync(alias);
      fs.appendFileSync(file, 'end');
      expect(fs.readFileSync(alias)).toEqual(
        Buffer.concat([original, Buffer.from('end')]),
      );
      fs.renameSync(alias, map);
      expect(fs.existsSync(alias)).toBe(false);
      expect(await fs.promises.readFile(map)).toEqual(fs.readFileSync(file));
    },
  },
  {
    name: 'wrapped',
    description: 'should respect plugins that wrap output writes',
    options(context) {
      return { devtool: false, output: { path: context.getDist() } };
    },
    async build(context, compiler) {
      const fs = new MemoryOutputFileSystem();
      const write = fs.writeFile;
      fs.writeFile = (file, bytes, callback) =>
        write(file, Buffer.concat([Buffer.from('prefix'), bytes]), callback);
      compiler.outputFileSystem = fs;
      expect((await runCompiler(compiler)).hasErrors()).toBe(false);
      expect(fs.readFileSync(context.getDist('main.js'), 'utf8')).toMatch(
        /^prefix/,
      );
    },
  },
  ...[true, false].map((compareBeforeEmit) => ({
    name: 'compare-' + compareBeforeEmit,
    description:
      'should respect compareBeforeEmit for unchanged assets and same-size edits',
    options(context) {
      return {
        incremental: false,
        output: { path: context.getDist(), compareBeforeEmit },
      };
    },
    async build(context, compiler) {
      const fs = new MemoryOutputFileSystem();
      compiler.outputFileSystem = fs;
      const file = context.getDist('extra.txt');
      let content = 'foo';
      compiler.hooks.emit.tap('Test', (compilation) => {
        compilation.emitAsset('extra.txt', new sources.RawSource(content));
      });
      async function build() {
        const stats = await runCompiler(compiler);
        expect(stats.hasErrors()).toBe(false);
        return stats
          .toJson({ all: false, assets: true, cachedAssets: true })
          .assets.find((asset) => asset.name === 'extra.txt').emitted;
      }
      expect(await build()).toBe(true);
      const first = fs.statSync(file).mtimeMs;
      expect(await build()).toBe(!compareBeforeEmit);
      const second = fs.statSync(file).mtimeMs;
      if (compareBeforeEmit) expect(second).toBe(first);
      else expect(second).toBeGreaterThan(first);
      content = 'bar';
      expect(await build()).toBe(true);
      expect(fs.statSync(file).mtimeMs).toBeGreaterThan(second);
      expect(fs.readFileSync(file, 'utf8')).toBe(content);
    },
  })),
  {
    name: 'source-map',
    description:
      'should compare map contents independently of the JS asset version',
    async run() {
      const context = path.resolve(import.meta.dirname, '../fixtures');
      const output = path.resolve(context, 'memory-maps');
      const fs = new MemoryOutputFileSystem();
      async function compile(namespace) {
        const compiler = rspack({
          context,
          mode: 'development',
          devtool: false,
          entry: './d.js',
          output: { path: output },
          plugins: [
            new rspack.SourceMapDevToolPlugin({
              filename: '[file].map',
              namespace,
            }),
          ],
        });
        compiler.outputFileSystem = fs;
        try {
          const stats = await runCompiler(compiler);
          expect(stats.hasErrors()).toBe(false);
        } finally {
          await closeCompiler(compiler);
        }
      }
      await compile('foo');
      await compile('bar');
      const file = path.join(output, 'main.js.map');
      const before = fs.statSync(file);
      expect(fs.readFileSync(file, 'utf8')).toContain('webpack://bar/');
      await compile('foo');
      const after = fs.statSync(file);
      expect(before.size).toBe(after.size);
      expect(after.mtimeMs).toBeGreaterThan(before.mtimeMs);
      expect(fs.readFileSync(file, 'utf8')).toContain('webpack://foo/');
    },
  },
  {
    name: 'shared',
    description:
      'should share output across compilers and retain it after close',
    async run() {
      const context = path.resolve(import.meta.dirname, '../fixtures');
      const output = path.resolve(context, 'in-memory');
      const fs = new MemoryOutputFileSystem();
      const compiler = rspack(
        ['a', 'd'].map((name) => ({
          mode: 'development',
          devtool: false,
          context,
          entry: './' + name,
          output: { path: output, filename: name + '.js' },
        })),
      );
      compiler.outputFileSystem = fs;
      try {
        expect((await runCompiler(compiler)).hasErrors()).toBe(false);
      } finally {
        await closeCompiler(compiler);
      }
      expect(fs.readdirSync(output)).toEqual(['a.js', 'd.js']);
      expect(fs.readFileSync(path.join(output, 'd.js'), 'utf8')).toContain(
        'This is d',
      );
    },
  },
];
