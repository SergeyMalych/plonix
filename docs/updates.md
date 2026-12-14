# Updates

Plonix.app never installs anything on its own. Every step that changes the app
on disk is the user's choice, and closing a dialog always means "no".

## What the user sees

1. **Whether to look at all.** On first launch Plonix asks once: *Check Daily*
   or *Only When I Ask*. Until that is answered, nothing is checked. The choice
   can be changed any time in **Plonix › Check for Updates Automatically**:
   When Plonix Starts, Daily, Weekly, or Never (Only When I Ask).
   **Plonix › Check for Updates…** works whatever is picked.
2. **Whether to download.** When a newer version is found, Plonix shows its
   version and highlights (the titles of its new and changed entries in
   `CHANGELOG.md`, from `latest.json`) with **Download…**, **Skip This Version** and
   **Not Now**. An automatic check stays quiet about a skipped version; a
   manual check still shows it. Downloading only fetches the package and
   checks its signature. Nothing on disk changes.
3. **Whether to install.** Once the package is downloaded and verified, Plonix
   asks again: **Install and Restart** or **Not Now**. Only then is the app
   replaced and restarted. Projects and captured traffic live in
   `~/.plonix` and are kept.

4. **What's new.** The first time a project window opens after the update, a
   card lists what changed since the version the user had before, with
   **Try it** to open the screen an entry is about. It shows once. A fresh
   install never shows it. **Help › What's New in Plonix…** and the Feedback
   menu show it again.

Automatic checks only speak up when there is something new. A manual check
always reports its outcome, including errors.

The choice is stored in `$PLONIX_HOME/updates.json` (default
`~/.plonix/updates.json`):

```json
{ "check": "daily", "last_check": 1791100000, "skipped_version": null }
```

`check` is one of `on-launch`, `daily`, `weekly`, `never`, or absent while the
first-launch question is unanswered.

The checks, downloads and installs run in the app itself, behind native
dialogs. The pages shown in the Plonix window have no access to them.

## What's new

The What's new card reads `CHANGELOG.md`, which is built into the app
(`crates/plonix-core/src/whatsnew.rs`), so it works offline and always matches
the running version. Each entry's bold lead (`**Yolo mode.**`) is its title and
the sentence after it the summary; entries under `### Fixed` are listed one
line each. An entry may end with an HTML comment naming the screen its
**Try it** button opens, which the changelog hides wherever it is shown:

```md
- **Found in scripts on the Map.** Endpoints found in captured JavaScript … <!-- try: map -->
- **Yolo mode.** One switch in Settings › AI agents … <!-- try: settings/agents -->
```

A target is a screen name (`traffic`, `bench`, `scope`, `map`, `users`,
`access`, `callbacks`, `findings`, `agents`, `graphql`, `market`, `scans`,
`programs`, `rules`, `settings`), or `settings/<section>`; a test checks every
target in the changelog. A screen that is switched off in the Market gets no
button.

What the user has seen is kept in `$PLONIX_HOME/whatsnew.json`
(`{ "seen": "0.5.9" }`). After a fresh install it holds the installed version,
so the card waits for the next update. An update from a version older than
0.5.9 (which kept no record) shows the new version's notes only, and only when
Plonix was used on an earlier day. After a long gap the card shows the newest
three releases. Nothing is sent anywhere.

## How a release reaches users

A check reads `latest.json` from the newest GitHub release:

```
https://github.com/SergeyMalych/plonix/releases/latest/download/latest.json
```

Update packages are signed. The app only installs a package whose signature
matches the public key built into it (`plugins.updater.pubkey` in
`crates/plonix-app/tauri.conf.json`). A build without that key can still tell
the user about a new version, but sends them to the releases page instead of
installing it.

### One-time setup

The key pair exists: its public key is in `tauri.conf.json`, and the
maintainers keep the private key outside the repository. To set it up again
(for example after a leak, which also means installed copies must download the
next version by hand):

1. Create the signing key pair on your own machine and keep the private key
   out of the repository:

   ```sh
   cargo tauri signer generate -w ~/.plonix-release/updater.key
   ```

2. Paste the printed **public** key into `plugins.updater.pubkey` in
   `crates/plonix-app/tauri.conf.json` and commit it.
3. In the repository settings, under Secrets and variables › Actions, add
   `TAURI_SIGNING_PRIVATE_KEY` (the contents of `updater.key`) and
   `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` (its password, if you set one).

Keep a backup of the private key. Without it, installed copies can't verify
any later release and their users have to download the next version by hand.

### Publishing a release

1. Bump `version` in `crates/plonix-app/tauri.conf.json` (for example to
   `0.2.0`) and add a section for it to `CHANGELOG.md`.
2. Push a matching tag: `git tag v0.2.0 && git push origin v0.2.0`.

The Release workflow builds a universal Plonix.app, signs the update package,
writes `latest.json` and publishes the GitHub release with them. It stops with
a clear error if the tag and version differ. Without the
`TAURI_SIGNING_PRIVATE_KEY` secret it still publishes the app but leaves out
the update package and `latest.json`, with a warning, so installed copies don't
see that release.
