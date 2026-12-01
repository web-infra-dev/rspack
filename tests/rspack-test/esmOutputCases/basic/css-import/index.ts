import './reset.scss';
import styles from './button.module.scss';

export function Button(): string {
  return `${styles.button} ${styles.primary}`;
}
