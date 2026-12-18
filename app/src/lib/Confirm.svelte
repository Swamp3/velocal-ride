<script lang="ts">
  // One question before an action that is hard to take back. A modal <dialog>: the page behind
  // is inert and Tab stays inside. Focus starts on Cancel, the safe button, and goes back to the
  // opener on close. While `busy` the buttons are held and Escape does nothing, so the action
  // cannot be abandoned half way. The owner sets `open` false in `oncancel` and when it is done.
  let {
    open,
    title,
    message = "",
    confirmLabel,
    cancelLabel = "Cancel",
    danger = false,
    busy = false,
    busyLabel = "",
    onconfirm,
    oncancel,
  }: {
    open: boolean;
    title: string;
    message?: string;
    confirmLabel: string;
    cancelLabel?: string;
    /** Destructive: the confirm button is red instead of the accent. */
    danger?: boolean;
    busy?: boolean;
    /** Shown with a spinner in place of the message while `busy`. */
    busyLabel?: string;
    onconfirm: () => void;
    oncancel: () => void;
  } = $props();

  const id = $props.id();
  let dialog = $state<HTMLDialogElement>();
  let cancel = $state<HTMLButtonElement>();
  let opener: Element | null = null;

  $effect(() => {
    if (!dialog) return;
    if (open && !dialog.open) {
      opener = document.activeElement;
      dialog.showModal();
      cancel?.focus();
    } else if (!open && dialog.open) {
      dialog.close();
      if (opener instanceof HTMLElement && opener.isConnected) opener.focus();
    }
  });

  // Escape fires `cancel`: the dialog is closed by `open`, never by the browser.
  function escape(event: Event) {
    event.preventDefault();
    if (!busy) oncancel();
  }
</script>

<dialog bind:this={dialog} class="confirm" role="alertdialog" aria-modal="true" aria-labelledby="{id}-title" aria-describedby="{id}-message" oncancel={escape}>
  <h2 id="{id}-title">{title}</h2>
  <p id="{id}-message" role={busy ? "status" : undefined}>
    {#if busy && busyLabel}<span class="spinner"></span>{busyLabel}{:else}{message}{/if}
  </p>
  <footer class="row trailing-actions">
    <button bind:this={cancel} disabled={busy} onclick={oncancel}>{cancelLabel}</button>
    <button class={danger ? "danger" : "primary"} disabled={busy} aria-busy={busy} onclick={onconfirm}>{confirmLabel}</button>
  </footer>
</dialog>
