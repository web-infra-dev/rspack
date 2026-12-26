import { animate } from './scene';
import { observeDemo } from './story';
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
  const tour = stage.querySelector<HTMLElement>('[data-tour]')!;
  const track = tour.parentElement!;
  const travel = () => track.offsetHeight - tour.clientHeight;
  const target = sections.findIndex(
    (el) => el.dataset.caption === location.hash.slice(1),
  );
  if (target >= 0) {
    const section = sections[target];
    const demo = section.closest<HTMLElement>('[data-demo]');
    if (reading || (!demo && !tour.contains(section))) {
      section.scrollIntoView({ block: 'center', behavior: 'instant' });
    } else if (demo) {
      demo.scrollIntoView({ block: 'start', behavior: 'instant' });
    } else
      window.scrollTo({
        top: (travel() * chapterScrolls[target]) / duration,
        behavior: 'instant',
      });
  }

  // Read layout only on navigation, never on animation frames.
  function currentChapter() {
    if (!scrollY) return -1;
    if (reading || track.getBoundingClientRect().bottom <= innerHeight / 2) {
      return sections.findLastIndex((el) => {
        if (!reading && tour.contains(el)) return false;
        const block = el.closest('[data-demo]') ?? el;
        return block.getBoundingClientRect().top <= innerHeight / 2;
      });
    }
    const active = sections.findIndex(
      (el) =>
        tour.contains(el) &&
        el.style.visibility === 'visible' &&
        Number(el.style.opacity) > 0.5,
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
  const cleanups = reading
    ? []
    : [
        animate(tour),
        ...Array.from(
          stage.querySelectorAll<HTMLElement>('[data-demo], [data-ending]'),
          observeDemo,
        ),
      ];
  locale.addEventListener('click', remember);
  mode.addEventListener('click', remember);
  return () => {
    for (const cleanup of cleanups) cleanup();
    locale.removeEventListener('click', remember);
    mode.removeEventListener('click', remember);
  };
}
