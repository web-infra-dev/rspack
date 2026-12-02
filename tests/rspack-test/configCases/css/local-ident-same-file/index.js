import { button } from './button.module.css';
import inlineText from './button.module.css?inline';
import pageText from './page.css?inline';
import sheet from './button.module.css' with { type: 'css' };
import * as match0 from './match.module.css?index=0!=!./button.module.css?match=0';
import * as match1 from './match.module.css?index=1!=!./button.module.css?match=1';
import * as data1 from 'data:text/css,.button{content:"?1"}';
import * as data2 from 'data:text/css,.button{content:"?2"}';
import * as virtualA from './virtual-loader.cjs!?virtual-a';
import * as virtualB from './virtual-loader.cjs!?virtual-b';

const selector = new RegExp(`\\.${button.replace(/[-]/g, '\\-')}\\s*\\{`);
const sheetText = () =>
  Array.from(sheet.cssRules, (rule) => rule.cssText).join('\n');

if (SAME_NAMES) {
  it('should name a class the same when imported with a query', () => {
    expect(inlineText).toMatch(selector);
  });

  it('should name a class the same when imported as a stylesheet', () => {
    expect(sheetText()).toMatch(selector);
  });

  it('should name a class the same when @imported into a text import', () => {
    expect(pageText).toMatch(selector);
  });

  it('should keep matchResource, scheme URIs, and query-only virtual modules distinct', () => {
    expect(match0.button).toBeTruthy();
    expect(match1.button).toBeTruthy();
    expect(match0.button).not.toBe(match1.button);

    expect(data1.button).toBeTruthy();
    expect(data2.button).toBeTruthy();
    expect(data1.button).not.toBe(data2.button);

    expect(virtualA.button).toBeTruthy();
    expect(virtualB.button).toBeTruthy();
    expect(virtualA.button).not.toBe(virtualB.button);
  });
} else {
  it("should name a class per module when the name holds a module's own id", () => {
    expect(button).toMatch(/-button$/);
    expect(inlineText).toMatch(/-button\s*\{/);
    expect(inlineText).not.toMatch(selector);
  });
}
