import config from "./config.cjs";

it("should see added and inherited keys on a CommonJS default import", () => {
  config.extra = 2;
  expect("extra" in config).toBe(true);
  expect("valueOf" in config).toBe(true);
  expect("flag" in config).toBe(true);
  expect("missing" in config).toBe(false);
  expect("extra" in config && config.extra).toBe(2);
});
