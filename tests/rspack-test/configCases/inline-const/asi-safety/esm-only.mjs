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

it("should not add a semicolon inside a parenthesized statement in modern-module", () => {
  let count = 0;
  const add = () => {
    count += 10;
  };

  count++
  (a && add())
  count++
  (a, add())
  count++
  (a), add()
  expect(count).toBe(33);
});
