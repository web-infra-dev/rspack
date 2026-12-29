import path from "node:path";
import { setTimeout as sleep } from "node:timers/promises";

const deps = paths => Object.assign([...paths], { added: paths, removed: [] });

/** @type {import("@rspack/test-tools").TCompilerCaseConfig} */
export default {
  description: "should keep native time info snapshots independent without parsing JSON",
  options() {
    return { experiments: { nativeWatcher: true } };
  },
  async build(context, compiler) {
    const fs = compiler.watchFileSystem;
    const file = path.join(compiler.context, "watched-file.txt");
    const missing = path.join(compiler.context, "missing-🌲.js");
    const replacement = path.join(compiler.context, "missing-🌏.js");
    const options = { aggregateTimeout: 10000 };
    const handle = fs.watch(
      deps([file]), deps([]), deps([missing]), Date.now(), options, () => {}, () => {}
    );
    const watcher = fs.getNativeWatcher(options);
    const collect = () => watcher.collectTimeInfoEntries();
    const waitFor = async target => {
      for (let i = 0; i < 200; i++) {
        const { entries, missing } = collect().fileTimestamps;
        if (entries.some(row => row.path === file && row.timestamp) && missing.includes(target)) return;
        await sleep(10);
      }
      throw new Error(`Missing timestamp for ${target}`);
    };
    try {
      await waitFor(missing);
      const delayed = collect();
      const first = collect().fileTimestamps;
      first.entries.find(row => row.path === file).path = "mutated";
      first.missing.length = 0;
      const second = collect();
      const parse = JSON.parse;
      let parses = 0;
      try {
        JSON.parse = (...args) => {
          parses++;
          return parse(...args);
        };
        void second.fileTimestamps;
        void second.directoryTimestamps;
      } finally {
        JSON.parse = parse;
      }
      expect(parses).toBe(0);
      expect(second.fileTimestamps.missing).toContain(missing);
      expect(second.fileTimestamps.entries.some(row => row.path === file)).toBe(true);

      watcher.watch([[], []], [[], []], [[replacement], [missing]], BigInt(Date.now()), () => {}, () => {});
      await waitFor(replacement);
      const latest = collect();
      await watcher.close();
      expect(latest.fileTimestamps.missing).toContain(replacement);
      expect(latest.fileTimestamps.missing).not.toContain(missing);
      expect(delayed.fileTimestamps.missing).toContain(missing);
      expect(delayed.fileTimestamps.missing).not.toContain(replacement);
    } finally {
      handle.close();
    }
  }
};
