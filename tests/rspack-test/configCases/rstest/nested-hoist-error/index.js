import { rs } from '@rstest/core';

// 1. rs.mock inside rs.hoisted (declarator form)
const a = rs.hoisted(() => {
  rs.mock('./foo', () => ({ value: 1 }));
});

// 2. rs.unmock, rs.mockRequire, rs.unmockRequire, and standalone rs.hoisted inside standalone rs.hoisted
rs.hoisted(() => {
  rs.unmock('./foo');
  rs.mockRequire('./bar', () => ({ value: 2 }));
  rs.unmockRequire('./bar');
  rs.hoisted(() => 3);
});

// 3. rs.mock and multi-declarator rs.hoisted inside rs.mock
rs.mock('./foo', () => {
  rs.mock('./bar', () => ({ value: 4 }));
  const x = rs.hoisted(() => 5),
    y = rs.hoisted(() => 6);
  return { value: x + y };
});

// 4. Reverse walk-order: inner rs.mock in an earlier declarator of a hoisted statement
const helper = () => {
    rs.mock('./foo', () => ({ value: 7 }));
  },
  afterHelper = rs.hoisted(() => 8);

// 5. rs.mock inside the second declarator of a multi-declarator rs.hoisted statement
const first = rs.hoisted(() => 9),
  second = rs.hoisted(() => {
    rs.mock('./bar', () => ({ value: 10 }));
  });

export { a, afterHelper, first, helper, second };
