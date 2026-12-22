import * as defaultStyles from "./default.module.css";
import {
  overlay,
  modalRoot,
  spaceGlobal,
  localBtn,
  both,
  aliasOne,
  composedFromGlobal,
  nestedGlobal,
  importedAlias,
  "escaped:class" as escapedClass,
  "--dashed-global" as dashedGlobal,
} from "./auto.module.css";
import * as plainStyles from "./plain.css";
import * as globalStyles from "./global.css";
import * as pureStyles from "./pure.module.css";
import defaultImportStyles from "./default-import.module.css";
import * as camelOnlyStyles from "./camel-only.module.css";

const fs = require("fs");
const path = require("path");

it("should snapshot exported objects for exportGlobals", () => {
  expect({
    defaultStyles,
    autoStyles: {
      overlay,
      modalRoot,
      spaceGlobal,
      localBtn,
      both,
      aliasOne,
      composedFromGlobal,
      nestedGlobal,
      importedAlias,
      "escaped:class": escapedClass,
      "--dashed-global": dashedGlobal,
    },
    plainStyles,
    globalStyles,
    pureStyles,
    defaultImportStyles,
    camelOnlyStyles,
  }).toMatchFileSnapshotSync(path.join(__SNAPSHOT__, "exports.txt"));
});

it("should keep global selectors unmodified and preserve unused global rules in css", () => {
  const css = fs.readFileSync(
    path.resolve(__dirname, `bundle${__STATS_I__}.css`),
    "utf-8"
  );

  expect(css).toContain(".overlay");
  expect(css).toContain("#modal-root");
  expect(css).toContain(".space-global");
  expect(css).toContain(".unused-global");
  expect(css).toContain(".global-overlay");
  expect(css).toContain("#global-modal");
  expect(css).toContain(".global__scoped-button");

  if (IS_PROD) {
    // Unused local selectors are removed by removeUnusedLocalIdents, while
    // unused global selectors must stay in the stylesheet.
    expect(css).not.toContain("unused-local");
  }
});
