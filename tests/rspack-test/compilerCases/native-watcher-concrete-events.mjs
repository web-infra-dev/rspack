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
	{ name: "create", kind: "create", count: 1, native: true },
	{
		name: "edit-and-create",
		kind: "create",
		count: 1,
		edit: true,
		native: true,
	},
	{ name: "remove", kind: "remove", count: 1 },
	{
		name: "delayed-create-after-delete",
		kind: "create",
		count: 1,
		absent: true,
	},
	{ name: "context-burst", kind: "create", count: 128 },
	{ name: "registered-burst", kind: "change", count: 2048, registered: true },
	{ name: "ignored-and-unrelated", filtered: true, edit: true, count: 0 },
];

/** @type {import("@rspack/test-tools").TCompilerCaseConfig[]} */
export default scenarios.map((scenario) => ({
	name: scenario.name,
	description: `should deliver concrete ${scenario.name} events while aggregating only dependencies`,
	async run() {
		const root = fs.mkdtempSync(
			path.join(fs.realpathSync(os.tmpdir()), "rspack-concrete-"),
		);
		const source = path.join(root, "src");
		fs.mkdirSync(source);
		const existing = path.join(source, "existing.js");
		const children = Array.from({ length: scenario.count }, (_, i) =>
			path.join(source, `${i}.js`),
		);
		const initialFiles = [
			existing,
			...(scenario.kind === "remove" || scenario.registered ? children : []),
		];
		const past = new Date(Date.now() - 10_000);
		for (const file of initialFiles) {
			fs.writeFileSync(file, "0");
			fs.utimesSync(file, past, past);
		}
		fs.utimesSync(source, past, past);
		const watchedFiles = scenario.registered ? initialFiles : [existing];
		const watchedDirectories = scenario.registered ? [] : [source];
		const ignored = path.join(source, "ignored");
		const watcher = new NativeWatcher({ aggregateTimeout: 50, ignored });
		const events = [];
		const changes = new Set();
		const removals = new Set();
		let concreteAtBatch = new Set();
		watcher.watch(
			[watchedFiles, []],
			[watchedDirectories, []],
			[[], []],
			1n, // Include the fixture files in the initial scan's events.
			(error, batch) => {
				expect(error).toBe(null);
				for (const file of batch.changedFiles) changes.add(file);
				for (const file of batch.removedFiles) removals.add(file);
				concreteAtBatch = new Set(
					events
						.filter((event) => event.kind === "change")
						.map((event) => event.path),
				);
			},
			(event) => events.push(event),
		);
		try {
			// FSEvents can deliver setup writes during startup. Drain the initial
			// aggregate before issuing the events this case checks.
			const initialChanges = [...watchedFiles, ...watchedDirectories];
			await waitFor(() => initialChanges.every((file) => changes.has(file)));
			events.length = 0;
			changes.clear();
			removals.clear();
			concreteAtBatch.clear();
			if (scenario.filtered) {
				fs.mkdirSync(ignored);
				for (const file of [
					path.join(ignored, "ignored.js"),
					path.join(root, "unrelated.js"),
				]) {
					fs.writeFileSync(file, "1");
					watcher.triggerEvent("create", file);
				}
			}
			for (const file of children) {
				if (scenario.kind === "remove") fs.unlinkSync(file);
				else if (!scenario.absent) fs.writeFileSync(file, "1");
				if (!scenario.native) watcher.triggerEvent(scenario.kind, file);
			}
			if (scenario.edit) {
				fs.writeFileSync(existing, "1");
				if (!scenario.native) watcher.triggerEvent("change", existing);
			}
			// Keep JS from draining callbacks while Rust processes the entire burst.
			Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 150);
			const expectedChanges = scenario.registered
				? children
				: [source, ...(scenario.edit ? [existing] : [])];
			// A directory-only FSEvent can produce a batch before its children arrive.
			await waitFor(
				() =>
					expectedChanges.every((file) => changes.has(file)) &&
					children.every((file) => concreteAtBatch.has(file)) &&
					(!scenario.edit || concreteAtBatch.has(existing)),
			);
			expect([...changes].sort()).toEqual([...expectedChanges].sort());
			expect([...removals]).toEqual([]);
			if (scenario.filtered) {
				// macOS FSEvents can report the watched directory itself after
				// the initial aggregate. Only it and the edited file may change.
				for (const event of events) {
					expect(event.kind).toBe("change");
					expect([existing, source]).toContain(event.path);
				}
			}
		} finally {
			await watcher.close();
			fs.rmSync(root, { recursive: true, force: true });
		}
	},
}));
