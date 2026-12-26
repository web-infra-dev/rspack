import { Color } from "./enum";
import { Shape } from "./shape";

it("should read Object.prototype members of an inlined enum", () => {
  expect(Color.Red).toBe("red");
  expect(Color.hasOwnProperty("Red")).toBe(true);
  expect(Color.toString()).toBe("[object Object]");
});

it("should keep the enum when an Object.prototype member is read without a call", () => {
  expect(Shape.Circle).toBe("circle");
  expect(typeof Shape.toString).toBe("function");
});
