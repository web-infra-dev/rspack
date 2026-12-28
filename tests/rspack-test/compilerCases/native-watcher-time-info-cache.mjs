import path from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { createGCTracker } from "@rspack/test-tools/helper/lifecycle";

/** @type {import("@rspack/test-tools").TCompilerCaseConfig} */
export default {
  description: "should release native path arrays even when snapshots are first read after close",
  options() {
    return { experiments: { nativeWatcher: true } };
  },
  async build(context, compiler) {
    const watcher = compiler.watchFileSystem.getNativeWatcher({});
    const file = path.join(compiler.context, "watched-file.txt");
    const directory = compiler.context;
    const collect = () => watcher.collectTimeInfoEntries();
    let snapshot;
    try {
      watcher.watch(
        [[file], []], [[directory], []], [[], []],
        BigInt(Date.now()), () => {}, () => {}
      );
      for (let i = 0; i < 200; i++) {
        const { fileTimestamps, directoryTimestamps } = collect();
        if (
          fileTimestamps.entries.some(row => row.path === file && row.timestamp) &&
          directoryTimestamps.entries.some(row => row.path === directory)
        ) {
          snapshot = collect();
          break;
        }
        await sleep(10);
      }
    } finally {
      await watcher.close();
    }
    expect(snapshot).toBeDefined();

    const tracker = createGCTracker();
    // The materializer slices the missing paths off its private path array.
    const tracked = [];
    const slice = Array.prototype.slice;
    try {
      Array.prototype.slice = function (...args) {
        if (Array.isArray(this) && (this.includes(file) || this.includes(directory))) {
          const label = this.includes(file) ? "file paths" : "directory paths";
          tracked.push(label);
          tracker.track(this, label);
        }
        return slice.apply(this, args);
      };
      void snapshot.fileTimestamps;
      void snapshot.directoryTimestamps;
    } finally {
      Array.prototype.slice = slice;
    }

    expect(tracked).toEqual(["file paths", "directory paths"]);
    await tracker.waitForCollection("file paths", 30);
    await tracker.waitForCollection("directory paths", 30);
    expect(snapshot.fileTimestamps.entries.some(row => row.path === file)).toBe(true);
    expect(snapshot.directoryTimestamps.entries.some(row => row.path === directory)).toBe(true);
    expect(collect().fileTimestamps.entries).toHaveLength(0);
  }
};
