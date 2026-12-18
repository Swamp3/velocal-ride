<script lang="ts">
  import { actions, defaults, mapLayout, readLayout, storageKey, type Button, type Layout } from "./controls";
  import Glyph from "./Glyph.svelte";

  let { openDevices }: { openDevices: () => void } = $props();
  const sides = [
    { side: "Left", keys: ["leftFront", "leftBack", "prevOption"] },
    { side: "Right", keys: ["rightFront", "rightBack", "nextOption"] },
  ] as const;
  const labels = ["Top front", "Top back", "Steer"];
  let layout = $state<Layout>(readLayout());
  let error = $state("");
  let message = $state("");
  const standard = $derived(sides.every(({ keys }) => keys.every(key => layout[key] === defaults[key])));
  function save(next: Layout, text: string) {
    try {
      localStorage.setItem(storageKey, JSON.stringify(next));
      layout = next;
      message = text;
      error = "";
    } catch {
      error = "Could not save your controls. Check local storage and try again.";
      layout = readLayout();
    }
  }
  function change(key: Button, value: string) {
    save({ ...layout, [key]: value }, "Saved on this device");
  }
</script>

<div class="title">
  <div>
    <h1>Controls</h1>
    <p class="muted">Set up your handlebars or use the keyboard with any trainer.</p>
  </div>
  <button onclick={openDevices}><Glyph name="devices" size={16}/> Devices</button>
</div>

<section>
  <div class="title">
    <div>
      <h2>KICKR BIKE buttons</h2>
      <p class="muted" role="status">{message || "Changes save automatically on this device."}</p>
    </div>
    <button disabled={standard} onclick={() => save(defaults, "Default controls restored")}>Restore defaults</button>
  </div>
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  <div class="sides">
    {#each sides as { side, keys }}
      <div role="group" aria-label="{side} shifter">
        <h3>{side} shifter</h3>
        {#each keys as key, i}
          <label>
            <svg width="26" height="32" viewBox="0 0 26 32" aria-hidden="true" class:mirror={side === "Right"}>
              <rect x="3" y="1" width="15" height="30" rx="7" stroke="var(--muted)" fill="none"/>
              <rect x="6" y="5" width="9" height="8" rx="3" class:active={i === 0}/>
              <rect x="6" y="16" width="9" height="8" rx="3" class:active={i === 1}/>
              <rect x="20" y="10" width="5" height="12" rx="2" class:active={i === 2}/>
            </svg>
            {labels[i]}
            <select aria-label="{side} {labels[i].toLowerCase()}" value={layout[key]}
              onchange={(e) => change(key, e.currentTarget.value)}>
              {#each Object.entries(actions) as [value, name]}
                <option {value}>{name}</option>
              {/each}
            </select>
          </label>
        {/each}
      </div>
    {/each}
  </div>
  {#if layout.leftFront === "off" && layout.leftBack === "off"}
    <div class="suggest">
      <span>Use the left buttons to switch between course up and north up, and reset zoom.</span>
      <button onclick={() => save({ ...layout, leftFront: mapLayout.leftFront, leftBack: mapLayout.leftBack }, "Left map controls saved")}>Use map controls</button>
    </div>
  {/if}
  <p class="muted">Turn choices move one option at the nearest open junction in Free ride. Shifting and braking stay with the bike.</p>
</section>
<section>
  <h2>Keyboard shortcuts</h2>
  <div class="shortcuts">
    {#each [["Z", "X", "Zoom out / in"], ["M", "", "Switch map orientation"], ["0", "", "Reset zoom"], ["←", "→", "Choose a turn"], ["↑", "↓", "Select a junction"], ["−", "+", "Adjust ERG hold by 5 W"]] as [first, second, label]}
      <div><kbd>{first}</kbd>{#if second}<kbd>{second}</kbd>{/if}<span>{label}</span></div>
    {/each}
  </div>
  <p class="muted">Arrow keys work in Free ride. Use − and + when holding a steady power target.</p>
</section>

<style>
  p { font-size: 14px; line-height: 1.5 }
  .sides, .shortcuts { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 12px 28px }
  h3 { margin: 0 0 5px; font-size: 15px }
  label, .shortcuts div { display: flex; align-items: center; gap: 8px; font-size: 14px }
  label { padding: 8px 0; border-top: 1px solid var(--line) }
  select { flex: 1; min-width: 0; margin-left: auto; max-width: calc(100% - 112px); background: var(--raised); padding: 0 6px }
  svg { fill: var(--line) }
  .mirror { transform: scaleX(-1) }
  .active { fill: var(--accent) }
  .suggest { display: flex; align-items: center; justify-content: space-between; gap: 16px; margin-top: 10px; padding: 12px 14px; border-radius: 9px; background: #23322a; font-size: 14px }
  .suggest button { flex-shrink: 0; color: var(--accent); background: transparent; border-color: #597448 }
  .shortcuts { margin-top: 16px; grid-auto-flow: column; grid-template-rows: repeat(3, auto) }
  kbd { min-width: 26px; text-align: center; font: 600 14px/26px var(--display); background: var(--raised); border: 1px solid var(--line); border-radius: 6px }
  .shortcuts span { margin-left: auto }
</style>
