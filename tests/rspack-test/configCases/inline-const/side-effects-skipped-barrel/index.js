import { state } from "./state.js";
import { PAGE_SIZE } from "./barrel.js";
import { LIMIT } from "./outer.js";

const source = require("fs").readFileSync(__filename, "utf-8");

it("should run the module providing an inlined import through a skipped barrel", () => {
  expect([PAGE_SIZE, PAGE_SIZE]).toEqual([20, 20]);
  expect(state.config).toBe(true);
  expect(source).toMatch(/inlined export \.PAGE_SIZE \*\/20/);
});

it("should run the module providing an inlined re-export through a skipped barrel", () => {
  expect(LIMIT).toBe(10);
  expect(state.outer).toBe(true);
  expect(state.settings).toBe(true);
  expect(source).toMatch(/inlined export [^*]*\*\/10/);
});
