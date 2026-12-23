<script lang="ts">
  import { tick } from "svelte";
  import Glyph from "./Glyph.svelte";
  import { findPages, type Page, type Panel } from "./navigation";

  let { navigate }: { navigate: (page: Page, options: {panel?: Panel}) => void } = $props();
  let dialog: HTMLDialogElement;
  let input: HTMLInputElement;
  let query = $state("");
  let index = $state(0);
  const results = $derived(findPages(query));
  const mac = navigator.userAgent.includes("Mac");

  function open() {
    if (document.querySelector("dialog[open]")) return;
    query = "";
    index = 0;
    dialog.querySelector("#destinations")?.scrollTo(0, 0);
    dialog.showModal();
    input.focus();
  }
  function jump(at: number) {
    const result = results[at];
    if (!result) return;
    dialog.close();
    navigate(result.page, { panel: result.panel });
  }
  function shortcut(e: KeyboardEvent) {
    if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") {
      e.preventDefault();
      open();
    }
  }
  async function keys(e: KeyboardEvent) {
    if (e.isComposing || !results.length) return;
    if (e.key === "Enter") jump(index);
    else if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      index = (index + (e.key === "ArrowDown" ? 1 : -1) + results.length) % results.length;
      await tick();
      dialog.querySelector('[aria-selected="true"]')?.scrollIntoView({ block: "nearest" });
    }
  }
</script>

<svelte:window onkeydown={shortcut} />
<button class="find" onclick={open} aria-keyshortcuts="Meta+k Control+k"><Glyph name="search" size={16}/> Find <kbd>{mac ? "⌘" : "Ctrl"} K</kbd></button>
<dialog class="modal" bind:this={dialog} aria-label="Find a page or setting">
  <div class="row">
    <input bind:this={input} role="combobox" aria-expanded="true" aria-controls="destinations"
      aria-activedescendant={results.length ? "result-" + index : undefined}
      aria-label="Find a page or setting" placeholder="Find a page or setting…" bind:value={query}
      oninput={() => { index = 0; dialog.querySelector("#destinations")?.scrollTo(0, 0); }} onkeydown={keys}/>
    <button onclick={() => dialog.close()}>Close</button>
  </div>
  <div id="destinations" role="listbox" aria-label="Pages">
    {#each results as result, i}
      <button role="option" tabindex="-1" id="result-{i}" aria-selected={index === i} onclick={() => jump(i)}>
        <span>{result.page}{result.panel ? " / " + result.panel : ""}</span>
        <small>{result.detail}</small>
      </button>
    {:else}
      <p role="status">No matches. Try “trainer”, “FTP” or “maps”.</p>
    {/each}
  </div>
</dialog>

<style>
  .find { display: flex; align-items: center; gap: 8px; font-size: 14px; color: var(--muted); background: var(--card) }
  kbd { font: inherit; margin-left: auto; font-size: 12px }
  dialog.modal { width: 520px; padding: 18px }
  input { flex: 1; background: var(--bg) }
  #destinations { max-height: 60vh; overflow-y: auto; margin-top: 14px }
  #destinations button { width: 100%; text-align: left; height: auto; padding: 9px 12px; background: transparent; border: 0 }
  #destinations button:hover { background: var(--raised) }
  #destinations button[aria-selected="true"] { color: var(--accent); background: var(--selected) }
  small { display: block; color: var(--muted); margin-top: 2px; font-weight: 400 }
</style>
