import { EventEmitter, once } from "node:events";
import fs from "node:fs";
import { createRequire } from "node:module";
import os from "node:os";
import path from "node:path";
import { setTimeout as sleep } from "node:timers/promises";

const require = createRequire(import.meta.url);
const { NativeWatcher } = createRequire(require.resolve("@rspack/core"))(
	"@rspack/binding"
);

async function run(operation) {
	const dir = fs.mkdtempSync(
		path.join(fs.realpathSync(os.tmpdir()), "rename-parity-")
	);
	const filename = "index.js";
	const backupName = `${filename}.map`;
	const file = path.join(dir, filename);
	const backup = path.join(dir, backupName);
	const replacement = path.join(dir, "replacement.js");
	fs.writeFileSync(file, "old");
	fs.writeFileSync(replacement, "new");
	const mtime = new Date(
		Date.now() + (operation.endsWith("future") ? 60000 : -60000)
	);
	fs.utimesSync(file, mtime, mtime);
	if (operation.includes("same")) fs.utimesSync(replacement, mtime, mtime);
	const files = [file];
	const missing = [];
	if (operation === "rename") missing.push(backup);
	if (operation === "directory") {
		fs.mkdirSync(path.join(dir, "staged/nested"), { recursive: true });
		fs.writeFileSync(path.join(dir, "staged/nested/child.js"), "child");
		missing.push(path.join(dir, "modules/nested/child.js"));
	}
	// The JS predicate defers the stat until synchronous renames have finished.
	const native = new NativeWatcher({
		aggregateTimeout: 500,
		ignored: () => false
	});
	const events = new EventEmitter();
	const waitFor = event =>
		once(events, event, { signal: AbortSignal.timeout(5000) });
	const batches = [];
	const normalize = values =>
		[...values].map(p => path.relative(dir, p)).sort();
	try {
		const initial = waitFor("batch");
		native.watch(
			[files, []],
			[[], []],
			[missing, []],
			0n, // Include past mtimes in the initial batch.
			(err, batch) => {
				if (err) return events.emit("error", err);
				batches.push({
					changed: normalize(batch.changedFiles),
					removed: normalize(batch.removedFiles)
				});
				events.emit("batch");
			},
			event => {
				if (event.kind === "remove" && event.path === file) {
					events.emit("remove");
				}
			}
		);
		await initial;
		batches.length = 0;
		if (operation === "directory") {
			fs.renameSync(path.join(dir, "staged"), path.join(dir, "modules"));
		} else {
			// Restore as soon as native observes the removal, within its aggregate window.
			const removal = operation.includes("observed") && waitFor("remove");
			if (operation.startsWith("recreate")) fs.unlinkSync(file);
			else fs.renameSync(file, backup);
			if (removal) await removal;
			if (operation.startsWith("replace") || operation.startsWith("recreate"))
				fs.renameSync(replacement, file);
			if (operation.startsWith("roundtrip")) fs.renameSync(backup, file);
		}
		await sleep(1500);
		// Pin Watchpack's expected batches without coupling two independent timers.
		if (operation === "rename") {
			expect(batches).toEqual([{ changed: [backupName], removed: [filename] }]);
		} else if (operation === "directory") {
			expect(batches).toEqual([
				{ changed: [path.join("modules", "nested", "child.js")], removed: [] }
			]);
		} else if (
			operation === "replace-same-immediate" ||
			operation === "roundtrip-immediate"
		) {
			expect(batches).toEqual([]);
		} else {
			expect(batches).toEqual([{ changed: [filename], removed: [] }]);
		}
	} finally {
		await native.close();
		fs.rmSync(dir, { recursive: true, force: true });
	}
}

/** @type {import("@rspack/test-tools").TCompilerCaseConfig[]} */
export default [
	"rename",
	"replace-new-immediate",
	"replace-same-immediate",
	"replace-new-observed",
	"replace-same-observed",
	"roundtrip-immediate",
	"roundtrip-observed",
	"replace-same-immediate-future",
	"roundtrip-immediate-future",
	"recreate-same-immediate-future",
	"directory"
].map(operation => ({
	name: operation,
	description: `should aggregate ${operation} like watchpack`,
	run: () => run(operation)
}));
