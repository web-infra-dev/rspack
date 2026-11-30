import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { rspack } from "@rspack/core";

function options(parent, entry, index) {
	const context = path.join(parent, `folder-${index}`);

	fs.mkdirSync(context, { recursive: true });
	fs.writeFileSync(
		path.join(context, entry),
		'new Worker(new URL("./one.js", import.meta.url));new Worker(new URL("./two.js", import.meta.url));'
	);
	fs.writeFileSync(path.join(context, "one.js"), 'postMessage("one");');
	fs.writeFileSync(path.join(context, "two.js"), 'postMessage("two");');

	return {
		context,
		mode: "production",
		target: "web",
		entry: `./${entry}`,
		output: { path: path.join(context, "dist") },
		optimization: { minimize: false, chunkIds: "natural" }
	};
}

function run(compiler) {
	return new Promise((resolve, reject) => {
		compiler.run((error, stats) => {
			compiler.close(() => {
				if (error || stats.hasErrors()) return reject(error ?? stats.toString());

				resolve(file => fs.readFileSync(path.join(compiler.outputPath, file), "utf8"));
			});
		});
	});
}

function layered(context) {
	fs.writeFileSync(
		path.join(context, "index.js"),
		'new Worker(new URL("./worker.js", import.meta.url));'
	);
	fs.writeFileSync(
		path.join(context, "worker.js"),
		"postMessage(__webpack_runtime_id__);"
	);

	return {
		context,
		mode: "production",
		target: "web",
		entry: {
			a: { import: "./index.js", layer: path.join(context, "layers/a") },
			b: { import: "./index.js", layer: "./layers/a" }
		},
		output: { path: path.join(context, "dist") },
		optimization: { minimize: false, chunkIds: "natural" }
	};
}

const folders = ["index.js", "index.mjs"].map(entry => {
	const outputs = [];
	let parent;

	return {
		description: `should give worker chunks the same ids in any project folder (${entry})`,
		options() {
			parent = fs.mkdtempSync(path.join(fs.realpathSync(os.tmpdir()), "rspack-"));

			return options(parent, entry, 0);
		},
		async build() {
			for (let index = 0; index < 12; index++) {
				outputs.push((await run(rspack(options(parent, entry, index))))("0.js"));
			}

			fs.rmSync(parent, { force: true, recursive: true });
		},
		async check() {
			expect(new Set(outputs).size).toBe(1);
		}
	};
});

let context;
let runtimes;

/** @type {import('@rspack/test-tools').TCompilerCaseConfig[]} */
export default [
	...folders,
	{
		description: "should keep the workers of two layers on their own runtimes",
		options() {
			context = fs.mkdtempSync(path.join(fs.realpathSync(os.tmpdir()), "rspack-"));

			return layered(context);
		},
		async build() {
			const read = await run(rspack(layered(context)));

			runtimes = ["0.js", "1.js"].map(
				file => read(file).match(/__webpack_require__\.j = (.+);/)[1]
			);
			fs.rmSync(context, { force: true, recursive: true });
		},
		async check() {
			expect(new Set(runtimes).size).toBe(2);
		}
	}
];
