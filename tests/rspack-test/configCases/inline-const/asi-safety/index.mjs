import { a } from "./a.mjs";
import b, { text } from "./b.mjs";
import { inc } from "./live.mjs";
import cjs from "./cjs-consumer.cjs";
import { parenthesizedDefault } from "./default-import.js";

it("should preserve ASI boundaries when inlining exports", () => {
  {
    a
    b
  }
  {
    a
    text.toString()
  }
  let branch = 0;
  if (false) a
  else b
  if (false) a
  else branch = b;

  function earlyReturn() {
    return
    b
  }

  expect(a).toBe(1);
  expect(b).toBe(2);
  expect(branch).toBe(2);
  expect(inc()).toBe(1);
  expect(earlyReturn()).toBe(undefined);
  expect(cjs.run()).toBe(2);
});

it("should not add a semicolon inside a parenthesized statement", () => {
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
  expect(cjs.parenthesized()).toBe(2);
  expect(parenthesizedDefault()).toBe(2);
});
