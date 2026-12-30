import shared from "shared";

it("should keep unique names and disambiguate duplicate and empty short names", () => {
  expect(module.id).toBe("./index.js");
  expect(shared).toBe("esm");
  expect(require("shared")).toBe("commonjs");
  const ids = Object.keys(__webpack_modules__);
  expect(ids.filter(id => id.startsWith("shared?"))).toHaveLength(2);
  expect(require("ignored")).toEqual({});
  expect(require.resolve("ignored")).toMatch(/^\?[0-9a-f]+$/);
});
