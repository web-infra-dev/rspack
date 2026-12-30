import hasCache from "./dep.cjs";

it("should export the module cache when a rebuilt dependency starts using it", () => {
  expect(hasCache).toBe(WATCH_STEP === "1");
});
