import { PAGE_SIZE } from './named-barrel.js';
import { STAR_SIZE } from './star-barrel.js';
import { PKG_PAGE_SIZE } from 'side-effects-pkg';
import { CHAIN_SIZE } from './side-effect-reexport.js';
import { INTERMEDIATE_SIZE } from './intermediate-outer-barrel.js';
import { PURE_SIZE } from './pure-barrel.js';
import { ALIVE } from './unused-helper.js';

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

  const ran = globalThis[BUNDLE_KEY];
  expect(ran).toEqual({
    named: true,
    star: true,
    pkg: true,
    reexport: true,
    chainConfig: true,
    intermediate: true,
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
  ];

  for (const mod of eliminated) {
    if (CONCATENATED) {
      expect(generated).not.toContain(`;// CONCATENATED MODULE: ${mod}`);
    } else {
      expect(generated).not.toContain(`"${mod}"(`);
    }
  }
});
