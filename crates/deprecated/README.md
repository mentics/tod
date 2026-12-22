# deprecated

What is kept only until the ZGX app (`frontends/tod-zgx`) can do everything it does: the GPUI app (`tod-ui`) and the patched GPUI it is built on (`gpui-pre`, [what is patched](gpui-pre-patches.md)). Both are then deleted, with this folder. The plan is [doc/redesign/switch-over.md](../../doc/redesign/switch-over.md).

- Add nothing here. New behavior goes in the ZGX app, and rules both apps need go in `tod-core` or lower.
- Only `crates/tod` depends on this folder. Nothing else may.
