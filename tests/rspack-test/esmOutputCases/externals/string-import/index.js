import { "a-b" as value } from "data";

export const result = value + 1;

it("should bind a string-named external import to a valid local", async () => {
  const mod = await import(/* webpackIgnore: true */ "./main.mjs");

  expect(mod.result).toBe(43);
});
