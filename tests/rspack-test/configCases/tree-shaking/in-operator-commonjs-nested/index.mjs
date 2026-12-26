import fs from "node:fs";
import data from "./data.cjs";

it("should keep all keys of a checked nested object", () => {
  expect(["flag" in data.nested, "toString" in data.nested, "other" in data.nested]).toEqual([
    true,
    true,
    false,
  ]);
});

it("should drop the other exports of the CommonJS module", () => {
  const source = fs.readFileSync(__filename, "utf-8");
  expect(source).not.toMatch(/unused[-]marker/);
});
