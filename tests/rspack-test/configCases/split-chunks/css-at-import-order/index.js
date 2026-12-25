import './app.css';
import { uiLib } from 'ui-lib';

it('should execute initial css-at-import-order bundle', () => {
  expect(uiLib).toBe('ui-lib');
});
