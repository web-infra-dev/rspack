import { safe } from "./library.js";
import { flag } from "./data.js";

it("should read the CommonJS getter only in the public entry", async () => {
  expect(safe).toBe(1);
  expect(flag).toBe(true);
  const data = await import(/* webpackIgnore: true */ "./data.mjs");
  expect(data.value).toBe(42);
  await expect(import(/* webpackIgnore: true */ "./library.mjs")).rejects.toThrow("entry only");
});
