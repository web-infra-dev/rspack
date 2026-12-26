import fs from "node:fs";
import data from "./data.cjs";
import json from "./data.json";

it("should only keep the checked key of the exports object", () => {
  const source = fs.readFileSync(__filename, "utf-8");
  expect(["flag" in data, "flag" in json]).toEqual([true, true]);
  expect(source).not.toMatch(/unused[-]marker/);
});

it("should not rename another export to a checked key", () => {
  // `longName` would be renamed to `a`.
  expect([data.longName, json.longName]).toEqual(["long", "long"]);
  expect(["a" in data, "a" in json]).toEqual([false, false]);
});
