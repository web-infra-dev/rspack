import mainCss, { first, second } from "./main.module.css";
import composedOnlyCss, { composedOnly } from "./composed-only.module.css";
import conditionalCss from "./conditional.module.css";

function getCssText(value) {
  if (EXPORT_TYPE === "css-style-sheet") {
    expect(value).toBeInstanceOf(CSSStyleSheet);
    return value._cssText;
  }
  expect(typeof value).toBe("string");
  return value;
}

it("should inline composed and ICSS-imported CSS in cascade order", () => {
  expect(first).toBe("first y js-token");
  expect(second).toBe("second x leaf y first y js-token");
  expect(composedOnly).toBe("composedOnly x leaf");
  expect(globalThis.__textComposesJsEval).toBe(1);

  expect(getCssText(mainCss)).toMatchFileSnapshotSync(
    `${__SNAPSHOT__}/main.txt`
  );
  expect(getCssText(composedOnlyCss)).toMatchFileSnapshotSync(
    `${__SNAPSHOT__}/composed-only.txt`
  );
  expect(getCssText(conditionalCss)).toMatchFileSnapshotSync(
    `${__SNAPSHOT__}/conditional.txt`
  );
});
