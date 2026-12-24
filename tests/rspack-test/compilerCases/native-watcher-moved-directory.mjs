import fs from "node:fs";
import { createRequire } from "node:module";
import os from "node:os";
import path from "node:path";
import { setTimeout as sleep } from "node:timers/promises";

const require = createRequire(import.meta.url);
const coreRequire = createRequire(require.resolve("@rspack/core"));
const { NativeWatcher } = coreRequire("@rspack/binding");

async function waitFor(predicate) {
	const deadline = Date.now() + 5000;
	while (!predicate() && Date.now() < deadline) await sleep(10);
	expect(predicate()).toBe(true);
}

/** @type {import("@rspack/test-tools").TCompilerCaseConfig[]} */
export default ["files", "missing"].map((dependency) => ({
	name: dependency,
	description: `should immediately report ${dependency} when a directory moves into place`,
	async run() {
		const root = fs.mkdtempSync(
			path.join(fs.realpathSync(os.tmpdir()), "rspack-moved-"),
		);
		const watched = path.join(root, "watched");
		const staging = path.join(root, "staging");
		const destination = path.join(watched, "new");
		const ready = path.join(watched, "ready.js");
		const names = ["a.js", "nested/b.js"];
		const children = names.map((name) => path.join(destination, name));
		const ignored = path.join(destination, "ignored.js");
		const unregistered = path.join(destination, "unregistered.js");
		const past = new Date(Date.now() - 10_000);
		fs.mkdirSync(watched);
		fs.mkdirSync(path.join(staging, "nested"), { recursive: true });
		fs.writeFileSync(ready, "0");
		fs.utimesSync(ready, past, past);
		for (const name of [...names, "ignored.js", "unregistered.js"]) {
			const file = path.join(staging, name);
			fs.writeFileSync(file, "0");
			fs.utimesSync(file, past, past);
		}
		const files = [
			ready,
			...(dependency === "files" ? [...children, ignored] : []),
		];
		const missing = dependency === "missing" ? [...children, ignored] : [];
		const native = new NativeWatcher({
			aggregateTimeout: 50,
			ignored: ignored.replaceAll("\\", "/"),
		});
		const events = [];
		const batches = [];
		const changes = (events) =>
			new Set(
				events
					.filter((event) => event.kind === "change")
					.map((event) => event.path),
			);
		native.watch(
			[files, []],
			[[], []],
			[missing, []],
			BigInt(Date.now()),
			(error, batch) => {
				expect(error).toBe(null);
				batches.push({
					changes: batch.changedFiles,
					removals: batch.removedFiles,
					raw: changes(events),
				});
			},
			(event) => events.push(event),
		);
		try {
			await waitFor(() =>
				native
					.collectTimeInfoEntries()
					.fileTimestamps.entries.some((row) => row.path === ready),
			);
			fs.writeFileSync(ready, "1");
			await waitFor(() =>
				batches.some((batch) => batch.changes.includes(ready)),
			);
			events.length = 0;
			batches.length = 0;
			fs.renameSync(staging, destination);
			await waitFor(() =>
				children.every((child) =>
					batches.some((batch) => batch.changes.includes(child)),
				),
			);
			// A late ready.js notification can share the moved files' batch.
			const expectMovedFiles = (paths) => {
				const actual = new Set(paths);
				actual.delete(ready);
				expect(actual).toEqual(new Set(children));
			};
			expectMovedFiles(batches.flatMap((batch) => batch.changes));
			expectMovedFiles(changes(events));
			expect(batches.flatMap((batch) => batch.removals)).toEqual([]);
			for (const event of events) {
				expect(event.path).not.toBe(ignored);
				expect(event.path).not.toBe(unregistered);
			}
			for (const batch of batches) {
				for (const child of children) {
					if (batch.changes.includes(child))
						expect(batch.raw.has(child)).toBe(true);
				}
			}
		} finally {
			await native.close();
			fs.rmSync(root, { recursive: true, force: true });
		}
	},
}));
