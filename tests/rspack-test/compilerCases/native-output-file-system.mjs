import fs from "node:fs";
import path from "node:path";
import { rspack } from "@rspack/core";
import { closeCompiler } from "@rspack/test-tools/helper/lifecycle";

function outputCase({ name, description, clean = true, prepare, verify }) {
	return {
		description,
		options(context) {
			return {
				mode: "production",
				output: {
					path: context.getDist(name),
					filename: "bundle.js",
					clean,
					compareBeforeEmit: true
				}
			};
		},
		compiler(context, compiler) {
			// The compiler-case runner installs a mock file system by default.
			compiler.outputFileSystem = undefined;
			expect(compiler.outputFileSystem).toBe(fs);
			prepare?.(context.getDist(name), context, compiler);
		},
		check({ context }) {
			const outputPath = context.getDist(name);
			expect(fs.statSync(path.join(outputPath, "bundle.js")).isFile()).toBe(true);
			verify?.(outputPath, context);
		}
	};
}

/** @type {import('@rspack/test-tools').TCompilerCaseConfig[]} */
export default [
	outputCase({
		name: "missing/nested",
		description: "cleans and creates an output path that does not exist",
		prepare(outputPath) {
			expect(fs.existsSync(outputPath)).toBe(false);
		}
	}),
	outputCase({
		name: "file-at-output-path",
		description: "replaces a regular file at the output path",
		prepare(outputPath) {
			fs.mkdirSync(path.dirname(outputPath), { recursive: true });
			fs.writeFileSync(outputPath, "stale");
		}
	}),
	outputCase({
		name: "missing-with-keep",
		description: "accepts a missing output path with a clean keep rule",
		clean: { keep: "cache" },
		prepare(outputPath) {
			expect(fs.existsSync(outputPath)).toBe(false);
		}
	}),
	outputCase({
		name: "disappearing-directory",
		description: "cleans a tree when a directory disappears during traversal",
		clean: {
			keep(asset) {
				if (asset.endsWith("/gone")) {
					fs.rmdirSync(asset);
				}
				return false;
			}
		},
		prepare(outputPath) {
			fs.mkdirSync(path.join(outputPath, "gone"), { recursive: true });
		},
		verify(outputPath) {
			expect(fs.readdirSync(outputPath)).toEqual(["bundle.js"]);
		}
	}),
	outputCase({
		name: "linked-output-root",
		description: "cleans and emits through a symlink configured as the output path",
		clean: { keep: "keep.txt" },
		prepare(outputPath, context) {
			const target = context.getDist("linked-output-target");
			fs.mkdirSync(target, { recursive: true });
			fs.writeFileSync(path.join(target, "keep.txt"), "preserved");
			fs.writeFileSync(path.join(target, "stale.txt"), "stale");
			fs.symlinkSync(
				target,
				outputPath,
				process.platform === "win32" ? "junction" : "dir"
			);
		},
		verify(outputPath, context) {
			const target = context.getDist("linked-output-target");
			expect(fs.lstatSync(outputPath).isSymbolicLink()).toBe(true);
			expect(fs.readdirSync(target).sort()).toEqual(["bundle.js", "keep.txt"]);
			expect(fs.readFileSync(path.join(target, "keep.txt"), "utf8")).toBe("preserved");
		}
	}),
	outputCase({
		name: "links-with-keep",
		description: "removes output links without traversing their targets",
		clean: { keep: "keep" },
		prepare(outputPath, context) {
			const target = context.getDist("link-target");
			fs.mkdirSync(target, { recursive: true });
			fs.writeFileSync(path.join(target, "marker"), "keep");
			fs.mkdirSync(outputPath, { recursive: true });
			fs.symlinkSync(
				target,
				path.join(outputPath, "directory-link"),
				process.platform === "win32" ? "junction" : "dir"
			);
			if (process.platform !== "win32") {
				fs.symlinkSync(
					path.join(target, "missing"),
					path.join(outputPath, "dangling-link")
				);
			}
		},
		verify(outputPath, context) {
			expect(fs.readdirSync(outputPath)).toEqual(["bundle.js"]);
			expect(fs.readFileSync(context.getDist("link-target/marker"), "utf8")).toBe("keep");
		}
	}),
	outputCase({
		name: "write-only-output",
		description: "emits through a custom output file system that denies metadata reads",
		clean: { keep: "cache" },
		prepare(outputPath, _context, compiler) {
			fs.mkdirSync(outputPath, { recursive: true });
			fs.writeFileSync(path.join(outputPath, "stale"), "unreadable metadata");
			const writeOnly = Object.create(fs);
			const denyMetadata = (_name, callback) => {
				callback(Object.assign(new Error("Permission denied"), { code: "EACCES" }));
			};
			writeOnly.stat = denyMetadata;
			writeOnly.lstat = denyMetadata;
			compiler.outputFileSystem = writeOnly;
		},
		verify(outputPath) {
			expect(fs.readdirSync(outputPath).sort()).toEqual(["bundle.js", "stale"]);
		}
	}),
	outputCase({
		name: "pre-epoch-mtime",
		description: "compares output files with timestamps before the Unix epoch",
		clean: false,
		prepare(outputPath) {
			fs.mkdirSync(outputPath, { recursive: true });
			const outputFile = path.join(outputPath, "bundle.js");
			fs.writeFileSync(outputFile, "stale");
			const timestamp = new Date("1969-12-31T23:59:59Z");
			fs.utimesSync(outputFile, timestamp, timestamp);
		},
		verify(outputPath) {
			expect(fs.readFileSync(path.join(outputPath, "bundle.js"), "utf8")).not.toBe("stale");
		}
	}),
	{
		description: "does not write to disk when outputFileSystem is null and clean has a keep rule",
		options(context) {
			return {
				mode: "production",
				output: {
					path: context.getDist("no-output"),
					filename: "bundle.js",
					clean: { keep: "cache" }
				}
			};
		},
		compiler(context, compiler) {
			compiler.outputFileSystem = null;
			const events = [];
			context.setValue("emitEvents", events);
			compiler.hooks.emit.tap("NoOutput", () => {
				events.push("emit");
			});
			compiler.hooks.assetEmitted.tap("NoOutput", (filename, info) => {
				events.push(filename);
				expect(info.targetPath).toBe(context.getDist("no-output/bundle.js"));
				expect(info.content).toEqual(info.source.buffer());
			});
			compiler.hooks.afterEmit.tap("NoOutput", () => {
				events.push("afterEmit");
			});
		},
		check({ context, stats }) {
			expect(context.getValue("emitEvents")).toEqual(["emit", "bundle.js", "afterEmit"]);
			expect(stats.assets).toContainEqual(
				expect.objectContaining({ name: "bundle.js", emitted: true })
			);
			expect(fs.existsSync(context.getDist("no-output"))).toBe(false);
		}
	},
	{
		description: "preserves a plugin's output file system setting through initialization",
		async run() {
			const compiler = rspack({
				mode: "none",
				plugins: [
					compiler => {
						expect(compiler.outputFileSystem).toBe(fs);
						compiler.outputFileSystem = null;
					}
				]
			});
			try {
				expect(compiler.outputFileSystem).toBeNull();
				compiler.outputFileSystem = undefined;
				expect(compiler.outputFileSystem).toBe(fs);
			} finally {
				await closeCompiler(compiler);
			}
		}
	}
];
