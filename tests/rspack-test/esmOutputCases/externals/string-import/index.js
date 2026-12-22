import { "a-b" as value, external_data_mjs_a_b as other } from "data";

export { value } from "quoted";
export const result = [value, other];

it("should separate string import aliases and escape re-export requests", async () => {
  const mod = await import(/* webpackIgnore: true */ "./main.mjs");

  expect(mod.result).toEqual([42, 100]);
  expect(mod.value).toBe("hello");
});
