import { createSignal, onCleanup } from "solid-js";

/** Whether a media query matches, kept current; the listener stops with the calling owner. */
export function createMedia(query: string): () => boolean {
  const list = window.matchMedia(query);
  const [matches, setMatches] = createSignal(list.matches);
  const update = () => setMatches(() => list.matches);
  list.addEventListener("change", update);
  onCleanup(() => list.removeEventListener("change", update));
  return matches;
}
