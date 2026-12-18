<script lang="ts" generics="T">
  import type { Snippet } from "svelte";
  import { tick } from "svelte";
  import Glyph from "./Glyph.svelte";

  let { title, items, name, detail, pick, children, open = $bindable(false),
    trigger, disabled = false, empty = "Nothing available.", oncancel, error = "" }: {
    title: string;
    items: T[] | null;
    name: (item: T) => string;
    detail?: (item: T) => string;
    pick: (item: T) => void;
    children?: Snippet<[T]>;
    open?: boolean;
    trigger?: string;
    disabled?: boolean;
    empty?: string;
    oncancel?: () => void;
    error?: string;
  } = $props();

  const id = $props.id();
  let dialog: HTMLDialogElement;
  let filter: HTMLInputElement;
  let list = $state<HTMLUListElement>();
  let query = $state("");
  let active = $state(0);
  let limit = $state(40);
  const words = $derived(query.trim().toLowerCase().split(/\s+/));
  const shown = $derived(!query.trim() ? items ?? [] : (items ?? []).filter(item => {
    const text = (name(item) + " " + (detail?.(item) ?? "")).toLowerCase();
    return words.every(word => text.includes(word));
  }));

  $effect(() => {
    if (open && !disabled) {
      query = "";
      active = 0;
      limit = 40;
      dialog.showModal();
      filter.focus();
    } else if (dialog.open) {
      dialog.close();
      if (disabled && open) close();
    }
  });

  function close() {
    open = false;
    oncancel?.();
  }

  function choose(item: T) {
    if (disabled) return;
    open = false;
    pick(item);
  }

  async function keys(event: KeyboardEvent) {
    if (event.isComposing || !shown.length) return;
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      active = Math.max(0, Math.min(active + (event.key === "ArrowDown" ? 1 : -1), shown.length - 1));
      if (active >= limit) limit += 40;
      await tick();
      document.getElementById(`${id}-${active}`)?.scrollIntoView({ block: "nearest" });
    } else if (event.key === "Enter" && shown[active] !== undefined) {
      event.preventDefault();
      choose(shown[active]);
    }
  }
</script>

{#if trigger !== undefined}
  <button class="trigger" title={trigger} aria-haspopup="dialog" disabled={disabled} onclick={() => (open = true)}>
    <span>{trigger}</span><span aria-hidden="true">⌄</span>
  </button>
{/if}
<dialog bind:this={dialog} class="modal workouts" aria-labelledby="{id}-title"
  oncancel={(event) => { event.preventDefault(); close(); }}>
  <h2 id="{id}-title">{title}</h2>
  <input bind:this={filter} bind:value={query} type="search" placeholder="Search…"
    aria-label="Search · {title}" role="combobox" aria-expanded="true" aria-controls="{id}-list"
    aria-activedescendant={shown[active] !== undefined ? `${id}-${active}` : undefined}
    autocomplete="off" spellcheck="false" onkeydown={keys}
    oninput={() => { active = 0; limit = 40; list?.scrollTo(0, 0); }} />
  {#if open}
    {#if error}
      <p role="alert" class="error">{error}</p>
    {:else if items === null}
      <p class="muted" role="status">Loading…</p>
    {:else}
      <ul bind:this={list} id="{id}-list" role="listbox" aria-label={title}>
        {#each shown.slice(0, limit) as item, i (item)}
          <!-- The combobox keeps focus and handles keyboard selection. -->
          <!-- svelte-ignore a11y_click_events_have_key_events -->
          <li id="{id}-{i}" role="option" aria-selected={i === active} tabindex="-1"
            onclick={() => choose(item)} onpointermove={() => (active = i)}>
            <span class="name">{name(item)}</span>
            <span class="detail">
              {#if detail}<span class="muted">{detail(item)}</span>{/if}
              <span class="indicator"><Glyph name="arrow" size={17} /></span>
            </span>
            {@render children?.(item)}
          </li>
        {:else}
          <li class="muted" role="presentation">{items.length ? "No matches. Try another search." : empty}</li>
        {/each}
      </ul>
    {/if}
    <footer class="row">
      <small class="muted" role="status">{Math.min(limit, shown.length)} of {shown.length}</small>
      {#if shown.length > limit}<button onclick={() => (limit += 40)}>Show more</button>{/if}
      <span class="grow"></span>
      <button onclick={close}>Cancel</button>
    </footer>
  {/if}
</dialog>

<style>
  .trigger { display: inline-flex; align-items: center; gap: 10px; min-width: 0; max-width: min(100%, 34ch) }
  .trigger span:first-child { overflow: hidden; white-space: nowrap; text-overflow: ellipsis; flex: 1; text-align: left }
  .name { overflow-wrap: anywhere }
  dialog.workouts ul { overscroll-behavior: contain }
  dialog.workouts li { grid-template-columns: minmax(0, 1fr) auto }
  .detail { display: flex; align-items: center; gap: 8px }
  .indicator { display: flex; visibility: hidden }
  li[aria-selected="true"] .indicator { visibility: visible }
  li[aria-selected="true"] .name { font-weight: 650 }
</style>
