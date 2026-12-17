const fs = require("fs");
const path = require("path");

it("restores minified source maps and invalidates them when only the input map changes", async () => {
  const read = name => fs.readFileSync(path.join(__dirname, name), "utf8");
  const map = JSON.parse(read("extra.js.map"));
  const changed = COMPILER_INDEX === 2;
  expect(map.sourcesContent).toEqual([changed ? "\nconsole.log(42);" : "console.log(42);"]);
  expect(map.mappings).toMatch(changed ? /^;;AACA/ : /^;;AAAA/);
  expect(read("extra.js").split("\n").slice(0, 2)).toEqual([
    "#!/usr/bin/env node",
    "/*! LICENSE: extra.js.LICENSE.txt */",
  ]);
  expect(read("extra.js.LICENSE.txt")).toContain("@license test");
  if (COMPILER_INDEX < 2) await NEXT_START();
});
