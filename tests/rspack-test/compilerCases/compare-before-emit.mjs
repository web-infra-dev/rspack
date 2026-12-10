import path from "node:path";
import fs from "node:fs";
import { sources } from "@rspack/core";
import { createFsFromVolume, Volume } from "memfs";
import { rimrafSync } from "rimraf";

let first_asset_mtime;

/** @type {import('@rspack/test-tools').TCompilerCaseConfig[]} */
export default [{
  description: "should write emit same content to same file",
  options(context) {
    return {
      incremental: false,
      output: {
        path: context.getDist(),
        filename: "main.js",
      },
      context: context.getSource(),
      entry: "./d",
    };
  },
  compiler(context, compiler) {
    compiler.outputFileSystem = fs;
  },
  async build(context, compiler) {
    rimrafSync(context.getDist());
    await new Promise(resolve => {
      compiler.run(() => {
        first_asset_mtime = fs.statSync(path.join(context.getDist("main.js")))?.mtime;
        compiler.run(() => {
          resolve();
        });
      });
    });
  },
  async check({ context }) {
    let second_asset_mtime = fs.statSync(path.join(context.getDist("main.js")))?.mtime;
    expect(first_asset_mtime).toEqual(second_asset_mtime);
  }
}, {
  description: "should write same content to same file",
  options(context) {
    return {
      incremental: false,
      output: {
        path: context.getDist(),
        filename: "main.js",
        compareBeforeEmit: false
      },
      context: context.getSource(),
      entry: "./d"
    };
  },
  compiler(context, compiler) {
    compiler.outputFileSystem = fs;
  },
  async build(context, compiler) {
    rimrafSync(context.getDist());
    await new Promise(resolve => {
      compiler.run(() => {
        first_asset_mtime = fs.statSync(
          path.join(context.getDist("main.js"))
        )?.mtime;
        setTimeout(() => {
          compiler.run(() => {
            resolve();
          });
        }, 100);
      });
    });
  },
  async check({ context }) {
    let second_asset_mtime = fs.statSync(
      path.join(context.getDist("main.js"))
    )?.mtime;
    expect(first_asset_mtime).not.toEqual(second_asset_mtime);
  }
}, {
  description: "should reuse an immutable file when its hash is present in the output filename",
  options(context) {
    return {
      entry: "./d",
      incremental: false,
      optimization: { realContentHash: false },
      output: { path: context.getDist() },
    };
  },
  async build(context, compiler) {
    const outputFileSystem = createFsFromVolume(new Volume());
    const immutablePath = context.getDist("immutable-abcd.txt");
    const queryPath = context.getDist("query.txt");
    outputFileSystem.mkdirSync(context.getDist(), { recursive: true });
    outputFileSystem.writeFileSync(immutablePath, "old");
    outputFileSystem.writeFileSync(queryPath, "old");
    const readFile = outputFileSystem.readFile.bind(outputFileSystem);
    const reads = [];
    outputFileSystem.readFile = (file, ...args) => {
      reads.push(file);
      return readFile(file, ...args);
    };
    compiler.outputFileSystem = outputFileSystem;

    const immutableName = "immutable-abcd.txt?other";
    const queryName = "query.txt?abcd";
    compiler.hooks.thisCompilation.tap("CompareBeforeEmit", compilation => {
      compilation.hooks.processAssets.tap("CompareBeforeEmit", () => {
        const source = new sources.RawSource("new");
        const info = { immutable: true, contenthash: "abcd" };
        compilation.emitAsset(immutableName, source, info);
        compilation.emitAsset(queryName, source, info);
      });
    });
    const hookContents = new Map();
    compiler.hooks.assetEmitted.tap("CompareBeforeEmit", (filename, info) => {
      hookContents.set(filename, info.content.toString());
    });

    await new Promise((resolve, reject) => {
      compiler.run(error => error ? reject(error) : resolve());
    });
    expect(reads).toEqual([queryPath]);
    expect(outputFileSystem.readFileSync(immutablePath, "utf8")).toBe("old");
    expect(outputFileSystem.readFileSync(queryPath, "utf8")).toBe("new");
    expect(hookContents.get(immutableName)).toBe("new");
    expect(hookContents.get(queryName)).toBe("new");
  },
}];
