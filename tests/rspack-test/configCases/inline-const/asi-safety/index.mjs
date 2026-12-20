import { a } from "./a.mjs";
import b, { text } from "./b.mjs";
import { inc } from "./live.mjs";
import cjs from "./cjs-consumer.cjs";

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
