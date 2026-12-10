import v0 from './target.js?0';
import v1 from './target.js?1';
import v2 from './target.js?2';
import v3 from './target.js?3';
import v4 from './target.js?4';
import v5 from './target.js?5';
import v6 from './target.js?6';
import v7 from './target.js?7';
import v8 from './target.js?8';
import v9 from './target.js?9';
import v10 from './target.js?10';
import v11 from './target.js?11';
import v12 from './target.js?12';
import v13 from './target.js?13';
import v14 from './target.js?14';
import v15 from './target.js?15';
import v16 from './target.js?16';
import v17 from './target.js?17';
import v18 from './target.js?18';
import v19 from './target.js?19';

it('should rebuild modules cleanly after detached importModule requests', () => {
  expect([
    v0,
    v1,
    v2,
    v3,
    v4,
    v5,
    v6,
    v7,
    v8,
    v9,
    v10,
    v11,
    v12,
    v13,
    v14,
    v15,
    v16,
    v17,
    v18,
    v19,
  ]).toEqual(Array(20).fill(1));
});
