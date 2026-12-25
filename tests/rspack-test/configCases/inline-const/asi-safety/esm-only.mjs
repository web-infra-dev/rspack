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

it("should not add a semicolon inside a parenthesized callee or object in modern-module", () => {
  let count = 0
  count++
  (a.toString)()
  count++
  (text)?.length
  count++
  (text?.toString)()
  expect(count).toBe(3);
});

it("should not add a semicolon after a comma in modern-module", () => {
  function* gen() {
    yield 1
    , a
  }
  expect(Array.from(gen())).toEqual([1]);
});

it("should add a semicolon after a directive in modern-module", () => {
  function act() {
    "use server"
    text.trim()
    return "done";
  }
  expect(act()).toBe("done");
});
