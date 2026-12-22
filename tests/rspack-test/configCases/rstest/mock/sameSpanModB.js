import { rs } from '@rstest/core';
import { value } from './src/bar';
rs.mock('./src/bar', () => ({ value: 'mock_b' }));
export const result = value;
