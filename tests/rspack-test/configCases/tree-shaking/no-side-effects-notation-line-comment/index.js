import "./call";
import { foo13 } from "./decl";
import foo19 from "./default-arrow";
import { unusedExportedPure, usedObj } from "./included";

const fs = require("fs");

// @__NO_SIDE_EFFECTS__
function localPure() {
  globalThis.__LOCAL_SHOULD_BE_DROPPED__ = true;
}

// @__NO_SIDE_EFFECTS__ prose comment must not mark this function pure
function notAnnotated() {
  globalThis.__NOT_ANNOTATED_CALLED__ = true;
}

export const preceding = 42; // @__NO_SIDE_EFFECTS__
function afterTrailingComment() {
  globalThis.__AFTER_TRAILING_COMMENT_CALLED__ = true;
}

const unused1 = foo13();
const unused2 = foo19();
const unused3 = unusedExportedPure();
const unusedLocal = localPure();
const unusedNotAnnotated = notAnnotated();
const unusedAfterTrailingComment = afterTrailingComment();

it("should support single-line @__NO_SIDE_EFFECTS__ and #__NO_SIDE_EFFECTS__ comments", () => {
  expect(usedObj.value).toBe(42);
  expect(globalThis.__NOT_ANNOTATED_CALLED__).toBe(true);
  expect(globalThis.__AFTER_TRAILING_COMMENT_CALLED__).toBe(true);
  delete globalThis.__NOT_ANNOTATED_CALLED__;
  delete globalThis.__AFTER_TRAILING_COMMENT_CALLED__;
  // Only entry `./index.js`, `./included.js`, and external `fs` should remain;
  // `./call.js`, `./decl.js`, and `./default-arrow.js` must be completely tree-shaken.
  expect(Reflect.ownKeys(__webpack_modules__).length).toBe(3);
  const sep = globalThis.__NO_SUCH_SEP__ || "_";
  const content = fs.readFileSync(__filename, "utf-8");
  expect(content).not.toContain(["__UNUSED_EXPORTED", "PURE_DROPPED__"].join(sep));
  expect(content).not.toContain(["__INTERNAL_INCLUDED", "PURE_DROPPED__"].join(sep));
  expect(content).not.toContain(["__LOCAL_SHOULD_BE", "DROPPED__"].join(sep));
});
