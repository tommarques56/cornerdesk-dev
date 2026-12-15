+++
title = "Command line"
description = "The cornerdesk program inside the app: search the app's index from a terminal, or get results as JSON for scripts."
section = "Reference"
order = 3
+++

The helper CornerDesk uses to index and to search is also a command-line program, `cornerdesk`. It ships inside the app, so there's nothing more to install.

On a Mac it's `{{ site.paths.mac_cli }}`. The Windows and Linux apps carry the same program in their helper folder (with the .deb, `{{ site.paths.linux_cli }}`), though it has had less use from a terminal there.

## Search

```sh
cornerdesk search "payment declined error"
cornerdesk search "a dog on the beach" --kind image,video -n 5
cornerdesk search "code: retry a failed call with backoff"
cornerdesk search "invoice 2047" --json
```

It searches the app's own index, the same one the panel uses. `--json` prints the results for scripts and other tools, `--kind` limits them to kinds (screenshot, image, pdf, doc, audio, video), and `-n` sets how many. Each search loads the text part of the model first, so the first result takes about half a second.

## Other commands

- `cornerdesk status` says what's in the index.
- `cornerdesk estimate <folder>` says what would be read in a folder and how long its first pass would take, without reading it.
- `cornerdesk --help` lists everything, including the commands the app itself uses.

`search`, `status` and `estimate` are safe to run while the app runs. Don't run `cornerdesk index` on the app's own index, since the app's helper writes to it too; give it another folder with `--index` instead.

## The index file

The index is a plain SQLite file in CornerDesk's data folder ([where it is](/docs/uninstall/)). You can open it read-only with any SQLite tool, and keyword search works straight from it, since it's SQLite's full-text search. Searching by meaning needs the model, which is what `cornerdesk search` adds.
