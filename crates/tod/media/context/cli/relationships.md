## `tod-cli relationships`

Typed links between items, such as `Exercised by` / `Exercises`, `Owned by` /
`Owns`, `Blocked by` / `Blocks`. A link reads one way from each end, and the
user sees both. You use the same relationship types the user does.

```
tod-cli --data-root <DATA_ROOT> relationships types
tod-cli --data-root <DATA_ROOT> relationships list   --node <NODE>
tod-cli --data-root <DATA_ROOT> relationships define --name <TEXT> --reverse <TEXT> [--blocks]
tod-cli --data-root <DATA_ROOT> relationships link   --node <NODE> --as <LABEL> --to <NODE>[,<NODE>...]
tod-cli --data-root <DATA_ROOT> relationships unlink --id <LINK_ID>
```

`types` lists each type's name and reverse label. Look before you `define`:
reuse a type when one says what you mean. `link` takes either label of a type
(`--as Exercises` links the other way round) and several `--to` items at once.
`--blocks` on `define` makes the type's `from` end wait until its targets are
done; use it only for a real dependency.
