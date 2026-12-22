import { rs } from '@rstest/core';

// Valid forms must not trigger expression-position errors.
rs.mock('./foo', () => ({ value: 'valid' }));
const validHoisted = rs.hoisted(() => 'valid');

// 1. Concise arrow callbacks
const runUnmock = () => rs.unmock('./foo');
const nestedConcise = rs.hoisted(() => rs.mock('./foo', () => ({ value: 1 })));

// 2. Mixed multi-declarator statement
const a = rs.hoisted(() => 1),
  b = rs.mock('./foo', () => ({ value: 2 }));

// 3. CommonJS hoisted mock APIs in expressions
const reqMock = rs.mockRequire('./foo', () => ({ value: 3 }));
const reqUnmock = () => rs.unmockRequire('./foo');

// 4. Sequence expression at statement level
void 0, rs.mock('./foo', () => ({ value: 4 }));

// 5. Global rstest binding in expression position
const globalExprMock = rstest.mock('./foo', () => ({ value: 'global' }));

// 6. Expression-position rs.hoisted calls
const chained = rs.hoisted(() => ({ value: 5 })).value;
let assigned;
assigned = rs.hoisted(() => 6);
const lazyHoisted = () => rs.hoisted(() => 7);
export default rs.hoisted(() => 8);

export {
  a,
  assigned,
  b,
  chained,
  globalExprMock,
  lazyHoisted,
  nestedConcise,
  reqMock,
  reqUnmock,
  runUnmock,
  validHoisted,
};
