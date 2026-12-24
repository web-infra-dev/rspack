import "./entry.module.css";
import { cycleA } from "./cycle-a.module.css";
import { jsToken } from "./tokens.js";

const fs = require("fs");
const path = require("path");

function countOccurrences(text, needle) {
  return text.split(needle).length - 1;
}

it("should inherit enclosing @import render conditions on ICSS imports and deduplicate by module identity", () => {
  expect(jsToken).toBe("js-token");
  expect(globalThis.__icssRenderCondTokensEval).toBe(1);

  const css = fs.readFileSync(
    path.resolve(__dirname, `bundle${__STATS_I__}.css`),
    "utf-8"
  );

  expect(countOccurrences(css, "color: coral")).toBe(2);
  expect(countOccurrences(css, "color: gold")).toBe(2);
  expect(countOccurrences(css, "rgb(1, 2, 3)")).toBe(1);
  expect(countOccurrences(css, "color: darkred")).toBe(1);
  expect(countOccurrences(css, "color: navy")).toBe(1);
  expect(countOccurrences(css, "color: black")).toBe(1);

  expect(css).toMatch(
    /@media print\s*\{\s*@media \(min-width: 600px\)\s*\{\s*\.nested\s*\{[^}]*color: gold[^}]*\}\s*\}\s*\}/
  );
  expect(css).toMatch(
    /@media print\s*\{\s*\.shared\s*\{[^}]*color: coral[^}]*\}\s*\}/
  );
  expect(css).toMatch(
    /@media print\s*\{\s*:root\s*\{[^}]*--accent:\s*rgb\(1, 2, 3\)[^}]*\}\s*\}/
  );
  expect(css).toMatch(
    /@media screen\s*\{\s*@supports \(display: grid\)\s*\{\s*@layer theme\s*\{\s*@media \(min-width: 600px\)\s*\{\s*\.nested\s*\{[^}]*color: gold[^}]*\}\s*\}\s*\}\s*\}\s*\}/
  );
  expect(css).toMatch(
    /@media screen\s*\{\s*@supports \(display: grid\)\s*\{\s*@layer theme\s*\{\s*\.shared\s*\{[^}]*color: coral[^}]*\}\s*\}\s*\}\s*\}/
  );
});

it("should terminate and reuse ancestor modules across mixed @import and ICSS cycles", () => {
  expect(cycleA).toBe("cycleA");

  const css = fs.readFileSync(
    path.resolve(__dirname, `bundle${__STATS_I__}.css`),
    "utf-8"
  );

  expect(countOccurrences(css, "color: tomato")).toBe(1);
  expect(countOccurrences(css, "color: steelblue")).toBe(1);
  expect(countOccurrences(css, "color: olive")).toBe(1);
  expect(countOccurrences(css, "color: teal")).toBe(1);

  expect(css).toMatch(
    /@media print\s*\{\s*\.cycleB\s*\{[^}]*color: steelblue[^}]*\}\s*\}/
  );
  expect(css).toMatch(
    /@media screen\s*\{\s*\.layerCycleA\s*\{[^}]*color: olive[^}]*\}\s*\}/
  );
  expect(css).toMatch(
    /@media screen\s*\{\s*@layer\s*\{\s*\.layerCycleB\s*\{[^}]*color: teal[^}]*\}\s*\}\s*\}/
  );
});
