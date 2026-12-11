import fs from "node:fs";
import path from "node:path";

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
			compiler.outputFileSystem = fs;
			prepare?.(context.getDist(name), context);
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
	})
];
