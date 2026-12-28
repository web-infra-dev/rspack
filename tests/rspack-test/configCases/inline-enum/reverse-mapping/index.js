import { Color, Mixed } from "./enum";

it("should support reverse mapping of numeric enums", () => {
  expect(Color[2]).toBe("Blue");
  expect(Color[Color.Red]).toBe("Red");
  expect(Mixed[0]).toBe("A");
});

it("should still inline forward mapping", () => {
  expect(Color.Red).toBe(1);
  expect(Mixed.B).toBe("b");
});
