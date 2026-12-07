import fs from "node:fs";
import { createRequire } from "node:module";
import os from "node:os";
import path from "node:path";
import { setTimeout as sleep } from "node:timers/promises";

const require = createRequire(import.meta.url);
const { rspack } = require("@rspack/core");
const deps = (paths) =>
	Object.assign([...paths], { added: paths, removed: [] });

async function waitFor(predicate) {
	const deadline = Date.now() + 5000;
	while (!predicate()) {
		expect(Date.now() < deadline).toBe(true);
		await sleep(10);
	}
}

/** @type {import("@rspack/test-tools").TCompilerCaseConfig} */
export default {
	name: "context-only",
	description:
		"should report the deleted directory and null mtime on both watcher interfaces",
	async run() {
		const source = fs.mkdtempSync(
			path.join(fs.realpathSync(os.tmpdir()), "rspack-nested-context-remove-"),
		);
		const child = path.join(source, "child");
		const scanned = path.join(source, "scanned.js");
		fs.mkdirSync(child);
		fs.writeFileSync(scanned, "0");
		const compiler = rspack({
			context: source,
			mode: "development",
			experiments: { nativeWatcher: true },
		});
		const native = compiler.watchFileSystem;
		const handle = native.watch(
			deps([]),
			deps([source, child]),
			deps([]),
			Date.now(),
			{},
			(error) => expect(error).toBe(null),
			() => {},
		);
		try {
			// Only the context scan can discover this unregistered file.
			await waitFor(() => native.getTimeInfoEntries().has(scanned));
			const removals = [native, native.watcher].map((watcher) => {
				const paths = new Set();
				watcher.on("change", (file, mtime) => {
					if (mtime === null) paths.add(file);
				});
				return paths;
			});
			fs.rmdirSync(child);
			// Deliver the removal even on platforms that only watch the directory's contents.
			native.triggerEvent("remove", child);
			await waitFor(() => removals.every((paths) => paths.size > 0));
			for (const paths of removals) expect([...paths]).toEqual([child]);
		} finally {
			handle.close();
			await new Promise((resolve, reject) =>
				compiler.close((error) => (error ? reject(error) : resolve())),
			);
			fs.rmSync(source, { recursive: true, force: true });
		}
	},
};
