# Packaging, install and updates

How a plugin gets onto disk, how SOCode knows what is installed, and how it
changes over time. The contract is [design.md](design.md) §11; where they
disagree, design.md wins.

## 1. On-disk layout

```
<data>/Plugins/
  plugins.lock.json                     install facts (§4)
  .staging/                             in-progress installs, cleared on start
  local.dracula-theme/
    current                             one line: the active content hash
    8f3c…e1/                            the installed tree, read-only
      socode-plugin.json
      themes/dracula.json
    .provenance/
      8f3c…e1.json                      the lock entry for this version
  cagdas-yanar.launchpad/
    current
    a91d…07/                            active
    55e2…9c/                            previous version, kept for rollback
    .provenance/…
<data>/Plugin Data/
  cagdas-yanar.launchpad/               the plugin's own files (${pluginData})
    storage.sqlite3                     storage:own
    logs/                               worker stdout/stderr ring files
```

`<data>` is the app's data directory (`MONOCODE_NATIVE_DATA_DIR`, otherwise
`~/Library/Application Support/Monocode Development` in development builds).

- Installed trees are made read-only after the move (`0444` files, `0555`
  folders, executables `0555`), so a running plugin cannot rewrite its own
  approved code.
- Development folders are not copied; they are loaded where they are (§5).
- Plugin data is kept apart from the install so updates and rollbacks never
  touch it. Uninstall removes it (§9).

## 2. Content hash

The content hash names an install folder, is recorded in the lockfile and
the catalog, and is part of consent for code-bearing tiers.

Algorithm (`socode_plugins::hash::tree_hash`):

1. Walk the plugin folder. Skip `.git/` at the root only, and `.DS_Store`
   files anywhere (Finder writes them into development folders). Refuse symlinks,
   devices, sockets and FIFOs anywhere.
2. Collect regular files as paths relative to the root, `/`-separated, UTF-8
   NFC. Refuse paths that are not valid UTF-8 or that differ only by case
   (case-insensitive disks would merge them).
3. Sort by the path's bytes (not locale order).
4. Feed SHA-256, in order:
   - the domain tag `socode-plugin-tree-v1` followed by `\0`;
   - per file: `u64` big-endian path length, the path bytes, `u64` big-endian
     content length, the content bytes.
5. The result, lowercase hex (64 characters), is the content hash.

File modes and timestamps are not hashed (the host sets modes itself), so the
same tree hashes the same on every OS. Plugin repositories should commit a
`.gitattributes` with `* -text` so Git does not rewrite line endings.

Native binaries that are release assets (§7) are not in the tree when it is
hashed; they are pinned by their own SHA-256 in the manifest's `artifacts`
list, which is in the tree.

## 3. Install pipeline

All mutations of `<data>/Plugins/` (install, update, rollback, uninstall) run
one at a time through a mutation queue in `PluginService`.

1. **Fetch** the source into `.staging/<random>/` (copy a folder, or export a
   Git commit, §6).
2. **Inspect**: parse the manifest with the host schema, check `engines`,
   validate contributions and referenced files, compute the content hash,
   derive the publisher and key, check reserved publishers.
3. **Guard**: refuse if the key belongs to a plugin installed from another
   source (a Git install cannot replace a catalog install without the user
   removing it first), or if the key or hash is on the kill list (later).
4. **Consent**: compute the fingerprint (security.md). For a new install or
   an update that grows access, stop and return `approval_required` with the
   fingerprint; the install resumes only with that exact fingerprint.
5. **Artifacts**: download native release assets for the current target into
   the staging tree and check each against its SHA-256 (§7).
6. **Rehash** the staged tree and refuse if the hash differs from step 2 (the
   source changed underneath).
7. **Move** `.staging/<random>/` to `<key>/<hash>/` (same volume, atomic
   rename) and make it read-only.
8. **Publish**, in this order, each written to a temporary file and renamed:
   `.provenance/<hash>.json`, then `current`, then `plugins.lock.json`. If the
   lockfile write fails, `current` is put back.
9. **Prune**: delete version folders other than `current` and the one before
   it.
10. **Reconcile**: `PluginService` reloads the plugin's contributions; a
    running worker of the old version is stopped after its in-flight calls
    finish (or immediately for a crash-loop), unless it reports `busy`, in
    which case the switch waits until it is idle.

**Crash safety.** Until step 8 nothing the app reads has changed. On start,
`PluginService` clears `.staging/`, and for each plugin trusts `current` only
if the folder it names exists and its provenance entry is present; otherwise
it falls back to the lockfile's hash, and failing that, to the newest intact
version folder. A folder whose recomputed hash does not match its name is
moved aside as corrupt and the plugin shows "Reinstall".

The hash of an installed tree is recomputed on load in the background and
before a worker's first start after launch, not on every start; read-only
files make tampering at rest the only threat this check covers.

## 4. Lockfile

