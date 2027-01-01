# JetTab: development notes

## Build

You need [Rust](https://rustup.rs) with the `x86_64-pc-windows-gnu` toolchain. Visual Studio is not needed.

```powershell
cargo test
```

```powershell
cargo build --release
```

The program ends up in `target\release\JetTab.exe`. Close JetTab first: Windows cannot replace a running program.

## Publish a new version

1. Raise `version` in `Cargo.toml`.
2. Build the files to share:

```powershell
powershell -ExecutionPolicy Bypass -File share\package.ps1
```

3. Create a GitHub release and attach `share\JetTab.zip` and `share\JetTab.zip.sha256`. Keep those exact names: `install.ps1` looks for them.

Always use that script. It removes the paths of your PC, which include your user name.

## Settings

They live in `C:\Users\<you>\.jettab\config.json`. Close JetTab before editing.

- `ignore`: programs that are never touched, for example `"game.exe"`.
- `shortcuts`: each one written like `"alt+q"`. Use `ctrl`, `alt`, `shift` or `win`, plus a letter or number. `""` turns it off. `zone` and `move_to` only take the keys that go with the number or the arrow.
- Avoid `ctrl+alt`: on Spanish keyboards it is AltGr and would block `@` or `#`.
- Avoid `alt` + number: programs such as Seelen UI keep it for themselves.

Settings files written with the old Spanish names still work.

## Test without touching your windows

- `TAB_CONFIG`: use another settings file.
- `TAB_SOLO`: only manage these programs, for example `notepad.exe`.
- `JETTAB_URL`: make `install.ps1` download from another address.

## Limits

- It cannot move programs that run **as administrator**.
- Some programs have a minimum size and may not fit a small zone.
- With an animated wallpaper, the editor shows a still picture.
- Another window manager running at the same time may fight with automatic mode.

## Files

| File | What it does |
| --- | --- |
| `main.rs` | Start, tray icon, menu, shortcuts and Windows messages |
| `model.rs` | Drawing rules: create, move, resize, undo |
| `editor.rs` | The editor screen; passes mouse and keyboard to `model.rs` |
| `island.rs` | The island with your open apps |
| `plans.rs` | The saved arrangements (JetPlans) and their small drawing |
| `switcher.rs` | The list of plans that opens with the shortcut |
| `placer.rs` | The screen to move and resize the island |
| `panel.rs` | Panel with instructions and buttons |
| `apps.rs` | Open apps, with name and icon |
| `engine.rs` | Decides which window goes in which zone |
| `winctl.rs` | Recognizes and moves windows of other programs |
| `menu.rs` | The menu next to the clock |
| `curtain.rs` | The fade when changing from one plan to another |
| `motion.rs` | The animation when a zone is added or removed |
| `overlay.rs` | The zones shown while dragging with Shift |
| `shortcuts.rs` | Reads the shortcuts from the settings |
| `background.rs` | Gets your wallpaper, including Wallpaper Engine |
| `canvas.rs`, `style.rs` | Drawing, colors and shapes |
| `zones.rs` | Geometry |
| `monitors.rs`, `config.rs`, `startup.rs` | Displays, settings and start with Windows |
| `build.rs` | Puts the logo from `logo/` inside `JetTab.exe` |
