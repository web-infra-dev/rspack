import { read } from "./lib.cjs";
import { provided } from "./provider.js";
export const result = provided();

it("should register shared CommonJS factories before evaluating their importers", async () => {
  for (const file of ["./main.mjs", "./reversed.mjs"]) {
    const entry = await import(/* webpackIgnore: true */ file);
    expect(entry.value).toBe(42);
    expect(entry.result).toBe(100);
    expect(read()).toBe(100);
  }
});
