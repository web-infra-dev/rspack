export { value } from "quoted";

it("should escape quotes in re-export requests", async () => {
  const mod = await import(/* webpackIgnore: true */ "./main.mjs");

  expect(mod.value).toBe("hello");
});
