import queryA from './style.custom?variant=a';
import queryB from './style.custom?variant=b';
import inlineValue from './inline.custom';
import aliasValue from './alias.custom';
import modeValue from './mode.js';
import nonSerializable from './non-serializable.js';
import './plain.css';
import cssStyles from './app.module.css';
import './plain.less';
import lessStyles from './app.module.less';

it('should preserve loader outputs and CSS Modules locals when reusing loader cache', () => {
  expect(queryA).toBe('?variant=a');
  expect(queryB).toBe('?variant=b');
  expect(inlineValue).toBe('inline-cached');
  expect(aliasValue).toBe('from-alias');
  expect(modeValue).toBe('development');
  expect(nonSerializable).toBe('non-serializable');
  expect(cssStyles.btn).toBe('app-module__btn');
  expect(lessStyles.card).toBe('app-module__card');
});
