# Mining historical evidence

Use this skill when the operator asks to analyze a past date range. Confirm
the intended root, dates, task scope, and model budget from their request.
Use the smallest requested scope. A model budget of zero keeps the
mechanical, import, and pattern passes available.

1. Preview the range. UTC dates are inclusive at the start and exclusive
   at the end.

   ```sh
   tod-cli --data-root "$root" improve mine --from "$from" --to "$to" \
     --node "$task" --budget "$budget" --dry-run
   ```

2. Read the preview for the planned work and spending estimate. Use
   explicit paths for legacy imports. Supply a task UUID for dated review
   notes whose old log lacks a task, and pass prose logs as unread inputs.
3. When the operator asked to start the run, repeat the command without
   `--dry-run`. Add `--then review` when they requested an immediate
   process review. Keep the returned job ID.
4. Check `tod-cli --data-root "$root" improve mine status "$job"` for
   completion, per-pass counts, spending, and any unread evidence. Use
   `mine stop` or `mine resume` with the same job ID if the operator asks.
5. Discuss the newly derived evidence, cases already known, unresolved
   errors, and patterns ranked by cost. Inspect relevant evidence with
   `tod-cli improve pattern show` and `tod-cli lessons show`.

For a read-only comparison to a completed run, preview the same scope and
report the evidence already recorded.
