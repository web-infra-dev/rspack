import { animate } from './scene';
import { chapterScrolls, duration } from './timeline';

// Direct visits and docs navigation share the same prerendered sections.
export function mount(stage: HTMLElement) {
  const main = stage.parentElement!;
  const reading = new URLSearchParams(location.search).get('view') === 'static';
  main.toggleAttribute('data-static', reading);
  const locale = stage.querySelector<HTMLAnchorElement>('[data-locale]')!;
  const mode = stage.querySelector<HTMLAnchorElement>(
    reading ? '[data-play-mode]' : '[data-read-mode]',
  )!;
  locale.search = reading ? '?view=static' : '';
  const sections = Array.from(stage.querySelectorAll('section'));
  const travel = () => main.offsetHeight - stage.clientHeight;
  const target = sections.findIndex(
    (el) => el.dataset.caption === location.hash.slice(1),
  );
  if (target >= 0) {
    if (reading)
      sections[target].scrollIntoView({ block: 'center', behavior: 'instant' });
    else
      window.scrollTo({
        top: (travel() * chapterScrolls[target]) / duration,
        behavior: 'instant',
      });
  }

  // Read layout only on navigation, never on animation frames.
  function currentChapter() {
    if (!scrollY) return -1;
    if (reading) {
      return sections.findLastIndex(
        (el) => el.getBoundingClientRect().top <= innerHeight / 2,
      );
    }
    const active = sections.findIndex(
      (el) =>
        el.style.visibility === 'visible' && Number(el.style.opacity) > 0.5,
    );
    if (active >= 0) return active;
    const position = (scrollY * duration) / travel();
    return chapterScrolls.findLastIndex((stop) => stop <= position);
  }
  function remember(event: MouseEvent) {
    // Rspress checks this preference before loading either localized page.
    if (event.currentTarget === locale) {
      try {
        localStorage.setItem('rspress-locale:/', locale.lang);
      } catch {
        // Storage may be unavailable in private browsing.
      }
    }
    const section = sections[currentChapter()];
    (event.currentTarget as HTMLAnchorElement).hash =
      section?.dataset.caption ?? '';
  }
  const cleanup = reading ? undefined : animate(stage);
  locale.addEventListener('click', remember);
  mode.addEventListener('click', remember);
  return () => {
    cleanup?.();
    locale.removeEventListener('click', remember);
    mode.removeEventListener('click', remember);
  };
}
