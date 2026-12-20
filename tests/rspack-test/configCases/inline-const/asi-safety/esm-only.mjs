import { a } from "./a.mjs";
import b, { text } from "./b.mjs";

it("should preserve ASI boundaries for inlined exports in modern-module", () => {
  {
    a
    b
  }
  {
    a
    text.toString()
  }
  expect(a).toBe(1);
  expect(b).toBe(2);
  expect(text).toBe("hi");
});
