import path from "node:path";
import { createFsFromVolume, Volume } from "memfs";
import { sources } from "@rspack/core";

const CONCURRENCY_LIMIT = 15;

function options(context) {
	return {
		entry: "./a",
		output: {
			path: context.getDist(),
			filename: "main.js",
			compareBeforeEmit: false
		}
	};
}

/** @type {import('@rspack/test-tools').TCompilerCaseConfig[]} */
export default [
	{
		description: "should recreate the output directory for later assets after it is moved",
		options,
		async build(context, compiler) {
			const outputFileSystem = createFsFromVolume(new Volume());
			const nested = context.getDist("nested");
			const archived = context.getDist("archived");
			const files = Array.from({ length: CONCURRENCY_LIMIT + 1 }, (_, i) => `${i}.txt`);
			const writeFile = outputFileSystem.writeFile.bind(outputFileSystem);
			outputFileSystem.writeFile = (filename, content, callback) => {
				writeFile(filename, content, error => {
					callback(error?.code === "ENOENT" ? new Error("missing output directory") : error);
				});
			};
			compiler.outputFileSystem = outputFileSystem;

			compiler.hooks.thisCompilation.tap("MoveOutputDirectory", compilation => {
				compilation.hooks.processAssets.tap("MoveOutputDirectory", () => {
					compilation.deleteAsset("main.js");
					for (const file of files) {
						compilation.emitAsset(`nested/${file}`, new sources.RawSource(file));
					}
				});
			});

			// Keep every emit slot occupied until the first batch has been moved.
			const pending = [];
			let moved = false;
			compiler.hooks.assetEmitted.tapAsync("MoveOutputDirectory", (_file, _info, done) => {
				if (moved) return done();
				pending.push(done);
				if (pending.length === CONCURRENCY_LIMIT) {
					outputFileSystem.renameSync(nested, archived);
					moved = true;
					for (const complete of pending) complete();
				}
			});

			await new Promise((resolve, reject) => {
				compiler.run(error => error ? reject(error) : resolve());
			});
			const archivedFiles = outputFileSystem.readdirSync(archived);
			const remainingFiles = outputFileSystem.readdirSync(nested);
			expect(archivedFiles).toHaveLength(CONCURRENCY_LIMIT);
			expect(remainingFiles).toHaveLength(1);
			expect([...archivedFiles, ...remainingFiles].sort()).toEqual(files.sort());
		}
	},
	{
		description: "should report ENOENT from a write when the output directory exists",
		options,
		async build(_context, compiler) {
			const outputFileSystem = createFsFromVolume(new Volume());
			const writeFile = outputFileSystem.writeFile.bind(outputFileSystem);
			let writes = 0;
			outputFileSystem.writeFile = (filename, content, callback) => {
				writes += 1;
				if (writes === 1) {
					expect(outputFileSystem.statSync(path.dirname(filename)).isDirectory()).toBe(true);
					const error = Object.assign(new Error("output write failed"), { code: "ENOENT" });
					process.nextTick(() => callback(error));
					return;
				}
				writeFile(filename, content, callback);
			};
			compiler.outputFileSystem = outputFileSystem;

			const error = await new Promise(resolve => compiler.run(resolve));
			expect(error?.message).toContain("output write failed");
			expect(writes).toBe(1);
		}
	}
];
