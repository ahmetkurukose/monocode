# SOCode browser: port plan and mapping

Browser mode's browser is ported from GR0SST's Rust + GPUI + CEF browser
(with permission, working together). Inside the project, everything is named **socode**.

## Principle

- The browser features the user sees come from SOCode.
- What stays in SOCode: the agent layer (MCP tools, external CDP endpoint, Grab,
  badge and control handover, Send to Chat), project integration (project profile and
  history, dev servers, Projects section, Dev mode panels) and what SOCode
  does not have (passkey, Memory/Battery Saver, local certificates K62, PDF).
- Engine: our CEF version (`cef = "=156.7.0"`); SOCode's engine
  parts are ported on top of it.
- Not taken (user decision): Spaces, Library, profiles, Boosts, import from
  Arc, Easel/notes, AI.

## Crates

| Crate | Contents |
| --- | --- |
| `crates/socode-browser` (`socode_browser`) | UI-less model: tabs, favorites, pinned, folders, archive, undo, split, omnibox, link rules. Time is supplied from outside; 312 unit tests. |
| `crates/socode-ai` (`socode_ai`) | AI types in the model's settings (data only). AI features are not used. |

Source commit: `55c624df` (2026-11-09).

## Mapping

| Area | Currently (SOCode) | SOCode | Merged |
| --- | --- | --- | --- |
| Sidebar model | `modes::BrowseState` (tabs, favorites, pinned tree, home, names) | `socode_browser::Browser`: single Space, `favorites` (profile), `pinned` + `pinned_items` + `folders`, `today`, `archive` | The model becomes `Browser`; a single Space is used, with no Space UI. Each model tab is bound to a browser pane (`TabId` ↔ pane id). |
| Tab ↔ page | Panes in `workspace.browser_panes` | `TabId`, `url`, `title`, `custom_title`, `pinned_url` | The model tab determines the pane; page events (`PageChanged`) flow back to the model as `set_url`/`set_title`. Reconciliation (`reconcile`) opens/closes panes after every model change. |
| ⌘W | Today closes, pinned sleeps | `close_tab`: Today goes to the archive, pinned/favorite returns to its pinned URL and sleeps | SOCode's. |
| Clear | Closes Today | `clear_today` (to the archive, undo with ⌘Z) | SOCode's. |
| ⇧⌘T | Last 25 addresses | `restore_last_archived` | SOCode's. |
| ⌘Z / ⇧⌘Z | None | `undo_sidebar` / `redo_sidebar` | SOCode's; reconciliation brings the panes back. |
| Auto-archive | None | `archive_idle_except` (12 hours) | Once a minute; open pages, tabs playing audio and tabs the agent is using are kept. |
| Renaming | `names` | `rename_tab` / `reset_tab_name` | SOCode's. |
| Pinned URL | `home` | `pinned_url`, `reset_pinned_tab`, `replace_pinned_url` | SOCode's. |
| Folders | `Pinned` tree | `create_folder`, `move_item_to_folder`, `move_folder`, `set_folder_collapsed` | SOCode's; deleting a folder moves its tabs to the root. |
| Projects section | Project panes | — | Stays in SOCode. |
| Link routing | K19 | `routing` | K19 is the default rule; SOCode rules on top. |

## Data migration

The old `browse` record (`tabs`, `favorites`, `pinned`, `home`, `names`) is
imported into the model on first launch: each pane becomes a model tab, favorites and pinned
(with their folders) are kept, `home` → `pinned_url`, `names` → `custom_title`.

## Stages

1. Model crates (done) and this document.
2. Migration of the sidebar model: archive, ⌘Z, auto-archive.
3. Command Bar and address in the sidebar.
4. Split View and Peek.
5. Little window, media + PiP.
6. Capture and Site Control Center.
7. Replacement of shared parts (downloads, passwords, extensions, …) with
   data migration.
8. Link routing UI.
