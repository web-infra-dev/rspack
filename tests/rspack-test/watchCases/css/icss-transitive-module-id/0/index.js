import { readFileSync } from "fs";
import { join } from "path";
import { a } from "./a.module.css";
import { aJs } from "./a-js.module.css";
import { version } from "./trigger.js";

it("should update transitive inlined CSS module [id] when leaf ID changes", () => {
  const expectedCId = WATCH_STEP === "0" ? "cid-v1" : "cid-v2";
  expect(version).toBe(Number(WATCH_STEP));
  const classes = a.split(" ");
  expect(classes).toHaveLength(3);
  expect(classes[2]).toBe(`${expectedCId}-c`);
  const css = readFileSync(join(__dirname, "style.css"), "utf-8");
  expect(css).toContain(`.${expectedCId}-c {`);
});

it("should update transitive runtime JS require ID when leaf JS module ID changes", () => {
  const classes = aJs.split(" ");
  expect(classes).toHaveLength(3);
  expect(classes[2]).toBe("js-token");
  const expectedTokId = WATCH_STEP === "0" ? "tok-v1" : "tok-v2";
  const staleTokId = WATCH_STEP === "0" ? "tok-v2" : "tok-v1";
  const aJsModuleId = require.resolveWeak("./a-js.module.css");
  const aJsFactory = String(__webpack_modules__[aJsModuleId]);
  expect(aJsFactory).toContain(`__webpack_require__("${expectedTokId}")`);
  expect(aJsFactory).not.toContain(`__webpack_require__("${staleTokId}")`);
});
