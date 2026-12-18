# Design mockup

The interactive mockup of the ZGX app, with mock data. Open [index.html](index.html) in a browser: it is one self-contained file (styles, script and fonts inlined) and needs no server or network.

```bash
open doc/redesign/mockup/index.html
```

Online copies, for comments: [full screen](https://claude.ai/artifact/KzUzGnQDTNMsfZspe9xkEN) and the [design system](https://claude.ai/artifact/KG4HDYccriEoGR13urnodG) with each component on its own. The files here are the source; the online copies are published from them.

## Changing it

- `design-system/` is the source: `components/bundle.js` (every component and the window, namespace `TodZ`), `components/bundle.css`, `tokens.json` (colours, spacing, type), and `fonts/` (Geist and Instrument Serif, under the OFL texts beside them).
- `index.html` is generated. After editing the source, run `python3 doc/redesign/mockup/build.py` and commit both.
- Each `components/<Name>/` holds that component's notes and its preview card for the design system page. The previews run only there, where the bundle is loaded for them.
- Change the [document that owns the behavior](../README.md#keep-the-mockup-and-the-app-in-step) in the same piece of work.