`<data>/Plugins/plugins.lock.json` lists what is installed and where it came
from. It holds no consent and no enabled state.

```json
{
  "lockfileVersion": 1,
  "plugins": {
    "local.dracula-theme": {
      "version": "1.0.0",
      "execution": "data",
      "contentHash": "8f3c…e1",
      "source": { "kind": "folder", "path": "/Users/cagdas/Dev/socode-dracula" },
      "installedAt": "2026-11-28T18:02:11Z",
      "updatedAt": "2026-11-28T18:02:11Z"
    },
    "cagdas-yanar.launchpad": {
      "version": "0.1.0",
      "execution": "native",
      "contentHash": "a91d…07",
      "source": {
        "kind": "git",
        "url": "https://github.com/cagdas-yanar/socode-launchpad.git",
        "ref": "v0.1.0",
        "commit": "4be1c0d2a8f0e6c3b1a9d7e5f3c1b9a7d5e3f1c9",
        "path": null
      },
      "artifacts": { "darwin-arm64": "3c9e…44" },
      "installedAt": "2026-11-28T18:10:40Z",
      "updatedAt": "2026-11-28T18:10:40Z"
    }
  }
}
```

| Field | Meaning |
|---|---|
| `source.kind` | `folder`, `git`, `catalog` (later), `bundled` |
| `source.path` (git) | a sub-folder for repositories that hold several plugins |
| `source.catalog` (catalog) | `{ url, commit }` of the catalog the release came from |
| `artifacts` | SHA-256 of downloaded native binaries, per target |
| `installedAt` | first install; kept across updates, used to order conflicts (first installed wins a keybinding) |

Unknown fields are kept when the file is rewritten, so an older app does not
erase a newer one's data. A newer `lockfileVersion` makes the app read-only
toward plugins with "Plugins were changed by a newer SOCode".

## 5. Settings keys

Per-user state lives in the app database settings (`Database::setting` /
`save_setting` in `crates/monocode-core/src/store.rs`), not on disk next to
the plugins:

| Key | Value |
|---|---|
| `plugins.enabled` | master switch, `true` by default; `false` loads nothing and starts nothing |
| `plugins.disabled` | `["<key>", …]`: installed but turned off |
| `plugins.consent.<key>` | the approved fingerprint |
| `plugins.devFolders` | `[{ "path", "approvedPath" }]`: development folders |
| `plugins.modePins` | `[{ "slot", "mode" }]` |
| `plugins.tools.<key>` | per-project enablement of the plugin's agent tools and MCP servers |
| `plugins.keepWarm.<key>` | `false` when the user chose "stop when hidden" for the plugin's mode (default: keep warm) |
| `plugins.settings.<key>` | the plugin's declared settings (global scope) |
| `plugins.updatePolicy` | `manual` or `auto` (later, with the catalog) |

A plugin's state is `disabled` if its key is in `plugins.disabled`, else
`approved` if `plugins.consent.<key>` equals its current fingerprint, else
`needs review`.

## 6. Sources

### Local folder (install)

`monocode-gpui plugin install <dir>` or Settings → Plugins → Add → From a
folder. The folder is copied through the pipeline; later edits to the folder
do nothing until it is installed again. Publisher `local`.

### Development folder

`monocode-gpui plugin dev load <dir>` or Settings → Plugins → Development
folders. Nothing is copied; the plugin runs from the folder, a file watcher
(`fs_watch`) reloads it on save, and a development plugin overrides an
installed one with the same key while loaded. Consent is asked once per
folder: the fingerprint includes the folder's real path and leaves out the
content hash, so saving code never asks again, while adding a capability or
tier does. Development folders are shown with a "Development" badge.

### Git

`monocode-gpui plugin install <url|owner/repo>[@ref]` or Add → From a Git URL.

- Accepted: `https://…` and `ssh://…` / `git@host:owner/repo`. Refused:
  `file:`, `git:`, `http:`, `ext::`, URLs with credentials, hosts starting
  with `-`.
- `ref` is a tag, branch or commit; default is the repository's default
  branch. The resolved commit is always recorded and is what installs.
- Every Git call runs with `-c protocol.allow=never` plus
  `-c protocol.https.allow=always -c protocol.ssh.allow=always`,
  `GIT_ALLOW_PROTOCOL=https:ssh`, `-c core.hooksPath=/dev/null`, an empty
  template directory, `GIT_TERMINAL_PROMPT=0`, no submodules
  (`--no-recurse-submodules`), and `--depth 1 --filter=blob:limit=50m
  --no-checkout`.
- The tree is exported from the commit with `git archive` into staging, never
  checked out in place, so `.gitattributes` filters and hooks never run.
- Private repositories use the user's own Git credentials (credential helper,
  SSH agent); tokens are never stored by SOCode.
- A later update from a different repository URL counts as growth and asks
  again.

## 7. Native binaries

A `native` plugin's binaries either sit in the tree (fine for local and small
plugins) or are release assets:

