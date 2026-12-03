const never = false;

if (never) {
  require("./invalid-wildcard.module.css");
  require("./invalid-custom-disabled.module.css");
  require("./invalid-dashed-disabled.module.css");
}

it("should report pure-mode errors for non-local view-transition selectors", () => {
  expect(never).toBe(false);
});
