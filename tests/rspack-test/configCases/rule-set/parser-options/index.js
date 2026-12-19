import css from "./style.css";
import inherited from "./data.json";
import overridden from "./data.json?override";

it("keeps eager imports when a nested rule has an empty parser", async () => {
  expect(__STATS__.chunks).toHaveLength(1);
  expect((await import("./lazy.js")).default).toBe(42);
});

it("inherits CSS text exports and lets oneOf disable URL handling", () => {
  expect(css).toContain("missing.png");
});

it("keeps a custom JSON parser until a later rule replaces it", () => {
  expect(inherited.source).toBe("parent");
  expect(overridden.source).toBe("child");
});
