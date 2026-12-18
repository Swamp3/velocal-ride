<script lang="ts">
  import { api, clock, type WorkoutInfo } from "./api";
  import SearchPicker from "./SearchPicker.svelte";
  import WorkoutThumb from "./WorkoutThumb.svelte";

  let { open, start, oncancel, title = "Start a workout" }: {
    open: boolean;
    start: (id: number) => void;
    oncancel: () => void;
    title?: string;
  } = $props();

  let workouts = $state.raw<WorkoutInfo[] | null>(null);
  let error = $state("");
  $effect(() => {
    if (!open) return;
    let gone = false;
    workouts = null;
    error = "";
    api.workouts().then(found => {
      if (!gone) workouts = found;
    }, () => {
      if (!gone) error = "Could not load workouts. Close and try again.";
    });
    return () => { gone = true; };
  });
</script>

<SearchPicker {open} {title} {oncancel} {error} items={workouts}
  name={workout => workout.name} detail={workout => clock(workout.seconds)}
  pick={workout => start(workout.id)} empty="No workouts yet. Import one on the Workouts screen.">
  {#snippet children(workout)}<WorkoutThumb id={workout.id} />{/snippet}
</SearchPicker>
