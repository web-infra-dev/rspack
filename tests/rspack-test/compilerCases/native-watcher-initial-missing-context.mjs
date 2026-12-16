import fs from "node:fs";
import { createRequire } from "node:module";
import os from "node:os";
import path from "node:path";
import { setTimeout as sleep } from "node:timers/promises";

const require = createRequire(import.meta.url);
const { NativeWatcher } = createRequire(require.resolve("@rspack/core"))(
	"@rspack/binding",
);

async function waitFor(predicate) {
	const deadline = Date.now() + 5000;
	while (!predicate() && Date.now() < deadline) await sleep(10);
	expect(predicate()).toBe(true);
}

const scenarios = [
	{ name: "nested-context", nested: true },
	{ name: "standalone-context" },
	{ name: "file-in-context", nested: true, file: true },
];

/** @type {import("@rspack/test-tools").TCompilerCaseConfig[]} */
export default scenarios.map((scenario) => ({
	name: scenario.name,
	description: `should preserve the initial removal of a missing ${scenario.name}`,
	async run() {
		const root = fs.mkdtempSync(
			path.join(fs.realpathSync(os.tmpdir()), "rspack-initial-missing-"),
		);
		const source = path.join(root, "src");
		const child = path.join(source, "child");
		fs.mkdirSync(source);
		const past = new Date(Date.now() - 60_000);
		fs.utimesSync(source, past, past);
		await sleep(2100);
		const files = scenario.file ? [child] : [];
		const directories = [
			...(scenario.nested ? [source] : []),
			...(scenario.file ? [] : [child]),
		];
		const native = new NativeWatcher({ aggregateTimeout: 50 });
		const events = [];
		const batches = [];
		native.watch(
			[files, []],
			[directories, []],
			[[], []],
			BigInt(Date.now()),
			(error, batch) => {
				expect(error).toBe(null);
				batches.push({
					changedFiles: batch.changedFiles,
					removedFiles: batch.removedFiles,
					raw: [...events],
				});
			},
			(event) => events.push({ kind: event.kind, path: event.path }),
		);
		try {
			await waitFor(() =>
				batches.some((batch) => batch.removedFiles.includes(child)),
			);
			const expectRemoval = (raw) => {
				expect(raw.length).toBeGreaterThan(0);
				for (const event of raw)
					expect(event).toEqual({ kind: "remove", path: child });
			};
			expectRemoval(events);
			expect([
				...new Set(batches.flatMap((batch) => batch.removedFiles)),
			]).toEqual([child]);
			for (const batch of batches) {
				if (batch.removedFiles.includes(child)) expectRemoval(batch.raw);
			}
			// Native scans already invalidate the parent; preserve that aggregate.
			expect([
				...new Set(batches.flatMap((batch) => batch.changedFiles)),
			]).toEqual(scenario.nested ? [source] : []);
			expect(fs.existsSync(child)).toBe(false);
		} finally {
			await native.close();
			fs.rmSync(root, { recursive: true, force: true });
		}
	},
}));
