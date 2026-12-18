/** Fetch charts only as rows enter the viewport, including inside scrollable dialogs. */
export function whenVisible(node: HTMLElement, load: () => void) {
  const observer = new IntersectionObserver(entries => {
    if (entries.some(entry => entry.isIntersecting)) {
      observer.disconnect();
      load();
    }
  });
  observer.observe(node);
  return { destroy: () => observer.disconnect() };
}
