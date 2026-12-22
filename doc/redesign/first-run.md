# First run

## REQ-FIRST-RUN-01 · Choose where tod keeps its data

With no data root configured (`--data-root`, `TOD_DATA_ROOT`, or `install.toml`), tod opens a small window of its own that asks for a folder, then opens the app on it in the same run.

- **Data folder** starts with the platform's own folder for tod (`~/Library/Application Support/tod` on macOS). The user types a full path (`~` is the home folder) or picks one with **Choose…**. A folder that does not exist is created.
- **Continue** (or Enter) checks the folder and opens tod's data there. Only when both work is the choice saved, in `install.toml`; the window names that file.
- A folder is refused in words, in the window, and another can be tried: nothing entered, not a full path, a file, a link to something missing, the home folder itself, a folder tod cannot write in, or one whose tod data does not open.
- **Quit**, or closing the window, writes nothing. The next start asks again.
- A configured root never shows the window. An `install.toml` that cannot be read is an error that names it, never a first run, so a choice is not overwritten.
- `--read-only` does not ask: it stops and says no root is configured.

The choice is shown in [Settings, Data and privacy](settings.md#data-and-privacy). It is changed by starting tod with another root or editing `install.toml`.

**Accepted when:** a start with nothing configured, a folder chosen and Continue gives the app on that folder without a restart; `install.toml` then names it and the next start goes straight in; and Quit leaves no file behind.
