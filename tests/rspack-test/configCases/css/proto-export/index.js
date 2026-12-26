import cycle from './cycle.module.css';
import sheetDefault from './sheet.module.css';
import * as sheetReexport from './sheet-reexport.module.css';
import styles from './style.module.css';
import * as textStyles from './text.module.css';

it('should define own __proto__ data property without mutating prototype', () => {
  expect(Object.getPrototypeOf(styles)).toBe(Object.prototype);
  expect(Object.prototype.hasOwnProperty.call(styles, '__proto__')).toBe(true);
  expect(styles.__proto__).toBe('style.module___proto__');
  expect(styles.button).toBe('style.module_button');

  expect(Object.getPrototypeOf(textStyles)).toBe(Object.prototype);
  expect(Object.prototype.hasOwnProperty.call(textStyles, '__proto__')).toBe(
    true,
  );
  expect(textStyles.__proto__).toBe('text.module___proto__');
  expect(textStyles.button).toBe('text.module_button');
  expect(textStyles.default).toContain('.text\\.module___proto__');

  expect(Object.getPrototypeOf(sheetReexport)).toBe(Object.prototype);
  expect(Object.prototype.hasOwnProperty.call(sheetReexport, '__proto__')).toBe(
    true,
  );
  expect(sheetReexport.__proto__).toBeInstanceOf(CSSStyleSheet);
  expect(sheetReexport.__proto__).toBe(sheetDefault);
  expect(sheetReexport.wrapper).toBe('sheet-reexport.module_wrapper');

  expect(Object.getPrototypeOf(cycle)).toBe(Object.prototype);
  expect(Object.prototype.hasOwnProperty.call(cycle, '__proto__')).toBe(true);
  expect(() => cycle.__proto__).not.toThrow();
});
