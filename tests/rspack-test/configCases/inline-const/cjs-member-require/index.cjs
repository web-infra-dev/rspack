it("should run a module with side effects when a member is read from require()", () => {
  const name = require("./setup").name;
  expect(name).toBe("app");
  expect(globalThis.cjsMemberRequireReady).toBe(true);
});

it("should keep the receiver of a call on an inlined export", () => {
  expect(require("./setup").name.toUpperCase()).toBe("APP");
});

it("should still inline the export in ESM importers", () => {
  const { read } = require("./esm");
  expect(read()).toBe(false);
  expect(require("./flags").DEBUG).toBe(false);
  expect(Object.keys(__webpack_modules__).some((id) => id.includes("cold"))).toBe(false);
});
