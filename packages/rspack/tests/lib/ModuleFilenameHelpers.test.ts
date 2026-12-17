import { describe, expect, it } from 'rstack/test';
import { matchObject } from '../../src/lib/ModuleFilenameHelpers';

describe('ModuleFilenameHelpers.matchObject', () => {
  it.each([
    ['global', /\.js$/g],
    ['sticky', /a\.js/y],
  ])('should match repeatedly with a %s test regexp', (_, test) => {
    for (let i = 0; i < 4; i++) {
      expect(matchObject({ test }, 'a.js')).toBe(true);
    }
    expect(test.lastIndex).toBe(0);
  });

  it('should match repeatedly with global regexps in arrays', () => {
    const include = [/\.css$/g, /\.js$/g];
    for (let i = 0; i < 4; i++) {
      expect(matchObject({ include }, 'a.js')).toBe(true);
    }
  });

  it('should exclude repeatedly with a global exclude regexp', () => {
    const exclude = /\.js$/g;
    for (let i = 0; i < 4; i++) {
      expect(matchObject({ exclude }, 'a.js')).toBe(false);
    }
  });

  it('should ignore a stale lastIndex on the user regexp', () => {
    const test = /\.js$/g;
    test.lastIndex = 100;
    expect(matchObject({ test }, 'a.js')).toBe(true);
  });
});
