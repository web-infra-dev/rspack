import { Color } from "./enum";

it("should read Object.prototype members of an inlined enum", () => {
  expect(Color.Red).toBe("red");
  expect(Color.hasOwnProperty("Red")).toBe(true);
  expect(Color.toString()).toBe("[object Object]");
});
