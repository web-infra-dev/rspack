import textDefault, { foo } from "./text.module.css";
import * as textNs from "./text.module.css";
import sheetDefault, { bar } from "./sheet.module.css";
import * as sheetNs from "./sheet.module.css";

const cjsDefaultOnly = require("./cjs-default-only.module.css");

it("should keep JS default as stylesheet value when a .default class exists", () => {
  const [fooClass, defaultClass] = foo.split(" ");
  expect(typeof textDefault).toBe("string");
  expect(textDefault).toContain("color: red");
  expect(textDefault).toContain(`.${fooClass} {`);
  expect(textDefault).toContain(`.${defaultClass} {`);
  expect(textNs.default).toBe(textDefault);

  expect(sheetDefault).toBeInstanceOf(CSSStyleSheet);
  expect(sheetNs.default).toBe(sheetDefault);
  expect(
    Array.from(sheetDefault.cssRules).some((r) => r.selectorText === `.${bar}`),
  ).toBe(true);

  expect(typeof cjsDefaultOnly).toBe("object");
  expect(typeof cjsDefaultOnly.default).toBe("string");
  expect(cjsDefaultOnly.default).toContain("color: orange");
});
