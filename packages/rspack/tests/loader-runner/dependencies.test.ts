import { expect, it } from 'rstack/test';
import {
  LoaderDependenciesState,
  type LoaderDependencies,
} from '../../src/loader-runner/dependencies';

const dependencies = (...fileDependencies: string[]): LoaderDependencies => ({
  fileDependencies,
  contextDependencies: [],
  missingDependencies: [],
  buildDependencies: [],
});

it('keeps removals across clear, re-add and merge until reset', () => {
  const existing = dependencies('a', 'b', 'a');
  const state = new LoaderDependenciesState(existing);
  state.addBuild('build');
  state.addFile('c');
  state.clearDependencies();
  state.addFile('b');
  state.addFile('b');
  state.addFile('a');
  expect(state.fileDependencies()).toEqual(['b', 'a']);
  state.mergeChanges();
  expect(existing.fileDependencies).toEqual(['b', 'a']);
  expect(existing.buildDependencies).toEqual(['build']);
  expect(state.removed).toEqual(dependencies('a', 'b'));
  state.resetChanges();
  expect(state.added).toEqual(dependencies());
  expect(state.removed).toEqual(dependencies());
  expect(state.fileDependencies()).toEqual(['b', 'a']);
});

it('takes a snapshot of incoming changes and returns independent arrays', () => {
  const added = dependencies('x', 'x');
  const state = new LoaderDependenciesState(
    dependencies('a'),
    added,
    dependencies('a'),
  );
  added.fileDependencies.push('later');
  state.added.contextDependencies.push('local');
  expect(state.added).toEqual(dependencies('x'));
  expect(state.fileDependencies()).toEqual(['x']);
});
