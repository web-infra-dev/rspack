import actual from 'mapped:payload';
import kept from 'keeppath:payload';
import { button } from './button.module.css';
import { button as mappedButton } from 'mappedcss:button';
import mappedInlineText from 'mappedcss:button?inline';

it('should handle scheme vs schemeless raw overrides correctly', () => {
  expect(actual).toBe(42);
  expect(kept).toBe(99);
  expect(() => require('fixture:payload')).toThrow(/Unhandled scheme/);
});

it('should share css local ident for schemeless raw overrides pointing to the same file', () => {
  const selector = new RegExp(`\\.${button.replace(/[-]/g, '\\-')}\\s*\\{`);
  expect(mappedButton).toBe(button);
  expect(mappedInlineText).toMatch(selector);
});
