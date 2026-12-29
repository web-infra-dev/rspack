import fs from "node:fs";
import data from "./data.cjs";
import json from "./data.json";
import { marker } from "./marker.mjs";
import mode from "./mode.cjs";
import proto from "./proto.cjs";

it("should only keep the checked key of the exports object", () => {
  const source = fs.readFileSync(__filename, "utf-8");
  expect(["flag" in data, "flag" in json]).toEqual([true, true]);
  expect(["flag" in proto, "toString" in proto]).toEqual([true, false]);
  expect(source).not.toMatch(/unused[-]marker/);
});

it("should not rename another export to a checked key", () => {
  // `longName` would be renamed to `a`.
  expect([data.longName, json.longName]).toEqual(["long", "long"]);
  expect(["a" in data, "a" in json]).toEqual([false, false]);
});

it("should drop a branch for a key the namespace of this mode does not have", () => {
  const source = fs.readFileSync(__filename, "utf-8");
  let value = "flag" in mode;
  if ("other" in mode) value = marker;
  expect(value).toBe(true);
  expect(source).not.toMatch(/unused[-]marker/);
});
