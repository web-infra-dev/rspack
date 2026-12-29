import { readFileSync } from "node:fs";
import { join } from "node:path";

let outputPath;

export default {
  findBundle(_index, options) {
    outputPath = options.output.path;
    return [];
  },
  checkStats(step) {
    const read = name => readFileSync(join(outputPath, name), "utf8");
    const shared = step !== "1";
    expect(read("runtime.mjs").includes(".cached =")).toBe(shared);
    expect(read("main.mjs").includes(".cached(")).toBe(shared);
    return true;
  },
};
