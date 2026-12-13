import fs from "node:fs";
import { createRequire } from "node:module";
import os from "node:os";
import path from "node:path";
import { setTimeout as sleep } from "node:timers/promises";

const require = createRequire(import.meta.url);
const { rspack } = require("@rspack/core");

const AGGREGATE_TIMEOUT = 100;
const SKIP_WINDOWS = process.platform === "win32";

function writeAged(filePath, content) {
	fs.mkdirSync(path.dirname(filePath), { recursive: true });
	fs.writeFileSync(filePath, content);
	const past = new Date(Date.now() - 10_000);
	fs.utimesSync(filePath, past, past);
}

function agePaths(...paths) {
	const past = new Date(Date.now() - 10_000);
	for (const p of paths) {
		fs.lutimesSync(p, past, past);
	}
}

async function waitFor(predicate, message, getFailure) {
	const deadline = Date.now() + 10_000;
	while (!predicate()) {
		const failure = getFailure?.();
		if (failure) throw failure;
		if (Date.now() > deadline) {
			throw new Error(`Timed out waiting for: ${message}`);
		}
		await sleep(25);
	}
	const failure = getFailure?.();
	if (failure) throw failure;
}

function startCompilerWatch(compiler, onBuild) {
	let builds = 0;
	let failure;
	let lastModified = new Set();
	let lastRemoved = new Set();

	const watching = compiler.watch(
		{ aggregateTimeout: AGGREGATE_TIMEOUT, followSymlinks: true },
		(error, stats) => {
			if (error || stats.hasErrors()) {
				failure = error || new Error(stats.toString());
				return;
			}
			try {
				lastModified = new Set(compiler.modifiedFiles ?? []);
				lastRemoved = new Set(compiler.removedFiles ?? []);
				onBuild?.(stats);
				builds++;
			} catch (err) {
				failure = err;
			}
		},
	);

	return {
		watching,
		get builds() {
			return builds;
		},
		get failure() {
			return failure;
		},
		get lastModified() {
			return lastModified;
		},
		get lastRemoved() {
			return lastRemoved;
		},
		waitForBuilds(expected, label) {
			return waitFor(
				() => builds >= expected && !watching.running,
				label,
				() => failure,
			);
		},
		async waitForScan(expectedPath, label) {
			await waitFor(
				() => compiler.watchFileSystem.getTimeInfoEntries().has(expectedPath),
				label,
				() => failure,
			);
			await sleep(150);
		},
		async close() {
			await new Promise((resolve, reject) =>
				watching.close((err) => (err ? reject(err) : resolve())),
			);
			await new Promise((resolve, reject) =>
				compiler.close((err) => (err ? reject(err) : resolve())),
			);
		},
	};
}

