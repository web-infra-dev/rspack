import { Color } from "./enum";

const generated = /** @type {string} */ (require("fs").readFileSync(__filename, "utf-8"));

it("should inline non-const enums when rules share the swc-loader options object", () => {
  // START:A
  expect(Color.Red).toBe("red");
  // END:A
  const block = generated.match(/\/\/ START:A([\s\S]*)\/\/ END:A/)[1];
  expect(block.includes(`((/* inlined export .Color.Red */"red")).toBe("red")`)).toBe(true);
})
