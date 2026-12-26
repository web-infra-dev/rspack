import { readFileSync } from "fs";
import { join } from "path";
import { a } from "./a.module.css";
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