/** @type {import("@rspack/test-tools").TCompilerCaseConfig[]} */
export default [
	{
		name: "require-context-linked-directory",
		description:
			"should rebuild require.context when files are created or removed inside an external symlinked directory",
		skip: SKIP_WINDOWS,
		async run() {
			const root = fs.mkdtempSync(
				path.join(fs.realpathSync(os.tmpdir()), "rspack-ctx-symlink-reqctx-"),
			);
			const srcDir = path.join(root, "src");
			const viewsDir = path.join(srcDir, "views");
			const outsidePkg = path.join(root, "outside-pkg");
			const outsideSub = path.join(outsidePkg, "sub");
			const distDir = path.join(root, "dist");
			const bundlePath = path.join(distDir, "bundle.cjs");

			writeAged(
				path.join(srcDir, "index.js"),
				'const ctx = require.context("./views", true, /\\.js$/);\nmodule.exports = ctx.keys().sort().map(key => ctx(key));\n',
			);
			fs.mkdirSync(viewsDir, { recursive: true });
			writeAged(path.join(outsideSub, "a.js"), 'module.exports = "A";\n');
			const linkedDir = path.join(viewsDir, "linked");
			fs.symlinkSync(outsidePkg, linkedDir);
			agePaths(outsideSub, outsidePkg, viewsDir, srcDir, linkedDir);

			const compiler = rspack({
				context: srcDir,
				mode: "development",
				devtool: false,
				target: "node",
				entry: "./index.js",
				output: {
					path: distDir,
					filename: "bundle.cjs",
					library: { type: "commonjs2" },
				},
				experiments: { nativeWatcher: true },
			});

			let exported;
			const session = startCompilerWatch(compiler, () => {
				delete require.cache[require.resolve(bundlePath)];
				exported = require(bundlePath);
			});

			try {
				await session.waitForBuilds(1, "initial require.context build");
				expect(exported).toEqual(["A"]);
				await session.waitForScan(
					path.join(outsideSub, "a.js"),
					"initial scan of external symlinked directory",
				);

				const addedFile = path.join(outsideSub, "b.js");
				const beforeCreate = session.builds;
				fs.writeFileSync(addedFile, 'module.exports = "B";\n');
				await session.waitForBuilds(
					beforeCreate + 1,
					"rebuild after creating file inside symlinked directory",
				);
				expect(exported).toEqual(["A", "B"]);
				expect(session.lastModified.has(viewsDir)).toBe(true);
				await sleep(150);

				const beforeRemove = session.builds;
				fs.unlinkSync(addedFile);
				await session.waitForBuilds(
					beforeRemove + 1,
					"rebuild after removing file inside symlinked directory",
				);
				expect(exported).toEqual(["A"]);
				expect(session.lastModified.has(viewsDir)).toBe(true);
			} finally {
				await session.close();
				fs.rmSync(root, { recursive: true, force: true });
			}
		},
	},
	{
		name: "context-external-directory-retarget",
		description:
			"should rebuild on deep edits in an external symlinked directory and follow directory retargets",
		skip: SKIP_WINDOWS,
		async run() {
			const root = fs.mkdtempSync(
				path.join(fs.realpathSync(os.tmpdir()), "rspack-ctx-symlink-dir-"),
			);
			const srcDir = path.join(root, "src");
			const ctxDir = path.join(srcDir, "ctx");
			const v1Dir = path.join(root, "outside-v1");
			const v2Dir = path.join(root, "outside-v2");
			const v1File = path.join(v1Dir, "nested", "item.txt");
			const v2File = path.join(v2Dir, "nested", "item.txt");
			const linkPath = path.join(ctxDir, "dep");

			writeAged(path.join(srcDir, "index.js"), "module.exports = 1;\n");
			writeAged(v1File, "v1-a");
			writeAged(v2File, "v2-a");
			fs.mkdirSync(ctxDir, { recursive: true });
			fs.symlinkSync(v1Dir, linkPath);
			agePaths(
				path.dirname(v1File),
				v1Dir,
				path.dirname(v2File),
				v2Dir,
				ctxDir,
				srcDir,
				linkPath,
			);

			const observed = [];
			const compiler = rspack({
				context: srcDir,
				mode: "development",
				devtool: false,
				target: "node",
				entry: "./index.js",
				output: { path: path.join(root, "dist") },
				experiments: { nativeWatcher: true },
				plugins: [
					(comp) => {
						comp.hooks.thisCompilation.tap("ctx-dir-retarget", (compilation) => {
							compilation.contextDependencies.add(ctxDir);
							observed.push(
								fs.readFileSync(path.join(linkPath, "nested", "item.txt"), "utf8"),
							);
						});
					},
				],
			});

			const session = startCompilerWatch(compiler);

			try {
				await session.waitForBuilds(1, "initial directory symlink build");
				expect(observed.at(-1)).toBe("v1-a");
				await session.waitForScan(v1File, "initial directory symlink scan");

				const beforeEditV1 = session.builds;
				fs.writeFileSync(v1File, "v1-b");
				await session.waitForBuilds(
					beforeEditV1 + 1,
					"rebuild after editing deep file in external directory v1",
				);
				expect(observed.at(-1)).toBe("v1-b");
				expect(session.lastModified.has(ctxDir)).toBe(true);
				await sleep(150);

				const beforeRetarget = session.builds;
				const tmpLink = path.join(ctxDir, ".dep-next");
				fs.symlinkSync(v2Dir, tmpLink);
				fs.renameSync(tmpLink, linkPath);
				await session.waitForBuilds(
					beforeRetarget + 1,
					"rebuild after retargeting directory symlink to v2",
				);
				expect(observed.at(-1)).toBe("v2-a");
				expect(session.lastModified.has(ctxDir)).toBe(true);
				await sleep(150);

				const beforeEditV2 = session.builds;
				fs.writeFileSync(v2File, "v2-b");
				await session.waitForBuilds(
					beforeEditV2 + 1,
					"rebuild after editing deep file in retargeted directory v2",
				);
				expect(observed.at(-1)).toBe("v2-b");
				expect(session.lastModified.has(ctxDir)).toBe(true);
				await sleep(150);

				const buildsAfterV2 = session.builds;
				fs.writeFileSync(v1File, "v1-stale");
				await sleep(500);
				if (session.failure) throw session.failure;
				expect(session.builds).toBe(buildsAfterV2);
			} finally {
				await session.close();
				fs.rmSync(root, { recursive: true, force: true });
			}
		},
	},
	{
		name: "context-external-file-symlink-edit-and-retarget",
		description:
			"should rebuild on external file symlink edits, follow retargets, and stop watching the old target",
		skip: SKIP_WINDOWS,
		async run() {
			const root = fs.mkdtempSync(
				path.join(fs.realpathSync(os.tmpdir()), "rspack-ctx-symlink-file-"),
			);
			const srcDir = path.join(root, "src");
			const ctxDir = path.join(srcDir, "ctx");
			const outsideDir = path.join(root, "outside");
			const targetV1 = path.join(outsideDir, "v1.txt");
			const targetV2 = path.join(outsideDir, "v2.txt");
			const linkPath = path.join(ctxDir, "item.txt");

			writeAged(path.join(srcDir, "index.js"), "module.exports = 1;\n");
			writeAged(targetV1, "v1");
			writeAged(targetV2, "v2");
			fs.mkdirSync(ctxDir, { recursive: true });
			fs.symlinkSync(targetV1, linkPath);
			agePaths(outsideDir, ctxDir, srcDir, linkPath);

			const observed = [];
			const compiler = rspack({
				context: srcDir,
				mode: "development",
				devtool: false,
				target: "node",
				entry: "./index.js",
				output: { path: path.join(root, "dist") },
				experiments: { nativeWatcher: true },
				plugins: [
					(comp) => {
						comp.hooks.thisCompilation.tap("ctx-file-symlink", (compilation) => {
							compilation.contextDependencies.add(ctxDir);
							observed.push(fs.readFileSync(linkPath, "utf8"));
						});
					},
				],
			});

			const session = startCompilerWatch(compiler);

			try {
				await session.waitForBuilds(1, "initial context file symlink build");
				expect(observed.at(-1)).toBe("v1");
				await session.waitForScan(linkPath, "initial file symlink scan");

				const beforeEditV1 = session.builds;
				fs.writeFileSync(targetV1, "v1-edited");
				await session.waitForBuilds(
					beforeEditV1 + 1,
					"rebuild after editing external symlink target v1",
				);
				expect(observed.at(-1)).toBe("v1-edited");
				expect(session.lastModified.has(ctxDir)).toBe(true);
				await sleep(150);

				const beforeRetarget = session.builds;
				const tmpLink = path.join(ctxDir, ".item-next");
				fs.symlinkSync(targetV2, tmpLink);
				fs.renameSync(tmpLink, linkPath);
				await session.waitForBuilds(
					beforeRetarget + 1,
					"rebuild after retargeting file symlink to v2",
				);
				expect(observed.at(-1)).toBe("v2");
				expect(session.lastModified.has(ctxDir)).toBe(true);
				await sleep(150);

				const beforeEditV2 = session.builds;
				fs.writeFileSync(targetV2, "v2-edited");
				await session.waitForBuilds(
					beforeEditV2 + 1,
					"rebuild after editing new symlink target v2",
				);
				expect(observed.at(-1)).toBe("v2-edited");
				expect(session.lastModified.has(ctxDir)).toBe(true);
				await sleep(150);

				const buildsAfterV2 = session.builds;
				fs.writeFileSync(targetV1, "v1-stale");
				await sleep(500);
				if (session.failure) throw session.failure;
				expect(session.builds).toBe(buildsAfterV2);
			} finally {
				await session.close();
				fs.rmSync(root, { recursive: true, force: true });
			}
		},
	},
	{
		name: "shared-external-directory-partial-unwatch",
		description:
			"should keep notifying the surviving context when two contexts share a symlinked directory and one unwatches",
		skip: SKIP_WINDOWS,
		async run() {
			const root = fs.mkdtempSync(
				path.join(fs.realpathSync(os.tmpdir()), "rspack-ctx-symlink-shared-"),
			);
			const srcDir = path.join(root, "src");
			const entryFile = path.join(srcDir, "index.js");
			const ctxA = path.join(srcDir, "ctx-a");
			const ctxB = path.join(srcDir, "ctx-b");
			const outsideDir = path.join(root, "outside");
			const distDir = path.join(root, "dist");
			const bundlePath = path.join(distDir, "bundle.cjs");

			const bothEntry = [
				'const a = require.context("./ctx-a", true, /\\.js$/);',
				'const b = require.context("./ctx-b", true, /\\.js$/);',
				"module.exports = {",
				"  a: a.keys().sort().map(key => a(key)),",
				"  b: b.keys().sort().map(key => b(key)),",
				"};",
				"",
			].join("\n");
			const onlyAEntry = [
				'const a = require.context("./ctx-a", true, /\\.js$/);',
				"module.exports = {",
				"  a: a.keys().sort().map(key => a(key)),",
				"};",
				"",
			].join("\n");

			writeAged(entryFile, bothEntry);
			writeAged(path.join(outsideDir, "a.js"), 'module.exports = "A";\n');
			fs.mkdirSync(ctxA, { recursive: true });
			fs.mkdirSync(ctxB, { recursive: true });
			const sharedA = path.join(ctxA, "shared");
			const sharedB = path.join(ctxB, "shared");
			fs.symlinkSync(outsideDir, sharedA);
			fs.symlinkSync(outsideDir, sharedB);
			agePaths(outsideDir, ctxA, ctxB, srcDir, sharedA, sharedB);

			const compiler = rspack({
				context: srcDir,
				mode: "development",
				devtool: false,
				target: "node",
				entry: "./index.js",
				output: {
					path: distDir,
					filename: "bundle.cjs",
					library: { type: "commonjs2" },
				},
				experiments: { nativeWatcher: true },
			});

			let exported;
			const session = startCompilerWatch(compiler, () => {
				delete require.cache[require.resolve(bundlePath)];
				exported = require(bundlePath);
			});

			try {
				await session.waitForBuilds(1, "initial shared symlink build");
				expect(exported).toEqual({ a: ["A"], b: ["A"] });
				await session.waitForScan(
					path.join(outsideDir, "a.js"),
					"initial shared directory symlink scan",
				);

				const beforeFirstCreate = session.builds;
				fs.writeFileSync(
					path.join(outsideDir, "b.js"),
					'module.exports = "B";\n',
				);
				await session.waitForBuilds(
					beforeFirstCreate + 1,
					"rebuild notifying both contexts sharing symlinked directory",
				);
				expect(exported).toEqual({ a: ["A", "B"], b: ["A", "B"] });
				expect(session.lastModified.has(ctxA)).toBe(true);
				expect(session.lastModified.has(ctxB)).toBe(true);
				await sleep(150);

				// Remove ctx-b from the module graph so compiler.watch unwatches ctxB.
				const beforeDropB = session.builds;
				fs.writeFileSync(entryFile, onlyAEntry);
				await session.waitForBuilds(
					beforeDropB + 1,
					"rebuild after dropping ctx-b context dependency",
				);
				expect(exported).toEqual({ a: ["A", "B"] });
				await sleep(250);

				const beforeSecondCreate = session.builds;
				fs.writeFileSync(
					path.join(outsideDir, "c.js"),
					'module.exports = "C";\n',
				);
				await session.waitForBuilds(
					beforeSecondCreate + 1,
					"rebuild notifying surviving context after partial unwatch",
				);
				expect(exported).toEqual({ a: ["A", "B", "C"] });
				expect(session.lastModified.has(ctxA)).toBe(true);
				expect(session.lastModified.has(ctxB)).toBe(false);
			} finally {
				await session.close();
				fs.rmSync(root, { recursive: true, force: true });
			}
		},
	},
	{
		name: "cross-package-symlink-cycle",
		description:
			"should terminate cleanly on mutual directory symlink cycles and still rebuild on edits across the cycle",
		skip: SKIP_WINDOWS,
		async run() {
			const root = fs.mkdtempSync(
				path.join(fs.realpathSync(os.tmpdir()), "rspack-ctx-symlink-cycle-"),
			);
			const srcDir = path.join(root, "src");
			const pkgA = path.join(root, "pkg-a");
			const pkgB = path.join(root, "pkg-b");
			const valueFile = path.join(pkgB, "value.txt");

			writeAged(path.join(srcDir, "index.js"), "module.exports = 1;\n");
			writeAged(valueFile, "cycle-v1");
			fs.mkdirSync(pkgA, { recursive: true });
			const toB = path.join(pkgA, "to-b");
			const toA = path.join(pkgB, "to-a");
			fs.symlinkSync(pkgB, toB);
			fs.symlinkSync(pkgA, toA);
			agePaths(pkgA, pkgB, srcDir, toB, toA);

			const observed = [];
			const compiler = rspack({
				context: srcDir,
				mode: "development",
				devtool: false,
				target: "node",
				entry: "./index.js",
				output: { path: path.join(root, "dist") },
				experiments: { nativeWatcher: true },
				plugins: [
					(comp) => {
						comp.hooks.thisCompilation.tap("ctx-cycle", (compilation) => {
							compilation.contextDependencies.add(pkgA);
							observed.push(fs.readFileSync(valueFile, "utf8"));
						});
					},
				],
			});

			const session = startCompilerWatch(compiler);

			try {
				await session.waitForBuilds(1, "initial cycle context build");
				expect(observed.at(-1)).toBe("cycle-v1");
				await session.waitForScan(
					valueFile,
					"initial scan across symlink cycle",
				);

				const beforeEdit = session.builds;
				fs.writeFileSync(valueFile, "cycle-v2");
				await session.waitForBuilds(
					beforeEdit + 1,
					"rebuild after editing file across cyclic symlink context",
				);
				expect(observed.at(-1)).toBe("cycle-v2");
				expect(session.lastModified.has(pkgA)).toBe(true);

				const settledBuilds = session.builds;
				await sleep(500);
				if (session.failure) throw session.failure;
				expect(session.builds).toBe(settledBuilds);
			} finally {
				await session.close();
				fs.rmSync(root, { recursive: true, force: true });
			}
		},
	},
	{
		name: "external-linked-directory-delete-and-recreate",
		description:
			"should rebuild when an external symlinked directory inside a context is deleted and later recreated",
		skip: SKIP_WINDOWS,
		async run() {
			const root = fs.mkdtempSync(
				path.join(fs.realpathSync(os.tmpdir()), "rspack-ctx-symlink-recreate-"),
			);
			const srcDir = path.join(root, "src");
			const viewsDir = path.join(srcDir, "views");
			const outsidePkg = path.join(root, "outside-pkg");
			const fileA = path.join(outsidePkg, "a.js");
			const fileB = path.join(outsidePkg, "b.js");

			writeAged(path.join(srcDir, "index.js"), "module.exports = 1;\n");
			fs.mkdirSync(viewsDir, { recursive: true });
			writeAged(fileA, "A-v1");
			const linkedDir = path.join(viewsDir, "linked");
			fs.symlinkSync(outsidePkg, linkedDir);
			agePaths(outsidePkg, viewsDir, srcDir, linkedDir);

			const observed = [];
			const compiler = rspack({
				context: srcDir,
				mode: "development",
				devtool: false,
				target: "node",
				entry: "./index.js",
				output: { path: path.join(root, "dist") },
				experiments: { nativeWatcher: true },
				plugins: [
					(comp) => {
						comp.hooks.thisCompilation.tap("ctx-recreate", (compilation) => {
							compilation.contextDependencies.add(viewsDir);
							if (!fs.existsSync(outsidePkg)) {
								observed.push("MISSING");
							} else {
								const files = fs.readdirSync(outsidePkg).sort();
								observed.push(
									files
										.map(
											(name) =>
												`${name}:${fs.readFileSync(path.join(outsidePkg, name), "utf8")}`,
										)
										.join(","),
								);
							}
						});
					},
				],
			});

			const session = startCompilerWatch(compiler);

			try {
				await session.waitForBuilds(1, "initial build before external dir removal");
				expect(observed.at(-1)).toBe("a.js:A-v1");
				await session.waitForScan(fileA, "initial scan of external linked dir");

				const beforeDelete = session.builds;
				fs.rmSync(outsidePkg, { recursive: true, force: true });
				await session.waitForBuilds(
					beforeDelete + 1,
					"rebuild after deleting external linked directory",
				);
				expect(observed.at(-1)).toBe("MISSING");

				await sleep(150);
				const beforeRecreate = session.builds;
				fs.mkdirSync(outsidePkg);
				fs.writeFileSync(fileB, "B-v1");
				await session.waitForBuilds(
					beforeRecreate + 1,
					"rebuild after recreating external linked directory",
				);
				expect(observed.at(-1)).toBe("b.js:B-v1");

				await sleep(150);
				const beforeEdit = session.builds;
				fs.writeFileSync(fileB, "B-v2");
				await session.waitForBuilds(
					beforeEdit + 1,
					"rebuild after editing file inside recreated external linked directory",
				);
				expect(observed.at(-1)).toBe("b.js:B-v2");
			} finally {
				await session.close();
				fs.rmSync(root, { recursive: true, force: true });
			}
		},
	},
	{
		name: "dangling-context-symlink-target-appears",
		description:
			"should rebuild when a dangling directory symlink inside a context later gains its external target",
		skip: SKIP_WINDOWS,
		async run() {
			const root = fs.mkdtempSync(
				path.join(fs.realpathSync(os.tmpdir()), "rspack-ctx-symlink-dangling-"),
			);
			const srcDir = path.join(root, "src");
			const viewsDir = path.join(srcDir, "views");
			const outsidePkg = path.join(root, "outside-pkg");
			const fileA = path.join(outsidePkg, "a.js");

			writeAged(path.join(srcDir, "index.js"), "module.exports = 1;\n");
			fs.mkdirSync(viewsDir, { recursive: true });
			const linkedDir = path.join(viewsDir, "linked");
			fs.symlinkSync(outsidePkg, linkedDir);
			agePaths(viewsDir, srcDir, linkedDir);

			const observed = [];
			const compiler = rspack({
				context: srcDir,
				mode: "development",
				devtool: false,
				target: "node",
				entry: "./index.js",
				output: { path: path.join(root, "dist") },
				experiments: { nativeWatcher: true },
				plugins: [
					(comp) => {
						comp.hooks.thisCompilation.tap("ctx-dangling", (compilation) => {
							compilation.contextDependencies.add(viewsDir);
							observed.push(
								fs.existsSync(fileA) ? fs.readFileSync(fileA, "utf8") : "ABSENT",
							);
						});
					},
				],
			});

			const session = startCompilerWatch(compiler);

			try {
				await session.waitForBuilds(1, "initial build with dangling context symlink");
				expect(observed.at(-1)).toBe("ABSENT");
				await session.waitForScan(linkedDir, "initial scan of dangling symlink entry");

				const beforeAppear = session.builds;
				fs.mkdirSync(outsidePkg);
				fs.writeFileSync(fileA, "A-v1");
				await session.waitForBuilds(
					beforeAppear + 1,
					"rebuild when dangling symlink target directory appears",
				);
				expect(observed.at(-1)).toBe("A-v1");

				await sleep(150);
				const beforeEdit = session.builds;
				fs.writeFileSync(fileA, "A-v2");
				await session.waitForBuilds(
					beforeEdit + 1,
					"rebuild after editing file inside newly materialized target directory",
				);
				expect(observed.at(-1)).toBe("A-v2");
			} finally {
				await session.close();
				fs.rmSync(root, { recursive: true, force: true });
			}
		},
	},
];
