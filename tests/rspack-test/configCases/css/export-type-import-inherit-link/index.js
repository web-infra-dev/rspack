import { condParent } from "./cond-parent.module.css";
import "./plain-parent.css";

const getStyles = () =>
  Array.from(document.getElementsByTagName("style")).map((s) => s.textContent);

const getLinkedCss = () =>
  Array.from(document.getElementsByTagName("link"))
    .map((l) => l.sheet.css)
    .join("\n");

it("should inherit link exportType across @import and preserve CSS cascade order", () => {
  expect(condParent).toContain("condParent");

  // `@import` from link parents inherits `link`, so the child renders into the
  // linked CSS stylesheet in source order rather than a late `<style>` tag.
  expect(getStyles().filter((css) => css.includes("color: purple"))).toHaveLength(
    0,
  );
  expect(getStyles().filter((css) => css.includes("color: navy"))).toHaveLength(
    0,
  );

  const linkedCss = getLinkedCss();
  expect(linkedCss).toContain("@layer components");
  expect(linkedCss).toContain("@media print");
  const childCondIndex = linkedCss.indexOf("color: purple");
  const parentCondIndex = linkedCss.indexOf("color: black");
  expect(childCondIndex).toBeGreaterThanOrEqual(0);
  expect(childCondIndex).toBeLessThan(parentCondIndex);

  const plainChildIndex = linkedCss.indexOf("color: navy");
  const plainParentIndex = linkedCss.indexOf("color: olive");
  expect(plainChildIndex).toBeGreaterThanOrEqual(0);
  expect(plainChildIndex).toBeLessThan(plainParentIndex);
});
