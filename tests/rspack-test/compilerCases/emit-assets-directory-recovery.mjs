import path from "node:path";
import { createFsFromVolume, Volume } from "memfs";
import { sources } from "@rspack/core";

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
		description: "should recreate a nested directory for overlapping assets after it is moved",
		options,
		async build(context, compiler) {
			const outputFileSystem = createFsFromVolume(new Volume());
			const output = context.getDist();
			const nested = context.getDist("nested");
			const archived = context.getDist("archived");
			const files = ["first.txt", "second.txt"];
			outputFileSystem.mkdirSync(output, { recursive: true });

			let signalDirectoryMoved;
			const directoryMoved = new Promise(resolve => {
				signalDirectoryMoved = resolve;
			});
			const mkdir = outputFileSystem.mkdir.bind(outputFileSystem);
			const mkdirCalls = [];
			let nestedMkdirStarted = false;
			outputFileSystem.mkdir = (directory, callback) => {
				mkdirCalls.push(directory);
				if (directory !== nested) {
					mkdir(directory, callback);
					return;
				}
				if (nestedMkdirStarted) {
					directoryMoved.then(() => mkdir(directory, callback));
					return;
				}
				nestedMkdirStarted = true;
				// Give both asset tasks time to reach directory preparation.
				setTimeout(() => mkdir(directory, callback), 50);
			};

			const writeFile = outputFileSystem.writeFile.bind(outputFileSystem);
			let writeStarted = false;
			outputFileSystem.writeFile = (filename, content, callback) => {
				if (writeStarted) {
					directoryMoved.then(() => writeFile(filename, content, callback));
					return;
				}
				writeStarted = true;
				writeFile(filename, content, callback);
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

			let moved = false;
			compiler.hooks.assetEmitted.tap("MoveOutputDirectory", () => {
				if (moved) return;
				outputFileSystem.renameSync(nested, archived);
				moved = true;
				signalDirectoryMoved();
			});

			await new Promise((resolve, reject) => {
				compiler.run(error => error ? reject(error) : resolve());
			});
			expect(mkdirCalls).toEqual([output, nested, nested]);
			const archivedFiles = outputFileSystem.readdirSync(archived);
			const remainingFiles = outputFileSystem.readdirSync(nested);
			expect(archivedFiles).toHaveLength(1);
			expect(remainingFiles).toHaveLength(1);
			expect([...archivedFiles, ...remainingFiles].sort()).toEqual(files);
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
