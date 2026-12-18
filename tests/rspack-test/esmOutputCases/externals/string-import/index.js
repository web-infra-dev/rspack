import { "a-b" as value, external_data_mjs_a_b as other } from "data";

export const result = [value, other];

it("should keep a string import distinct from an export named like its alias", async () => {
  const mod = await import(/* webpackIgnore: true */ "./main.mjs");

  expect(mod.result).toEqual([42, 100]);
});
