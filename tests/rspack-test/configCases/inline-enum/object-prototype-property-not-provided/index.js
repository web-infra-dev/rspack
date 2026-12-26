import { Color, json, ns } from "./barrel";

it("should report members that are not provided", () => {
  // Namespace objects do not inherit from Object.prototype, see errors.mjs
  expect(() => [
    ns.hasOwnProperty("value"),
    json.hasOwnProperty("value"),
    Color.Purple,
  ]).toBeTypeOf("function");
});
