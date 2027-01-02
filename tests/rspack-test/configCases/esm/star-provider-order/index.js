import { x } from "./a.js";
import { x as left } from "./left.js";
import { x as right } from "./right.js";

it("keeps the first star provider when another name forms a cycle", () => {
  expect(x).toBe(1);
});

it("keeps a path to the leaf when several stars can switch providers together", () => {
  expect([left, right]).toEqual([1, 1]);
});
