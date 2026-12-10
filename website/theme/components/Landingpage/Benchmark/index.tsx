import {
  Benchmark as BaseBenchmark,
  type BenchmarkData,
} from '@rstackjs/doc-ui/benchmark';
import {
  containerStyle,
  descStyle,
  innerContainerStyle,
  titleAndDescStyle,
  titleStyle,
} from '@rstackjs/doc-ui/section-style';
import { memo } from 'react';
import { useI18n } from '../../../i18n';
import styles from './index.module.scss';

// Cold startup, cold build, and HMR times in seconds. The Rspack row uses Rspack CLI.
// https://github.com/rstackjs/build-tools-performance/blob/950164f9274da08ce24c86d20bf9382252f70342/README.md#react-dashboard
const BENCHMARK_DATA: BenchmarkData = {
  rspack: {
    label: 'Rspack',
    metrics: [
      {
        time: 2.748,
        desc: 'dev',
      },
      {
        time: 7.921,
        desc: 'build',
      },
      {
        time: 0.115,
        desc: 'hmr',
      },
    ],
  },
  vite: {
    label: 'Vite',
    metrics: [
      {
        time: 10.802,
        desc: 'dev',
      },
      {
        time: 5.635,
        desc: 'build',
      },
      {
        time: 0.127,
        desc: 'hmr',
      },
    ],
  },
  webpack: {
    label: 'webpack',
    metrics: [
      {
        time: 11.257,
        desc: 'dev',
      },
      {
        time: 70.185,
        desc: 'build',
      },
      {
        time: 0.573,
        desc: 'hmr',
      },
    ],
  },
};

export const Benchmark = memo(() => {
  const t = useI18n();
  return (
    <section className={containerStyle}>
      <div className={innerContainerStyle}>
        <div className={titleAndDescStyle}>
          <h1 className={titleStyle}>{t('benchmarkTitle')}</h1>
          <p className={descStyle}>{t('benchmarkDesc')}</p>
        </div>
        <BaseBenchmark data={BENCHMARK_DATA} />
        <div className="flex flex-col items-center self-stretch">
          <a
            href="https://github.com/rstackjs/build-tools-performance#react-dashboard"
            target="_blank"
            className={styles.button}
            rel="noreferrer"
          >
            {t('benchmarkDetail')}
          </a>
        </div>
      </div>
    </section>
  );
});
