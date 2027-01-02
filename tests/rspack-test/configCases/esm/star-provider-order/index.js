import { x } from "./a.js";

it("keeps the first star provider when another name forms a cycle", () => {
  expect(x).toBe(1);
});