```json
"main": { "darwin-arm64": "bin/launchpad-plugin" },
"artifacts": {
  "darwin-arm64": {
    "url": "https://github.com/cagdas-yanar/socode-launchpad/releases/download/v0.1.0/launchpad-plugin-darwin-arm64",
    "sha256": "3c9e…44",
    "size": 21495808
  },
  "darwin-x64": {
    "url": "https://github.com/cagdas-yanar/socode-launchpad/releases/download/v0.1.0/launchpad-plugin-darwin-x64",
    "sha256": "71b0…d2",
    "size": 22020096
  }
}
```

- Only the current target's artifact is downloaded, over `https`, with a size
  limit of `size` (at most 200 MiB), into staging at the path `main` names.
- The SHA-256 must match before the tree is moved into place. Because
  `artifacts` is part of the manifest, it is part of the content hash and of
  consent: a changed binary is a changed plugin.
- The binary is written by SOCode itself, so it carries no quarantine
  attribute and Gatekeeper does not prompt; the hash check is what stands in
  for that. Signing (minisign or Sigstore over the hash) comes with the
  catalog.

## 8. Rollback

The previous version folder is kept. Settings → Plugins → ⋯ → "Roll back to
x.y.z" moves `current` back after the consent check (rolling back to a
version with less access never asks; to one with more, it does) and records
the rollback in the lockfile. Only one step back is possible.

## 9. Uninstall

Under the mutation queue, in this order, so a crash never leaves an approved
half-removed plugin:

1. Stop the worker and close its views; unpin its modes.
2. Remove `plugins.consent.<key>`, the key from `plugins.disabled`, its
   `plugins.*.<key>` settings, theme selections pointing at it (they fall back
   to `default`), and its keychain items.
3. Remove the lockfile entry.
4. Delete `<data>/Plugins/<key>/` and `<data>/Plugin Data/<key>/`, each after
   checking with `realpath` that it is inside its root.

Development folders are unloaded instead; the folder is never deleted.

## 10. Bundled plugins

Plugins shipped inside `SOCode.app` live in
`Contents/Resources/plugins/<id>/` with an index
`Contents/Resources/plugins/bundled.json` listing `{ key, path, contentHash }`.
Their publisher is `socode`. On start, `PluginService`:

- installs or repairs a bundled plugin through the normal pipeline when its
  installed hash differs from the index;
- skips it if the user installed the same key from another source;
- auto-approves bundled `data` plugins unless the user disabled them;
- keeps a removed bundled plugin's key in `plugins.disabled` so it does not
  come back on the next start;
- retires bundled installs the new app no longer ships.

Moving the built-in themes to theme files (contribution-points.md §2) does not
make them bundled plugins; they stay part of the app.

## 11. Marketplace (later)

The marketplace adds a source, not a format. Nothing above changes.

**Catalog repository.** A Git repository with `socode-catalog.json` at its
root, read at a pinned commit:

```json
{
  "catalogVersion": 1,
  "name": "SOCode plugins",
  "plugins": [
    {
      "id": "launchpad",
      "repository": "https://github.com/cagdas-yanar/socode-launchpad",
      "path": null,
      "categories": ["cloud"],
      "releases": [
        {
          "version": "0.1.0",
          "commit": "4be1c0d2a8f0e6c3b1a9d7e5f3c1b9a7d5e3f1c9",
          "contentHash": "a91d…07",
          "execution": "native",
          "minimumSocode": "0.3.0",
          "capabilities": ["terminal:open", "notifications:show", "storage:own", "secrets:own", "agent:tools"],
          "contributes": { "modes": 1, "commands": 3, "agentTools": 3 },
          "publishedAt": "2026-12-01T10:00:00Z"
        }
      ]
    }
  ]
}
```

- Releases are newest first; the app installs the newest whose
  `minimumSocode` it meets.
- The install refuses bytes whose content hash, execution or capabilities
  differ from the release entry.
- One bad entry is skipped, not the whole catalog. A newer `catalogVersion` is
  refused with "Update SOCode to read this catalog".
- `monocode-gpui plugin release-entry <dir>` prints the entry for the current
  commit.

**Kill list.** A signed JSON list of keys and content hashes, fetched every
6 hours and cached. A killed plugin is stopped, excluded from every registry,
and cannot be installed or rolled back to.

**Auto-update.** Off by default for the first catalog release, then
`plugins.updatePolicy`. Every 6 hours the app checks catalog plugins; an
update that does not grow access installs quietly (the running version keeps
running until it is idle), one that grows access waits as "Update needs
review". Releases from non-official catalogs install only after they have
been listed for 12 hours. The kill list is refreshed right before every
automatic install.

**Signing.** Releases will carry a signature over `contentHash` (and each
artifact's SHA-256) from the publisher's key, checked against a key pinned at
first install. Until then, trust rests on HTTPS/SSH transport, commit and
hash pinning, and the kill list.
