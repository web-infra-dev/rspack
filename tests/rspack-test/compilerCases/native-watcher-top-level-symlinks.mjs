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

	const watching = compiler.watch(
		{ aggregateTimeout: AGGREGATE_TIMEOUT, followSymlinks: true },
		(error, stats) => {
			if (error || stats.hasErrors()) {
				failure = error || new Error(stats.toString());
				return;
			}
			try {
				lastModified = new Set(compiler.modifiedFiles ?? []);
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
		name: "top-level-file-symlink-retarget",
		description:
			"should dynamically rebind an explicit file symlink dependency after retargeting without re-adding the path",
		skip: SKIP_WINDOWS,
		async run() {
			const root = fs.mkdtempSync(
				path.join(fs.realpathSync(os.tmpdir()), "rspack-top-symlink-file-"),
			);
			const srcDir = path.join(root, "src");
			const v1Dir = path.join(root, "pkg-v1");
			const v2Dir = path.join(root, "pkg-v2");
			const v1File = path.join(v1Dir, "dep.js");
			const v2File = path.join(v2Dir, "dep.js");
			const depLink = path.join(srcDir, "dep.js");
			const distDir = path.join(root, "dist");
			const bundlePath = path.join(distDir, "bundle.cjs");

			writeAged(
				path.join(srcDir, "index.js"),
				'module.exports = require("./dep.js");\n',
			);
			writeAged(v1File, 'module.exports = "v1";\n');
			writeAged(v2File, 'module.exports = "v2";\n');
			fs.symlinkSync(v1File, depLink);
			agePaths(v1Dir, v2Dir, srcDir, depLink);

			const compiler = rspack({
				context: srcDir,
				mode: "development",
				devtool: false,
				target: "node",
				entry: "./index.js",
				resolve: { symlinks: false },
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
				await session.waitForBuilds(1, "initial top-level file symlink build");
				expect(exported).toBe("v1");
				await session.waitForScan(v1File, "initial file symlink scan");

				const beforeRetarget = session.builds;
				const tmpLink = path.join(srcDir, ".dep-next");
				fs.symlinkSync(v2File, tmpLink);
				fs.renameSync(tmpLink, depLink);
				await session.waitForBuilds(
					beforeRetarget + 1,
					"rebuild after retargeting top-level file symlink to v2",
				);
				expect(exported).toBe("v2");
				await sleep(150);

				const beforeEditV2 = session.builds;
				fs.writeFileSync(v2File, 'module.exports = "v2-edited";\n');
				await session.waitForBuilds(
					beforeEditV2 + 1,
					"rebuild after editing retargeted top-level file target v2",
				);
				expect(exported).toBe("v2-edited");
				await sleep(150);

				const buildsAfterV2 = session.builds;
				fs.writeFileSync(v1File, 'module.exports = "v1-stale";\n');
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
		name: "top-level-directory-symlink-retarget",
		description:
			"should dynamically rebind a top-level symlinked context dependency after retargeting",
		skip: SKIP_WINDOWS,
		async run() {
			const root = fs.mkdtempSync(
				path.join(fs.realpathSync(os.tmpdir()), "rspack-top-symlink-dir-"),
			);
			const srcDir = path.join(root, "src");
			const v1Dir = path.join(root, "pkg-v1");
			const v2Dir = path.join(root, "pkg-v2");
			const linkedDir = path.join(srcDir, "linked");
			const distDir = path.join(root, "dist");
			const bundlePath = path.join(distDir, "bundle.cjs");

			writeAged(
				path.join(srcDir, "index.js"),
				'const ctx = require.context("./linked", true, /\\.js$/);\nmodule.exports = ctx.keys().sort().map(key => ctx(key));\n',
			);
			writeAged(path.join(v1Dir, "a.js"), 'module.exports = "V1-A";\n');
			writeAged(path.join(v2Dir, "x.js"), 'module.exports = "V2-X";\n');
			fs.symlinkSync(v1Dir, linkedDir);
			agePaths(v1Dir, v2Dir, srcDir, linkedDir);

			const compiler = rspack({
				context: srcDir,
				mode: "development",
				devtool: false,
				target: "node",
				entry: "./index.js",
				resolve: { symlinks: false },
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
				await session.waitForBuilds(1, "initial top-level dir symlink build");
				expect(exported).toEqual(["V1-A"]);
				await session.waitForScan(
					path.join(v1Dir, "a.js"),
					"initial top-level dir symlink scan",
				);

				const beforeRetarget = session.builds;
				const tmpLink = path.join(srcDir, ".linked-next");
				fs.symlinkSync(v2Dir, tmpLink);
				fs.renameSync(tmpLink, linkedDir);
				await session.waitForBuilds(
					beforeRetarget + 1,
					"rebuild after retargeting top-level dir symlink to v2",
				);
				expect(exported).toEqual(["V2-X"]);
				await sleep(150);

				const beforeAddV2 = session.builds;
				fs.writeFileSync(
					path.join(v2Dir, "y.js"),
					'module.exports = "V2-Y";\n',
				);
				await session.waitForBuilds(
					beforeAddV2 + 1,
					"rebuild after creating file inside retargeted top-level dir v2",
				);
				expect(exported).toEqual(["V2-X", "V2-Y"]);
				await sleep(150);

				const buildsAfterV2 = session.builds;
				fs.writeFileSync(
					path.join(v1Dir, "stale.js"),
					'module.exports = "V1-STALE";\n',
				);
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
		name: "top-level-file-symlink-target-dir-delete-and-recreate",
		description:
			"should recover watching a top-level file symlink after its external target directory is deleted and recreated",
		skip: SKIP_WINDOWS,
		async run() {

			const root = fs.realpathSync(
				fs.mkdtempSync(path.join(os.tmpdir(), "rspack-top-file-recover-")),
			);
			const srcDir = path.join(root, "src");
			const extPkg = path.join(root, "ext", "pkg");
			const realFile = path.join(extPkg, "real.txt");
			const linkedFile = path.join(srcDir, "linked.txt");
			const loaderPath = path.join(srcDir, "read-loader.cjs");
			const distDir = path.join(root, "dist");
			const bundlePath = path.join(distDir, "bundle.cjs");

			fs.mkdirSync(srcDir, { recursive: true });
			writeAged(realFile, "V1");
			fs.symlinkSync(realFile, linkedFile);
			writeAged(
				loaderPath,
				`const fs = require("node:fs");
module.exports = function () {
	const file = ${JSON.stringify(linkedFile)};
	this.addDependency(file);
	const value = fs.existsSync(file) ? fs.readFileSync(file, "utf8") : "ABSENT";
	return "module.exports = " + JSON.stringify(value) + ";";
};
`,
			);
			writeAged(
				path.join(srcDir, "index.js"),
				'module.exports = require("./trigger.fixture");\n',
			);
			writeAged(path.join(srcDir, "trigger.fixture"), "trigger");
			agePaths(linkedFile);
			await sleep(250);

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
				module: {
					rules: [{ test: /\.fixture$/, use: loaderPath }],
				},
				experiments: { nativeWatcher: true },
			});

			let exported;
			const session = startCompilerWatch(compiler, () => {
				delete require.cache[require.resolve(bundlePath)];
				exported = require(bundlePath);
			});

			try {
				await session.waitForBuilds(1, "initial top-level file recovery build");
				expect(exported).toBe("V1");
				await session.waitForScan(
					realFile,
					"initial top-level file target scan",
				);

				const beforeDelete = session.builds;
				fs.rmSync(extPkg, { recursive: true, force: true });
				await session.waitForBuilds(
					beforeDelete + 1,
					"rebuild after deleting external target directory",
				);
				expect(exported).toBe("ABSENT");
				await sleep(150);

				const beforeRecreate = session.builds;
				fs.mkdirSync(extPkg, { recursive: true });
				await sleep(150);
				fs.writeFileSync(realFile, "V2");
				await session.waitForBuilds(
					beforeRecreate + 1,
					"rebuild after recreating external target directory and file",
				);
				expect(exported).toBe("V2");
				await sleep(150);

				const beforeEdit = session.builds;
				fs.writeFileSync(realFile, "V3");
				await session.waitForBuilds(
					beforeEdit + 1,
					"rebuild after editing recreated top-level file target",
				);
				expect(exported).toBe("V3");
			} finally {
				await session.close();
				fs.rmSync(root, { recursive: true, force: true });
			}
		},
	},
	{
		name: "top-level-directory-symlink-target-dir-delete-and-recreate",
		description:
			"should recover watching a top-level directory symlink after its external target directory is deleted and recreated",
		skip: SKIP_WINDOWS,
		async run() {

			const root = fs.realpathSync(
				fs.mkdtempSync(path.join(os.tmpdir(), "rspack-top-dir-recover-")),
			);
			const srcDir = path.join(root, "src");
			const extPkg = path.join(root, "ext", "pkg");
			const linkedDir = path.join(srcDir, "linked-dir");
			const loaderPath = path.join(srcDir, "dir-loader.cjs");
			const distDir = path.join(root, "dist");
			const bundlePath = path.join(distDir, "bundle.cjs");

			fs.mkdirSync(srcDir, { recursive: true });
			writeAged(path.join(extPkg, "a.txt"), "A1");
			fs.symlinkSync(extPkg, linkedDir);
			writeAged(
				loaderPath,
				`const fs = require("node:fs");
const path = require("node:path");
module.exports = function () {
	const dir = ${JSON.stringify(linkedDir)};
	this.addContextDependency(dir);
	let entries = [];
	if (fs.existsSync(dir)) {
		entries = fs.readdirSync(dir).sort().map((name) => name + ":" + fs.readFileSync(path.join(dir, name), "utf8"));
	}
	return "module.exports = " + JSON.stringify(entries) + ";";
};
`,
			);
			writeAged(
				path.join(srcDir, "index.js"),
				'module.exports = require("./trigger.fixture");\n',
			);
			writeAged(path.join(srcDir, "trigger.fixture"), "trigger");
			agePaths(linkedDir);
			await sleep(250);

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
				module: {
					rules: [{ test: /\.fixture$/, use: loaderPath }],
				},
				experiments: { nativeWatcher: true },
			});

			let exported;
			const session = startCompilerWatch(compiler, () => {
				delete require.cache[require.resolve(bundlePath)];
				exported = require(bundlePath);
			});

			try {
				await session.waitForBuilds(1, "initial top-level dir recovery build");
				expect(exported).toEqual(["a.txt:A1"]);
				await session.waitForScan(
					path.join(extPkg, "a.txt"),
					"initial top-level dir target scan",
				);

				const beforeDelete = session.builds;
				fs.rmSync(extPkg, { recursive: true, force: true });
				await session.waitForBuilds(
					beforeDelete + 1,
					"rebuild after deleting external context target dir",
				);
				expect(exported).toEqual([]);
				await sleep(150);

				const beforeRecreate = session.builds;
				fs.mkdirSync(extPkg, { recursive: true });
				await session.waitForBuilds(
					beforeRecreate + 1,
					"rebuild after recreating empty external context target dir",
				);
				expect(exported).toEqual([]);
				await sleep(150);

				const beforeAddB = session.builds;
				fs.writeFileSync(path.join(extPkg, "b.txt"), "B1");
				await session.waitForBuilds(
					beforeAddB + 1,
					"rebuild after adding b.txt inside recreated external context target dir",
				);
				expect(exported).toEqual(["b.txt:B1"]);
				await sleep(150);

				const beforeEdit = session.builds;
				fs.writeFileSync(path.join(extPkg, "b.txt"), "B2");
				await session.waitForBuilds(
					beforeEdit + 1,
					"rebuild after editing b.txt inside recreated top-level dir target",
				);
				expect(exported).toEqual(["b.txt:B2"]);
			} finally {
				await session.close();
				fs.rmSync(root, { recursive: true, force: true });
			}
		},
	},
];
