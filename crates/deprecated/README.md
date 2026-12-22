# deprecated

The old GPUI app (`tod-ui`), replaced by [crates/tod-ui](../tod-ui/README.md). It is **not built**: it is out of the workspace, and its patched GPUI is only in git history (before 2026-12-21).

It is here to port from, until the new app can do what is listed in [doc/redesign/switch-over.md](../../doc/redesign/switch-over.md). Then this folder is deleted. Until then:

- Add and fix nothing here. It need not follow changes in other crates.
- Nothing may depend on it. A rule worth keeping moves to `tod-core` or lower.
