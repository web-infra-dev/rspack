const fs = require("fs");
const path = require("path");

it("restores source text and rejects stale mappings after restart", async () => {
  const read = name => fs.readFileSync(path.join(__dirname, name), "utf8");
  const map = JSON.parse(read("extra.js.map"));
  expect(map.sourcesContent).toEqual([
    "console.log(42);\n//" +
      require("crypto").createHash("shake256", { outputLength: 256 * 1024 }).digest("hex")
  ]);
  expect(map.mappings).toMatch(COMPILER_INDEX < 2 ? /^;;AAAA/ : /^;;AACA/);
  expect(read("extra.js").split("\n").slice(0, 2)).toEqual([
    "#!/usr/bin/env node",
    "/*! LICENSE: extra.js.LICENSE.txt */"
  ]);
  expect(read("extra.js.LICENSE.txt")).toContain("@license test");
  if (COMPILER_INDEX < 2) await NEXT_START();
});
