# MarkNotes

A small local notes app in Rust. Notes are plain `.md` and `.txt` files in folders that you choose. No account or telemetry. Notes stay on your computer. The AppImage checks GitHub for updates by default.

[Download the latest Linux x86_64 AppImage](https://github.com/ApollonGaitanos/MarkNotes/releases/latest)

The name is provisional. The program, its settings and their folders are called `markdown-notes`, so that nothing is lost if it changes.

![Text and preview, dark theme](docs/dark.png)

![New tab, light theme](docs/light.png)

## Running it

Needs Rust 1.95 or newer.

```sh
cargo run --release                # opens the last folder
cargo run --release -- ~/Notes     # opens a folder, or a file together with its folder
```

The program is `target/release/markdown-notes`.

To have it in the application menu (optional, only for your user):

```sh
cargo build --release
install -Dm755 target/release/markdown-notes ~/.local/bin/markdown-notes
install -Dm644 packaging/markdown-notes.desktop ~/.local/share/applications/markdown-notes.desktop
install -Dm644 packaging/markdown-notes.svg ~/.local/share/icons/hicolor/scalable/apps/markdown-notes.svg
```

### AppImage

One file that runs without installation, for Linux x86_64:

```sh
packaging/build-appimage.sh
chmod +x dist/MarkNotes-*-x86_64.AppImage     # if copying it lost the permission
dist/MarkNotes-0.3.7-x86_64.AppImage ~/Notes
```

The script needs `cargo`, `git`, `curl`, `binutils` and `desktop-file-validate`, and all changes must be committed. The first time, it downloads `appimagetool` 1.9.1 and `type2-runtime` 20251108 from the official AppImage releases and checks their SHA-256. It installs nothing and does not open the app. The package, its `.json` manifest and `SHA256SUMS` go to `dist/`.

The file contains the program with its fonts. It needs from the system:

- **glibc:** as new as the system it was built on requires. The exact version is printed at the end of the script and written in `usr/share/doc/markdown-notes/BUILD.txt` inside the AppImage. On Fedora 45 it is 2.43, so the file does not start on older distributions.
- **Graphics:** OpenGL/EGL (`libEGL`, `libGL`) and `libxkbcommon`. For Wayland `libwayland-client` and `libwayland-egl`. For X11 `libX11`, `libX11-xcb`, `libxcb`, `libXcursor`, `libXi` and `libxkbcommon-x11`.
- **File and folder dialogs:** xdg-desktop-portal, else `zenity`.
- **FUSE:** `fusermount` or `fusermount3`. Without it: `APPIMAGE_EXTRACT_AND_RUN=1 ./MarkNotes-0.3.7-x86_64.AppImage`.

It has not been tried on other distributions. The same commit, Rust version and folder paths give exactly the same file. The packaging script remaps the home directory in compiler paths to `/build`.

### Updates

Starting with 0.3.3, the AppImage checks GitHub Releases on startup and every 24 hours while running. GitHub receives ordinary HTTPS download requests. No notes or settings are sent. In **File → Check for updates…** you can turn checks off, check now, or enable automatic installation on background checks. By default a newer version is downloaded to temporary storage and waits for your approval. Starting with 0.3.5, an **Update** button appears in the toolbar or on the welcome screen when a verified download is ready. Click it to review the version and confirm installation. Restart when convenient. Install 0.3.5 or later to get the button.

The app verifies the Ed25519 signature of `latest.json` with the embedded public key before downloading a newer version. It checks the AppImage size, header and SHA-256 before offering or installing it. A failed background check leaves the app running and the error is available in the update dialog.

#### Manual local updates

You can also select a folder or an individual AppImage. Local packages always require confirmation.

A package is offered only if:

- its manifest `<package>.json`, written by the build script, is beside it,
- its version is higher than the one that is running,
- its size and SHA-256 are what the manifest says,
- the files and their folder can be changed only by you (or root), and neither file is a link.

You see the version, the file, the checksum and what is replaced, and then agree or not. Nothing in a package runs before that. After you agree, it is copied beside the installed one, the bytes of the copy are checked, and only then is the copy started once, with `--help` and your permissions, to see that it works here. Its bytes and permissions are checked once more afterwards. The present file is kept as `<name>.v<version>.bak`, and the new one takes its place in one step. If anything fails before that, nothing has changed. Unsaved notes are not affected, as the running app goes on until you restart it. *Restart now* closes it the usual way, with its question about notes that could not be saved.

`Go back to …` in the same dialog brings back the newest older version that was kept and is still undamaged. Damaged ones are named, but not offered. If the new version does not even open a window, the same works in a terminal, or by hand:

```sh
APP=~/AppImages/markdown_notes.appimage
$APP --rollback                          # asks first
cp $APP.v0.3.2.bak $APP.tmp && mv $APP.tmp $APP     # without the app
```

There are also `--check-update FOLDER`, `--update FOLDER` and `--version`.

What this does not do:

- The checksum finds damaged and mixed-up files. It does not prove who made them: a program that already runs as your user could write both a package and its manifest, just as it could replace the installed app directly. Set only a folder that you build into.
- It never asks for more permissions than you have, and does nothing when it runs as root.
- Backups are never deleted. Each takes about 10 MB.
- Versions before 0.3.0 have no updater, so 0.3.0 has to be put in place by hand once.

#### Publishing a release

[GitHub Actions](https://github.com/ApollonGaitanos/MarkNotes/actions) runs `cargo test --locked` on every push to `main`. A new stable version tag runs the tests again, builds and smoke-tests the Linux x86_64 AppImage, then signs the manifest and publishes the four release assets. Only the publish job has write access and uses the `release` environment.

Set the new version in Cargo.toml, run `cargo check` to refresh Cargo.lock, then commit both files with the release changes. From a clean main branch, push the commit and a new tag matching that version.

```sh
git push origin main
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
git tag "v$version"
git push origin "v$version"
```

Use a new, increasing `vMAJOR.MINOR.PATCH` tag for each release. Moving an existing tag does not publish. If a job fails, fix the cause and rerun the failed job where appropriate. After publication, `cargo test published_release -- --ignored` downloads and verifies the latest package.

The `release` environment should allow only tags matching `v*`. Its `MARKNOTES_SIGNING_KEY` secret contains the PEM-encoded Ed25519 key matching `packaging/release.pub`. Only trusted maintainers should be able to create release tags. Keep a secure backup of the key outside the repository. For a local build run `packaging/build-appimage.sh` and then `packaging/sign-release.sh` with OpenSSL 3. Locally, `MARKNOTES_SIGNING_KEY` is a path and defaults to `~/.local/share/marknotes-signing/release.pem`.

Forks should replace both the repository URL in `src/update/github.rs` and the public key before distributing builds.

## Shortcuts

| Keys | Action |
|---|---|
| Ctrl+N / Ctrl+Shift+N | New note / new folder |
| Ctrl+O | Open a file from anywhere |
| Ctrl+Shift+O | Open another folder |
| Ctrl+T | New tab, with recent and open notes |
| Ctrl+Tab / Ctrl+Shift+Tab | Next / previous tab |
| Ctrl+W | Close the tab |
| Ctrl+Shift+E | Hide / show the sidebar |
| Ctrl+P | Find a note by name |
| Ctrl+S | Save now (it also happens by itself) |
| Ctrl+B / Ctrl+I / Ctrl+K | Bold / italic / link |
| Alt+↑ / Alt+↓ | Move lines |
| Alt+Shift+↓ | Copy lines below |
| Ctrl+Z / Ctrl+Shift+Z or Ctrl+Y | Undo / redo |
| Ctrl+F, F3, Shift+F3 | Find in the note, next, previous |
| Ctrl+Shift+V | Preview |
| Ctrl+\\ | Text and preview side by side |
| F2 / Delete | Rename / trash, for what is selected in the sidebar |
| Ctrl+, | Settings: theme, color, motion |
| F1 | List of shortcuts |

Every note opens in its own tab, with its own text, undo, position and view. The dot shows text that is not saved yet. Tabs open again at the next start.

### Files outside the folder

*Open file…* opens any `.md`, `.markdown` or `.txt` file where it is. It is not moved or copied, and your notes folder stays the same. Saving, conflicts with other programs and recovery work as for every other note. Its tab and its place in the recent notes belong to the folder that is open. It cannot be renamed, moved, trashed or made a favorite from here, and new notes still go to the notes folder. A file that is inside the notes folder opens as the note that it is. If you pick a link, the file it points to is opened.

A file can also be opened without any folder.

### Layout and color

The sidebar and the preview change width when you drag the line at their edge. A double click resets them: half and half for text and preview. The first button at the top left hides and shows the sidebar. The widths apply to all tabs and stay for the next start. In a small window they shrink as needed and come back when it grows.

The window opens at the size it had last time, and maximized if it was. If it does not fit the screen, it is smaller for that time. Its position is up to the system.

What it asked for and what it got goes to the system log:

```sh
journalctl --user --since today | grep 'MarkNotes window'
```

The color is in the Settings (Ctrl+, or the ⋯ menu): seven ready ones or any you like, from the bar or with a code such as `#5f9de8`. If a color cannot be read on the present theme, the app makes it lighter or darker as needed. *Reset to honey* brings back the original.

The cursor glides while you type. *Animations*, in the ⋯ menu, turns this and other motion off.

Notes and folders are moved by dragging or with a right click.

The sidebar shows only folders that have `.md` or `.markdown` files in them, at any depth. A folder that you create in the app is also shown until you close the app or open another folder, so that you can put notes in it. Nothing happens to the other folders: their `.txt` notes are found with Ctrl+P, and *Move to…* lists every folder.

## How files are protected

- **Saving:** happens by itself about a second after the last change, by replacing the file atomically.
- **Changes by another program:** the content on the disk is compared before every save. If it differs, the app asks, and can keep both versions.
- **Closing without saving:** the text is kept in `~/.local/state/markdown-notes/recovery` and offered when you open the note again.
- **Closing a tab:** if some text could not be saved, the app asks what to do with it.
- **Names:** creating, renaming and moving never replace a file. Deleting asks first and uses the trash.
- **Limits:** links in the notes folder are not followed, and nothing outside it is read, except files that you open yourself. For those, the limit is the folder they are in.
- **Preview:** HTML is shown as text, pictures from the internet are not loaded, and only `http(s)`, `mailto` and links to other notes open.

Settings, color, window size, widths, favorites and recent notes are in `~/.config/markdown-notes/settings.json`. If this file cannot be read, the app starts with the original settings, warns you, and does not change it until you repair or move it.

## Limitations

- If another program keeps a file open and writes to it *after* it was replaced, its changes go to the old version and are lost. On file systems without an atomic exchange (some network ones) there is also a very short gap between the check and the save.
- Moving to the trash uses the path of the file, so it is not protected like saving if the parent folder changes at that moment.
- With an input method (IME): if you change tabs in the middle of a composition and text then arrives without a new one, nothing tells which note it belongs to. The app keeps it aside and asks where to write it. If the app is killed before you answer, that text is lost. What was already visible in the note when you changed tabs stays there and is saved, even if the word was half finished.
- Files up to 10 MB, only UTF-8. A note that grows beyond this is not saved, but its text stays in the tab and in the recovery copy, and you can copy all of it.
- If the notes folder is moved or replaced while it is open, the app reads and writes nothing there until you open it again.
- Emoji have one color.
- There is no replacing of text, code highlighting in the preview, or footnotes.

## Development

```sh
cargo fmt --check
cargo clippy --all-targets
cargo test
```

| File | Content |
|---|---|
| `src/store.rs` | Files, folder limits, atomic saving, recovery |
| `src/edit.rs` | Text editing and search |
| `src/preview.rs` | Parsing and drawing Markdown |
| `src/app.rs` | State of the app, conflicts, file actions |
| `src/update.rs` | AppImage installation, backups and rollback |
| `src/ui.rs`, `src/home.rs`, `src/theme.rs` | Interface, new tab, colors, icons |
| `src/layout.rs`, `src/caret.rs`, `src/window.rs` | Widths, cursor motion and window size |
| `src/ui_tests.rs` | Tests of the whole interface |

The Noto fonts in `assets/fonts` are distributed under the SIL OFL 1.1 (`assets/fonts/OFL.txt`).
