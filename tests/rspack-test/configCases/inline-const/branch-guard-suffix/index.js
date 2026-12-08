import { flag } from "./constants";
import { a } from "./a";
import { b } from "./b";
import { c } from "./c";
import { d } from "./d";

it("should keep the else branch when the guard reads a property of an inlined boolean", () => {
  let out;
  if (flag.foo) {
    out = a.name;
  } else {
    out = b.name;
  }
  expect(out).toBe("b");
});

it("should keep the then branch when the guard negates a property of an inlined boolean", () => {
  let out;
  if (!flag.foo) {
    out = c.name;
  } else {
    out = d.name;
  }
  expect(out).toBe("c");
});
