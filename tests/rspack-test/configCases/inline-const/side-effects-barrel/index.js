import { PAGE_SIZE } from './named-barrel.js';
import { STAR_SIZE } from './star-barrel.js';
import { PKG_PAGE_SIZE } from 'side-effects-pkg';
import { CHAIN_SIZE } from './side-effect-reexport.js';
import { INTERMEDIATE_SIZE } from './intermediate-outer-barrel.js';
import { PURE_SIZE } from './pure-barrel.js';
import { ALIVE } from './unused-helper.js';
import { orderA, ORDER_B, orderB, orderCjs } from './order-barrel.js';
import { INLINED_A, INLINED_B } from './inlined-order-barrel.js';
import { DIRECT_A } from './direct-side-effect.js';

const fs = require('fs');
const generated = fs.readFileSync(__filename, 'utf-8');

it('should preserve side-effectful modules behind barrels when exports are inlined', () => {
  expect(PAGE_SIZE).toBe(20);
  expect(STAR_SIZE).toBe(30);
  expect(PKG_PAGE_SIZE).toBe(40);
  expect(CHAIN_SIZE).toBe(50);
  expect(INTERMEDIATE_SIZE).toBe(60);
  expect(PURE_SIZE).toBe(70);
  expect(ALIVE).toBe(90);
  expect([ORDER_B, orderA(), orderB(), orderCjs()]).toEqual([2, 1, true, true]);
  expect([INLINED_B, INLINED_A]).toEqual([20, 10]);
  expect([DIRECT_A, DIRECT_A, DIRECT_A]).toEqual([27, 27, 27]);

  const ran = globalThis[BUNDLE_KEY];
  expect(ran).toEqual({
    named: true,
    star: true,
    pkg: true,
    reexport: true,
    chainConfig: true,
    intermediate: true,
    orderReady: true,
    inlinedOrderReady: true,
    inlinedOrderBReady: true,
    direct: true,
  });
});

it('should still eliminate side-effect-free modules and unused side-effectful imports', () => {
  const eliminated = [
    './named-barrel.js',
    './star-barrel.js',
    './reexport-chain-barrel.js',
    './intermediate-outer-barrel.js',
    './pure-barrel.js',
    './pure-constants.js',
    './unused-barrel.js',
    './unused-config.js',
    './order-barrel.js',
    './inlined-order-barrel.js',
    './inlined-order-mid1.js',
    './inlined-order-mid2.js',
  ];

  for (const mod of eliminated) {
    if (CONCATENATED) {
      expect(generated).not.toContain(`;// CONCATENATED MODULE: ${mod}`);
    } else {
      expect(generated).not.toContain(`"${mod}"(`);
    }
  }
});
