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

// 4. Reverse walk-order: rs.mock in an earlier sibling declarator of a hoisted statement
const helper = () => {
    rs.mock('./foo', () => ({ value: 7 }));
  },
  afterHelper = rs.hoisted(() => 8);

// 5. rs.mock inside the second declarator of a multi-declarator rs.hoisted statement
const first = rs.hoisted(() => 9),
  second = rs.hoisted(() => {
    rs.mock('./bar', () => ({ value: 10 }));
  });

// 6. Both sibling-declarator conflict and callback-nested conflict in the same declaration
const beforeHoisted = () => {
    rs.mock('./foo', () => ({ value: 11 }));
  },
  mixedHoisted = rs.hoisted(() => {
    rs.mock('./bar', () => ({ value: 12 }));
  });

// 7. Forward walk-order: rs.mock in a later sibling declarator of a hoisted statement
const hoistedFirst = rs.hoisted(() => 13),
  afterHoisted = () => {
    rs.mock('./foo', () => ({ value: 14 }));
  };

// 8. Three-level nesting should report each inner call once without duplicate diagnostics
rs.mock('./foo', () => {
  rs.mock('./bar', () => {
    rs.mock('./foo', () => ({ value: 15 }));
  });
});

export {
  a,
  afterHelper,
  afterHoisted,
  beforeHoisted,
  first,
  helper,
  hoistedFirst,
  mixedHoisted,
  second,
};
