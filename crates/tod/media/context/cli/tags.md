## `tod-cli tags`

What a tag means and what it carries. A task receives obligations only through
its own tags, never from the tasks above it, and never through another tag.

```
tod-cli --data-root <DATA_ROOT> tags list
tod-cli --data-root <DATA_ROOT> tags show            <NAME>
tod-cli --data-root <DATA_ROOT> tags describe        --name <NAME> --description <TEXT>
tod-cli --data-root <DATA_ROOT> tags from-ancestors  [--apply]
```

`show` gives a tag's description, the item whose constraints it holds (all of
them, those added later too), the obligations it carries, and the tasks that
carry it. `describe` sets the description: the tag's scope, settled for every
task that carries it. A gap you find in that scope belongs on the tag, not on
the task in front of you.

`from-ancestors` previews turning each ancestor whose summary or constraints
its descendants used to inherit into a tag holding them, applied to those
descendants. It changes nothing without `--apply`, which only the user runs.
