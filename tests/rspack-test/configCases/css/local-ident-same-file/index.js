import { button } from './button.module.css';
import inlineText, { button as inlineButton } from './button.module.css?inline';
import pageText from './page.css?inline';
import sheet from './button.module.css' with { type: 'css' };
import { button as hashLocalRegular } from './button.module.css?hash-local-regular';
import { button as hashLocal } from './button.module.css?hash-local';
import * as withQueryAndFragment from './button.module.css?q#f';
import * as style0 from './Comp.vue.module.css?vue&type=style&index=0!=!./vue-style-loader.cjs!./Comp.vue?index=0';
import * as style1 from './Comp.vue.module.css?vue&type=style&index=1!=!./vue-style-loader.cjs!./Comp.vue?index=1';
import * as data1 from 'data:text/css,.button{content:"?1"}';
import * as data2 from 'data:text/css,.button{content:"?2"}';
import * as virtualA from './virtual-loader.cjs!?virtual-a';
import * as virtualB from './virtual-loader.cjs!?virtual-b';

const selector = new RegExp(`\\.${button.replace(/[-]/g, '\\-')}\\s*\\{`);
const sheetText = () =>
  Array.from(sheet.cssRules, (rule) => rule.cssText).join('\n');

if (SAME_NAMES) {
  it('should name a class the same when imported with a query', () => {
    expect(inlineButton).toBe(button);
    expect(inlineText).toMatch(selector);
  });

  it('should name a class the same when imported as a stylesheet', () => {
    expect(sheetText()).toMatch(selector);
  });

  it('should name a class the same when @imported into a text import', () => {
    expect(pageText).toMatch(selector);
  });
} else {
  it("should name a class per module when the name holds a module's own id", () => {
    expect(button).toMatch(/-button$/);
    expect(inlineText).toMatch(/-button\s*\{/);
    expect(inlineText).not.toMatch(selector);
  });
}

if (CHECK_EXTRA_TEMPLATES) {
  it('should hash resource path without query or fragment while preserving template placeholders', () => {
    expect(hashLocal).toBe(hashLocalRegular);
    expect(hashLocal).toMatch(/^button-/);
    expect(withQueryAndFragment.button).toBe('./button.module.css?q#f__button');
  });
}

it('should keep matchResource, scheme URIs, and query-only virtual modules distinct', () => {
  expect(style0.red).toBeTruthy();
  expect(style1.red).toBeTruthy();
  expect(style0.red).not.toBe(style1.red);

  expect(data1.button).toBeTruthy();
  expect(data2.button).toBeTruthy();
  expect(data1.button).not.toBe(data2.button);

  expect(virtualA.button).toBeTruthy();
  expect(virtualB.button).toBeTruthy();
  expect(virtualA.button).not.toBe(virtualB.button);
});
