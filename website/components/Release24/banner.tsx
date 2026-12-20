import { useLang } from '@rspress/core/runtime';
import { useUrl } from '../../theme/i18n';
import { shapes, type IconName } from './example';
import type { Chapter } from './timeline';
import styles from './banner.module.scss';

function Play() {
  return (
    <svg
      aria-hidden="true"
      width="14"
      height="14"
      viewBox="0 0 16 16"
      fill="currentColor"
    >
      <path d="M3 2.7a1 1 0 0 1 1.5-.88l9 5.3a1 1 0 0 1 0 1.76l-9 5.3a1 1 0 0 1-1.5-.88Z" />
    </svg>
  );
}

export function TourLink({ chapter }: { chapter: Chapter }) {
  const zh = useLang() === 'zh';
  return (
    <a className={styles.jump} href={useUrl(`/release/2-4#${chapter}`)}>
      <Play />
      {zh ? '查看动画' : 'Watch this demo'}
    </a>
  );
}

// A lightweight SVG keeps the canvas renderer out of the blog bundle.
const branches: [IconName, number, number][] = [
  ['Arrow', 85, 74],
  ['Cloud', 189, 43],
  ['Star', 359, 53],
  ['Moon', 88, 232],
  ['Heart', 211, 248],
  ['Search', 359, 206],
];

function ModuleGraph() {
  return (
    <svg
      aria-hidden="true"
      className={styles.graph}
      viewBox="0 0 440 290"
      fill="none"
    >
      <defs>
        <pattern
          id="rp-grid"
          width="60"
          height="32"
          patternUnits="userSpaceOnUse"
        >
          <path d="M0 16 30 0 60 16 30 32Z" stroke="#ffffff10" />
          <circle cx="30" cy="0" r="1.1" fill="#ffffff50" />
        </pattern>
        <linearGradient id="rp-copper" x2="1" y2="1">
          <stop stopColor="#ffce8f" />
          <stop offset="1" stopColor="#ff7022" />
        </linearGradient>
      </defs>
      <path d="M0 0H440V290H0z" fill="url(#rp-grid)" />
      {branches.map(([icon, x, y]) => (
        <g key={icon}>
          <path
            d={`M224 145 L${x} ${y}`}
            stroke="#746357"
            strokeDasharray="3 5"
          />
          <g transform={`translate(${x} ${y})`}>
            <rect
              x="-21"
              y="-21"
              width="42"
              height="42"
              rx="10"
              fill="#191918"
              stroke="#494643"
            />
            <path
              transform="translate(-12 -12)"
              stroke="#b0a9a1"
              strokeWidth="1.5"
              strokeLinejoin="round"
              d={shapes[icon]}
            />
          </g>
        </g>
      ))}
      <path
        d="M-8 179H93L157 145H287L351 111H455"
        stroke="#ff843b"
        strokeWidth="1.6"
      />
      <path
        className={styles.trace}
        d="M-8 179H93L157 145H287L351 111H455"
        stroke="#ffe5bb"
        strokeWidth="3"
        strokeDasharray="11 144"
      />
      {[51, 374].map((x, i) => (
        <g key={x} transform={`translate(${x} ${i ? 111 : 179})`}>
          <rect
            x="-20"
            y="-14"
            width="40"
            height="28"
            rx="5"
            fill="#221711"
            stroke="#ff9149"
          />
          <path d="M-12-6H3M-8 0H12M-12 6H0" stroke="#ffb371" strokeWidth="2" />
        </g>
      ))}
      <g transform="translate(224 121)" strokeLinejoin="round">
        {[46, 23, 0].map((y) => (
          <g key={y} transform={`translate(0 ${y})`}>
            <path d="M-79 0V12L0 55 79 12V0" fill="#3b1a09" stroke="#ff843a" />
            <path d="M-79 7 0 50 79 7" stroke="#ff883a" strokeWidth="3" />
            <path
              d="M-79 0 0-43 79 0 0 43Z"
              fill="#241b15"
              stroke="url(#rp-copper)"
              strokeWidth="1.8"
            />
            <path d="M-65 0 0-35 65 0 0 35Z" stroke="#a34f25" />
          </g>
        ))}
        <path
          d={shapes.Bolt}
          transform="rotate(14) scale(3.6 2.5) translate(-12 -12)"
          fill="url(#rp-copper)"
        />
      </g>
    </svg>
  );
}

export function TourBanner() {
  const zh = useLang() === 'zh';
  return (
    <a className={styles.banner} href={useUrl('/release/2-4')}>
      <span className={styles.copy}>
        <span className={styles.title} lang="en">
          Inside Rspack <span>2.4</span>
        </span>
        <span className={styles.description}>
          {zh
            ? '跟随一次 import，看看 Rspack 如何把代码打包成更小的产物。'
            : 'Follow one import from source code to a smaller bundle.'}
        </span>
        <span className={styles.action}>
          <Play />
          {zh ? '开始交互式体验' : 'Explore the interactive tour'}
        </span>
      </span>
      <ModuleGraph />
    </a>
  );
}
