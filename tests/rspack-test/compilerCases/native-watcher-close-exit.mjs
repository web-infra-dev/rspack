import { spawn } from "node:child_process";
import fs from "node:fs";
import { createRequire } from "node:module";
import os from "node:os";
import path from "node:path";
import { pathToFileURL } from "node:url";

const require = createRequire(import.meta.url);
const rspackCoreEntry = pathToFileURL(require.resolve("@rspack/core")).href;

/** @type {import("@rspack/test-tools").TCompilerCaseConfig} */
export default {
	description:
		"should exit the Node process cleanly after closing nativeWatcher on a multi-directory build",
	async run() {
		const root = fs.mkdtempSync(
			path.join(os.tmpdir(), "rspack-native-watcher-close-exit-"),
		);
		try {
			const entry = path.join(root, "index.js");
			const imports = [];
			const names = [];
			for (let d = 0; d < 500; d++) {
				const sub = path.join(root, `dir${d}`);
				fs.mkdirSync(sub);
				fs.writeFileSync(path.join(sub, "mod.js"), `export const v = ${d};\n`);
				imports.push(`import { v as v${d} } from "./dir${d}/mod.js";`);
				names.push(`v${d}`);
			}
			fs.writeFileSync(
				entry,
				`${imports.join("\n")}\nconsole.log(${names.join(",")});\n`,
			);

			const script = `
import path from "node:path";
import { rspack } from ${JSON.stringify(rspackCoreEntry)};

const root = ${JSON.stringify(root)};
const compiler = rspack({
	mode: "development",
	context: root,
	entry: path.join(root, "index.js"),
	output: { path: path.join(root, "dist") },
	experiments: { nativeWatcher: true },
});

const watching = compiler.watch({}, () => {});
await new Promise((resolve, reject) => {
	compiler.hooks.done.tap("first", resolve);
	compiler.hooks.failed.tap("first", reject);
});
await new Promise((resolve, reject) =>
	watching.close((err) => (err ? reject(err) : resolve())),
);
await new Promise((resolve, reject) =>
	compiler.close((err) => (err ? reject(err) : resolve())),
);
console.log("closed");
`;

			const child = spawn(
				process.execPath,
				["--input-type=module", "-e", script],
				{
					stdio: ["ignore", "pipe", "pipe"],
				},
			);
			let stdout = "";
			let stderr = "";
			child.stdout.on("data", (chunk) => {
				stdout += chunk.toString();
			});
			child.stderr.on("data", (chunk) => {
				stderr += chunk.toString();
			});

			const result = await new Promise((resolve, reject) => {
				const timer = setTimeout(() => {
					child.kill("SIGKILL");
					reject(
						new Error(
							`Process hung after watching.close() + compiler.close()\nstdout:\n${stdout}\nstderr:\n${stderr}`,
						),
					);
				}, 15_000);
				child.on("error", (err) => {
					clearTimeout(timer);
					reject(err);
				});
				child.on("close", (code, signal) => {
					clearTimeout(timer);
					resolve({ code, signal });
				});
			});

			expect(result).toEqual({ code: 0, signal: null });
			expect(stdout).toContain("closed");
		} finally {
			fs.rmSync(root, { recursive: true, force: true });
		}
	},
};
