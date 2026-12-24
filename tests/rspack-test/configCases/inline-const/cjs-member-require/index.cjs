it("should run a module with side effects when a member is read from require()", () => {
  const name = require("./setup").name;
  expect(name).toBe("app");
  expect(globalThis.cjsMemberRequireReady).toBe(true);
});
